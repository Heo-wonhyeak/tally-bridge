//! 통합 시험: fake-atem ↔ 엔진 ↔ fake-tally.
//!
//! 실제 UDP(루프백)와 실제 타이머로 돈다. 가짜 탈리는 펌웨어와 같은 5초 무수신 재접속을 쓴다.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use tallybridge_engine::config::{save_atomic, Config};
use tallybridge_engine::mixer::identity_table;
use tallybridge_engine::{
    AtemState, BindErrorKind, Engine, EngineError, Event, Mode, ProfileMatch, ServerState, Timings,
};
use tallybridge_sim::fake_tally::{FakeTally, FakeTallyConfig};
use tallybridge_sim::rig::{expected_light, sim_engine_options, wait_until, Rig, RigConfig};

const SEC: Duration = Duration::from_secs(1);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tallybridge-it-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// PGM/PVW를 여러 번 바꾸며 모든 탈리가 맞는 불을 켜는지 본다.
///
/// `mode`가 `None`이면 기본 모드(tlin)로 둔다.
async fn relay_basic(tallies: usize, inputs: usize, mode: Option<Mode>) {
    let rig = Rig::start(RigConfig::new(tallies, inputs)).await.unwrap();
    assert_eq!(rig.engine.snapshot().mode, Mode::Tlin, "기본 모드는 tlin");
    if let Some(mode) = mode {
        rig.engine.set_mode(mode);
    }
    let mode_json = match mode.unwrap_or(Mode::Tlin) {
        Mode::Me1 => "\"mode\":\"me1\"",
        Mode::Tlin => "\"mode\":\"tlin\"",
    };
    rig.wait_ready(10 * SEC).await.unwrap();
    // 가짜 ATEM의 처음 상태: Program 1, Preview 2
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();

    let n = inputs as u16;
    let steps: Vec<(u16, u16)> = vec![
        (2, 1),
        (n, n - 1),
        (n - 1, n),
        (3, 3),
        (1, n),
        (n / 2, n / 2 + 1),
        (4, 2),
    ];
    for (program, preview) in steps {
        rig.atem.cut(program, preview).await;
        let took = rig
            .wait_lights(2 * SEC, |no| expected_light(no, program, preview))
            .await
            .unwrap();
        assert!(took < SEC, "PGM {program}/PVW {preview} 반영에 {took:?}");
    }

    let snapshot = rig.engine.snapshot();
    assert_eq!(snapshot.atem.state, AtemState::Connected);
    assert_eq!(
        snapshot.atem.product_name.as_deref(),
        Some("ATEM Television Studio HD8 ISO")
    );
    assert_eq!(snapshot.atem.input_count, Some(inputs as u8));
    assert_eq!(snapshot.atem.protocol_version.as_deref(), Some("2.30"));
    assert_eq!(snapshot.atem.program, vec![Some(4)]);
    assert_eq!(snapshot.atem.preview, vec![Some(2)]);
    assert!(snapshot.atem.rtt_ms.is_some());
    assert!(snapshot.atem.last_recv_age_ms.unwrap() < 1500);
    assert_eq!(snapshot.tally.len(), 40);
    assert_eq!(snapshot.tally[3], 1);
    assert_eq!(snapshot.tally[1], 2);
    assert_eq!(snapshot.tally.iter().filter(|f| **f != 0).count(), 2);
    assert_eq!(snapshot.server.clients.len(), tallies);
    assert!(snapshot.server.clients.iter().all(|c| c.initialized));
    assert_eq!(snapshot.server.devices.len(), 1);
    assert_eq!(snapshot.server.devices[0].active_sessions, tallies as u32);
    assert_eq!(snapshot.server.devices[0].connect_count, tallies as u32);
    assert_eq!(snapshot.server.devices[0].disconnect_count, 0);
    assert_eq!(snapshot.server.rejected_count, 0);
    assert_eq!(
        rig.atem.session_count(),
        1,
        "엔진은 ATEM에 세션 하나만 쓴다"
    );
    // 스냅샷은 그대로 JSON이 된다(Tauri로 넘기는 형태).
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(json.contains(mode_json), "{mode_json}");
    assert!(json.contains("\"default_mode\":\"tlin\""));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relays_to_8_tallies() {
    relay_basic(8, 8, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relays_to_20_tallies() {
    relay_basic(20, 20, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relays_to_40_tallies() {
    relay_basic(40, 40, None).await;
}

/// 옵션 모드(me1)에서도 같은 흐름이 된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relays_to_8_tallies_in_me1_mode() {
    relay_basic(8, 8, Some(Mode::Me1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relays_to_40_tallies_in_me1_mode() {
    relay_basic(40, 40, Some(Mode::Me1)).await;
}

/// 탈리 번호가 ATEM 입력 수를 넘으면 꺼진 채로 남는다(Mini 4입력에 탈리 8대).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slots_beyond_inputs_stay_off() {
    let rig = Rig::start(RigConfig::new(8, 4)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    rig.atem.cut(4, 3).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 4, 3))
        .await
        .unwrap();
    assert!(rig.tallies[4..].iter().all(|t| t.light() == 0));
    assert_eq!(rig.tallies[0].view().flags.len(), 40, "TlIn은 항상 40개");
}

/// 매핑이 반영되고, 장비별로 저장돼 같은 장비에 다시 붙으면 자동 적용된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mapping_applies_and_persists_per_device() {
    let dir = temp_dir("mapping");
    let mut cfg = RigConfig::new(8, 8);
    cfg.engine.persist = true;
    cfg.engine.data_dir = Some(dir.clone());

    // 탈리 1 ← 입력 3, 탈리 3 ← 입력 1, 탈리 4 꺼짐, 탈리 8 ← 입력 3
    let mapped = |no: u8, program: u16, preview: u16| -> u8 {
        let input: u16 = match no {
            1 => 3,
            3 => 1,
            4 => 0,
            8 => 3,
            other => u16::from(other),
        };
        if input == 0 {
            0
        } else {
            u8::from(input == program) | (u8::from(input == preview) << 1)
        }
    };

    {
        let rig = Rig::start(cfg.clone()).await.unwrap();
        rig.wait_ready(10 * SEC).await.unwrap();
        let snapshot = rig.engine.snapshot();
        assert!(snapshot.mapping.identity);
        assert_eq!(snapshot.mapping.profile_match, ProfileMatch::None);
        let key = snapshot.mapping.profile_key.clone().unwrap();
        assert_eq!(key, "ATEM Television Studio HD8 ISO@127.0.0.1");

        rig.engine.set_mapping_entry(1, 3).unwrap();
        assert_eq!(
            rig.engine.snapshot().mapping.profile_match,
            ProfileMatch::Exact
        );
        rig.engine.set_mapping_entry(3, 1).unwrap();
        rig.engine.set_mapping_entry(4, 0).unwrap();
        rig.engine.set_mapping_entry(8, 3).unwrap();
        assert!(matches!(
            rig.engine.set_mapping_entry(0, 1),
            Err(EngineError::InvalidMapping(_))
        ));
        assert!(matches!(
            rig.engine.set_mapping(&[1, 2, 3], None),
            Err(EngineError::InvalidMapping(_))
        ));

        rig.atem.cut(3, 1).await;
        rig.wait_lights(2 * SEC, |no| mapped(no, 3, 1))
            .await
            .unwrap();
        assert_eq!(rig.tallies[0].light(), 1);
        assert_eq!(rig.tallies[2].light(), 2);
        assert_eq!(rig.tallies[7].light(), 1);
        rig.atem.cut(4, 2).await;
        rig.wait_lights(2 * SEC, |no| mapped(no, 4, 2))
            .await
            .unwrap();
        assert_eq!(
            rig.tallies[3].light(),
            0,
            "꺼 둔 슬롯은 입력 4가 PGM이어도 꺼짐"
        );

        let Rig { engine, .. } = rig;
        engine.shutdown();
    }
    assert!(dir.join("settings.json").exists());

    // 같은 장비(제품명 + IP)에 다시 붙으면 저장된 매핑이 자동으로 적용된다.
    {
        let rig = Rig::start(cfg.clone()).await.unwrap();
        rig.wait_ready(10 * SEC).await.unwrap();
        let snapshot = rig.engine.snapshot();
        assert!(!snapshot.mapping.identity);
        assert_eq!(&snapshot.mapping.table[..4], &[3, 2, 1, 0]);
        assert_eq!(snapshot.profiles.len(), 1);
        rig.atem.cut(3, 1).await;
        rig.wait_lights(2 * SEC, |no| mapped(no, 3, 1))
            .await
            .unwrap();

        // 되돌리기
        rig.engine.reset_mapping().unwrap();
        rig.wait_lights(2 * SEC, |no| expected_light(no, 3, 1))
            .await
            .unwrap();
        rig.engine.set_mapping_entry(1, 3).unwrap();
        let Rig { engine, .. } = rig;
        engine.shutdown();
    }

    // 다른 장비(제품명이 다름)에는 적용되지 않는다.
    {
        let mut other = cfg.clone();
        other.atem.product_name = "ATEM Mini Pro".to_string();
        let rig = Rig::start(other).await.unwrap();
        rig.wait_ready(10 * SEC).await.unwrap();
        let snapshot = rig.engine.snapshot();
        assert!(snapshot.mapping.identity);
        assert_eq!(snapshot.mapping.profile_match, ProfileMatch::None);
        assert_eq!(snapshot.mapping.matched_profile_key, None);
        assert_eq!(
            snapshot.mapping.profile_key.as_deref(),
            Some("ATEM Mini Pro@127.0.0.1")
        );
        rig.atem.cut(3, 1).await;
        rig.wait_lights(2 * SEC, |no| expected_light(no, 3, 1))
            .await
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// ATEM의 IP만 바뀐 경우: 제품명이 같은 프로필이 하나뿐이면 그 매핑을 쓰고 알린다.
/// 둘 이상이면 고르지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn profile_follows_product_name_when_ip_changed() {
    const NAME: &str = "ATEM Television Studio HD8 ISO";
    let old_ip = Ipv4Addr::new(192, 168, 10, 240);
    let old_key = format!("{NAME}@{old_ip}");
    let mut table = identity_table();
    table[0] = 3; // 탈리 1 ← 입력 3
    table[2] = 1; // 탈리 3 ← 입력 1
    let mapped = |no: u8, program: u16, preview: u16| -> u8 {
        let input: u16 = match no {
            1 => 3,
            3 => 1,
            other => u16::from(other),
        };
        u8::from(input == program) | (u8::from(input == preview) << 1)
    };

    // 예전 IP(192.168.10.240)에서 저장해 둔 프로필 하나만 있는 설정.
    let dir = temp_dir("profile-name");
    let mut saved = Config::default();
    saved.upsert_profile(NAME, old_ip, &table);
    saved.upsert_profile("ATEM Mini Pro", old_ip, &identity_table());
    save_atomic(&dir, &saved).unwrap();

    let mut cfg = RigConfig::new(8, 8);
    cfg.engine.persist = true;
    cfg.engine.data_dir = Some(dir.clone());
    {
        let rig = Rig::start(cfg.clone()).await.unwrap();
        rig.wait_ready(10 * SEC).await.unwrap();
        let mapping = rig.engine.snapshot().mapping;
        assert_eq!(
            mapping.profile_key.as_deref(),
            Some("ATEM Television Studio HD8 ISO@127.0.0.1")
        );
        assert_eq!(mapping.profile_match, ProfileMatch::ProductName);
        assert_eq!(
            mapping.matched_profile_key.as_deref(),
            Some(old_key.as_str())
        );
        assert_eq!(&mapping.table[..3], &[3, 2, 1]);
        rig.atem.cut(3, 1).await;
        rig.wait_lights(2 * SEC, |no| mapped(no, 3, 1))
            .await
            .unwrap();

        // 다시 붙을 때 이벤트로도 알린다.
        let mut events = rig.engine.subscribe();
        rig.engine.connect(&rig.atem.addr().to_string()).unwrap();
        let notified = tokio::time::timeout(5 * SEC, async {
            loop {
                match events.recv().await {
                    Ok(Event::AtemIdentified {
                        profile_match,
                        matched_profile_key,
                        ..
                    }) => {
                        return profile_match == ProfileMatch::ProductName
                            && matched_profile_key.as_deref() == Some(old_key.as_str());
                    }
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
        })
        .await
        .unwrap_or(false);
        assert!(notified, "제품명으로 맞춘 사실이 이벤트에 실려야 한다");
        rig.wait_lights(3 * SEC, |no| mapped(no, 3, 1))
            .await
            .unwrap();

        // 사용자가 매핑을 고치면 새 IP의 프로필로 저장되고 그 뒤로는 정확 일치다.
        rig.engine.set_mapping_entry(5, 0).unwrap();
        let mapping = rig.engine.snapshot().mapping;
        assert_eq!(mapping.profile_match, ProfileMatch::Exact);
        assert_eq!(mapping.matched_profile_key, mapping.profile_key);
        assert_eq!(&mapping.table[..5], &[3, 2, 1, 4, 0]);
        let Rig { engine, .. } = rig;
        engine.shutdown();
    }

    // 제품명이 같은 프로필이 다른 IP로 두 개 있으면 고르지 않고 항등으로 시작한다.
    let mut two = Config::default();
    two.upsert_profile(NAME, old_ip, &table);
    two.upsert_profile(NAME, Ipv4Addr::new(192, 168, 10, 241), &table);
    save_atomic(&dir, &two).unwrap();
    {
        let rig = Rig::start(cfg).await.unwrap();
        rig.wait_ready(10 * SEC).await.unwrap();
        let mapping = rig.engine.snapshot().mapping;
        assert_eq!(mapping.profile_match, ProfileMatch::Ambiguous);
        assert_eq!(mapping.matched_profile_key, None);
        assert!(mapping.identity);
        rig.atem.cut(3, 1).await;
        rig.wait_lights(2 * SEC, |no| expected_light(no, 3, 1))
            .await
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// 같은 IP의 탈리가 새 포트로 다시 붙으면 옛 세션을 5초 기다리지 않고 바로 바꾼다(기본 동작).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_ip_reconnect_replaces_session_immediately() {
    let mut cfg = RigConfig::new(1, 8);
    // 시험대는 가짜 탈리 여러 대가 같은 IP를 써서 이 기능을 꺼 두므로, 한 대짜리로 켜고 본다.
    cfg.engine.replace_same_ip_sessions = true;
    cfg.engine.max_tally_clients = 1;
    let rig = Rig::start(cfg).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    let first_port = rig.tallies[0].view().local_port;
    let mut events = rig.engine.subscribe();

    // 세션 한도가 1이라, 옛 세션이 남아 있으면 새 접속은 거절된다.
    rig.tallies[0].restart();
    let took = wait_until(2 * SEC, || {
        let view = rig.tallies[0].view();
        view.connects == 2 && !view.rejected && rig.tallies[0].light() == 1
    })
    .await
    .expect("새 포트로 바로 다시 붙어 현재 상태를 받아야 한다");
    println!("같은 IP 재접속 뒤 상태 복구까지 {took:?}");

    wait_until(SEC, || {
        let server = rig.engine.snapshot().server;
        server.clients.len() == 1 && server.clients[0].port != first_port
    })
    .await
    .expect("옛 세션은 바로 사라져야 한다");
    let server = rig.engine.snapshot().server;
    assert_eq!(server.rejected_count, 0);
    assert_eq!(server.devices[0].connect_count, 2);
    assert_eq!(server.devices[0].disconnect_count, 1);
    assert_eq!(server.devices[0].active_sessions, 1);
    let mut replaced = false;
    while let Ok(event) = events.try_recv() {
        if let Event::TallyClientDisconnected { port, reason, .. } = event {
            replaced |= port == first_port && reason.contains("새 포트");
        }
    }
    assert!(replaced, "옛 세션 해제 이유가 이벤트에 실려야 한다");
}

/// 기본 'tlin'은 ATEM이 계산한 탈리를 그대로 전달하고, 옵션 'me1'은 M/E 1 버스만 본다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mode_switch_changes_tally_source() {
    let mut cfg = RigConfig::new(8, 8);
    cfg.atem.me_count = 2;
    let rig = Rig::start(cfg).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    assert_eq!(rig.engine.snapshot().mode, Mode::Tlin, "기본 모드는 tlin");
    let mut events = rig.engine.subscribe();
    let with_extra = |no: u8| expected_light(no, 1, 2) | u8::from(no == 5);

    // 입력 5가 키어/SuperSource로 송출에 걸린 상황: TlIn에만 Program으로 나타난다.
    rig.atem.set_extra_tally(5, 1).await;
    // M/E 2 Program = 입력 6: 어느 모드에서도 켜지면 안 된다.
    rig.atem.set_program(1, 6).await;
    rig.atem.cut(1, 2).await;
    // 기본 모드(tlin)에서는 경유 소스도 켜진다.
    rig.wait_lights(2 * SEC, with_extra).await.unwrap();
    assert_eq!(rig.tallies[4].light(), 1, "tlin에서는 경유 소스가 켜진다");
    assert_eq!(rig.tallies[5].light(), 0, "M/E 2 Program은 켜지지 않는다");
    // M/E별 Program을 따로 읽고, ATEM의 TlIn 원본도 받았는지 확인한다.
    wait_until(2 * SEC, || {
        let atem = rig.engine.snapshot().atem;
        atem.program == vec![Some(1), Some(6)] && atem.tlin.get(4) == Some(&1)
    })
    .await
    .expect("M/E 2 Program과 TlIn 원본이 스냅샷에 보여야 한다");

    // 옵션 모드(me1)로 바꾸면 M/E 1 버스에 직접 걸린 입력만 켜진다.
    rig.engine.set_mode(Mode::Me1);
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    assert_eq!(rig.tallies[4].light(), 0, "me1에서는 경유 소스가 꺼져 있다");
    assert_eq!(rig.tallies[5].light(), 0, "M/E 2 Program은 켜지지 않는다");

    rig.engine.set_mode(Mode::Tlin);
    rig.wait_lights(2 * SEC, with_extra).await.unwrap();
    assert_eq!(rig.tallies[5].light(), 0, "M/E 2 Program은 켜지지 않는다");

    // tlin 모드에서 변경도 그대로 따라간다.
    rig.atem.cut(7, 5).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 7, 5) | u8::from(no == 5))
        .await
        .unwrap();
    assert_eq!(rig.tallies[4].light(), 3);

    rig.engine.set_mode(Mode::Me1);
    rig.wait_lights(2 * SEC, |no| expected_light(no, 7, 5))
        .await
        .unwrap();
    assert_eq!(rig.tallies[4].light(), 2);

    let mut mode_events = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let Event::ModeChanged { mode } = event {
            mode_events.push(mode);
        }
    }
    assert_eq!(mode_events, vec![Mode::Me1, Mode::Tlin, Mode::Me1]);
}

/// 양쪽 링크에 유실을 넣어도 스스로 맞는 상태로 돌아온다.
async fn recovers_under_loss(loss: f64, filler_packets: usize, settle: Duration) {
    let mut cfg = RigConfig::new(20, 8).with_loss(loss);
    cfg.atem.filler_packets = filler_packets;
    let rig = Rig::start(cfg).await.unwrap();
    // 탈리의 첫 Hello가 유실되면 펌웨어처럼 5초 뒤에야 다시 시도한다.
    let ready = rig.wait_ready(120 * SEC).await.unwrap();
    let mut worst = Duration::ZERO;
    for step in 0..12u16 {
        let program = step % 8 + 1;
        let preview = (step + 3) % 8 + 1;
        rig.atem.cut(program, preview).await;
        let took = rig
            .wait_lights(settle, |no| expected_light(no, program, preview))
            .await
            .unwrap();
        worst = worst.max(took);
    }
    let snapshot = rig.engine.snapshot();
    let resends: u32 = snapshot.server.clients.iter().map(|c| c.resend_count).sum();
    println!(
        "유실 {:.0}%: 준비 {ready:?}, 변경 반영 최악 {worst:?}, 탈리 재송신 {resends}회, ATEM {:?}",
        loss * 100.0,
        rig.atem.stats()
    );
    assert!(resends > 0, "유실이 있었으니 재송신이 있어야 한다");
    assert!(rig.atem.stats().dropped > 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovers_with_10_percent_loss() {
    recovers_under_loss(0.10, 36, 10 * SEC).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovers_with_30_percent_loss() {
    recovers_under_loss(0.30, 70, 20 * SEC).await;
}

/// ATEM이 사라지면 탈리를 모두 끄고, 돌아오면 다시 붙어 현재 상태를 보낸다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn atem_loss_blanks_tallies_and_reconnects() {
    let mut cfg = RigConfig::new(8, 8);
    // 시험 시간을 줄이려고 무수신 판정만 5초 → 1.5초로 줄인다. 나머지는 기본값.
    cfg.engine.timings = Timings {
        atem_timeout: Duration::from_millis(1500),
        ..Timings::default()
    };
    let rig = Rig::start(cfg).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    rig.atem.cut(3, 4).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 3, 4))
        .await
        .unwrap();
    let connects_before: Vec<u32> = rig.tallies.iter().map(|t| t.view().connects).collect();

    rig.atem.set_online(false);
    // 무수신 판정 전까지는 마지막 상태를 유지한다.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(rig.tallies[2].light(), 1);
    // 판정 뒤에는 모두 꺼진다(R17).
    rig.wait_lights(3 * SEC, |_| 0).await.unwrap();
    wait_until(2 * SEC, || {
        rig.engine.snapshot().atem.state == AtemState::Reconnecting
    })
    .await
    .expect("재접속 상태가 되어야 한다");
    assert!(rig.engine.snapshot().tally.iter().all(|f| *f == 0));

    // 꺼져 있는 동안 ATEM 쪽 상태가 바뀌었다고 하자.
    rig.atem.cut(5, 6).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(rig.tallies.iter().all(|t| t.light() == 0));

    rig.atem.set_online(true);
    let took = rig
        .wait_lights(4 * SEC, |no| expected_light(no, 5, 6))
        .await
        .unwrap();
    println!("ATEM 복귀 뒤 탈리 복구까지 {took:?}");
    let snapshot = rig.engine.snapshot();
    assert_eq!(snapshot.atem.state, AtemState::Connected);
    assert!(snapshot.atem.reconnect_count >= 1);
    // ATEM이 끊긴 동안에도 탈리 세션은 유지된다(탈리는 재접속하지 않았다).
    let connects_after: Vec<u32> = rig.tallies.iter().map(|t| t.view().connects).collect();
    assert_eq!(connects_before, connects_after);
}

/// 탈리가 새 포트로 다시 붙으면 바로 현재 상태를 받고, 옛 세션은 5초 뒤 정리된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tallies_reconnect_and_old_sessions_expire() {
    let rig = Rig::start(RigConfig::new(8, 8)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    rig.atem.cut(6, 7).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 6, 7))
        .await
        .unwrap();
    let mut events = rig.engine.subscribe();

    for tally in &rig.tallies {
        tally.restart();
    }
    let took = wait_until(2 * SEC, || {
        rig.tallies
            .iter()
            .all(|t| t.view().connects == 2 && t.light() == expected_light(t.tally_no(), 6, 7))
    })
    .await
    .expect("모든 탈리가 다시 붙어 현재 상태를 받아야 한다");
    println!("탈리 8대 재접속 뒤 상태 복구까지 {took:?}");
    assert_eq!(rig.engine.snapshot().server.clients.len(), 16);

    // 한 대는 전원을 끈다.
    rig.tallies[7].set_power(false);
    tokio::time::sleep(Duration::from_millis(5600)).await;
    let snapshot = rig.engine.snapshot();
    assert_eq!(snapshot.server.clients.len(), 7);
    let device = &snapshot.server.devices[0];
    assert_eq!(device.ip, Ipv4Addr::LOCALHOST);
    assert_eq!(device.connect_count, 16);
    assert_eq!(device.disconnect_count, 9);
    assert_eq!(device.active_sessions, 7);
    assert!(device.last_recv_age_ms.unwrap() < 1500);

    let mut disconnected = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(event, Event::TallyClientDisconnected { .. }) {
            disconnected += 1;
        }
    }
    assert_eq!(disconnected, 9);

    // 살아 있는 탈리는 계속 따라간다.
    rig.atem.cut(1, 2).await;
    wait_until(2 * SEC, || {
        rig.tallies[..7]
            .iter()
            .all(|t| t.light() == expected_light(t.tally_no(), 1, 2))
    })
    .await
    .expect("남은 탈리는 계속 갱신돼야 한다");

    // 전원을 다시 켜면 다시 붙는다.
    rig.tallies[7].set_power(true);
    rig.wait_lights(3 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
}

/// 세션이 가득 차면 거절(b12 = 3)하고, 자리가 나면 받아 준다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejects_when_full_then_accepts() {
    let mut cfg = RigConfig::new(3, 8);
    cfg.engine.max_tally_clients = 3;
    let rig = Rig::start(cfg).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();

    let extra = FakeTally::spawn(99, FakeTallyConfig::new(rig.server, 1), None);
    wait_until(2 * SEC, || extra.view().rejected)
        .await
        .expect("넷째 탈리는 거절돼야 한다");
    assert_eq!(extra.light(), 0);
    assert!(rig.engine.snapshot().server.rejected_count >= 1);
    assert_eq!(rig.engine.snapshot().server.clients.len(), 3);

    // 한 대가 꺼지면 5초 뒤 자리가 나고, 거절됐던 탈리는 자기 5초 타임아웃 뒤 다시 시도한다.
    rig.tallies[2].set_power(false);
    wait_until(15 * SEC, || {
        let view = extra.view();
        view.connected && !view.rejected && !view.flags.is_empty()
    })
    .await
    .expect("자리가 나면 붙어야 한다");
    assert_eq!(extra.light(), 1, "탈리 1번, Program 1");
}

/// 포트가 이미 쓰이면 분명한 오류 상태가 되고, 비면 스스로 다시 연다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bind_conflict_is_reported_and_recovers() {
    let blocker = std::net::UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).unwrap();
    let port = blocker.local_addr().unwrap().port();

    let mut options = sim_engine_options();
    options.tally_port = port;
    options.timings.bind_retry = Duration::from_millis(300);
    let engine = Engine::start(options).unwrap();
    let mut events = engine.subscribe();

    wait_until(3 * SEC, || {
        matches!(
            engine.snapshot().server.socket,
            ServerState::BindFailed {
                kind: BindErrorKind::AddrInUse,
                ..
            }
        )
    })
    .await
    .expect("포트 충돌이 보고돼야 한다");
    if let ServerState::BindFailed { message, .. } = engine.snapshot().server.socket {
        assert!(message.contains(&port.to_string()), "{message}");
    }

    drop(blocker);
    wait_until(3 * SEC, || {
        engine.snapshot().server.socket == ServerState::Listening
    })
    .await
    .expect("포트가 비면 다시 열어야 한다");
    assert_eq!(engine.snapshot().server.port, port);

    let mut saw_listening = false;
    while let Ok(event) = events.try_recv() {
        if matches!(
            event,
            Event::ServerSocket {
                socket: ServerState::Listening,
                ..
            }
        ) {
            saw_listening = true;
        }
    }
    assert!(saw_listening);
}

