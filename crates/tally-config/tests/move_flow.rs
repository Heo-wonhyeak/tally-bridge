//! 가짜 탈리 HTTP 서버를 상대로 한 통합 시험: 읽기 → 미리보기 → 시험 1대 → 일괄 이동,
//! 응답 잘림·무응답·연결 거부, 백업과 되돌리기, 복구 모드.
//!
//! 실제 탈리나 실제 네트워크 장비로는 아무것도 보내지 않는다. 탈리 IP는 모두 이 PC의 루프백 포트로
//! 돌려진다.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;

use support::{parse_form, Battery, Device, FakeTally, PageBehavior, SaveBehavior};
use tallybridge_tally_config::{
    scan_addresses, AcceptEvidence, Addressing, BackupPasswordPolicy, BackupResult, BackupStore,
    FailureReason, FirmwareFamily, HttpOptions, MovePlan, MoveStatus, MoveTarget, Mover,
    MoverOptions, PageError, PlanKind, Readiness, RecoveryError, RecoverySession, RevertError,
    RevertOptions, Rule, ScanOutcome, Secret, SessionError, SiteProfile, TallyHttp, TallyIpEntry,
    TallyIpRule, ValidationOptions, WifiAuth, WifiState, SETUP_AP_ADDRESS,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn ip(text: &str) -> Ipv4Addr {
    text.parse().unwrap()
}

/// 비전홀 주소(이동 전).
fn old_ip(number: u8) -> Ipv4Addr {
    Ipv4Addr::new(192, 168, 0, 50 + number)
}

/// 렉케이스 주소(이동 후).
fn new_ip(number: u8) -> Ipv4Addr {
    Ipv4Addr::new(192, 168, 50, 50 + number)
}

fn rack_profile() -> SiteProfile {
    SiteProfile {
        name: "렉케이스".into(),
        wifi_ssid: "RackCase-AP".into(),
        wifi_password: Some(Secret::new("rack-pass-5678")),
        open_network: false,
        relay_ip: ip("192.168.50.10"),
        addressing: Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.50.1"),
            tally_ips: TallyIpRule::Sequential {
                first_ip: ip("192.168.50.51"),
            },
        },
        address_check: None,
    }
}

fn fast_http() -> HttpOptions {
    HttpOptions {
        connect_timeout: Duration::from_millis(500),
        total_timeout: Duration::from_millis(700),
        attempts: 2,
        retry_delay: Duration::from_millis(10),
        allow_public_addresses: false,
    }
}

/// 연결 단계 실패(요청 본문이 나가기 전)인지.
///
/// 꺼진 가짜 탈리(닫힌 루프백 포트)에 연결하면 맥·리눅스는 거부(RST)를 곧바로 알려
/// `ConnectFailed`가 된다. 윈도우는 거부를 받고도 SYN을 다시 보내 약 2초 뒤에야 실패를 알리므로,
/// 시험의 연결 시간 제한(500ms)이 먼저 끝나 `ConnectTimeout`이 된다. 실제 탈리가 꺼져 있으면
/// 대개 거부조차 오지 않아 어느 OS든 시간 초과다. 어느 쪽이든 "요청이 나가지 않은 연결 단계 실패"로
/// 같은 의미이고(다시 시도·되돌리기 판단이 같다) 사용자에게 보이는 문구만 다르다. 그래서 사유는 둘 다
/// 받고, `request_sent`와 상태는 따로 엄격히 본다.
fn is_connect_stage_failure(reason: &FailureReason) -> bool {
    matches!(
        reason,
        FailureReason::ConnectFailed { .. } | FailureReason::ConnectTimeout
    )
}

/// 상태가 연결 단계 실패이고 `request_sent`가 기대와 같은지 확인한다.
#[track_caller]
fn assert_connect_stage_failed(status: &MoveStatus, expected_request_sent: bool) {
    match status {
        MoveStatus::Failed {
            reason,
            request_sent,
        } => {
            assert!(
                is_connect_stage_failure(reason),
                "연결 단계 실패가 아닙니다: {status:?}"
            );
            assert_eq!(
                *request_sent, expected_request_sent,
                "request_sent가 기대와 다릅니다: {status:?}"
            );
        }
        other => panic!("실패 상태가 아닙니다: {other:?}"),
    }
}

struct World {
    tallies: Vec<FakeTally>,
    mover: Mover,
    dir: PathBuf,
}

impl World {
    /// 비전홀에 1..=count번 탈리를 둔다. 이동 전 주소와 이동 후 주소 모두 같은 가짜 탈리로 간다
    /// (탈리가 새 주소로 옮겨 간 뒤에도 닿게 하려는 것).
    async fn new(tag: &str, count: u8, policy: BackupPasswordPolicy) -> World {
        World::with_options(tag, count, policy, MoverOptions::default()).await
    }

    async fn with_options(
        tag: &str,
        count: u8,
        policy: BackupPasswordPolicy,
        options: MoverOptions,
    ) -> World {
        let mut tallies = Vec::new();
        let mut routes = HashMap::new();
        for number in 1..=count {
            let tally = FakeTally::start(Device::vision_hall(number)).await;
            routes.insert(old_ip(number), tally.port);
            routes.insert(new_ip(number), tally.port);
            if number == 1 {
                // 복구 모드 시험용: 설정 AP 주소는 1번 가짜 탈리로 간다.
                routes.insert(SETUP_AP_ADDRESS, tally.port);
            }
            tallies.push(tally);
        }
        let dir = std::env::temp_dir().join(format!(
            "tallybridge-tally-config-it-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let http = TallyHttp::with_loopback_routes(fast_http(), routes);
        let mover = Mover::new(http, BackupStore::new(dir.join("backups"), policy), options);
        World {
            tallies,
            mover,
            dir,
        }
    }

    fn targets(&self) -> Vec<MoveTarget> {
        (1..=self.tallies.len() as u8)
            .map(|number| MoveTarget {
                address: old_ip(number),
                expected_tally_no: Some(u16::from(number)),
            })
            .collect()
    }

    fn tally(&self, number: u8) -> &FakeTally {
        &self.tallies[usize::from(number) - 1]
    }

    fn post_count(&self) -> usize {
        self.tallies.iter().map(|t| t.lock().posts.len()).sum()
    }

    fn backup_files(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.dir.join("backups"))
            .map(|entries| entries.flatten().map(|e| e.path()).collect())
            .unwrap_or_default()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn accepted(status: &MoveStatus) -> Option<AcceptEvidence> {
    match status {
        MoveStatus::Accepted { evidence } => Some(*evidence),
        _ => None,
    }
}

fn error_rules(plan: &MovePlan, index: usize) -> Vec<Rule> {
    plan.entries()[index]
        .violations()
        .iter()
        .filter(|v| v.is_error())
        .map(|v| v.rule)
        .collect()
}

// ───────────────────────── 읽기 ─────────────────────────

#[tokio::test]
async fn reads_current_settings_over_http() {
    let world = World::new("read", 1, BackupPasswordPolicy::Omit).await;
    let page = world.mover.read_tally(old_ip(1)).await.unwrap();
    assert_eq!(page.firmware, FirmwareFamily::V3_2OrNewer);
    assert_eq!(page.settings.tally_name, "tally-01");
    assert_eq!(page.settings.tally_no, 1);
    assert_eq!(page.settings.mode_led2, 2);
    assert_eq!(page.settings.led_brightness, 180);
    assert_eq!(page.settings.neopixel_status, 3);
    assert_eq!(page.settings.wifi_ssid, "VisionHall-AP");
    assert_eq!(
        page.settings.wifi_password.as_ref().unwrap().expose(),
        "vision-pass-1234"
    );
    assert!(page.settings.static_ip);
    assert_eq!(page.settings.tally_ip, old_ip(1));
    assert_eq!(page.settings.relay_ip, ip("192.168.0.10"));
    assert_eq!(page.status.wifi, Some(WifiState::Connected));
    assert_eq!(page.status.signal_dbm, Some(-61));
    assert_eq!(world.tally(1).lock().gets, 1);
    assert_eq!(world.post_count(), 0);
}

#[tokio::test]
async fn chunked_and_close_delimited_pages_are_read() {
    let world = World::new("framing", 1, BackupPasswordPolicy::Omit).await;
    for behavior in [PageBehavior::Chunked, PageBehavior::UntilClose] {
        world.tally(1).lock().page = behavior;
        let page = world.mover.read_tally(old_ip(1)).await.unwrap();
        assert_eq!(page.settings.relay_ip, ip("192.168.0.10"), "{behavior:?}");
    }
}

#[tokio::test]
async fn pages_that_cannot_be_trusted_fail_with_clear_errors() {
    let world = World::new("badpage", 1, BackupPasswordPolicy::Omit).await;

    world.tally(1).lock().page = PageBehavior::NotTally;
    assert_eq!(
        world.mover.read_tally(old_ip(1)).await.unwrap_err(),
        FailureReason::Page {
            error: PageError::NotTallyPage
        }
    );

    world.tally(1).lock().page = PageBehavior::OldFirmware;
    assert_eq!(
        world.mover.read_tally(old_ip(1)).await.unwrap_err(),
        FailureReason::Page {
            error: PageError::UnsupportedFirmware {
                family: FirmwareFamily::V3_1
            }
        }
    );

    // 잘린 페이지는 추측하지 않는다. 읽기는 한 번 더 시도한다.
    let before = world.tally(1).lock().gets;
    world.tally(1).lock().page = PageBehavior::Truncated;
    assert_eq!(
        world.mover.read_tally(old_ip(1)).await.unwrap_err(),
        FailureReason::ResponseTruncated
    );
    assert_eq!(world.tally(1).lock().gets - before, 2);

    // 미리보기에서는 읽기 실패로 표시되고 보낼 수 없다.
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::ReadFailed);
    let session = world.mover.start(plan);
    assert_eq!(
        session.send_trial(0).await,
        Err(SessionError::NotSendable { index: 0 })
    );
    assert_eq!(world.post_count(), 0);
}

#[tokio::test]
async fn powered_off_tally_is_a_read_failure() {
    let world = World::new("off", 2, BackupPasswordPolicy::Omit).await;
    world.tally(2).stop().await;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
    assert_eq!(plan.entries()[1].readiness(), Readiness::ReadFailed);
    let read_error = plan.entries()[1].read_error();
    assert!(
        read_error.is_some_and(is_connect_stage_failure),
        "{read_error:?}"
    );
}

#[tokio::test]
async fn public_addresses_are_never_contacted() {
    let world = World::new("public", 1, BackupPasswordPolicy::Omit).await;
    let target = MoveTarget {
        address: ip("8.8.8.8"),
        expected_tally_no: None,
    };
    let plan = world.mover.prepare_move(&rack_profile(), &[target]).await;
    assert_eq!(
        plan.entries()[0].read_error(),
        Some(&FailureReason::TargetNotAllowed {
            address: ip("8.8.8.8")
        })
    );
}

#[tokio::test]
async fn requests_to_one_tally_are_serialized() {
    let world = World::new("serial", 1, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().delay = Duration::from_millis(60);
    // 복제한 Mover도 같은 탈리별 잠금을 쓴다.
    let clone = world.mover.clone();
    let (a, b, c) = tokio::join!(
        world.mover.read_tally(old_ip(1)),
        clone.read_tally(old_ip(1)),
        world.mover.read_tally(old_ip(1)),
    );
    assert!(a.is_ok() && b.is_ok() && c.is_ok());
    let state = world.tally(1).lock();
    assert_eq!(state.gets, 3);
    assert_eq!(state.max_active, 1);
}

// ───────────────────────── 시험 1대 → 일괄 이동 ─────────────────────────

#[tokio::test]
async fn trial_then_rest_moves_every_tally() {
    let world = World::new("move", 3, BackupPasswordPolicy::Omit).await;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    assert_eq!(plan.kind(), PlanKind::Move);
    assert_eq!(plan.ready_count(), 3);
    assert_eq!(plan.entries()[1].new_ip(), Some(new_ip(2)));
    // 미리보기까지는 아무것도 보내지 않았고 백업도 없다.
    assert_eq!(world.post_count(), 0);
    assert!(world.backup_files().is_empty());

    let session = world.mover.start(plan);
    let updates = session.subscribe();
    assert!(session
        .states()
        .iter()
        .all(|s| s.status == MoveStatus::Pending));

    // 시험 이동 전에는 나머지를 보낼 수 없다.
    assert_eq!(
        session.send_rest().await,
        Err(SessionError::TrialNotConfirmed)
    );
    assert_eq!(
        session.confirm_trial(),
        Err(SessionError::TrialNotConfirmed)
    );
    assert_eq!(
        session.send_one(0).await,
        Err(SessionError::TrialNotConfirmed)
    );
    assert_eq!(
        session.send_trial(9).await,
        Err(SessionError::IndexOutOfRange { index: 9 })
    );
    assert_eq!(world.post_count(), 0);

    // 2번 탈리만 시험으로 보낸다.
    let trial = session.send_trial(1).await.unwrap();
    assert_eq!(accepted(&trial.status), Some(AcceptEvidence::SavedMessage));
    assert_eq!(trial.tally_no, Some(2));
    assert_eq!(trial.new_ip, Some(new_ip(2)));
    assert_eq!(world.tally(1).lock().posts.len(), 0);
    assert_eq!(world.tally(2).lock().posts.len(), 1);
    assert_eq!(world.tally(3).lock().posts.len(), 0);

    // 확인 전에는 나머지도, 두 번째 시험도 안 된다.
    assert_eq!(
        session.send_rest().await,
        Err(SessionError::TrialNotConfirmed)
    );
    assert_eq!(
        session.send_trial(0).await,
        Err(SessionError::TrialAwaitingConfirmation)
    );
    assert_eq!(world.post_count(), 1);

    session.confirm_trial().unwrap();
    assert!(session.trial_confirmed());
    assert_eq!(
        session.confirm_trial(),
        Err(SessionError::TrialAlreadyConfirmed)
    );
    assert_eq!(
        session.send_trial(0).await,
        Err(SessionError::TrialAlreadyConfirmed)
    );

    let states = session.send_rest().await.unwrap();
    assert!(states
        .iter()
        .all(|s| accepted(&s.status) == Some(AcceptEvidence::SavedMessage)));
    assert_eq!(*updates.borrow(), states);

    for number in 1..=3u8 {
        let state = world.tally(number).lock();
        // 탈리마다 정확히 한 번, 동시에 한 연결만.
        assert_eq!(state.posts.len(), 1, "{number}번");
        assert_eq!(state.reboots, 1);
        assert_eq!(state.max_active, 1);

        // 새 네트워크 설정.
        let device = &state.device;
        assert_eq!(device.ssid, "RackCase-AP");
        assert_eq!(device.pwd, "rack-pass-5678");
        assert!(device.static_ip);
        assert_eq!(Ipv4Addr::from(device.ip), new_ip(number));
        assert_eq!(device.mask, [255, 255, 255, 0]);
        assert_eq!(device.gate, [192, 168, 50, 1]);
        assert_eq!(device.atem, [192, 168, 50, 10]);
        // 장소와 무관한 값은 그대로.
        let original = Device::vision_hall(number);
        assert_eq!(device.name, original.name);
        assert_eq!(device.tally_index, original.tally_index);
        assert_eq!(device.mode_led1, original.mode_led1);
        assert_eq!(device.mode_led2, original.mode_led2);
        assert_eq!(device.led_bright, original.led_bright);
        assert_eq!(device.neo_amount, original.neo_amount);
        assert_eq!(device.neo_status, original.neo_status);
        assert_eq!(device.neo_bright, original.neo_bright);

        // 전체 27개 필드를 한 번씩, 브라우저 폼과 같은 형식으로.
        let args = parse_form(&state.posts[0]);
        let names: Vec<&str> = args.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "tName",
                "tNo",
                "tModeLED1",
                "tModeLED2",
                "ledBright",
                "neoPxAmount",
                "neoPxStatus",
                "neoPxBright",
                "ssid",
                "pwd",
                "staticIP",
                "tIP1",
                "tIP2",
                "tIP3",
                "tIP4",
                "mask1",
                "mask2",
                "mask3",
                "mask4",
                "gate1",
                "gate2",
                "gate3",
                "gate4",
                "aIP1",
                "aIP2",
                "aIP3",
                "aIP4"
            ]
        );
        let head = state.post_heads[0].to_ascii_lowercase();
        assert!(head.starts_with("post /save http/1.1"));
        assert!(head.contains("content-type: application/x-www-form-urlencoded"));
        assert!(head.contains(&format!("content-length: {}", state.posts[0].len())));
        assert!(head.contains("connection: close"));
        assert!(head.contains(&format!("host: {}", old_ip(number))));
    }

    // 다시 불러도 이미 수락된 탈리는 또 보내지 않는다.
    session.send_rest().await.unwrap();
    assert_eq!(
        session.send_one(0).await,
        Err(SessionError::AlreadyAccepted { index: 0 })
    );
    assert_eq!(world.post_count(), 3);

    // 상태와 계획 어디에도 비밀번호가 없다.
    let dump = format!(
        "{:?} {:?} {}",
        session.states(),
        session.plan(),
        serde_json::to_string(&session.states()).unwrap()
    );
    assert!(!dump.contains("rack-pass"));
    assert!(!dump.contains("vision-pass"));
}

#[tokio::test]
async fn special_character_password_survives_the_wire() {
    let world = World::new("special", 1, BackupPasswordPolicy::Omit).await;
    let mut profile = rack_profile();
    profile.wifi_ssid = "Rack Case 2.4G+".into();
    profile.wifi_password = Some(Secret::new("p+w;d=%1 a!~*'()#?/\\@한"));
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    assert_eq!(
        plan.ready_count(),
        1,
        "{:?}",
        plan.entries()[0].violations()
    );
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();

    let state = world.tally(1).lock();
    assert_eq!(state.device.ssid, "Rack Case 2.4G+");
    assert_eq!(state.device.pwd, "p+w;d=%1 a!~*'()#?/\\@한");
    // 본문에는 구분자나 '+'가 날것으로 나오지 않는다.
    let body = &state.posts[0];
    assert!(!body.contains('+') && !body.contains(';') && !body.contains(' '));
    assert_eq!(body.matches('&').count(), 26);
    assert!(body.contains("pwd=p%2Bw%3Bd%3D%251%20a%21~%2A%27%28%29%23%3F%2F%5C%40%ED%95%9C&"));
}

#[tokio::test]
async fn dhcp_move_omits_static_fields_and_the_tally_keeps_old_values() {
    let world = World::new("dhcp", 1, BackupPasswordPolicy::Omit).await;
    let mut profile = rack_profile();
    profile.addressing = Addressing::Dhcp;
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    let session = world.mover.start(plan);
    let state = session.send_trial(0).await.unwrap();
    assert_eq!(state.new_ip, None);

    let tally = world.tally(1).lock();
    let names: Vec<String> = parse_form(&tally.posts[0])
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert!(!names
        .iter()
        .any(|n| n.starts_with("tIP") || n.starts_with("mask") || n.starts_with("gate")));
    assert_eq!(names.iter().filter(|n| *n == "staticIP").count(), 1);
    assert!(names.contains(&"ssid".to_string()) && names.contains(&"pwd".to_string()));
    // 보내지 않은 필드는 탈리가 현재값을 유지한다(255 등으로 덮어쓰지 않는다).
    assert!(!tally.device.static_ip);
    assert_eq!(Ipv4Addr::from(tally.device.ip), old_ip(1));
    assert_eq!(tally.device.mask, [255, 255, 255, 0]);
    assert_eq!(tally.device.atem, [192, 168, 50, 10]);
}

#[tokio::test]
async fn fake_tally_models_the_ssid_without_pwd_trap() {
    // 가짜 탈리가 명세 §3.3의 함정을 그대로 흉내 내는지 확인한다: ssid만 오면 열린 네트워크로 저장.
    // (이 크레이트는 그런 본문을 만들지 않는다. 아래 시험들이 그것을 확인한다.)
    let tally = FakeTally::start(Device::vision_hall(1)).await;
    let body = "ssid=NewNet&tIP4=300&tNo=";
    let request = format!(
        "POST /save HTTP/1.1\r\nHost: x\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", tally.port))
        .await
        .unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    assert!(reply.contains("Settings saved successfully."));