/// 쓰레기 패킷과 연결 끊기/다시 연결 명령에도 중계가 멈추지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn survives_garbage_and_manual_disconnect() {
    let rig = Rig::start(RigConfig::new(8, 8)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();

    let junk = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut seed = 0x1234_5678u32;
    for len in [0usize, 1, 5, 11, 12, 13, 20, 64, 300, 1500] {
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        junk.send_to(&bytes, rig.server).await.unwrap();
    }
    // 길이는 맞지만 모르는 주소에서 온 Hello 아닌 패킷, 깨진 TlIn 길이
    junk.send_to(&atem_proto::ack(0x1234, 9), rig.server)
        .await
        .unwrap();
    rig.atem.cut(2, 5).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 2, 5))
        .await
        .unwrap();
    // 스냅샷의 서버 통계는 최대 0.2초 늦게 갱신된다.
    wait_until(2 * SEC, || {
        rig.engine.snapshot().server.invalid_packets >= 8
    })
    .await
    .expect("버린 패킷 수가 집계돼야 한다");
    assert_eq!(rig.engine.snapshot().server.clients.len(), 8);

    // 사용자가 연결을 끊으면 탈리가 모두 꺼지고, 다시 연결하면 돌아온다.
    assert!(matches!(
        rig.engine.connect("not-an-ip"),
        Err(EngineError::InvalidAddress(_))
    ));
    rig.engine.disconnect();
    rig.wait_lights(2 * SEC, |_| 0).await.unwrap();
    assert_eq!(rig.engine.snapshot().atem.state, AtemState::Idle);
    rig.engine.connect(&rig.atem.addr().to_string()).unwrap();
    rig.wait_lights(3 * SEC, |no| expected_light(no, 2, 5))
        .await
        .unwrap();
}

/// 초기 덤프에 빠진 패킷이 남아 있는 동안에는 송출을 시작하지 않는다(리뷰 F1).
///
/// 가짜 ATEM이 덤프의 둘째 패킷만 3.5초 동안 보내지 않는다. 뒤따르는 상태 패킷과 InCm은
/// 엔진에 도착하지만 순서가 비어 처리되지 못한다. 예전에는 2초 뒤 "연결 완료"로 넘어갔다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dump_with_missing_packet_stays_dark_until_filled() {
    let mut cfg = RigConfig::new(8, 8);
    cfg.atem.withhold_dump_packet = Some((1, Duration::from_millis(3500)));
    let started = std::time::Instant::now();
    let rig = Rig::start(cfg).await.unwrap();

    wait_until(2 * SEC, || {
        rig.engine.snapshot().atem.state == AtemState::Syncing
            && rig.tallies.iter().all(|t| t.view().connected)
    })
    .await
    .expect("핸드셰이크 뒤 덤프를 받는 상태여야 한다");
    // 폴백 시간(2초)을 넘긴 시점에도 누락 구간이 남아 있으면 Syncing·소등을 유지한다.
    while started.elapsed() < Duration::from_millis(2900) {
        let snapshot = rig.engine.snapshot();
        assert_eq!(
            snapshot.atem.state,
            AtemState::Syncing,
            "{:?} 시점에 덤프가 끝난 것으로 처리됨",
            started.elapsed()
        );
        assert!(snapshot.tally.iter().all(|flag| *flag == 0));
        assert!(rig.tallies.iter().all(|t| t.light() == 0));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 빠진 패킷이 재전송으로 도착하면 정상으로 이어진다.
    rig.wait_ready(5 * SEC).await.unwrap();
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(3500));
    let snapshot = rig.engine.snapshot();
    assert_eq!(snapshot.atem.state, AtemState::Connected);
    assert_eq!(snapshot.atem.reconnect_count, 0, "끊김으로 처리하지 않는다");
    assert_eq!(rig.atem.stats().established, 1);
}