    let state = tally.lock();
    assert_eq!(state.device.ssid, "NewNet");
    assert_eq!(
        state.device.pwd, "",
        "비밀번호가 사라져 열린 네트워크가 된다"
    );
    assert_eq!(state.device.ip[3], 44, "300은 조용히 mod 256");
    assert_eq!(state.device.tally_index, 255, "빈 번호는 255가 된다");
    // 보내지 않은 필드는 그대로.
    assert_eq!(state.device.gate, [192, 168, 0, 1]);
    assert_eq!(state.device.led_bright, 180);
}

// ───────────────────────── 검증 거부 ─────────────────────────

#[tokio::test]
async fn validation_failure_sends_nothing() {
    let world = World::new("reject", 2, BackupPasswordPolicy::Omit).await;

    // /32 마스크(명세 §4.2의 복구 불가 조합).
    let mut profile = rack_profile();
    profile.addressing = Addressing::Static {
        subnet_mask: ip("255.255.255.255"),
        gateway: ip("192.168.50.1"),
        tally_ips: TallyIpRule::Sequential {
            first_ip: ip("192.168.50.51"),
        },
    };
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    assert_eq!(plan.ready_count(), 0);
    assert_eq!(error_rules(&plan, 0), vec![Rule::N3]);
    let session = world.mover.start(plan);
    assert!(matches!(
        session.states()[0].status,
        MoveStatus::Rejected { .. }
    ));
    for index in 0..2 {
        assert_eq!(
            session.send_trial(index).await,
            Err(SessionError::NotSendable { index })
        );
    }

    // 비밀번호 없는 프로필: ssid만 보내는 일은 없다.
    let mut profile = rack_profile();
    profile.wifi_password = None;
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    assert_eq!(error_rules(&plan, 1), vec![Rule::W1]);
    let session = world.mover.start(plan);
    assert!(session.send_trial(1).await.is_err());

    // 목록의 번호와 실제 번호가 다르다.
    let wrong = [MoveTarget {
        address: old_ip(1),
        expected_tally_no: Some(7),
    }];
    let plan = world.mover.prepare_move(&rack_profile(), &wrong).await;
    assert_eq!(error_rules(&plan, 0), vec![Rule::Identity]);
    let session = world.mover.start(plan);
    assert!(session.send_trial(0).await.is_err());

    assert_eq!(world.post_count(), 0);
    assert!(world.backup_files().is_empty());
}

#[tokio::test]
async fn one_rejected_tally_does_not_block_the_others() {
    let world = World::new("partial", 3, BackupPasswordPolicy::Omit).await;
    // 2번 탈리의 이름에 따옴표가 있어 설정 페이지를 읽을 수 없다.
    world.tally(2).lock().device.name = "cam\"2".into();
    // 3번 탈리는 LED 모드가 범위를 벗어났다(선택된 항목이 없다).
    world.tally(3).lock().device.mode_led1 = 9;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
    assert_eq!(plan.entries()[1].readiness(), Readiness::ReadFailed);
    assert_eq!(
        plan.entries()[1].read_error(),
        Some(&FailureReason::Page {
            error: PageError::MalformedField {
                field: "tName".into()
            }
        })
    );
    assert_eq!(
        plan.entries()[2].read_error(),
        Some(&FailureReason::Page {
            error: PageError::NoSelection {
                field: "tModeLED1".into()
            }
        })
    );

    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    assert_eq!(world.tally(1).lock().posts.len(), 1);
    assert_eq!(world.tally(2).lock().posts.len(), 0);
    assert_eq!(world.tally(3).lock().posts.len(), 0);
}

// ───────────────────────── 응답 해석 ─────────────────────────

#[tokio::test]
async fn response_cut_by_restart_is_accepted_not_confirmed() {
    let world = World::new("cut", 2, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().save = SaveBehavior::StatusThenDrop;
    world.tally(2).lock().save = SaveBehavior::CloseWithoutResponse;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);

    let first = session.send_trial(0).await.unwrap();
    assert_eq!(accepted(&first.status), Some(AcceptEvidence::Status200Only));
    session.confirm_trial().unwrap();
    let states = session.send_rest().await.unwrap();
    assert_eq!(
        accepted(&states[1].status),
        Some(AcceptEvidence::ConnectionLostAfterSend)
    );
    assert!(!AcceptEvidence::ConnectionLostAfterSend.is_explicit());

    // 두 경우 모두 다시 보내지 않았다(재시작을 한 번 더 일으키지 않는다).
    assert_eq!(world.tally(1).lock().posts.len(), 1);
    assert_eq!(world.tally(2).lock().posts.len(), 1);
    assert_eq!(world.tally(1).lock().device.ssid, "RackCase-AP");
}

#[tokio::test]
async fn no_response_is_a_failure_and_is_not_resent() {
    let world = World::new("hang", 2, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().save = SaveBehavior::Hang;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);

    let state = session.send_trial(0).await.unwrap();
    assert_eq!(
        state.status,
        MoveStatus::Failed {
            reason: FailureReason::ResponseTimeout,
            request_sent: true
        }
    );
    // 요청이 나간 뒤에는 자동으로 다시 보내지 않는다.
    assert_eq!(world.tally(1).lock().posts.len(), 1);
    // 시험이 실패했으니 나머지는 보낼 수 없다.
    assert_eq!(
        session.confirm_trial(),
        Err(SessionError::TrialNotConfirmed)
    );
    assert_eq!(
        session.send_rest().await,
        Err(SessionError::TrialNotConfirmed)
    );
    assert_eq!(world.tally(2).lock().posts.len(), 0);

    // 백업에는 "나갔을 수 있음"으로 남는다.
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    assert_eq!(record.possibly_applied(), vec![0]);
    assert!(matches!(
        record.entries[0].result,
        BackupResult::Failed {
            request_sent: true,
            ..
        }
    ));

    // 사용자가 상태를 확인한 뒤 다른 탈리로 시험을 다시 할 수 있다.
    let retry = session.send_trial(1).await.unwrap();
    assert_eq!(accepted(&retry.status), Some(AcceptEvidence::SavedMessage));
    session.confirm_trial().unwrap();
    // 실패했던 탈리는 일괄 전송에 자동으로 끼지 않는다. 직접 다시 보내야 한다.
    session.send_rest().await.unwrap();
    assert_eq!(world.tally(1).lock().posts.len(), 1);
    world.tally(1).lock().save = SaveBehavior::Normal;
    let again = session.send_one(0).await.unwrap();
    assert_eq!(accepted(&again.status), Some(AcceptEvidence::SavedMessage));
    assert_eq!(world.tally(1).lock().posts.len(), 2);
}

#[tokio::test]
async fn a_request_that_may_have_reached_the_tally_stays_flagged_after_a_failed_retry() {
    let world = World::new("sticky", 1, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().save = SaveBehavior::Hang;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);
    let first = session.send_trial(0).await.unwrap();
    assert!(matches!(
        first.status,
        MoveStatus::Failed {
            request_sent: true,
            ..
        }
    ));

    // 탈리가 실제로는 저장하고 새 주소로 떠났다면, 다시 보낼 때 옛 주소에서는 연결이 안 된다.
    world.tally(1).stop().await;
    let second = session.send_trial(0).await.unwrap();
    // 이번 시도는 연결 단계에서 실패해 아무것도 보내지 않았지만, 앞선 시도에서 나갔을 수 있다는
    // 사실은 남는다(연결 거부든 시간 초과든 같다).
    assert_connect_stage_failed(&second.status, true);
    // 백업에서도 되돌리기 대상으로 남는다.
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    assert_eq!(record.possibly_applied(), vec![0]);
}

#[tokio::test]
async fn refused_connection_fails_without_sending_and_405_is_a_failure() {
    let world = World::new("refused", 2, BackupPasswordPolicy::Omit).await;
    world.tally(2).lock().save = SaveBehavior::MethodNotAllowed;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    assert_eq!(plan.ready_count(), 2);
    let session = world.mover.start(plan);

    // 미리보기 뒤에 1번 탈리 전원이 꺼졌다.
    world.tally(1).stop().await;
    let state = session.send_trial(0).await.unwrap();
    assert_connect_stage_failed(&state.status, false);
    assert!(world.tally(1).lock().posts.is_empty());
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    assert!(record.possibly_applied().is_empty());

    let state = session.send_trial(1).await.unwrap();
    assert_eq!(
        state.status,
        MoveStatus::Failed {
            reason: FailureReason::HttpStatus { status: 405 },
            request_sent: true
        }
    );
    assert_eq!(world.tally(2).lock().posts.len(), 1);
    assert_eq!(world.tally(2).lock().device, Device::vision_hall(2));
}

#[tokio::test]
async fn stale_snapshot_is_not_sent() {
    let options = MoverOptions {
        max_snapshot_age: Duration::ZERO,
        ..MoverOptions::default()
    };
    let world = World::with_options("stale", 1, BackupPasswordPolicy::Omit, options).await;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let session = world.mover.start(plan);
    let state = session.send_trial(0).await.unwrap();
    assert_eq!(
        state.status,
        MoveStatus::Failed {
            reason: FailureReason::SnapshotStale,
            request_sent: false
        }
    );
    assert_eq!(world.post_count(), 0);
}

#[tokio::test]
async fn cancel_stops_before_the_next_tally() {
    let world = World::new("cancel", 3, BackupPasswordPolicy::Omit).await;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();

    session.cancel_handle().cancel();
    let states = session.send_rest().await.unwrap();
    assert_eq!(states[1].status, MoveStatus::Pending);
    assert_eq!(states[2].status, MoveStatus::Pending);
    assert_eq!(world.post_count(), 1);

    // 멈춘 뒤 다시 부르면 이어서 보낸다.
    let states = session.send_rest().await.unwrap();
    assert!(states.iter().all(|s| accepted(&s.status).is_some()));
    assert_eq!(world.post_count(), 3);
}

// ───────────────────────── 백업과 되돌리기 ─────────────────────────

#[tokio::test]
async fn backup_failure_blocks_sending() {
    let world = World::new("nobackup", 1, BackupPasswordPolicy::Omit).await;
    // 백업 폴더 자리에 파일이 있어 폴더를 만들 수 없다.
    std::fs::create_dir_all(&world.dir).unwrap();
    std::fs::write(world.dir.join("backups"), b"not a directory").unwrap();

    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);
    let state = session.send_trial(0).await.unwrap();
    assert!(matches!(
        state.status,
        MoveStatus::Failed {
            reason: FailureReason::BackupFailed { .. },
            request_sent: false
        }
    ));
    assert_eq!(world.post_count(), 0);
    assert_eq!(world.tally(1).lock().device, Device::vision_hall(1));
}

#[tokio::test]
async fn backup_is_written_before_send_and_revert_restores_everything() {
    let world = World::new("revert", 2, BackupPasswordPolicy::StorePlain).await;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();

    // 한 대만 보낸 시점의 백업: 두 대 모두의 원래 설정이 있고, 보낸 것만 수락으로 적혀 있다.
    let backup_id = session.backup_id().to_string();
    let record = world.mover.backups().load(&backup_id).unwrap();
    assert_eq!(record.kind, PlanKind::Move);
    assert_eq!(record.label, "렉케이스");
    assert_eq!(record.entries.len(), 2);
    assert_eq!(record.entries[0].address, old_ip(1));
    assert_eq!(record.entries[0].original.wifi_ssid, "VisionHall-AP");
    assert_eq!(record.entries[0].original.tally_ip, old_ip(1));
    assert_eq!(record.entries[0].applied.tally_ip, new_ip(1));
    assert_eq!(
        record.entries[0].result,
        BackupResult::Accepted {
            evidence: AcceptEvidence::SavedMessage
        }
    );
    assert_eq!(record.entries[1].result, BackupResult::NotSent);
    assert_eq!(record.possibly_applied(), vec![0]);

    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    for number in 1..=2u8 {
        assert_eq!(world.tally(number).lock().device.ssid, "RackCase-AP");
    }
    assert_eq!(world.mover.backups().list().unwrap().len(), 1);

    // ── 되돌리기: 탈리는 이제 새 주소에 있다. 백업의 비밀번호를 쓴다. ──
    let record = world.mover.backups().load(&backup_id).unwrap();
    assert_eq!(record.possibly_applied(), vec![0, 1]);
    let plan = world
        .mover
        .prepare_revert(&record, &RevertOptions::default())
        .await
        .unwrap();
    assert_eq!(plan.kind(), PlanKind::Revert);
    assert_eq!(
        plan.ready_count(),
        2,
        "{:?}",
        plan.entries()[0].violations()
    );
    assert_eq!(plan.entries()[0].address(), new_ip(1));
    assert_eq!(plan.entries()[0].new_ip(), Some(old_ip(1)));

    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    for number in 1..=2u8 {
        assert_eq!(
            world.tally(number).lock().device,
            Device::vision_hall(number),
            "{number}번이 원래 설정으로 돌아와야 한다"
        );
    }
    // 되돌리기도 자기 백업을 남긴다.
    let kinds: Vec<PlanKind> = world
        .mover
        .backups()
        .list()
        .unwrap()
        .into_iter()
        .map(|summary| summary.kind)
        .collect();
    assert_eq!(kinds.len(), 2);
    assert!(kinds.contains(&PlanKind::Revert) && kinds.contains(&PlanKind::Move));
}

#[tokio::test]
async fn revert_without_stored_password_needs_it_supplied() {
    let world = World::new("revert-omit", 1, BackupPasswordPolicy::Omit).await;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    let backup_id = session.backup_id().to_string();

    // 기본 정책에서는 백업 파일에 어떤 비밀번호도 없다.
    for file in world.backup_files() {
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains("vision-pass") && !text.contains("rack-pass"));
    }

    let record = world.mover.backups().load(&backup_id).unwrap();
    let plan = world
        .mover
        .prepare_revert(&record, &RevertOptions::default())
        .await
        .unwrap();
    assert_eq!(plan.ready_count(), 0);
    assert_eq!(error_rules(&plan, 0), vec![Rule::W1]);
    let posts_before = world.post_count();
    let session = world.mover.start(plan);
    assert!(session.send_trial(0).await.is_err());
    assert_eq!(world.post_count(), posts_before);

    // 원래 장소 프로필의 비밀번호를 주면 된다.
    let options = RevertOptions {
        wifi_auth: Some(WifiAuth::Password(Secret::new("vision-pass-1234"))),
        ..RevertOptions::default()
    };
    let plan = world.mover.prepare_revert(&record, &options).await.unwrap();
    assert_eq!(plan.ready_count(), 1);
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    assert_eq!(world.tally(1).lock().device, Device::vision_hall(1));
}

#[tokio::test]
async fn revert_gives_each_tally_the_password_of_its_own_original_wifi() {
    let world = World::new("revert-two-ssids", 2, BackupPasswordPolicy::Omit).await;
    // 2번 탈리는 원래 다른 와이파이(로비)에 있었다.
    {
        let mut tally = world.tally(2).lock();
        tally.device.ssid = "Lobby-AP".into();
        tally.device.pwd = "lobby-pass-5678".into();
    }
    let lobby_device = world.tally(2).lock().device.clone();
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    assert_eq!(record.entries[1].original.wifi_ssid, "Lobby-AP");

    // 항목별 인증: 각자 원래 와이파이의 비밀번호로 돌아간다.
    let options = RevertOptions {
        entry_auth: [
            (0, WifiAuth::Password(Secret::new("vision-pass-1234"))),
            (1, WifiAuth::Password(Secret::new("lobby-pass-5678"))),
        ]
        .into_iter()
        .collect(),
        ..RevertOptions::default()
    };
    let plan = world.mover.prepare_revert(&record, &options).await.unwrap();
    assert_eq!(plan.ready_count(), 2);
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    assert_eq!(world.tally(1).lock().device, Device::vision_hall(1));
    assert_eq!(world.tally(2).lock().device, lobby_device);
    assert_eq!(world.tally(2).lock().device.pwd, "lobby-pass-5678");
}

#[tokio::test]
async fn revert_argument_errors() {
    let world = World::new("revert-args", 1, BackupPasswordPolicy::Omit).await;

    // 아무것도 보내지 않은 백업은 되돌릴 것이 없다.
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);
    assert_eq!(
        world
            .mover
            .prepare_revert(&session.backup_record(), &RevertOptions::default())
            .await
            .unwrap_err(),
        RevertError::NothingToRevert
    );
    let options = RevertOptions {
        entries: Some(vec![5]),
        ..RevertOptions::default()
    };
    assert_eq!(
        world
            .mover
            .prepare_revert(&session.backup_record(), &options)
            .await
            .unwrap_err(),
        RevertError::EntryOutOfRange { entry: 5 }
    );

    // DHCP로 옮긴 탈리는 현재 주소를 알려 줘야 한다.
    let mut profile = rack_profile();
    profile.addressing = Addressing::Dhcp;
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    let record = session.backup_record();
    assert_eq!(
        world
            .mover
            .prepare_revert(&record, &RevertOptions::default())
            .await
            .unwrap_err(),
        RevertError::AddressUnknown { entry: 0 }
    );
    let options = RevertOptions {
        wifi_auth: Some(WifiAuth::Password(Secret::new("vision-pass-1234"))),
        address_overrides: BTreeMap::from([(0, new_ip(1))]),
        ..RevertOptions::default()
    };
    let plan = world.mover.prepare_revert(&record, &options).await.unwrap();
    assert_eq!(plan.ready_count(), 1);
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    assert_eq!(world.tally(1).lock().device, Device::vision_hall(1));
}

// ───────────────────────── 복구 모드 ─────────────────────────

#[tokio::test]
async fn recovery_sends_one_tally_at_a_time_through_the_setup_ap() {
    let world = World::new("recovery", 1, BackupPasswordPolicy::StorePlain).await;
    // 장소를 옮겨 옛 와이파이가 안 잡힌다: 탈리가 설정 AP를 켰고 비밀번호는 내보내지 않는다.
    world.tally(1).lock().sta_connected = false;
    world.tally(1).lock().device = Device::vision_hall(4);

    let recovery = RecoverySession::new(world.mover.clone(), rack_profile());
    assert_eq!(recovery.guide().len(), 8);

    let plan = recovery.read_current(None).await;
    assert_eq!(plan.kind(), PlanKind::Recovery);
    let entry = &plan.entries()[0];
    assert_eq!(entry.address(), SETUP_AP_ADDRESS);
    assert_eq!(
        entry.readiness(),
        Readiness::Ready,
        "{:?}",
        entry.violations()
    );
    assert_eq!(entry.current().unwrap().tally_no, 4);
    assert_eq!(entry.current().unwrap().wifi_password, None);
    assert_eq!(
        entry.device_status().unwrap().wifi,
        Some(WifiState::NetworkNotFound)
    );
    assert_eq!(entry.new_ip(), Some(new_ip(4)));

    // 같은 탈리의 미리보기를 하나 더 만들어 둔다(아래에서 중복 전송 방지를 확인).
    let duplicate = recovery.read_current(None).await;

    let state = recovery.send(plan).await.unwrap();
    assert_eq!(accepted(&state.status), Some(AcceptEvidence::SavedMessage));
    assert_eq!(recovery.done().len(), 1);
    assert_eq!(recovery.done()[0].tally_no, Some(4));
    assert_eq!(recovery.done()[0].new_ip, Some(new_ip(4)));
    {
        let tally = world.tally(1).lock();
        assert_eq!(tally.device.ssid, "RackCase-AP");
        assert_eq!(tally.device.pwd, "rack-pass-5678");
        assert_eq!(Ipv4Addr::from(tally.device.ip), new_ip(4));
        assert!(tally.post_heads[0]
            .to_ascii_lowercase()
            .contains("host: 192.168.4.1"));
    }
    // 이 경로의 백업에는 원래 비밀번호가 없다(탈리가 내보내지 않았다).
    for file in world.backup_files() {
        assert!(!std::fs::read_to_string(file)
            .unwrap()
            .contains("vision-pass"));
    }

    // 미리 만들어 둔 같은 탈리의 계획은 보내지 않는다.
    assert_eq!(
        recovery.send(duplicate).await,
        Err(RecoveryError::AddressAlreadyAssigned { ip: new_ip(4) })
    );
    assert_eq!(world.post_count(), 1);

    // 같은 번호의 탈리를 또 읽으면(탈리를 안 바꿔 켰거나 번호가 겹침) 미리보기에서 거부된다.
    world.tally(1).lock().device = Device::vision_hall(4);
    let again = recovery.read_current(None).await;
    assert_eq!(again.entries()[0].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&again, 0), vec![Rule::N6]);
    assert!(matches!(
        recovery.send(again).await,
        Err(RecoveryError::Session(SessionError::NotSendable { .. }))
    ));

    // 다음 탈리(5번)를 켰다.
    world.tally(1).lock().device = Device::vision_hall(5);
    let next = recovery.read_current(Some(5)).await;
    assert_eq!(next.entries()[0].readiness(), Readiness::Ready);
    recovery.send(next).await.unwrap();
    assert_eq!(recovery.done().len(), 2);
    assert_eq!(world.post_count(), 2);

    // 예상 번호가 다르면 보내지 않는다.
    world.tally(1).lock().device = Device::vision_hall(6);
    let wrong = recovery.read_current(Some(7)).await;
    assert_eq!(error_rules(&wrong, 0), vec![Rule::Identity]);

    // 4번을 다시 해야 하면 목록에서 뺀 뒤 다시 읽는다.
    recovery.forget(4);
    world.tally(1).lock().device = Device::vision_hall(4);
    let redo = recovery.read_current(None).await;
    assert_eq!(redo.entries()[0].readiness(), Readiness::Ready);
}

#[tokio::test]
async fn recovery_keeps_the_address_reserved_when_the_result_is_unknown() {
    let world = World::new("recovery-unknown", 1, BackupPasswordPolicy::Omit).await;
    {
        let mut tally = world.tally(1).lock();
        tally.sta_connected = false;
        tally.device = Device::vision_hall(4);
        // 탈리 A는 저장했지만 응답이 오지 않는다.
        tally.save = SaveBehavior::SaveThenHang;
    }
    let recovery = RecoverySession::new(world.mover.clone(), rack_profile());

    let plan = recovery.read_current(None).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
    let state = recovery.send(plan).await.unwrap();
    assert_eq!(
        state.status,
        MoveStatus::Failed {
            reason: FailureReason::ResponseTimeout,
            request_sent: true
        }
    );
    // 실제로는 저장됐다.
    assert_eq!(Ipv4Addr::from(world.tally(1).lock().device.ip), new_ip(4));
    assert!(recovery.done().is_empty());
    assert_eq!(recovery.uncertain().len(), 1);
    assert_eq!(recovery.uncertain()[0].new_ip, Some(new_ip(4)));

    // 다음에 켠 탈리 B도 4번이다. 같은 주소를 또 주면 A와 충돌한다.
    {
        let mut tally = world.tally(1).lock();
        tally.device = Device::vision_hall(4);
        tally.device.name = "tally-04-b".into();
        tally.save = SaveBehavior::Normal;
    }
    let posts_before = world.post_count();
    let plan = recovery.read_current(None).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&plan, 0), vec![Rule::N6]);
    assert!(matches!(
        recovery.send(plan).await,
        Err(RecoveryError::Session(SessionError::NotSendable { .. }))
    ));
    assert_eq!(world.post_count(), posts_before);
    assert_eq!(world.tally(1).lock().device, {
        let mut untouched = Device::vision_hall(4);
        untouched.name = "tally-04-b".into();
        untouched
    });

    // 다른 번호의 탈리는 영향을 받지 않는다.
    world.tally(1).lock().device = Device::vision_hall(5);
    let plan = recovery.read_current(None).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);

    // A에 적용되지 않았음을 확인하고 직접 풀어야 4번 주소를 다시 쓸 수 있다.
    recovery.forget(4);
    assert!(recovery.uncertain().is_empty());
    world.tally(1).lock().device = Device::vision_hall(4);
    let plan = recovery.read_current(None).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
}