/// 빠진 패킷이 끝내 오지 않으면 무한정 기다리지 않고 끊김으로 보고 새로 접속한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unfilled_gap_triggers_reconnect() {
    let mut cfg = RigConfig::new(4, 8);
    // 덤프의 둘째 패킷을 사실상 영영 보내지 않는다. 뒤 패킷과 keepalive는 계속 온다.
    cfg.atem.withhold_dump_packet = Some((1, Duration::from_secs(600)));
    // 시험 시간을 줄이려고 끊김 판정(누락 상한과 같은 값)을 5초 → 1.5초로 낮춘다.
    cfg.engine.timings = Timings {
        atem_timeout: Duration::from_millis(1500),
        ..Timings::default()
    };
    let rig = Rig::start(cfg).await.unwrap();
    wait_until(2 * SEC, || {
        rig.engine.snapshot().atem.state == AtemState::Syncing
    })
    .await
    .expect("덤프를 받는 상태여야 한다");
    // 누락이 상한을 넘기면 다시 접속한다(가짜 ATEM에 Hello가 다시 온다).
    wait_until(4 * SEC, || rig.atem.stats().hellos >= 2)
        .await
        .expect("누락이 메워지지 않으면 새로 접속해야 한다");
    let snapshot = rig.engine.snapshot();
    assert!(snapshot.atem.reconnect_count >= 1);
    assert_ne!(snapshot.atem.state, AtemState::Connected);
    assert!(
        snapshot.tally.iter().all(|flag| *flag == 0),
        "그동안 탈리는 꺼져 있다"
    );
    assert!(rig.tallies.iter().all(|t| t.light() == 0));
}