/// 가짜 탈리가 저장 요청을 받아 저장할 때까지 기다린다.
async fn wait_until_saved(tally: &FakeTally) {
    while tally.lock().reboots == 0 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

#[tokio::test]
async fn recovery_reservation_survives_a_dropped_send() {
    let world = World::new("recovery-drop", 1, BackupPasswordPolicy::Omit).await;
    {
        let mut tally = world.tally(1).lock();
        tally.sta_connected = false;
        tally.device = Device::vision_hall(4);
        tally.save = SaveBehavior::SaveThenHang;
    }
    let recovery = RecoverySession::new(world.mover.clone(), rack_profile());
    let plan = recovery.read_current(None).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);

    // 탈리가 저장한 뒤, 응답을 기다리던 호출자가 전송 future를 버린다(시간 제한·화면 닫기).
    tokio::select! {
        _ = recovery.send(plan) => panic!("응답이 없으므로 먼저 끝나면 안 된다"),
        _ = wait_until_saved(world.tally(1)) => {}
    }
    assert_eq!(Ipv4Addr::from(world.tally(1).lock().device.ip), new_ip(4));

    // 결과는 못 받았지만 그 주소는 잡혀 있어야 한다.
    assert!(recovery.done().is_empty());
    assert_eq!(recovery.uncertain().len(), 1);
    assert_eq!(recovery.uncertain()[0].tally_no, Some(4));
    assert_eq!(recovery.uncertain()[0].new_ip, Some(new_ip(4)));

    // 다음에 켠 탈리 B도 4번이다: 같은 주소를 주지 않는다.
    {
        let mut tally = world.tally(1).lock();
        tally.device = Device::vision_hall(4);
        tally.device.name = "tally-04-b".into();
        tally.save = SaveBehavior::Normal;
    }
    let posts_before = world.post_count();
    let plan = recovery.read_current(None).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&plan, 0), vec![Rule::N6]);
    assert!(recovery.send(plan).await.is_err());
    assert_eq!(world.post_count(), posts_before);
    assert_eq!(Ipv4Addr::from(world.tally(1).lock().device.ip), old_ip(4));
    // 거부된 계획을 보내려다 실패한 것이 예약을 늘리거나 지우지 않는다.
    assert_eq!(recovery.uncertain().len(), 1);

    // 백업 파일에도 되돌리기 대상으로 남아 있다.
    let summaries = world.mover.backups().list().unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].possibly_applied, 1);

    // 직접 풀어야 다시 배정된다.
    recovery.forget(4);
    let plan = recovery.read_current(None).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
}

/// 조건이 참이 될 때까지 기다린다(최대 5초).
async fn wait_for(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..1000 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("시간 안에 일어나지 않음: {what}");
}

#[tokio::test]
async fn dropped_send_still_runs_the_step_to_the_end() {
    let world = World::new("drop", 2, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().save = SaveBehavior::SaveThenHang;
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    let session = world.mover.start(plan);

    // 탈리가 저장한 뒤, 응답을 기다리던 호출자가 전송 future를 버린다(시간 제한·화면 닫기).
    tokio::select! {
        _ = session.send_trial(0) => panic!("응답이 없으므로 먼저 끝나면 안 된다"),
        _ = wait_until_saved(world.tally(1)) => {}
    }
    // 버려진 직후: 단계는 세션이 소유한 작업에서 계속 돌고 있다.
    assert_eq!(session.states()[0].status, MoveStatus::Sending);
    assert_eq!(
        session.confirm_trial(),
        Err(SessionError::TrialNotConfirmed)
    );

    // 호출자가 떠나도 단계는 끝까지 간다: 결과가 확정되고 백업 파일에도 적힌다.
    wait_for("1번의 결과 확정", || {
        session.states()[0].status != MoveStatus::Sending
    })
    .await;
    assert_eq!(
        session.states()[0].status,
        MoveStatus::Failed {
            reason: FailureReason::ResponseTimeout,
            request_sent: true
        }
    );
    wait_for("1번의 결과가 백업 파일에 기록됨", || {
        world
            .mover
            .backups()
            .load(session.backup_id())
            .is_ok_and(|record| matches!(record.entries[0].result, BackupResult::Failed { .. }))
    })
    .await;
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    assert!(matches!(
        record.entries[0].result,
        BackupResult::Failed {
            request_sent: true,
            ..
        }
    ));
    assert_eq!(record.possibly_applied(), vec![0]);

    // 수락이 아니므로 시험 확인도, 나머지 전송도 안 된다.
    assert_eq!(
        session.confirm_trial(),
        Err(SessionError::TrialNotConfirmed)
    );
    assert_eq!(
        session.send_rest().await,
        Err(SessionError::TrialNotConfirmed)
    );
    assert_eq!(world.tally(2).lock().posts.len(), 0);

    // 다음 단계는 앞 단계가 끝난 뒤에 시작한다. 2번 시험을 버리고 곧바로 1번을 다시 보내면,
    // 1번 재시도는 2번 단계가 끝날 때까지 기다린다.
    world.tally(2).lock().save = SaveBehavior::SaveThenHang;
    tokio::select! {
        _ = session.send_trial(1) => panic!("응답이 없으므로 먼저 끝나면 안 된다"),
        _ = wait_until_saved(world.tally(2)) => {}
    }
    assert_eq!(session.states()[1].status, MoveStatus::Sending);
    world.tally(1).stop().await;
    let retry = session.send_trial(0).await.unwrap();
    // 1번 재시도가 돌아온 시점에 2번의 결과는 이미 확정돼 있다(단계가 겹치지 않았다).
    assert_eq!(
        session.states()[1].status,
        MoveStatus::Failed {
            reason: FailureReason::ResponseTimeout,
            request_sent: true
        }
    );
    // 탈리가 떠난 뒤 다시 보내다 연결에 실패해도 "나갔을 수 있음"은 유지된다.
    assert_connect_stage_failed(&retry.status, true);
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    assert_eq!(record.possibly_applied(), vec![0, 1]);
    // 세션은 백업을 쓸 때마다 개정 번호를 올린다: 1번(2회) + 2번(2회) + 1번 재시도(2회).
    assert_eq!(record.revision, 6);
}

#[tokio::test]
async fn dropped_recovery_send_is_classified_when_the_step_finishes() {
    let world = World::new("recovery-drop-ok", 1, BackupPasswordPolicy::Omit).await;
    {
        let mut tally = world.tally(1).lock();
        tally.sta_connected = false;
        tally.device = Device::vision_hall(4);
        tally.delay = Duration::from_millis(150);
    }
    let recovery = RecoverySession::new(world.mover.clone(), rack_profile());
    let plan = recovery.read_current(None).await;

    // 응답이 오기 전에 호출자가 기다리기를 그만둔다.
    tokio::select! {
        _ = recovery.send(plan) => panic!("응답이 늦으므로 먼저 끝나면 안 된다"),
        _ = wait_for("보내는 중인 예약", || recovery.uncertain().len() == 1) => {}
    }
    assert!(recovery.done().is_empty());

    // 전송은 끝까지 진행되고, 수락되면 결과 불명에서 수락 목록으로 옮겨진다.
    wait_for("수락으로 분류됨", || recovery.done().len() == 1).await;
    assert!(recovery.uncertain().is_empty());
    assert_eq!(recovery.done()[0].new_ip, Some(new_ip(4)));
    assert_eq!(world.tally(1).lock().posts.len(), 1);
}

#[tokio::test]
async fn recovery_does_not_reserve_when_nothing_was_sent() {
    let world = World::new("recovery-unsent", 1, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().sta_connected = false;
    world.tally(1).lock().device = Device::vision_hall(4);
    let recovery = RecoverySession::new(world.mover.clone(), rack_profile());
    let plan = recovery.read_current(None).await;
    // 미리보기 뒤에 설정 AP가 사라졌다: 연결조차 못 했으므로 아무것도 나가지 않았다.
    world.tally(1).stop().await;
    let state = recovery.send(plan).await.unwrap();
    assert!(matches!(
        state.status,
        MoveStatus::Failed {
            request_sent: false,
            ..
        }
    ));
    assert!(recovery.done().is_empty());
    assert!(recovery.uncertain().is_empty());
}

#[tokio::test]
async fn ambiguous_profile_table_is_never_sent() {
    let world = World::new("ambiguous", 2, BackupPasswordPolicy::Omit).await;
    let mut profile = rack_profile();
    profile.addressing = Addressing::Static {
        subnet_mask: ip("255.255.255.0"),
        gateway: ip("192.168.50.1"),
        tally_ips: TallyIpRule::Table {
            entries: vec![
                TallyIpEntry {
                    tally_no: 1,
                    ip: ip("192.168.50.51"),
                },
                TallyIpEntry {
                    tally_no: 1,
                    ip: ip("192.168.50.61"),
                },
                TallyIpEntry {
                    tally_no: 2,
                    ip: ip("192.168.50.52"),
                },
            ],
        },
    };
    // 1번 하나만 대상으로 줘도 첫 줄(.51)로 보내지 않는다.
    let plan = world
        .mover
        .prepare_move(&profile, &world.targets()[..1])
        .await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&plan, 0), vec![Rule::IpRule]);
    let session = world.mover.start(plan);
    assert_eq!(
        session.send_trial(0).await,
        Err(SessionError::NotSendable { index: 0 })
    );
    assert_eq!(world.post_count(), 0);

    // 복구 경로도 같다.
    world.tally(1).lock().sta_connected = false;
    let recovery = RecoverySession::new(world.mover.clone(), profile);
    let plan = recovery.read_current(None).await;
    assert_eq!(error_rules(&plan, 0), vec![Rule::IpRule]);
    assert!(recovery.send(plan).await.is_err());
    assert_eq!(world.post_count(), 0);
    assert_eq!(world.tally(1).lock().device, Device::vision_hall(1));
}

#[tokio::test]
async fn unreadable_target_blocks_a_move_into_its_address() {
    // 같은 와이파이 안에서 1번을 2번의 현재 주소(192.168.0.52)로 옮기려는데 2번이 꺼져 있다.
    let world = World::new("occupied", 2, BackupPasswordPolicy::Omit).await;
    world.tally(2).stop().await;
    let profile = SiteProfile {
        name: "비전홀 재배치".into(),
        wifi_ssid: "VisionHall-AP".into(),
        wifi_password: Some(Secret::new("vision-pass-1234")),
        open_network: false,
        relay_ip: ip("192.168.0.10"),
        addressing: Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.0.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![
                    TallyIpEntry {
                        tally_no: 1,
                        ip: old_ip(2),
                    },
                    TallyIpEntry {
                        tally_no: 2,
                        ip: ip("192.168.0.70"),
                    },
                ],
            },
        },
        address_check: None,
    };
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    assert_eq!(plan.entries()[1].readiness(), Readiness::ReadFailed);
    assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&plan, 0), vec![Rule::N6]);
    let session = world.mover.start(plan);
    assert_eq!(
        session.send_trial(0).await,
        Err(SessionError::NotSendable { index: 0 })
    );
    assert_eq!(world.post_count(), 0);
}

#[tokio::test]
async fn relay_equal_to_gateway_is_rejected_by_default() {
    let world = World::new("relay-gw", 1, BackupPasswordPolicy::Omit).await;
    let mut profile = rack_profile();
    // 공유기 주소를 중계 PC 칸에 잘못 넣었다.
    profile.relay_ip = ip("192.168.50.1");
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&plan, 0), vec![Rule::N6]);
    let session = world.mover.start(plan);
    assert!(session.send_trial(0).await.is_err());
    assert_eq!(world.post_count(), 0);
}

#[tokio::test]
async fn recovery_refuses_plans_that_are_not_recovery_plans() {
    let world = World::new("recovery-kind", 1, BackupPasswordPolicy::Omit).await;
    let recovery = RecoverySession::new(world.mover.clone(), rack_profile());
    let move_plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    assert_eq!(
        recovery.send(move_plan).await,
        Err(RecoveryError::NotRecoveryPlan)
    );
    assert_eq!(world.post_count(), 0);
}

// ───────────────────────── 옵션 ─────────────────────────

#[tokio::test]
async fn relaxed_options_turn_selected_errors_into_warnings() {
    let options = MoverOptions {
        validation: ValidationOptions {
            allow_html_sensitive_chars: true,
            allow_relay_via_gateway: true,
            ..ValidationOptions::default()
        },
        ..MoverOptions::default()
    };
    let world = World::with_options("relaxed", 1, BackupPasswordPolicy::Omit, options).await;
    let mut profile = rack_profile();
    profile.wifi_password = Some(Secret::new("rock&roll<1234>"));
    profile.relay_ip = ip("10.20.30.40");
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    let entry = &plan.entries()[0];
    assert_eq!(entry.readiness(), Readiness::Ready);
    assert_eq!(entry.violations().len(), 2);
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    let tally = world.tally(1).lock();
    assert_eq!(tally.device.pwd, "rock&roll<1234>");
    assert_eq!(tally.device.atem, [10, 20, 30, 40]);
}

// ───────────────────────── 다른 기기가 쓰는 주소 막기 ─────────────────────────

use std::sync::{Arc, Mutex};
use tallybridge_tally_config::{
    AddressCheck, AddressInUse, AddressProbe, AddressProber, CheckedNetwork,
};

/// 정해 둔 주소에서 "다른 기기가 응답"하고 나머지는 비어 있는 확인 함수. 물어본 주소를 기록한다.
fn fake_prober(in_use: Arc<Mutex<Vec<Ipv4Addr>>>) -> (AddressProber, Arc<Mutex<Vec<Ipv4Addr>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let prober: AddressProber = Arc::new(move |address| {
        log.lock().unwrap().push(address);
        let probe = if in_use.lock().unwrap().contains(&address) {
            AddressProbe::InUse {
                mac: Some("a4:83:e7:2c:10:9f".into()),
            }
        } else if address.octets()[2] == 0 && address.octets()[3] < 60 {
            // 비전홀의 탈리 자신(지금 주소)은 응답하고 기기 번호가 다르다.
            AddressProbe::InUse {
                mac: Some(format!("11:22:33:44:55:{:02x}", address.octets()[3])),
            }
        } else {
            AddressProbe::Free
        };
        Box::pin(async move { probe })
    });
    (prober, asked)
}

/// 같은 와이파이(비전홀) 안에서 1번을 .80, 2번을 .81로 옮기는 프로필.
fn same_site_profile() -> SiteProfile {
    SiteProfile {
        name: "비전홀 주소 정리".into(),
        wifi_ssid: "VisionHall-AP".into(),
        wifi_password: Some(Secret::new("vision-pass-1234")),
        open_network: false,
        relay_ip: ip("192.168.0.10"),
        addressing: Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.0.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![
                    TallyIpEntry {
                        tally_no: 1,
                        ip: ip("192.168.0.80"),
                    },
                    TallyIpEntry {
                        tally_no: 2,
                        ip: ip("192.168.0.81"),
                    },
                ],
            },
        },
        address_check: None,
    }
}