/// InCm을 보내지 않는 장비: 덤프에 빠진 것이 없고 탈리 상태를 다 받았으면 2초 뒤 시작한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn device_without_init_complete_starts_after_fallback() {
    let mut cfg = RigConfig::new(8, 8);
    cfg.atem.send_init_complete = false;
    let started = std::time::Instant::now();
    let rig = Rig::start(cfg).await.unwrap();
    wait_until(2 * SEC, || {
        rig.engine.snapshot().atem.state == AtemState::Syncing
    })
    .await
    .expect("덤프를 받는 상태여야 한다");
    while started.elapsed() < Duration::from_millis(1500) {
        assert_eq!(rig.engine.snapshot().atem.state, AtemState::Syncing);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    rig.wait_ready(3 * SEC).await.unwrap();
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    // 이후 변경도 정상으로 따라간다.
    rig.atem.cut(5, 6).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 5, 6))
        .await
        .unwrap();
}

/// Hello 응답의 packet id가 0이 아니어도 그 값으로 Ack해 덤프를 받는다(리뷰 F5).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hello_ack_echoes_nonzero_hello_packet_id() {
    for hello_id in [1u16, 0x0123, 0x7FFE] {
        let mut cfg = RigConfig::new(4, 8);
        // 가짜 ATEM은 이 값으로 Ack가 와야만 덤프를 시작하고, 덤프 id도 이 값 다음부터 매긴다.
        cfg.atem.hello_packet_id = hello_id;
        let rig = Rig::start(cfg).await.unwrap();
        rig.wait_ready(5 * SEC)
            .await
            .unwrap_or_else(|e| panic!("hello id {hello_id:#06x}: {e}"));
        rig.atem.cut(3, 4).await;
        rig.wait_lights(2 * SEC, |no| expected_light(no, 3, 4))
            .await
            .unwrap_or_else(|e| panic!("hello id {hello_id:#06x}: {e}"));
        assert_eq!(rig.atem.stats().established, 1);
        assert_eq!(rig.engine.snapshot().atem.reconnect_count, 0);
    }
}

/// 여러 스레드가 서로 다른 매핑 칸을 동시에 바꿔도 변경이 하나도 사라지지 않는다(리뷰 F3).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_mapping_entries_are_all_kept() {
    let rig = Rig::start(RigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    for round in 0..20u16 {
        rig.engine.reset_mapping().unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let workers: Vec<_> = (1..=16u8)
            .map(|slot| {
                let handle = rig.engine.handle();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    handle.set_mapping_entry(slot, 1000 + round * 100 + u16::from(slot))
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap().unwrap();
        }
        let table = rig.engine.snapshot().mapping.table;
        for slot in 1..=16u16 {
            assert_eq!(
                table[usize::from(slot) - 1],
                1000 + round * 100 + slot,
                "{round}회: 슬롯 {slot}의 변경이 사라짐"
            );
        }
        assert_eq!(
            &table[16..20],
            &[17, 18, 19, 20],
            "건드리지 않은 칸은 그대로"
        );
        // 저장된 프로필도 같은 표다.
        let snapshot = rig.engine.snapshot();
        assert_eq!(snapshot.profiles.len(), 1);
        assert_eq!(snapshot.profiles[0].table, table);
    }
}

/// 탈리 번호는 펌웨어 웹 설정 페이지에서 읽어 장치 정보에 붙인다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tally_number_is_read_from_web_page() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 펌웨어 설정 페이지의 해당 줄과 같은 형식을 내는 작은 웹 서버.
    let web = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web_port = web.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = web.accept().await else {
                return;
            };
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await;
            let body = "<html><table><tr><td>Tally Light number: </td><td><input type=\"number\"size=\"5\"min=\"1\"max=\"41\"name=\"tNo\"value=\"5\"required/></td></tr></table></html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });

    let mut cfg = RigConfig::new(1, 8);
    cfg.engine.tally_probe_port = Some(web_port);
    let rig = Rig::start(cfg).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    let mut events = rig.engine.subscribe();
    wait_until(6 * SEC, || {
        rig.engine
            .snapshot()
            .server
            .devices
            .first()
            .is_some_and(|d| d.tally_no == Some(5))
    })
    .await
    .expect("탈리 번호가 읽혀야 한다");
    let mut learned = false;
    while let Ok(event) = events.try_recv() {
        learned |= matches!(event, Event::TallyNumberLearned { tally_no: 5, .. });
    }
    assert!(learned);
    // 번호를 읽는 동안에도 중계는 그대로다.
    rig.atem.cut(1, 3).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 3))
        .await
        .unwrap();
}