#[tokio::test]
async fn same_network_move_refuses_an_address_another_device_answers() {
    let mut world = World::new("addr-live", 2, BackupPasswordPolicy::Omit).await;
    let in_use = Arc::new(Mutex::new(vec![ip("192.168.0.80")]));
    let (prober, asked) = fake_prober(in_use);
    world.mover = world.mover.clone().with_address_prober(prober);

    let plan = world
        .mover
        .prepare_move(&same_site_profile(), &world.targets())
        .await;
    // 1번의 새 주소(.80)에서 탈리가 아닌 기기가 응답했다: 오류로 막는다.
    assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&plan, 0), vec![Rule::AddrInUse]);
    assert!(plan.entries()[0].violations()[0]
        .message
        .contains("a4:83:e7:2c:10:9f"));
    // 2번의 새 주소(.81)는 비어 있다.
    assert_eq!(plan.entries()[1].readiness(), Readiness::Ready);
    // 새 주소를 확인했고, 응답이 있던 .80 때문에 1번 탈리의 지금 주소도 확인했다.
    let asked = asked.lock().unwrap().clone();
    assert!(asked.contains(&ip("192.168.0.80")));
    assert!(asked.contains(&ip("192.168.0.81")));
    assert!(asked.contains(&old_ip(1)));

    // 막힌 탈리는 시험 이동으로도 보낼 수 없다.
    let session = world.mover.start(plan);
    assert_eq!(
        session.send_trial(0).await.unwrap_err(),
        SessionError::NotSendable { index: 0 }
    );
    assert_eq!(world.post_count(), 0);
}

#[tokio::test]
async fn address_taken_after_the_preview_is_caught_right_before_sending() {
    let mut world = World::new("addr-late", 2, BackupPasswordPolicy::Omit).await;
    let in_use = Arc::new(Mutex::new(Vec::new()));
    let (prober, _) = fake_prober(in_use.clone());
    world.mover = world.mover.clone().with_address_prober(prober);

    let plan = world
        .mover
        .prepare_move(&same_site_profile(), &world.targets())
        .await;
    assert_eq!(plan.ready_count(), 2);
    let session = world.mover.start(plan);

    // 미리보기 뒤에 다른 기기가 1번의 새 주소를 쓰기 시작했다.
    in_use.lock().unwrap().push(ip("192.168.0.80"));
    let trial = session.send_trial(0).await.unwrap();
    match &trial.status {
        MoveStatus::Rejected { violations } => {
            assert_eq!(violations.len(), 1);
            assert_eq!(violations[0].rule, Rule::AddrInUse);
        }
        other => panic!("보내기 직전 확인에서 막혀야 한다: {other:?}"),
    }
    // 아무것도 보내지 않았고 백업도 "보냄"으로 남지 않는다.
    assert_eq!(world.post_count(), 0);
    assert!(session.backup_record().possibly_applied().is_empty());

    // 다른 탈리로는 시험할 수 있다.
    let trial = session.send_trial(1).await.unwrap();
    assert!(accepted(&trial.status).is_some(), "{:?}", trial.status);
    assert_eq!(world.tally(2).lock().device.ip, [192, 168, 0, 81]);
}

#[tokio::test]
async fn moving_to_another_site_uses_the_stored_address_check_not_live_probes() {
    let options = MoverOptions {
        validation: ValidationOptions {
            warn_unchecked_addresses: true,
            ..ValidationOptions::default()
        },
        ..MoverOptions::default()
    };
    let mut world =
        World::with_options("addr-stored", 2, BackupPasswordPolicy::Omit, options).await;
    let (prober, asked) = fake_prober(Arc::new(Mutex::new(vec![new_ip(2)])));
    world.mover = world.mover.clone().with_address_prober(prober);

    // 점검을 한 적이 없으면 경고만 붙고 보낼 수는 있다.
    let plan = world
        .mover
        .prepare_move(&rack_profile(), &world.targets())
        .await;
    assert_eq!(plan.ready_count(), 2);
    for entry in plan.entries() {
        assert!(entry
            .violations()
            .iter()
            .any(|v| v.rule == Rule::AddrCheck && !v.is_error()));
    }
    // 다른 네트워크의 주소를 이 PC에서 확인하지 않는다(이 PC 쪽의 엉뚱한 기기를 보게 된다).
    assert!(asked.lock().unwrap().is_empty());

    // 도착 장소에서 점검한 결과가 있으면: 사용 중인 주소는 막고, 비어 있던 주소는 경고도 없다.
    let mut profile = rack_profile();
    profile.address_check = Some(AddressCheck {
        checked_unix_ms: 1_763_400_000_000,
        checked: vec![new_ip(1), new_ip(2)],
        in_use: vec![AddressInUse {
            ip: new_ip(2),
            mac: Some("a4:83:e7:2c:10:9f".into()),
            tally_no: None,
        }],
        network: Some(CheckedNetwork::of(&rack_profile())),
    });
    let plan = world.mover.prepare_move(&profile, &world.targets()).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
    assert!(plan.entries()[0].violations().is_empty());
    assert_eq!(plan.entries()[1].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&plan, 1), vec![Rule::AddrInUse]);
    assert!(asked.lock().unwrap().is_empty());

    // 점검 뒤 와이파이 이름을 바꾸면 그 점검은 다른 네트워크의 결과다: 막지도, 믿지도 않고
    // "다시 점검" 경고만 붙는다.
    let mut renamed = profile.clone();
    renamed.wifi_ssid = "OtherSite-AP".into();
    assert!(renamed.address_check_is_stale());
    let plan = world.mover.prepare_move(&renamed, &world.targets()).await;
    for entry in plan.entries() {
        assert_eq!(entry.readiness(), Readiness::Ready);
        assert!(entry
            .violations()
            .iter()
            .any(|v| v.rule == Rule::AddrCheck && v.message.contains("다시 하세요")));
    }
    // 어느 네트워크인지 적혀 있지 않은 옛 형식의 점검도 쓰지 않는다.
    let mut legacy = profile.clone();
    if let Some(check) = legacy.address_check.as_mut() {
        check.network = None;
    }
    assert!(legacy.valid_address_check().is_none());
    let plan = world.mover.prepare_move(&legacy, &world.targets()).await;
    assert_eq!(plan.ready_count(), 2);

    // 점검 결과는 내보내기·가져오기를 거쳐도 남는다.
    let exported = profile
        .export_json(tallybridge_tally_config::PasswordExport::Omit)
        .unwrap();
    let imported = SiteProfile::import_json(&exported).unwrap();
    assert_eq!(imported.address_check, profile.address_check);
}

#[tokio::test]
async fn recovery_checks_the_new_address_before_sending() {
    let world = World::new("addr-recovery", 1, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().sta_connected = false;
    let (prober, _) = fake_prober(Arc::new(Mutex::new(vec![new_ip(1)])));
    let mover = world.mover.clone().with_address_prober(prober);
    let recovery = RecoverySession::new(mover, rack_profile());
    let plan = recovery.read_current(Some(1)).await;
    assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
    assert_eq!(error_rules(&plan, 0), vec![Rule::AddrInUse]);
    assert!(recovery.send(plan).await.is_err());
    assert_eq!(world.post_count(), 0);
    // 보내지 않았으므로 주소를 잡아 두지 않는다.
    assert!(recovery.uncertain().is_empty());
    assert!(recovery.done().is_empty());
}

// ───────────────────────── 이 PC로 연결(aIP만 바꾸기) ─────────────────────────

/// 비전홀 탈리들이 예전 중계기(192.168.0.10)를 보고 있다. 이 PC(192.168.0.20)로 돌린다.
#[tokio::test]
async fn relink_changes_only_the_relay_and_reverts_with_the_tally_password() {
    let world = World::new("relink", 2, BackupPasswordPolicy::Omit).await;
    let this_pc = ip("192.168.0.20");
    let plan = world.mover.prepare_relink(this_pc, &world.targets()).await;
    assert_eq!(plan.kind(), PlanKind::Relink);
    assert_eq!(
        plan.ready_count(),
        2,
        "{:?}",
        plan.entries()[0].violations()
    );
    for entry in plan.entries() {
        // 미리보기에 보이는 변경은 중계 PC 주소 하나뿐이다.
        let changed: Vec<&str> = entry.changes().iter().map(|c| c.field).collect();
        assert_eq!(changed, vec!["aIP"]);
        let mut expected = entry.current().unwrap().clone();
        expected.relay_ip = this_pc;
        // 비밀번호(탈리 페이지에서 읽은 값)를 포함해 나머지 필드는 읽은 값 그대로다.
        assert_eq!(entry.new_settings().unwrap(), &expected);
    }

    let session = world.mover.start(plan);
    let trial = session.send_trial(0).await.unwrap();
    assert!(accepted(&trial.status).is_some(), "{:?}", trial.status);
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();

    for number in 1..=2u8 {
        let tally = world.tally(number).lock();
        let mut expected = Device::vision_hall(number);
        expected.atem = [192, 168, 0, 20];
        assert_eq!(tally.device, expected, "{number}번: aIP만 바뀌어야 한다");
        // 27개 필드를 모두 보냈고 ssid와 pwd가 함께 갔다.
        let form = parse_form(tally.posts.last().unwrap());
        assert_eq!(form.len(), 27, "{form:?}");
        let pwd = form.iter().find(|(name, _)| name == "pwd").unwrap();
        assert_eq!(pwd.1, "vision-pass-1234");
    }

    // 백업: 원래 aIP가 남고, 비밀번호는 쓰지 않는다(기본 정책).
    let backup_id = session.backup_id().to_string();
    let record = world.mover.backups().load(&backup_id).unwrap();
    assert_eq!(record.kind, PlanKind::Relink);
    assert_eq!(record.entries[0].original.relay_ip, ip("192.168.0.10"));
    assert_eq!(record.entries[0].applied.relay_ip, this_pc);
    for file in world.backup_files() {
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains("vision-pass"), "백업에 비밀번호가 들어 있다");
    }

    // 되돌리기: 프로필 없이도 지금 탈리에서 읽은 비밀번호로 aIP만 원래대로 돌린다.
    let plan = world
        .mover
        .prepare_revert(&record, &RevertOptions::default())
        .await
        .unwrap();
    assert_eq!(plan.kind(), PlanKind::Revert);
    assert_eq!(
        plan.ready_count(),
        2,
        "{:?}",
        plan.entries()[0].violations()
    );
    let changed: Vec<&str> = plan.entries()[0]
        .changes()
        .iter()
        .map(|c| c.field)
        .collect();
    assert_eq!(changed, vec!["aIP"]);
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    for number in 1..=2u8 {
        assert_eq!(
            world.tally(number).lock().device,
            Device::vision_hall(number)
        );
    }
}

#[tokio::test]
async fn relink_rejects_an_address_outside_the_tally_network_and_sends_nothing() {
    let world = World::new("relink-subnet", 2, BackupPasswordPolicy::Omit).await;
    let plan = world
        .mover
        .prepare_relink(ip("10.10.0.7"), &world.targets())
        .await;
    assert_eq!(plan.ready_count(), 0);
    for index in 0..2 {
        assert!(
            error_rules(&plan, index).contains(&Rule::N5),
            "{:?}",
            plan.entries()[index].violations()
        );
    }
    let session = world.mover.start(plan);
    assert!(session.send_trial(0).await.is_err());
    assert_eq!(world.post_count(), 0);
}

#[tokio::test]
async fn relink_needs_the_password_shown_on_the_page() {
    let world = World::new("relink-nopwd", 1, BackupPasswordPolicy::Omit).await;
    // 페이지에 비밀번호가 보이지 않는 탈리(접속하지 않은 상태로 보이는 페이지).
    world.tally(1).lock().sta_connected = false;
    let plan = world
        .mover
        .prepare_relink(ip("192.168.0.20"), &world.targets())
        .await;
    assert_eq!(plan.ready_count(), 0);
    assert!(error_rules(&plan, 0).contains(&Rule::W1));
    assert_eq!(world.post_count(), 0);
}