/// mDNS에 ATEM이 하나만 보이면 자동으로 연결한다.
///
/// 멀티캐스트가 되는 네트워크와 비어 있는 UDP 9910이 필요해 기본 실행에서는 뺀다.
/// `cargo test -p tallybridge-sim -- --ignored discovery` 로 돌린다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "멀티캐스트 네트워크와 빈 UDP 9910이 필요"]
async fn discovery_auto_connects_to_single_candidate() {
    use tallybridge_sim::fake_atem::{FakeAtem, FakeAtemConfig};

    let local_ip = tallybridge_engine::list_ipv4()
        .unwrap_or_default()
        .into_iter()
        .find(|a| !a.link_local)
        .map(|a| a.ip)
        .expect("LAN IPv4 주소가 필요");
    let atem = FakeAtem::start(FakeAtemConfig {
        bind: SocketAddr::from(([0, 0, 0, 0], 9910)),
        product_name: "ATEM Mini Pro".to_string(),
        inputs: 4,
        ..FakeAtemConfig::default()
    })
    .await
    .expect("UDP 9910이 비어 있어야 한다");

    let daemon = mdns_sd::ServiceDaemon::new().unwrap();
    let service = mdns_sd::ServiceInfo::new(
        "_switcher_ctrl._udp.local.",
        "TallyBridge Sim ATEM",
        "tallybridge-sim-atem.local.",
        std::net::IpAddr::V4(local_ip),
        9910,
        None::<std::collections::HashMap<String, String>>,
    )
    .unwrap();
    daemon.register(service).unwrap();

    let mut options = sim_engine_options();
    options.discovery = true;
    let engine = Engine::start(options).unwrap();
    wait_until(15 * SEC, || {
        engine.snapshot().atem.state == AtemState::Connected
    })
    .await
    .expect("후보가 하나면 자동 연결돼야 한다");
    let snapshot = engine.snapshot();
    println!("후보: {:?}", snapshot.discovery.candidates);
    assert!(snapshot.discovery.available);
    assert!(snapshot
        .discovery
        .candidates
        .iter()
        .any(|c| c.ip == local_ip && c.port == 9910));
    assert_eq!(
        snapshot.atem.origin,
        Some(tallybridge_engine::TargetOrigin::Auto)
    );
    assert_eq!(snapshot.atem.product_name.as_deref(), Some("ATEM Mini Pro"));
    assert_eq!(atem.session_count(), 1);
    let _ = daemon.shutdown();
}