/// 원래 ATEM switcher IP가 탈리와 다른 네트워크(10.0.0.10)였어도 이 PC로 연결한 뒤 백업으로 원래대로 돌린다.
#[tokio::test]
async fn relink_revert_restores_an_original_relay_in_another_subnet() {
    let world = World::new("relink-other-subnet", 1, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().device.atem = [10, 0, 0, 10];
    let plan = world
        .mover
        .prepare_relink(ip("192.168.0.20"), &world.targets())
        .await;
    assert_eq!(
        plan.ready_count(),
        1,
        "{:?}",
        plan.entries()[0].violations()
    );
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    assert_eq!(world.tally(1).lock().device.atem, [192, 168, 0, 20]);

    let record = world.mover.backups().load(session.backup_id()).unwrap();
    let plan = world
        .mover
        .prepare_revert(&record, &RevertOptions::default())
        .await
        .unwrap();
    assert_eq!(
        plan.ready_count(),
        1,
        "{:?}",
        plan.entries()[0].violations()
    );
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    let mut expected = Device::vision_hall(1);
    expected.atem = [10, 0, 0, 10];
    assert_eq!(world.tally(1).lock().device, expected);
}

// ───────────────────────── 보내기 직전 목적지 재확인(R8-02) ─────────────────────────

#[tokio::test]
async fn destination_guard_is_checked_after_the_tally_lock_before_the_post() {
    // 탈리에 넣을 중계 PC 주소가 보내기 직전(그 탈리의 잠금을 얻은 뒤, POST 바로 앞)에도 유효한지 앱이 다시
    // 확인할 수 있어야 한다. 잠금을 기다리는 동안 주소가 무효가 되면 아무것도 보내지 않는다.
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    let tally = FakeTally::start(Device::vision_hall(1)).await;
    let mut routes = HashMap::new();
    routes.insert(old_ip(1), tally.port);
    routes.insert(new_ip(1), tally.port);
    let locks = tallybridge_tally_lock::TallyLocks::new();
    let http = TallyHttp::with_routes_and_locks(fast_http(), routes, locks.clone());
    let dir = std::env::temp_dir().join(format!(
        "tallybridge-tally-config-guard-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let valid = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let guard: tallybridge_tally_config::DestinationGuard = {
        let valid = valid.clone();
        let calls = calls.clone();
        Arc::new(move |kind, tally_ip, relay_ip| {
            calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(kind, PlanKind::Move);
            assert_eq!(tally_ip, old_ip(1));
            assert_eq!(relay_ip, rack_profile().relay_ip);
            if valid.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("중계 PC 주소가 지금 이 PC에 없습니다".to_string())
            }
        })
    };
    let mover = Mover::new(
        http,
        BackupStore::new(dir.join("backups"), BackupPasswordPolicy::Omit),
        MoverOptions::default(),
    )
    .with_destination_guard(guard);
    let target = [MoveTarget {
        address: old_ip(1),
        expected_tally_no: Some(1),
    }];
    let plan = mover.prepare_move(&rack_profile(), &target).await;
    let session = mover.start(plan);
    // 다른 요청이 그 탈리를 쓰는 중(잠금을 쥠). 그 사이 목적지가 무효가 된다.
    let held = locks.lock(old_ip(1)).await;
    let sending = tokio::spawn({
        let session = session.clone();
        async move { session.send_trial(0).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    valid.store(false, Ordering::SeqCst);
    drop(held);
    let state = sending.await.unwrap().unwrap();
    assert_eq!(
        tally.lock().posts.len(),
        0,
        "무효가 된 목적지로는 POST하지 않는다"
    );
    assert!(calls.load(Ordering::SeqCst) >= 1);
    match state.status {
        MoveStatus::Failed {
            reason: FailureReason::DestinationRejected { detail },
            request_sent,
        } => {
            assert!(!request_sent);
            assert!(detail.contains("이 PC에 없습니다"));
        }
        other => panic!("목적지 거부로 실패해야 한다: {other:?}"),
    }
    // 목적지가 다시 유효하면 다시 보낼 수 있다(시험은 실패 뒤 다시 부를 수 있다).
    valid.store(true, Ordering::SeqCst);
    let state = session.send_trial(0).await.unwrap();
    assert!(accepted(&state.status).is_some(), "{:?}", state.status);
    assert_eq!(tally.lock().posts.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn destination_guard_is_checked_again_after_connect_before_the_first_write() {
    // 잠금 뒤 검사(빠른 거부)는 통과했지만 TCP 연결을 맺는 사이 목적지가 무효가 됐다(예: 바인딩 변경).
    // 연결 성공 뒤 첫 쓰기 직전에 다시 확인해 아무것도 보내지 않아야 한다.
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let tally = FakeTally::start(Device::vision_hall(1)).await;
    let mut routes = HashMap::new();
    routes.insert(old_ip(1), tally.port);
    routes.insert(new_ip(1), tally.port);
    let http = TallyHttp::with_loopback_routes(fast_http(), routes);
    let dir = std::env::temp_dir().join(format!(
        "tallybridge-tally-config-guard2-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let calls = Arc::new(AtomicUsize::new(0));
    let guard: tallybridge_tally_config::DestinationGuard = {
        let calls = calls.clone();
        // 첫 확인(잠금 뒤)은 통과, 그다음 확인부터는 무효.
        Arc::new(move |_, _, _| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err("연결하는 사이 탈리 접속 주소가 바뀌었습니다".to_string())
            }
        })
    };
    let mover = Mover::new(
        http,
        BackupStore::new(dir.join("backups"), BackupPasswordPolicy::Omit),
        MoverOptions::default(),
    )
    .with_destination_guard(guard);
    let target = [MoveTarget {
        address: old_ip(1),
        expected_tally_no: Some(1),
    }];
    let plan = mover.prepare_move(&rack_profile(), &target).await;
    let session = mover.start(plan);
    let state = session.send_trial(0).await.unwrap();
    assert_eq!(
        tally.lock().posts.len(),
        0,
        "연결 뒤 무효가 된 목적지로는 쓰지 않는다"
    );
    assert!(calls.load(Ordering::SeqCst) >= 2, "연결 뒤에도 확인한다");
    match state.status {
        MoveStatus::Failed {
            reason: FailureReason::DestinationRejected { detail },
            request_sent,
        } => {
            assert!(!request_sent);
            assert!(detail.contains("바뀌었습니다"));
        }
        other => panic!("목적지 거부로 실패해야 한다: {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ───────────────────────── 실제 페이지 모양(v3.3.3, 배터리 표시판) ─────────────────────────

const ORIGINAL_PAGE: &str = include_str!("fixtures/settings_page_v3_2plus.html");
const BATTERY_RED_PAGE: &str = include_str!("fixtures/settings_page_battery_red.html");
const BATTERY_RED_GREEN_PAGE: &str = include_str!("fixtures/settings_page_battery_red_green.html");

/// 가짜 탈리가 내는 페이지와 fixture는 상태표의 신호 세기·ATEM 문구만 다르고 나머지는 글자 하나까지
/// 같다. 그래서 fixture로 한 파서 시험과 가짜 탈리로 한 흐름 시험이 같은 모양을 본다.
#[test]
fn fake_tally_page_is_the_fixture_shape() {
    for (fixture, battery) in [
        (ORIGINAL_PAGE, None),
        (BATTERY_RED_PAGE, Some(Battery::red_only())),
        (BATTERY_RED_GREEN_PAGE, Some(Battery::red_green())),
    ] {
        let expected = fixture
            .trim_end()
            .replace(
                "<td colspan=\"2\">-58 dBm</td>",
                "<td colspan=\"2\">-61 dBm</td>",
            )
            .replace(
                "<td colspan=\"2\">Connected</td>",
                "<td colspan=\"2\">Disconnected - No response from switcher</td>",
            );
        assert_ne!(expected, fixture.trim_end());
        // fixture와 같은 값을 가진 3번 탈리.
        let device = Device {
            led_bright: 255,
            neo_bright: 120,
            pwd: "fixture-pass-1234".into(),
            battery,
            ..Device::vision_hall(3)
        };
        let rendered = device.render_page(true);
        assert_eq!(rendered, expected);
        // 실제 v3.3.3처럼 SSID 칸은 속성 이름과 `=` 사이에 빈칸이 있다.
        assert_eq!(
            rendered
                .matches("<input type =\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"")
                .count(),
            1
        );
    }
}

/// 탈리 찾기: 실제 모양의 페이지(원본, 배터리 빨강, 배터리 빨강·초록, DHCP, 설정 AP 상태)를 탈리로
/// 분류한다.
#[tokio::test]
async fn scan_classifies_real_shape_pages_as_tally() {
    let world = World::new("scan-shape", 7, BackupPasswordPolicy::Omit).await;
    world.tally(2).lock().device.battery = Some(Battery::red_only());
    world.tally(3).lock().device.battery = Some(Battery::red_green());
    world.tally(4).lock().device.static_ip = false;
    world.tally(5).lock().sta_connected = false;
    world.tally(6).lock().page = PageBehavior::OldFirmware;
    world.tally(7).lock().page = PageBehavior::NotTally;

    let addresses: Vec<Ipv4Addr> = (1..=7).map(old_ip).collect();
    let routes: HashMap<Ipv4Addr, u16> = (1..=7u8)
        .map(|number| (old_ip(number), world.tally(number).port))
        .collect();
    let http = TallyHttp::with_loopback_routes(fast_http(), routes);
    let results = scan_addresses(&http, &addresses, 4, None).await;
    assert_eq!(results.len(), 7);

    let page = |number: usize| match &results[number - 1].outcome {
        ScanOutcome::Tally { page } => page.clone(),
        other => panic!("{number}번을 탈리로 보지 않았다: {other:?}"),
    };
    for number in 1..=5 {
        let page = page(number);
        assert_eq!(page.firmware, FirmwareFamily::V3_2OrNewer);
        assert_eq!(usize::from(page.settings.tally_no), number);
        assert_eq!(page.settings.wifi_ssid, "VisionHall-AP");
        assert_eq!(page.status.signal_dbm, Some(-61));
    }
    assert!(page(1).extra_fields.is_empty());
    assert_eq!(page(2).extra_fields, vec!["batRed"]);
    assert_eq!(page(3).extra_fields, vec!["batGreen", "batRed"]);
    assert!(!page(4).settings.static_ip);
    // 와이파이에 붙은 탈리와 설정 AP 상태의 탈리: 접속 상태와 ATEM 문구가 함께 다르다.
    assert_eq!(page(1).status.wifi, Some(WifiState::Connected));
    assert_eq!(
        page(1).status.atem_status.as_deref(),
        Some("Disconnected - No response from switcher")
    );
    assert_eq!(page(5).status.wifi, Some(WifiState::NetworkNotFound));
    assert_eq!(
        page(5).status.atem_status.as_deref(),
        Some("Disconnected - Waiting for WiFi")
    );
    // 설정 AP 상태에서는 비밀번호 칸이 비어 있다.
    assert_eq!(page(5).settings.wifi_password, None);

    // 옛 펌웨어와 탈리가 아닌 기기는 예전과 같이 가려낸다.
    assert_eq!(
        results[5].outcome,
        ScanOutcome::OldFirmware {
            family: FirmwareFamily::V3_1
        }
    );
    assert!(
        matches!(results[6].outcome, ScanOutcome::NotTally { .. }),
        "{:?}",
        results[6]
    );

    // 찾기는 GET / 한 번씩만 보냈고 저장 요청은 없다.
    for number in 1..=7 {
        assert_eq!(world.tally(number).lock().gets, 1);
    }
    assert_eq!(world.post_count(), 0);
}

/// 값에 따옴표가 든 탈리는 실제 모양에서도 '읽을 수 없는 탈리'로 남는다(탈리로 분류하지 않는다).
#[tokio::test]
async fn scan_reports_quote_broken_real_shape_pages_as_unreadable() {
    // 값이 따옴표로 끊기고 빈칸 낀 `=`가 남는 저장값들. SSID 칸의 알려진 한 곳(`type ="text"`)만
    // 맞추고 나머지는 예전 분석기 그대로 읽으므로 모두 깨진 SSID 칸으로 걸린다(`Studio`로 잘려 읽히지 않는다).
    let broken_ssids = [
        "Studio\" type = \"x",
        "Studio\" x = y z=a",
        "Studio\"/x = \"tail",
        "Studio\" x = y><br>tail",
        "Studio\" data-x = \"def",
    ];
    let count = broken_ssids.len() as u8;
    let world = World::new("scan-broken", count, BackupPasswordPolicy::Omit).await;
    for (index, ssid) in broken_ssids.iter().enumerate() {
        let mut tally = world.tally(index as u8 + 1).lock();
        tally.device.battery = Some(Battery::red_green());
        tally.device.ssid = (*ssid).to_string();
    }
    let addresses: Vec<Ipv4Addr> = (1..=count).map(old_ip).collect();
    let routes: HashMap<Ipv4Addr, u16> = (1..=count)
        .map(|number| (old_ip(number), world.tally(number).port))
        .collect();
    let http = TallyHttp::with_loopback_routes(fast_http(), routes);
    let results = scan_addresses(&http, &addresses, 4, None).await;
    for (result, ssid) in results.iter().zip(broken_ssids) {
        match &result.outcome {
            ScanOutcome::UnreadableTally { reason } => {
                assert!(reason.contains("ssid"), "{ssid}: {reason}");
                assert!(!reason.contains("Studio"), "{ssid}: {reason}");
            }
            other => panic!("{ssid}: 읽을 수 없는 탈리로 보지 않았다: {other:?}"),
        }
    }

    // 이 PC로 연결 미리보기에서도 읽기 실패로 나오고 아무것도 보내지 않는다.
    let plan = world
        .mover
        .prepare_relink(ip("192.168.0.20"), &world.targets())
        .await;
    assert_eq!(plan.ready_count(), 0);
    for entry in plan.entries() {
        assert_eq!(entry.readiness(), Readiness::ReadFailed);
    }
    assert_eq!(world.post_count(), 0);
}

/// 배터리 표시판 탈리에 저장할 때: 본문은 27칸이고 `batRed`·`batGreen`은 없다. 탈리는 받은 칸만
/// 바꾸므로 배터리 설정은 그대로 남는다.
#[tokio::test]
async fn saving_to_a_battery_tally_sends_27_fields_without_the_battery_fields() {
    let world = World::new("battery", 2, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().device.battery = Some(Battery::red_only());
    world.tally(2).lock().device.battery = Some(Battery::red_green());

    // 읽기: 배터리 칸은 모르는 칸으로 나온다.
    let page = world.mover.read_tally(old_ip(2)).await.unwrap();
    assert_eq!(page.extra_fields, vec!["batGreen", "batRed"]);

    // 이 PC로 연결(aIP만 바꾸기)을 두 대에 보낸다.
    let plan = world
        .mover
        .prepare_relink(ip("192.168.0.20"), &world.targets())
        .await;
    assert_eq!(
        plan.ready_count(),
        2,
        "{:?}",
        plan.entries()[0].violations()
    );
    let session = world.mover.start(plan);
    let trial = session.send_trial(0).await.unwrap();
    assert!(accepted(&trial.status).is_some(), "{:?}", trial.status);
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();

    for number in 1..=2u8 {
        let tally = world.tally(number).lock();
        assert_eq!(tally.posts.len(), 1);
        let form = parse_form(&tally.posts[0]);
        assert_eq!(form.len(), 27, "{form:?}");
        assert!(
            form.iter().all(|(name, _)| !name.starts_with("bat")),
            "{form:?}"
        );
        // aIP만 바뀌었다.
        assert_eq!(tally.device.atem, [192, 168, 0, 20]);
        assert_eq!(tally.device.ssid, "VisionHall-AP");
    }
}

// ───────────────────────── 기기 설정 변경(탈리 번호·LED 막대 밝기) ─────────────────────────

use tallybridge_tally_config::{
    brightness_from_percent, DeviceEdit, DeviceEditOptions, DeviceEditTarget, OtherTally,
};

/// 비전홀 `number`번 탈리에 `edit`을 적용하는 대상(목록 번호는 바꾸기 전 번호).
fn edit_target(number: u8, edit: DeviceEdit) -> DeviceEditTarget {
    DeviceEditTarget {
        target: MoveTarget {
            address: old_ip(number),
            expected_tally_no: Some(u16::from(number)),
        },
        edit,
    }
}

fn renumber(to: u16) -> DeviceEdit {
    DeviceEdit {
        tally_no: Some(to),
        neopixel_brightness: None,
    }
}

fn bar_brightness(value: u8) -> DeviceEdit {
    DeviceEdit {
        tally_no: None,
        neopixel_brightness: Some(value),
    }
}

fn changed_fields(plan: &MovePlan, index: usize) -> Vec<&'static str> {
    plan.entries()[index]
        .changes()
        .iter()
        .map(|change| change.field)
        .collect()
}

/// 고정 IP 탈리의 설정 전체를 브라우저 폼 순서로 적은 27칸.
fn full_form(device: &Device) -> Vec<(String, String)> {
    let mut pairs = vec![
        ("tName".to_string(), device.name.clone()),
        (
            "tNo".to_string(),
            (u16::from(device.tally_index) + 1).to_string(),
        ),
        ("tModeLED1".to_string(), device.mode_led1.to_string()),
        ("tModeLED2".to_string(), device.mode_led2.to_string()),
        ("ledBright".to_string(), device.led_bright.to_string()),
        ("neoPxAmount".to_string(), device.neo_amount.to_string()),
        ("neoPxStatus".to_string(), device.neo_status.to_string()),
        ("neoPxBright".to_string(), device.neo_bright.to_string()),
        ("ssid".to_string(), device.ssid.clone()),
        ("pwd".to_string(), device.pwd.clone()),
        ("staticIP".to_string(), device.static_ip.to_string()),
    ];
    for (prefix, octets) in [
        ("tIP", device.ip),
        ("mask", device.mask),
        ("gate", device.gate),
        ("aIP", device.atem),
    ] {
        for (index, octet) in octets.iter().enumerate() {
            pairs.push((format!("{prefix}{}", index + 1), octet.to_string()));
        }
    }
    pairs
}

/// 세 대를 한 계획으로: 1번은 밝기만, 2번은 번호만, 3번은 둘 다. 고른 칸만 바뀌고 27칸이 읽은 값
/// 그대로 나가며, 되돌리기는 그 칸만 원래 값으로 돌린다.
#[tokio::test]
async fn device_edit_changes_only_the_chosen_fields_and_reverts_only_those() {
    let world = World::new("device-edit", 3, BackupPasswordPolicy::Omit).await;
    let half = brightness_from_percent(50).unwrap();
    assert_eq!(half, 128);
    let targets = [
        edit_target(1, bar_brightness(half)),
        edit_target(2, renumber(9)),
        edit_target(
            3,
            DeviceEdit {
                tally_no: Some(7),
                neopixel_brightness: Some(255),
            },
        ),
    ];
    let plan = world
        .mover
        .prepare_device_edit(&targets, &DeviceEditOptions::default())
        .await;
    assert_eq!(plan.kind(), PlanKind::DeviceEdit);
    assert_eq!(
        plan.ready_count(),
        3,
        "{:?}",
        plan.entries()[0].violations()
    );
    // 미리보기에는 고른 칸만 '변경'으로 나온다.
    assert_eq!(changed_fields(&plan, 0), vec!["neoPxBright"]);
    assert_eq!(changed_fields(&plan, 1), vec!["tNo"]);
    assert_eq!(changed_fields(&plan, 2), vec!["tNo", "neoPxBright"]);
    for (entry, target) in plan.entries().iter().zip(&targets) {
        let mut expected = entry.current().unwrap().clone();
        if let Some(tally_no) = target.edit.tally_no {
            expected.tally_no = tally_no;
        }
        if let Some(brightness) = target.edit.neopixel_brightness {
            expected.neopixel_brightness = brightness;
        }
        // 비밀번호(탈리 페이지에서 읽은 값)와 보드 LED 밝기를 포함해 나머지는 읽은 값 그대로다.
        assert_eq!(entry.new_settings().unwrap(), &expected);
        assert_eq!(entry.new_settings().unwrap().led_brightness, 180);
        assert!(entry.violations().is_empty(), "{:?}", entry.violations());
    }

    // 한 대씩 보낸다: 시험으로 보낸 탈리만 요청을 받았다.
    let session = world.mover.start(plan);
    let trial = session.send_trial(0).await.unwrap();
    assert!(accepted(&trial.status).is_some(), "{:?}", trial.status);
    let posts: Vec<usize> = (1..=3)
        .map(|number| world.tally(number).lock().posts.len())
        .collect();
    assert_eq!(posts, vec![1, 0, 0]);
    // 시험이 확인되기 전에는 나머지를 보내지 않는다.
    assert_eq!(
        session.send_rest().await.unwrap_err(),
        SessionError::TrialNotConfirmed
    );
    session.confirm_trial().unwrap();
    let states = session.send_rest().await.unwrap();
    assert!(states.iter().all(|state| accepted(&state.status).is_some()));

    let edited = [
        Device {
            neo_bright: 128,
            ..Device::vision_hall(1)
        },
        Device {
            tally_index: 8,
            ..Device::vision_hall(2)
        },
        Device {
            tally_index: 6,
            neo_bright: 255,
            ..Device::vision_hall(3)
        },
    ];
    for (number, expected) in (1..=3u8).zip(&edited) {
        let tally = world.tally(number).lock();
        assert_eq!(&tally.device, expected, "{number}번");
        assert_eq!(tally.posts.len(), 1);
        assert_eq!(tally.reboots, 1);
        assert_eq!(tally.max_active, 1);
        // 본문은 27칸 전부이고, 바꾼 칸 말고는 읽은 값 그대로다(ssid와 pwd도 함께).
        assert_eq!(parse_form(&tally.posts[0]), full_form(expected));
    }

    // 백업: 원래 번호·밝기가 남고 비밀번호는 쓰지 않는다(기본 정책).
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    assert_eq!(record.kind, PlanKind::DeviceEdit);
    assert!(record.id.starts_with("device-edit-"), "{}", record.id);
    assert_eq!(record.possibly_applied(), vec![0, 1, 2]);
    assert_eq!(record.entries[1].original.tally_no, 2);
    assert_eq!(record.entries[1].applied.tally_no, 9);
    assert_eq!(record.entries[2].original.neopixel_brightness, 90);
    assert_eq!(record.entries[2].applied.neopixel_brightness, 255);
    for file in world.backup_files() {
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains("vision-pass"), "백업에 비밀번호가 들어 있다");
    }

    // 그 뒤 2번 탈리의 다른 설정이 바뀌었다(이 PC로 연결). 되돌리기는 그것을 건드리지 않는다.
    world.tally(2).lock().device.atem = [192, 168, 0, 20];
    // 와이파이 인증을 줘도 쓰지 않는다(비밀번호는 지금 탈리에서 읽은 값).
    let options = RevertOptions {
        wifi_auth: Some(WifiAuth::Password(Secret::new("not-this-wifi-0000"))),
        ..RevertOptions::default()
    };
    let plan = world.mover.prepare_revert(&record, &options).await.unwrap();
    assert_eq!(plan.kind(), PlanKind::Revert);
    assert_eq!(
        plan.ready_count(),
        3,
        "{:?}",
        plan.entries()[1].violations()
    );
    assert_eq!(changed_fields(&plan, 0), vec!["neoPxBright"]);
    assert_eq!(changed_fields(&plan, 1), vec!["tNo"]);
    assert_eq!(changed_fields(&plan, 2), vec!["tNo", "neoPxBright"]);
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    let restored = [
        Device::vision_hall(1),
        Device {
            atem: [192, 168, 0, 20],
            ..Device::vision_hall(2)
        },
        Device::vision_hall(3),
    ];
    for (number, expected) in (1..=3u8).zip(&restored) {
        let tally = world.tally(number).lock();
        assert_eq!(&tally.device, expected, "{number}번");
        assert_eq!(tally.posts.len(), 2);
        assert_eq!(parse_form(&tally.posts[1]), full_form(expected));
    }
}

/// 밝기 0, 번호 0·41, 비밀번호를 읽지 못함, 바꿀 것 없음, 바꾼 뒤 번호 중복은 모두 거부되고 아무것도
/// 보내지 않는다.
#[tokio::test]
async fn device_edit_rejections_send_nothing() {
    let world = World::new("device-edit-reject", 6, BackupPasswordPolicy::Omit).await;
    // 4번: 페이지에 비밀번호가 보이지 않는다.
    world.tally(4).lock().sta_connected = false;
    let targets = [
        edit_target(1, bar_brightness(0)),
        edit_target(2, renumber(0)),
        edit_target(3, renumber(41)),
        edit_target(4, bar_brightness(64)),
        // 5번: 이미 밝기 90이다.
        edit_target(5, bar_brightness(90)),
        // 6번을 5번으로: 5번 탈리는 5번에 그대로 있다.
        edit_target(6, renumber(5)),
    ];
    let plan = world
        .mover
        .prepare_device_edit(&targets, &DeviceEditOptions::default())
        .await;
    assert_eq!(plan.ready_count(), 0);
    let expected = [
        Rule::T3,
        Rule::T1,
        Rule::T1,
        Rule::W1,
        Rule::Target,
        Rule::T2,
    ];
    for (index, rule) in expected.into_iter().enumerate() {
        assert_eq!(plan.entries()[index].readiness(), Readiness::Rejected);
        assert_eq!(
            error_rules(&plan, index),
            vec![rule],
            "{:?}",
            plan.entries()[index].violations()
        );
    }
    let session = world.mover.start(plan);
    for index in 0..targets.len() {
        assert_eq!(
            session.send_trial(index).await.unwrap_err(),
            SessionError::NotSendable { index }
        );
    }
    assert_eq!(world.post_count(), 0);
    assert!(world.backup_files().is_empty());
    for number in 1..=6u8 {
        assert_eq!(
            world.tally(number).lock().device,
            Device::vision_hall(number)
        );
    }
}

/// 목록 번호(바꾸기 전 번호)와 그 주소에서 읽은 번호가 다르면 보내지 않는다.
#[tokio::test]
async fn device_edit_keeps_the_identity_check_on_the_number_before_the_change() {
    let world = World::new("device-edit-identity", 1, BackupPasswordPolicy::Omit).await;
    // 화면은 이 주소를 1번으로 알지만 실제로는 4번 탈리가 있다.
    world.tally(1).lock().device.tally_index = 3;
    let plan = world
        .mover
        .prepare_device_edit(
            &[edit_target(1, renumber(2))],
            &DeviceEditOptions::default(),
        )
        .await;
    assert_eq!(error_rules(&plan, 0), vec![Rule::Identity]);
    assert_eq!(world.post_count(), 0);
}

/// 접속 중인 탈리 목록(대상 포함)을 넘긴다. 맞바꾸기는 통과하고, 대상 밖 탈리가 쓰는 번호로 바꾸는
/// 것은 기본 오류, 허용하면 경고다.
#[tokio::test]
async fn device_edit_swaps_two_numbers_and_refuses_a_number_another_tally_uses() {
    let world = World::new("device-edit-swap", 3, BackupPasswordPolicy::Omit).await;
    let connected = |world: &World| -> Vec<OtherTally> {
        (1..=3u8)
            .map(|number| OtherTally {
                address: old_ip(number),
                tally_no: u16::from(world.tally(number).lock().device.tally_index) + 1,
            })
            .collect()
    };
    let strict = DeviceEditOptions {
        other_tallies: connected(&world),
        allow_duplicate_numbers: false,
    };

    // 1번을 3번으로: 3번은 대상 밖에서 접속 중인 탈리가 쓴다.
    let taken = [edit_target(1, renumber(3))];
    let plan = world.mover.prepare_device_edit(&taken, &strict).await;
    assert_eq!(error_rules(&plan, 0), vec![Rule::T2]);
    let allowed = DeviceEditOptions {
        allow_duplicate_numbers: true,
        ..strict.clone()
    };
    let plan = world.mover.prepare_device_edit(&taken, &allowed).await;
    assert_eq!(plan.ready_count(), 1);
    assert!(plan.entries()[0]
        .violations()
        .iter()
        .any(|violation| violation.rule == Rule::T2 && !violation.is_error()));
    assert_eq!(world.post_count(), 0);

    // 1번 ↔ 2번 맞바꾸기.
    let swap = [edit_target(1, renumber(2)), edit_target(2, renumber(1))];
    let plan = world.mover.prepare_device_edit(&swap, &strict).await;
    assert_eq!(
        plan.ready_count(),
        2,
        "{:?}",
        plan.entries()[0].violations()
    );
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    // 한 대씩 보내므로 잠깐 2번이 두 대다.
    assert_eq!(world.tally(1).lock().device.tally_index, 1);
    assert_eq!(world.tally(2).lock().device.tally_index, 1);
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    assert_eq!(world.tally(1).lock().device.tally_index, 1);
    assert_eq!(world.tally(2).lock().device.tally_index, 0);

    // 되돌리기도 두 대를 함께 돌리므로 통과한다(지금 접속 목록을 넘긴다).
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    let options = RevertOptions {
        other_tallies: connected(&world),
        ..RevertOptions::default()
    };
    let plan = world.mover.prepare_revert(&record, &options).await.unwrap();
    assert_eq!(
        plan.ready_count(),
        2,
        "{:?}",
        plan.entries()[0].violations()
    );
    // 한 대만 되돌리면 되돌린 번호를 다른 탈리가 쓰고 있으므로 막힌다.
    let one = RevertOptions {
        entries: Some(vec![0]),
        ..options.clone()
    };
    let alone = world.mover.prepare_revert(&record, &one).await.unwrap();
    assert_eq!(error_rules(&alone, 0), vec![Rule::T2]);

    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();
    for number in 1..=3u8 {
        assert_eq!(
            world.tally(number).lock().device,
            Device::vision_hall(number)
        );
    }
}

/// 되돌리기: 요청은 나갔지만 저장되지 않은 탈리는 "되돌릴 것 없음"으로 건너뛰고, 그 주소에 다른 번호의
/// 탈리가 있으면 보내지 않는다.
#[tokio::test]
async fn device_edit_revert_skips_what_was_never_applied_and_checks_the_tally() {
    let world = World::new("device-edit-revert", 2, BackupPasswordPolicy::Omit).await;
    // 2번은 요청을 받고도 저장하지 않고 답도 하지 않는다.
    world.tally(2).lock().save = SaveBehavior::Hang;
    let targets = [
        edit_target(1, renumber(5)),
        edit_target(2, bar_brightness(200)),
    ];
    let plan = world
        .mover
        .prepare_device_edit(&targets, &DeviceEditOptions::default())
        .await;
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    let states = session.send_rest().await.unwrap();
    assert_eq!(
        states[1].status,
        MoveStatus::Failed {
            reason: FailureReason::ResponseTimeout,
            request_sent: true
        }
    );
    world.tally(2).lock().save = SaveBehavior::Normal;
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    // 저장됐을 수 있으므로 둘 다 되돌리기 대상이다.
    assert_eq!(record.possibly_applied(), vec![0, 1]);

    let plan = world
        .mover
        .prepare_revert(&record, &RevertOptions::default())
        .await
        .unwrap();
    // 1번(지금 5번)은 되돌릴 수 있다. 목록 번호는 바꾼 뒤 번호다.
    assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
    assert_eq!(plan.entries()[0].expected_tally_no(), Some(5));
    assert_eq!(changed_fields(&plan, 0), vec!["tNo"]);
    // 2번은 저장되지 않아 원래 밝기 그대로다.
    assert_eq!(error_rules(&plan, 1), vec![Rule::Target]);
    assert!(plan.entries()[1].violations()[0]
        .message
        .contains("되돌릴 것이 없습니다"));
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    assert_eq!(world.tally(1).lock().device, Device::vision_hall(1));
    assert_eq!(world.tally(2).lock().device, Device::vision_hall(2));
    // 2번은 처음의 요청 하나만 받았다.
    assert_eq!(world.tally(2).lock().posts.len(), 1);

    // 같은 백업을 다시 되돌리려는데 그 주소에 8번 탈리가 있다(백업에는 5번 또는 1번).
    world.tally(1).lock().device.tally_index = 7;
    let posts = world.post_count();
    let plan = world
        .mover
        .prepare_revert(&record, &RevertOptions::default())
        .await
        .unwrap();
    assert_eq!(plan.ready_count(), 0);
    assert_eq!(error_rules(&plan, 0), vec![Rule::Identity]);
    assert_eq!(world.post_count(), posts);
}

/// 배터리 표시판 탈리와 DHCP 탈리: 보내지 않는 칸(배터리 기준값, 고정 IP 값)은 탈리에 그대로 남는다.
#[tokio::test]
async fn device_edit_on_battery_and_dhcp_tallies_keeps_what_it_does_not_send() {
    let world = World::new("device-edit-battery", 3, BackupPasswordPolicy::Omit).await;
    world.tally(1).lock().device.battery = Some(Battery::red_only());
    world.tally(2).lock().device.battery = Some(Battery::red_green());
    world.tally(3).lock().device.static_ip = false;
    let before: Vec<Device> = (1..=3)
        .map(|number| world.tally(number).lock().device.clone())
        .collect();

    let targets = [
        edit_target(1, bar_brightness(64)),
        edit_target(
            2,
            DeviceEdit {
                tally_no: Some(12),
                neopixel_brightness: Some(64),
            },
        ),
        edit_target(3, bar_brightness(64)),
    ];
    let plan = world
        .mover
        .prepare_device_edit(&targets, &DeviceEditOptions::default())
        .await;
    assert_eq!(
        plan.ready_count(),
        3,
        "{:?}",
        plan.entries()[2].violations()
    );
    assert_eq!(plan.entries()[1].extra_fields(), ["batGreen", "batRed"]);
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();
    session.send_rest().await.unwrap();

    for number in 1..=2u8 {
        let tally = world.tally(number).lock();
        let form = parse_form(&tally.posts[0]);
        assert_eq!(form.len(), 27, "{form:?}");
        assert!(
            form.iter().all(|(name, _)| !name.starts_with("bat")),
            "{form:?}"
        );
        // 배터리 기준값은 그대로다.
        assert_eq!(
            tally.device.battery,
            before[usize::from(number) - 1].battery
        );
        assert_eq!(tally.device.neo_bright, 64);
    }
    assert_eq!(world.tally(2).lock().device.tally_index, 11);

    // DHCP 탈리: 고정 IP 칸은 보내지 않고(브라우저와 같다) DHCP 그대로다.
    let tally = world.tally(3).lock();
    let form = parse_form(&tally.posts[0]);
    assert_eq!(form.len(), 15, "{form:?}");
    assert!(form.contains(&("staticIP".to_string(), "false".to_string())));
    assert!(form
        .iter()
        .all(|(name, _)| !name.starts_with("tIP") && !name.starts_with("mask")));
    assert_eq!(
        tally.device,
        Device {
            neo_bright: 64,
            ..before[2].clone()
        }
    );
}

/// 보내기 직전 확인은 이 계획에서도 탈리마다 불린다. 앱은 여기서 그 탈리가 지금 송출 중인지 다시 본다.
#[tokio::test]
async fn device_edit_asks_the_destination_guard_before_each_post() {
    let world = World::new("device-edit-guard", 2, BackupPasswordPolicy::Omit).await;
    let calls: Arc<Mutex<Vec<(PlanKind, Ipv4Addr, Ipv4Addr)>>> = Arc::default();
    let guard: tallybridge_tally_config::DestinationGuard = {
        let calls = calls.clone();
        Arc::new(move |kind, tally_ip, relay_ip| {
            calls.lock().unwrap().push((kind, tally_ip, relay_ip));
            if tally_ip == old_ip(2) {
                Err("2번 탈리가 지금 송출 중이라 보내지 않았습니다".to_string())
            } else {
                Ok(())
            }
        })
    };
    let mover = world.mover.clone().with_destination_guard(guard);
    let targets = [
        edit_target(1, bar_brightness(64)),
        edit_target(2, bar_brightness(64)),
    ];
    let plan = mover
        .prepare_device_edit(&targets, &DeviceEditOptions::default())
        .await;
    assert_eq!(plan.ready_count(), 2);
    let session = mover.start(plan);
    let trial = session.send_trial(0).await.unwrap();
    assert!(accepted(&trial.status).is_some(), "{:?}", trial.status);
    session.confirm_trial().unwrap();
    let states = session.send_rest().await.unwrap();
    match &states[1].status {
        MoveStatus::Failed {
            reason: FailureReason::DestinationRejected { detail },
            request_sent,
        } => {
            assert!(!request_sent);
            assert!(detail.contains("송출 중"));
        }
        other => panic!("보내기 직전 확인에서 막혀야 한다: {other:?}"),
    }
    assert_eq!(world.tally(1).lock().device.neo_bright, 64);
    assert_eq!(world.tally(2).lock().posts.len(), 0);
    assert_eq!(world.tally(2).lock().device, Device::vision_hall(2));
    // 확인 함수는 계획 종류·탈리 주소와, 바꾸지 않는 중계 PC 주소를 받는다.
    let calls = calls.lock().unwrap();
    assert!(calls.iter().any(|call| call.1 == old_ip(1)));
    assert!(calls.iter().any(|call| call.1 == old_ip(2)));
    for (kind, _, relay_ip) in calls.iter() {
        assert_eq!(*kind, PlanKind::DeviceEdit);
        assert_eq!(*relay_ip, ip("192.168.0.10"));
    }
}

/// 보내기 전 주소 확인에서 거부된 대상도 지금 번호에 남는다. 그 번호로 바꾸려던 탈리도 함께 막힌다.
#[tokio::test]
async fn device_edit_counts_a_target_refused_by_the_address_check_as_keeping_its_number() {
    let world = World::new("device-edit-live", 2, BackupPasswordPolicy::Omit).await;
    // 2번 탈리에는 다른 주소로 닿는데, 그 탈리 설정의 고정 IP(192.168.0.52)에서 다른 기기가 응답한다.
    let (prober, _asked) = fake_prober(Arc::new(Mutex::new(vec![old_ip(2)])));
    let mover = world.mover.clone().with_address_prober(prober);
    let targets = [
        edit_target(1, renumber(2)),
        DeviceEditTarget {
            target: MoveTarget {
                address: new_ip(2),
                expected_tally_no: Some(2),
            },
            edit: renumber(3),
        },
    ];
    let plan = mover
        .prepare_device_edit(&targets, &DeviceEditOptions::default())
        .await;
    assert_eq!(plan.ready_count(), 0);
    assert_eq!(error_rules(&plan, 1), vec![Rule::AddrInUse]);
    // 2번이 2번에 남으므로 1번을 2번으로 바꾸지 않는다.
    assert_eq!(error_rules(&plan, 0), vec![Rule::T2]);
    assert_eq!(world.post_count(), 0);
}

/// 번호를 바꾸는 탈리 하나를 보내지 못하면, 번호를 바꾸는 나머지 탈리는 보내지 않고 둔다.
#[tokio::test]
async fn device_edit_stops_renumbering_after_one_renumber_could_not_be_sent() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let world = World::new("device-edit-halt", 3, BackupPasswordPolicy::Omit).await;
    // 2번 탈리가 지금 송출 중이라 앱의 보내기 직전 확인이 거부한다.
    let on_air = Arc::new(AtomicBool::new(true));
    let guard: tallybridge_tally_config::DestinationGuard = {
        let on_air = on_air.clone();
        Arc::new(move |_, tally_ip, _| {
            if tally_ip == old_ip(2) && on_air.load(Ordering::SeqCst) {
                Err("2번 탈리가 지금 송출 중이라 보내지 않았습니다".to_string())
            } else {
                Ok(())
            }
        })
    };
    let mover = world.mover.clone().with_destination_guard(guard);
    // 보내는 순서: 3번(밝기만, 시험) → 2번(2→5) → 1번(1→2).
    let targets = [
        edit_target(3, bar_brightness(64)),
        edit_target(2, renumber(5)),
        edit_target(1, renumber(2)),
    ];
    let plan = mover
        .prepare_device_edit(&targets, &DeviceEditOptions::default())
        .await;
    assert_eq!(plan.ready_count(), 3);
    let session = mover.start(plan);
    session.send_trial(0).await.unwrap();
    session.confirm_trial().unwrap();

    // 2→5를 보내지 못했다(요청은 나가지 않았다). 2번이 2번에 남았으므로 1→2는 보내지 않는다.
    let states = session.send_rest().await.unwrap();
    assert!(matches!(
        states[1].status,
        MoveStatus::Failed {
            reason: FailureReason::DestinationRejected { .. },
            request_sent: false
        }
    ));
    assert_eq!(states[2].status, MoveStatus::Pending);
    assert_eq!(world.tally(1).lock().posts.len(), 0);
    assert_eq!(world.tally(1).lock().device, Device::vision_hall(1));
    // 따로 보내거나 나머지를 다시 보내도 같다.
    assert_eq!(
        session.send_one(2).await.unwrap_err(),
        SessionError::RenumberHalted {
            index: 2,
            blocked_by: 1
        }
    );
    let states = session.send_rest().await.unwrap();
    assert_eq!(states[2].status, MoveStatus::Pending);
    assert_eq!(world.tally(1).lock().posts.len(), 0);

    // 2번의 송출이 끝나 다시 보내면 수락되고, 그 뒤에는 1→2도 나간다.
    on_air.store(false, Ordering::SeqCst);
    let retried = session.send_one(1).await.unwrap();
    assert!(accepted(&retried.status).is_some(), "{:?}", retried.status);
    let states = session.send_rest().await.unwrap();
    assert!(states.iter().all(|state| accepted(&state.status).is_some()));
    assert_eq!(world.tally(2).lock().device.tally_index, 4);
    assert_eq!(world.tally(1).lock().device.tally_index, 1);
    // 번호를 바꾸지 않는 3번은 처음부터 영향이 없었다.
    assert_eq!(world.tally(3).lock().device.neo_bright, 64);
}

/// 기기 설정을 되돌린 세션이 남긴 백업(종류: 되돌리기)은 다시 되돌리지 않는다. 일반 되돌리기로 다루면
/// 번호·밝기는 그대로 둔 채 그때의 네트워크 설정을 다시 쓰게 된다.
#[tokio::test]
async fn a_backup_left_by_reverting_a_device_edit_cannot_be_reverted_again() {
    let world = World::new("device-edit-rerevert", 2, BackupPasswordPolicy::Omit).await;
    let plan = world
        .mover
        .prepare_device_edit(
            &[edit_target(1, bar_brightness(200))],
            &DeviceEditOptions::default(),
        )
        .await;
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    let plan = world
        .mover
        .prepare_revert(&record, &RevertOptions::default())
        .await
        .unwrap();
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    assert_eq!(world.tally(1).lock().device, Device::vision_hall(1));
    let reverted = world.mover.backups().load(session.backup_id()).unwrap();
    assert_eq!(reverted.kind, PlanKind::Revert);

    // 그 뒤 중계 PC 주소가 바뀌었다. 맞는 와이파이 비밀번호를 줘도 이 백업으로는 아무것도 보내지 않는다.
    world.tally(1).lock().device.atem = [192, 168, 0, 20];
    let posts = world.post_count();
    let options = RevertOptions {
        wifi_auth: Some(WifiAuth::Password(Secret::new("vision-pass-1234"))),
        ..RevertOptions::default()
    };
    assert_eq!(
        world
            .mover
            .prepare_revert(&reverted, &options)
            .await
            .unwrap_err(),
        RevertError::DeviceEditRevert
    );
    assert_eq!(world.post_count(), posts);
    assert_eq!(world.tally(1).lock().device.atem, [192, 168, 0, 20]);

    // 장소 이동을 되돌린 기록은 예전처럼 다시 되돌릴 수 있다(네트워크 설정의 기록이다).
    // 장소 프로필 이름이 기기 설정 변경의 이름표와 우연히 같아도 마찬가지다.
    let target = [MoveTarget {
        address: old_ip(2),
        expected_tally_no: Some(2),
    }];
    let same_name = SiteProfile {
        name: record.label.clone(),
        ..rack_profile()
    };
    let plan = world.mover.prepare_move(&same_name, &target).await;
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    let moved = world.mover.backups().load(session.backup_id()).unwrap();
    let plan = world.mover.prepare_revert(&moved, &options).await.unwrap();
    let session = world.mover.start(plan);
    session.send_trial(0).await.unwrap();
    let move_reverted = world.mover.backups().load(session.backup_id()).unwrap();
    assert_eq!(move_reverted.kind, PlanKind::Revert);
    // 두 되돌리기 기록의 이름표는 같다. 가르는 것은 번호·밝기가 바뀐 항목이 있는지다.
    assert_eq!(move_reverted.label, reverted.label);
    let again = RevertOptions {
        wifi_auth: Some(WifiAuth::Password(Secret::new("rack-pass-5678"))),
        ..RevertOptions::default()
    };
    let plan = world
        .mover
        .prepare_revert(&move_reverted, &again)
        .await
        .unwrap();
    assert_eq!(
        plan.ready_count(),
        1,
        "{:?}",
        plan.entries()[0].violations()
    );
}

/// 기기 설정 변경 백업에서 이 작업이 한 번도 보내지 않은 탈리는 되돌리기 대상으로 고를 수 없다.
#[tokio::test]
async fn device_edit_revert_refuses_entries_this_job_never_sent() {
    let world = World::new("device-edit-notsent", 2, BackupPasswordPolicy::Omit).await;
    let targets = [
        edit_target(1, bar_brightness(200)),
        edit_target(2, bar_brightness(200)),
    ];
    let plan = world
        .mover
        .prepare_device_edit(&targets, &DeviceEditOptions::default())
        .await;
    let session = world.mover.start(plan);
    // 시험 1대만 보내고 나머지는 보내지 않았다.
    session.send_trial(0).await.unwrap();
    let record = world.mover.backups().load(session.backup_id()).unwrap();
    assert_eq!(record.entries[1].result, BackupResult::NotSent);
    assert_eq!(record.possibly_applied(), vec![0]);

    // 그 뒤 2번의 밝기를 다른 작업으로 바꿨다. 이 백업의 옛 값(90)으로 덮지 않는다.
    world.tally(2).lock().device.neo_bright = 150;
    let posts = world.post_count();
    for entries in [vec![1], vec![0, 1]] {
        let options = RevertOptions {
            entries: Some(entries),
            ..RevertOptions::default()
        };
        assert_eq!(
            world
                .mover
                .prepare_revert(&record, &options)
                .await
                .unwrap_err(),
            RevertError::NotApplied { entry: 1 }
        );
    }
    assert_eq!(world.post_count(), posts);
    assert_eq!(world.tally(2).lock().device.neo_bright, 150);
    // 고르지 않으면 보낸 탈리만 되돌린다.
    let plan = world
        .mover
        .prepare_revert(&record, &RevertOptions::default())
        .await
        .unwrap();
    assert_eq!(plan.entries().len(), 1);
    assert_eq!(plan.entries()[0].address(), old_ip(1));
}
