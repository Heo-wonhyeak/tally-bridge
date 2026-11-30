//! 통합 시험: fake-atem ↔ 엔진 ↔ fake-tally.
//!
//! 실제 UDP(루프백)와 실제 타이머로 돈다. 가짜 탈리는 펌웨어와 같은 5초 무수신 재접속을 쓴다.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tallybridge_engine::config::{save_atomic, Config};
use tallybridge_engine::mixer::identity_table;
use tallybridge_engine::{
    AtemState, BindErrorKind, DiagEndReason, DiagRefusal, Engine, EngineError, Event,
    IdentifyEndReason, IdentifyRefusal, IdentifySweepState, LinkState, Mode, ProfileMatch,
    ServerState, TallyPick, Timings,
};
use tallybridge_sim::fake_tally::{FakeTally, FakeTallyConfig, Observation};
use tallybridge_sim::link_rig::{source_state, LinkRig, LinkRigConfig};
use tallybridge_sim::rig::{
    drain_observations, expected_light, nonstandard_traffic, sim_engine_options, wait_until, Rig,
    RigConfig,
};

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
    // 펌웨어 설정 페이지의 해당 줄과 같은 형식을 내는 작은 웹 서버.
    let page = NumberPage::start(5).await;
    let mut cfg = RigConfig::new(1, 8);
    cfg.engine.tally_probe_port = Some(page.port);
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

// ── 불 켜 보기 · 색 진단 · 번호 다시 읽기(S1-2) ─────────────────────────────

const PROGRAM: u8 = atem_proto::tally::PROGRAM;
const PREVIEW: u8 = atem_proto::tally::PREVIEW;

/// 기록에서 탈리 `index`가 본 칸 `slot`(0부터)의 값 변화(받은 순서).
fn slot_values(observations: &[Observation], index: usize, slot: usize) -> Vec<u8> {
    let mut values: Vec<u8> = Vec::new();
    for observation in observations.iter().filter(|o| o.index == index) {
        let value = observation.flags[slot];
        if values.last() != Some(&value) {
            values.push(value);
        }
    }
    values
}

/// '불 켜 보기'가 끝날 때까지 기다리며, 그동안 `check`를 되풀이해 부른다.
async fn while_identifying(engine: &Engine, mut check: impl FnMut()) {
    let begun = Instant::now();
    while engine.snapshot().identify.active.is_some() {
        check();
        assert!(begun.elapsed() < 12 * SEC, "불 켜 보기가 끝나지 않음");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // 마지막 프레임이 탈리에 닿을 시간.
    tokio::time::sleep(Duration::from_millis(250)).await;
}

/// 고른 번호의 칸에만 프리뷰가 0.4초 켬/0.4초 끔으로 5번 얹히고 스스로 끝난다. 송출 비트는 켜지지 않고,
/// 다른 칸과 스냅샷·이벤트는 실제 값 그대로다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn identify_blinks_only_the_picked_number_and_only_with_preview() {
    let mut rig = Rig::start(RigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    // 가짜 ATEM의 처음 상태: Program 1, Preview 2
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();

    // 여기까지(접속·첫 상태) 쌓인 기록은 버린다.
    tokio::time::sleep(Duration::from_millis(300)).await;
    drain_observations(&mut rig.observations);

    // 시작 거부: 실제 송출·프리뷰인 번호(이유를 구분), 범위 밖 번호, 번호를 모르는 탈리.
    assert_eq!(
        rig.engine.identify_start(TallyPick::Number(1)),
        Err(EngineError::Identify(IdentifyRefusal::OnProgram))
    );
    assert_eq!(
        rig.engine.identify_start(TallyPick::Number(2)),
        Err(EngineError::Identify(IdentifyRefusal::OnPreview))
    );
    assert_eq!(
        rig.engine.identify_start(TallyPick::Number(41)),
        Err(EngineError::Identify(IdentifyRefusal::NumberOutOfRange))
    );
    // 이 시험대는 번호 읽기를 꺼 두므로 접속한 탈리의 번호를 모른다.
    assert_eq!(
        rig.engine
            .identify_start(TallyPick::Ip(Ipv4Addr::LOCALHOST)),
        Err(EngineError::Identify(IdentifyRefusal::NumberUnknown))
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        drain_observations(&mut rig.observations).is_empty(),
        "거부한 요청은 탈리에 아무것도 보내지 않는다"
    );

    let mut events = rig.engine.subscribe();
    let begun = Instant::now();
    let started = rig.engine.identify_start(TallyPick::Number(3)).unwrap();
    assert_eq!(started.tally_no, 3);
    while_identifying(&rig.engine, || {
        // 깜빡이는 동안에도 스냅샷의 탈리 40칸은 실제 값이다.
        assert_eq!(&rig.engine.snapshot().tally[..4], &[PROGRAM, PREVIEW, 0, 0]);
    })
    .await;
    let took = begun.elapsed();
    assert!(took >= Duration::from_millis(3900), "{took:?}");

    let observations = drain_observations(&mut rig.observations);
    for observation in &observations {
        let flags = &observation.flags;
        assert_eq!(flags.len(), 40);
        assert_eq!(flags[0], PROGRAM, "송출 중인 1번은 그대로");
        assert_eq!(flags[1], PREVIEW, "프리뷰인 2번은 그대로");
        assert!(
            flags[2] == 0 || flags[2] == PREVIEW,
            "3번 칸에는 프리뷰만: {flags:?}"
        );
        assert!(flags[3..].iter().all(|f| *f == 0), "다른 칸은 꺼짐 그대로");
    }
    for index in 0..4 {
        assert_eq!(
            slot_values(&observations, index, 2),
            vec![PREVIEW, 0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0],
            "탈리 {index}가 본 3번 칸: 켬·끔 5번"
        );
    }
    // 켬·끔 간격은 0.4초쯤이다(공용 PC라 넉넉히 본다).
    let times: Vec<Instant> = observations
        .iter()
        .filter(|o| o.index == 2)
        .map(|o| o.at)
        .collect();
    for pair in times.windows(2) {
        let gap = pair[1].duration_since(pair[0]);
        assert!(
            gap >= Duration::from_millis(250) && gap <= Duration::from_millis(700),
            "켬·끔 간격 {gap:?}"
        );
    }

    let snapshot = rig.engine.snapshot();
    let last = snapshot.identify.last.unwrap();
    assert_eq!(
        (last.tally_no, last.reason),
        (3, IdentifyEndReason::Completed)
    );
    let mut saw_test_event = false;
    while let Ok(event) = events.try_recv() {
        saw_test_event |= event == Event::TallyTestChanged;
        assert!(
            !matches!(event, Event::TallyChanged { .. }),
            "시험 신호는 탈리 변경 이벤트를 내지 않는다"
        );
    }
    assert!(saw_test_event);
    // 탈리에는 TlIn만 갔고, ATEM에는 표준 패킷만 갔다.
    assert_eq!(nonstandard_traffic(&rig.atem, &rig.tallies), None);
    assert!(rig.atem.stats().received > 0);
    assert!(rig
        .tallies
        .iter()
        .all(|tally| tally.view().commands.contains("TlIn")));
    // 끝난 뒤에도 중계는 그대로다.
    rig.atem.cut(3, 4).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 3, 4))
        .await
        .unwrap();
}

/// 깜빡이는 도중 그 번호가 실제 송출·프리뷰가 되면 그 순간 끝나고 실제 값만 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn identify_ends_the_moment_the_number_goes_live() {
    let mut rig = Rig::start(RigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();

    // 3번을 깜빡이다가 켬 구간에 3번을 송출로 바꾼다.
    rig.engine.identify_start(TallyPick::Number(3)).unwrap();
    wait_until(2 * SEC, || rig.tallies[2].light() == PREVIEW)
        .await
        .expect("3번 탈리에 초록이 켜져야 한다");
    rig.atem.cut(3, 2).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 3, 2))
        .await
        .unwrap();
    let snapshot = rig.engine.snapshot();
    assert_eq!(snapshot.identify.active, None);
    assert_eq!(
        snapshot.identify.last.unwrap().reason,
        IdentifyEndReason::OnProgram
    );
    // 곧바로 송출이 다른 번호로 넘어가도(짧은 전환) 3번은 다시 깜빡이지 않는다.
    rig.atem.cut(1, 2).await;
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let observations = drain_observations(&mut rig.observations);
    for index in 0..4 {
        let seen: Vec<&Vec<u8>> = observations
            .iter()
            .filter(|o| o.index == index)
            .map(|o| &o.flags)
            .collect();
        assert!(
            seen.iter().all(|flags| flags[2] != (PROGRAM | PREVIEW)),
            "실제 송출 위에 시험 프리뷰를 얹어 보낸 적이 없다"
        );
        let went_live = seen
            .iter()
            .position(|flags| flags[2] & PROGRAM != 0)
            .expect("3번 송출을 봐야 한다");
        assert!(
            seen[went_live..]
                .iter()
                .all(|flags| flags[2] & PREVIEW == 0),
            "탈리 {index}: 송출이 된 뒤로 3번 칸에 시험 프리뷰가 다시 나갔다"
        );
    }

    // 4번을 깜빡이다가 4번이 실제 프리뷰가 되면: 끝나고, 초록은 꺼지지 않고 계속 켜져 있다.
    rig.engine.identify_start(TallyPick::Number(4)).unwrap();
    wait_until(2 * SEC, || rig.tallies[3].light() == PREVIEW)
        .await
        .expect("4번 탈리에 초록이 켜져야 한다");
    rig.atem.cut(1, 4).await;
    wait_until(2 * SEC, || {
        rig.engine
            .snapshot()
            .identify
            .last
            .map(|ended| ended.reason)
            == Some(IdentifyEndReason::OnPreview)
    })
    .await
    .expect("실제 프리뷰가 되면 끝나야 한다");
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 4))
        .await
        .unwrap();
    drain_observations(&mut rig.observations);
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert!(
        drain_observations(&mut rig.observations).is_empty(),
        "실제 프리뷰는 깜빡이지 않는다"
    );
    // 지금 송출·프리뷰인 번호는 시작도 거부한다.
    assert_eq!(
        rig.engine.identify_start(TallyPick::Number(4)),
        Err(EngineError::Identify(IdentifyRefusal::OnPreview))
    );
    assert_eq!(nonstandard_traffic(&rig.atem, &rig.tallies), None);
}

/// '차례로 모두 켜 보기'는 번호 순서로 하나씩 깜빡이고, 실제 송출·프리뷰인 번호는 건너뛴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn identify_all_blinks_numbers_one_at_a_time_in_order() {
    let mut rig = Rig::start(RigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    drain_observations(&mut rig.observations);

    let status = rig.engine.identify_all_start(Some(&[4, 3, 2, 1])).unwrap();
    assert_eq!(
        status.active.unwrap().tally_no,
        3,
        "1·2번은 건너뛰고 3번부터"
    );
    while_identifying(&rig.engine, || {
        assert_eq!(&rig.engine.snapshot().tally[..4], &[PROGRAM, PREVIEW, 0, 0]);
    })
    .await;

    let sweep = rig.engine.snapshot().identify.sweep.unwrap();
    assert!(!sweep.running);
    assert_eq!((sweep.done, sweep.total), (4, 4));
    assert_eq!(
        sweep
            .items
            .iter()
            .map(|item| (item.tally_no, item.state, item.reason))
            .collect::<Vec<_>>(),
        vec![
            (
                1,
                IdentifySweepState::Done,
                Some(IdentifyEndReason::OnProgram)
            ),
            (
                2,
                IdentifySweepState::Done,
                Some(IdentifyEndReason::OnPreview)
            ),
            (
                3,
                IdentifySweepState::Done,
                Some(IdentifyEndReason::Completed)
            ),
            (
                4,
                IdentifySweepState::Done,
                Some(IdentifyEndReason::Completed)
            ),
        ]
    );
    let observations = drain_observations(&mut rig.observations);
    let seen: Vec<&Vec<u8>> = observations
        .iter()
        .filter(|o| o.index == 0)
        .map(|o| &o.flags)
        .collect();
    assert!(
        seen.iter()
            .all(|flags| flags[0] == PROGRAM && flags[1] == PREVIEW),
        "건너뛴 1·2번은 실제 값 그대로"
    );
    assert!(
        seen.iter().all(|flags| !(flags[2] != 0 && flags[3] != 0)),
        "한 번에 하나만 켠다"
    );
    let last_three = seen.iter().rposition(|flags| flags[2] != 0).unwrap();
    let first_four = seen.iter().position(|flags| flags[3] != 0).unwrap();
    assert!(last_three < first_four, "3번이 끝난 뒤 4번");
    assert_eq!(
        slot_values(&observations, 0, 2),
        vec![PREVIEW, 0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0]
    );
    assert_eq!(
        slot_values(&observations, 0, 3),
        vec![0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0]
    );
    assert_eq!(nonstandard_traffic(&rig.atem, &rig.tallies), None);
}

/// '색 진단': 출처(ATEM)가 없을 때만 한 번호의 칸에 초록 → 빨강 → 꺼짐을 차례로 보낸다. ATEM 접속 대상을 정하면
/// 그 명령이 돌아오기 전에 끝난다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn colour_diag_cycles_one_number_only_while_no_source_is_set() {
    let mut rig = Rig::start(RigConfig::new(3, 8)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    // ATEM에 연결돼 있으면 시작하지 않는다.
    assert_eq!(
        rig.engine
            .diag_start(TallyPick::Number(2), Some(200), Some(7)),
        Err(EngineError::Diag(DiagRefusal::SourceConnected))
    );
    rig.engine.disconnect();
    rig.wait_lights(2 * SEC, |_| 0).await.unwrap();
    wait_until(2 * SEC, || {
        rig.engine.snapshot().atem.state == AtemState::Idle
    })
    .await
    .unwrap();
    drain_observations(&mut rig.observations);

    let started = rig
        .engine
        .diag_start(TallyPick::Number(2), Some(200), Some(7))
        .unwrap();
    assert_eq!(
        (started.tally_no, started.interval_ms, started.count),
        (2, 200, 7)
    );
    let begun = Instant::now();
    while rig.engine.snapshot().diag.running.is_some() {
        assert_eq!(
            rig.engine.snapshot().tally,
            vec![0u8; 40],
            "스냅샷은 실제 값"
        );
        assert!(begun.elapsed() < 6 * SEC, "진단이 끝나지 않음");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    let last = rig.engine.snapshot().diag.last.unwrap();
    assert_eq!(
        (last.reason, last.sent, last.count, last.interval_ms),
        (DiagEndReason::Completed, 7, 7, 200)
    );
    let observations = drain_observations(&mut rig.observations);
    for observation in &observations {
        assert!(
            observation
                .flags
                .iter()
                .enumerate()
                .all(|(slot, flags)| slot == 1 || *flags == 0),
            "2번 칸 밖은 꺼짐 그대로: {:?}",
            observation.flags
        );
    }
    for index in 0..3 {
        assert_eq!(
            slot_values(&observations, index, 1),
            vec![PREVIEW, PROGRAM, 0, PREVIEW, PROGRAM, 0, PREVIEW, 0],
            "탈리 {index}: 초록 → 빨강 → 꺼짐을 일곱 번, 끝나면 꺼짐"
        );
    }

    // 5번 칸에 빨강이 켜져 있는 동안 ATEM 접속 대상을 정한다.
    rig.engine
        .diag_start(TallyPick::Number(5), Some(200), Some(300))
        .unwrap();
    wait_until(3 * SEC, || {
        rig.tallies
            .iter()
            .all(|tally| tally.view().flags.get(4) == Some(&PROGRAM))
    })
    .await
    .expect("5번 칸의 빨강이 탈리에 닿아야 한다");
    drain_observations(&mut rig.observations);
    rig.engine.connect(&rig.atem.addr().to_string()).unwrap();
    let returned = Instant::now();
    // 명령이 돌아왔을 때 진단은 이미 끝나 있다.
    let snapshot = rig.engine.snapshot();
    assert_eq!(snapshot.diag.running, None);
    assert_eq!(
        snapshot.diag.last.unwrap().reason,
        DiagEndReason::SourceConnected
    );
    assert_eq!(
        rig.engine.diag_start(TallyPick::Number(5), None, None),
        Err(EngineError::Diag(DiagRefusal::SourceConnected))
    );
    rig.wait_lights(5 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    // 진단이 계속됐다면 색이 여러 번 더 나갔을 시간.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let observations = drain_observations(&mut rig.observations);
    for index in 0..3 {
        let seen: Vec<&Observation> = observations.iter().filter(|o| o.index == index).collect();
        let cleared = seen
            .iter()
            .position(|o| o.flags[4] == 0)
            .expect("5번 칸이 꺼져야 한다");
        assert!(
            seen[cleared..].iter().all(|o| o.flags[4] == 0),
            "탈리 {index}: 꺼진 뒤 5번 칸에 진단 색이 다시 나갔다"
        );
        assert!(
            seen.iter()
                .filter(|o| o.at > returned + Duration::from_millis(250))
                .all(|o| o.flags[4] == 0),
            "탈리 {index}: 명령이 돌아온 뒤 진단 색을 받았다"
        );
    }
    assert_eq!(rig.engine.snapshot().tally[4], 0);
    assert_eq!(nonstandard_traffic(&rig.atem, &rig.tallies), None);
    assert!(rig.atem.stats().received > 0);
}

/// 두 대 연결: 시험 신호는 그 PC의 탈리로 가는 프레임에만 얹힌다. 링크로 보내는 값과 스냅샷은 실제 값이다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_signals_stay_on_the_pc_that_started_them() {
    let mut rig = LinkRig::start(LinkRigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(10 * SEC).await.unwrap();
    rig.wait_lights(3 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    drain_observations(&mut rig.observations);

    // (1) 보내는 PC에서 불 켜 보기: 링크로는 실제 값만 가므로 받는 PC의 탈리에는 아무 변화가 없다.
    rig.sender.identify_start(TallyPick::Number(3)).unwrap();
    while_identifying(&rig.sender, || {
        assert_eq!(&rig.sender.snapshot().tally[..4], &[PROGRAM, PREVIEW, 0, 0]);
        assert_eq!(
            &rig.receiver.snapshot().tally[..4],
            &[PROGRAM, PREVIEW, 0, 0]
        );
    })
    .await;
    assert_eq!(
        rig.sender.snapshot().identify.last.unwrap().reason,
        IdentifyEndReason::Completed
    );
    let observations = drain_observations(&mut rig.observations);
    assert!(
        observations.is_empty(),
        "받는 PC의 탈리가 받은 값이 바뀌었다: {:?}",
        observations.first().map(|o| &o.flags[..4])
    );

    // (2) 받는 PC에서 불 켜 보기: 그 PC의 탈리만 깜빡인다. 보내는 PC의 상태에는 아무것도 나타나지 않는다.
    let receivers_before = rig.sender.snapshot().link.receivers.len();
    rig.receiver.identify_start(TallyPick::Number(4)).unwrap();
    while_identifying(&rig.receiver, || {
        let sender = rig.sender.snapshot();
        assert_eq!(sender.identify.active, None);
        assert_eq!(&sender.tally[..4], &[PROGRAM, PREVIEW, 0, 0]);
        assert_eq!(
            &rig.receiver.snapshot().tally[..4],
            &[PROGRAM, PREVIEW, 0, 0]
        );
        assert_eq!(
            source_state(&rig.receiver.snapshot()),
            Some(LinkState::Connected)
        );
    })
    .await;
    let observations = drain_observations(&mut rig.observations);
    for observation in &observations {
        let flags = &observation.flags;
        assert_eq!(&flags[..3], &[PROGRAM, PREVIEW, 0]);
        assert!(flags[3] == 0 || flags[3] == PREVIEW);
    }
    assert_eq!(
        slot_values(&observations, 3, 3),
        vec![PREVIEW, 0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0, PREVIEW, 0]
    );
    let sender = rig.sender.snapshot();
    assert_eq!(sender.link.receivers.len(), receivers_before);
    assert_eq!(
        sender.identify.last.unwrap().tally_no,
        3,
        "보내는 PC의 기록은 자기 것뿐"
    );

    // 받는 중에는 색 진단을 시작하지 않는다.
    assert_eq!(
        rig.receiver.diag_start(TallyPick::Number(4), None, None),
        Err(EngineError::Diag(DiagRefusal::SourceConnected))
    );

    // (3) 받는 PC에서 깜빡이는 도중 보내는 PC의 실제 값이 그 번호를 송출로 바꾸면 끝난다.
    rig.receiver.identify_start(TallyPick::Number(4)).unwrap();
    wait_until(2 * SEC, || rig.tallies[3].light() == PREVIEW)
        .await
        .expect("4번 탈리에 초록이 켜져야 한다");
    rig.atem.cut(4, 2).await;
    rig.wait_lights(3 * SEC, |no| expected_light(no, 4, 2))
        .await
        .unwrap();
    wait_until(2 * SEC, || {
        rig.receiver.snapshot().identify.active.is_none()
    })
    .await
    .unwrap();
    assert_eq!(
        rig.receiver.snapshot().identify.last.unwrap().reason,
        IdentifyEndReason::OnProgram
    );
    let observations = drain_observations(&mut rig.observations);
    assert!(
        observations
            .iter()
            .all(|o| o.flags[3] != (PROGRAM | PREVIEW)),
        "실제 송출 위에 시험 프리뷰를 얹어 보낸 적이 없다"
    );
    assert_eq!(nonstandard_traffic(&rig.atem, &rig.tallies), None);
}

/// 탈리 설정 페이지 흉내: 번호를 바꿀 수 있고, TCP 접속 수와 실제로 받은 `GET /` 요청 수를 따로 센다.
/// 접속만 하고 아무것도 보내지 않은 연결(요청 직전 확인에서 그만둔 경우)은 요청으로 세지 않는다.
struct NumberPage {
    port: u16,
    number: Arc<AtomicU32>,
    connections: Arc<AtomicU32>,
    requests: Arc<AtomicU32>,
    task: tokio::task::JoinHandle<()>,
}

impl NumberPage {
    async fn start(number: u8) -> NumberPage {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let number = Arc::new(AtomicU32::new(u32::from(number)));
        let connections = Arc::new(AtomicU32::new(0));
        let requests = Arc::new(AtomicU32::new(0));
        let task = {
            let number = number.clone();
            let connections = connections.clone();
            let requests = requests.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        return;
                    };
                    connections.fetch_add(1, Ordering::SeqCst);
                    // 요청 머리(빈 줄)까지 읽는다. 상대가 아무것도 보내지 않고 닫으면 요청이 아니다.
                    let mut head = Vec::new();
                    let mut buf = [0u8; 512];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 4096 {
                        match stream.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    if !head.starts_with(b"GET / ") {
                        continue;
                    }
                    requests.fetch_add(1, Ordering::SeqCst);
                    let body = format!(
                        "<html><table><tr><td>Signal strength:</td><td>-60 dBm</td></tr><tr><td>Tally Light number: </td><td><input type=\"number\"size=\"5\"min=\"1\"max=\"41\"name=\"tNo\"value=\"{}\"required/></td></tr></table></html>",
                        number.load(Ordering::SeqCst)
                    );
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                }
            })
        };
        NumberPage {
            port,
            number,
            connections,
            requests,
            task,
        }
    }

    fn set(&self, number: u8) {
        self.number.store(u32::from(number), Ordering::SeqCst);
    }

    /// 받은 `GET /` 요청 수.
    fn requests(&self) -> u32 {
        self.requests.load(Ordering::SeqCst)
    }

    /// TCP 접속 수(요청을 보내지 않은 접속 포함).
    fn connections(&self) -> u32 {
        self.connections.load(Ordering::SeqCst)
    }
}

impl Drop for NumberPage {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 탈리 한 대(같은 IP 세션 교체 켬)와 그 탈리의 설정 페이지를 띄운다. `signal_poll`이 거짓이면 신호 세기 주기
/// 읽기(같은 페이지를 읽는다)를 꺼서 번호 읽기 요청만 세게 한다.
async fn rig_with_number_page(number: u8, signal_poll: bool) -> (Rig, NumberPage) {
    let page = NumberPage::start(number).await;
    let mut cfg = RigConfig::new(1, 8);
    cfg.engine.tally_probe_port = Some(page.port);
    cfg.engine.replace_same_ip_sessions = true;
    let rig = Rig::start(cfg).await.unwrap();
    if !signal_poll {
        rig.engine.set_signal_poll(0);
    }
    rig.wait_ready(10 * SEC).await.unwrap();
    (rig, page)
}

/// `wanted`가 올 때까지 이벤트를 받는다(기한을 넘기면 실패). 그때까지 받은 이벤트를 순서대로 돌려준다
/// (`wanted`가 마지막이다).
async fn events_until(
    events: &mut tokio::sync::broadcast::Receiver<Event>,
    timeout: Duration,
    wanted: &Event,
) -> Vec<Event> {
    use tokio::sync::broadcast::error::RecvError;

    let deadline = tokio::time::Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Ok(Ok(event)) => {
                let done = event == *wanted;
                seen.push(event);
                if done {
                    return seen;
                }
            }
            Ok(Err(RecvError::Lagged(_))) => {}
            Ok(Err(RecvError::Closed)) => panic!("이벤트 채널이 닫힘: {seen:?}"),
            Err(_) => panic!("{timeout:?} 안에 {wanted:?} 이벤트가 오지 않음: {seen:?}"),
        }
    }
}

fn known_number(rig: &Rig) -> Option<u8> {
    rig.engine
        .snapshot()
        .server
        .devices
        .first()
        .and_then(|device| device.tally_no)
}

/// 같은 IP의 탈리가 다시 붙거나 앱이 번호를 바꿨다고 알리면 번호를 '모름'으로 하고 다시 읽는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tally_number_is_read_again_after_reconnect_and_when_told_it_changed() {
    let (rig, page) = rig_with_number_page(5, false).await;
    let ip = Ipv4Addr::LOCALHOST;
    wait_until(6 * SEC, || known_number(&rig) == Some(5))
        .await
        .expect("탈리 번호가 읽혀야 한다");

    // (1) 다시 붙는다: 방금 읽었어도(예전에는 60초 동안 다시 읽지 않았다) 새 번호를 읽는다.
    page.set(7);
    let mut events = rig.engine.subscribe();
    rig.tallies[0].restart();
    // 이벤트는 기한 안에 받아서 순서를 본다: 알던 번호를 버림 → 새 번호를 읽음.
    let seen = events_until(
        &mut events,
        6 * SEC,
        &Event::TallyNumberLearned { ip, tally_no: 7 },
    )
    .await;
    assert!(
        seen.contains(&Event::TallyNumberForgotten { ip }),
        "알던 번호를 버렸다는 이벤트가 먼저 와야 한다: {seen:?}"
    );
    assert_eq!(
        known_number(&rig),
        Some(7),
        "이벤트를 본 때 목록은 이미 새 번호다"
    );

    // (2) 앱이 번호를 바꿨다고 알린다: 다시 붙지 않아도, 기다리지 않고 바로 읽는다.
    page.set(9);
    let requests = page.requests();
    assert!(rig.engine.tally_number_changed(ip, None));
    // 알림이 돌아온 뒤에는 옛 번호(7)가 보이지 않는다. 다시 읽기는 바로 나가므로, 아직 읽기 전이면 '모름'이고
    // 이미 읽었으면 새 번호다.
    let after = known_number(&rig);
    assert!(
        after.is_none() || after == Some(9),
        "옛 번호가 남았다: {after:?}"
    );
    let seen = events_until(
        &mut events,
        2 * SEC,
        &Event::TallyNumberLearned { ip, tally_no: 9 },
    )
    .await;
    assert!(
        seen.contains(&Event::TallyNumberForgotten { ip }),
        "알림 → 버림 → 읽음 순서: {seen:?}"
    );
    assert_eq!(known_number(&rig), Some(9));
    assert_eq!(page.requests(), requests + 1, "요청은 한 번");

    // (3) 아는 번호로 '불 켜 보기'를 탈리(IP)로 시작한다. 번호를 다시 읽게 되면 그 자리에서 끝난다.
    let started = rig.engine.identify_start(TallyPick::Ip(ip)).unwrap();
    assert_eq!((started.tally_no, started.same_number), (9, 1));
    page.set(10);
    assert!(rig.engine.tally_number_changed(ip, Some(10)));
    // 알림이 돌아온 직후 그 탈리(IP)로 시작하면: 아직 다시 읽기 전이면 거부, 읽은 뒤면 새 번호다. 옛 번호(9)로
    // 시작되는 일은 없다.
    match rig.engine.identify_start(TallyPick::Ip(ip)) {
        Err(EngineError::Identify(IdentifyRefusal::NumberUnknown)) => {}
        Ok(started) => {
            assert_eq!(started.tally_no, 10, "옛 번호로 시작했다");
            rig.engine.identify_stop();
        }
        other => panic!("{other:?}"),
    }
    let snapshot = rig.engine.snapshot();
    assert_eq!(
        snapshot.identify.active, None,
        "다른 칸으로 옮기지 않고 끝낸다"
    );
    assert!(
        matches!(
            snapshot.identify.last.unwrap().reason,
            IdentifyEndReason::NumberChanged | IdentifyEndReason::Stopped
        ),
        "{:?}",
        snapshot.identify.last
    );
    wait_until(SEC, || known_number(&rig) == Some(10))
        .await
        .unwrap();

    // (4) 읽은 번호가 범위 밖(41)이면 켜 볼 수 없다.
    page.set(41);
    assert!(rig.engine.tally_number_changed(ip, Some(41)));
    wait_until(SEC, || known_number(&rig) == Some(41))
        .await
        .unwrap();
    assert_eq!(
        rig.engine.identify_start(TallyPick::Ip(ip)),
        Err(EngineError::Identify(IdentifyRefusal::NumberOutOfRange))
    );
    assert_eq!(
        rig.engine.diag_start(TallyPick::Ip(ip), None, None),
        Err(EngineError::Diag(DiagRefusal::SourceConnected)),
        "ATEM에 연결된 채로는 진단하지 않는다"
    );
    // 번호 읽기는 설정 페이지 GET뿐이고, 탈리의 UDP에는 TlIn만 간다.
    assert_eq!(nonstandard_traffic(&rig.atem, &rig.tallies), None);
}

/// 다시 붙기 시작한 탈리는 Hello 수락을 받은 때부터 옛 번호로 고를 수 없다(R1-03). 탈리 서버는 수락을 밖으로
/// 내보내기 전에 탈리 목록에서 옛 번호를 지운다. Ack는 보내지 않아 새 세션은 초기화 전에 머문다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tally_that_received_the_hello_accept_cannot_be_picked_by_its_old_number() {
    let (rig, _page) = rig_with_number_page(5, false).await;
    let ip = Ipv4Addr::LOCALHOST;
    wait_until(6 * SEC, || known_number(&rig) == Some(5))
        .await
        .expect("탈리 번호가 읽혀야 한다");
    // 지금은 그 탈리(IP)로 5번을 깜빡일 수 있다.
    let started = rig.engine.identify_start(TallyPick::Ip(ip)).unwrap();
    assert_eq!(started.tally_no, 5);
    assert!(rig.engine.identify_stop());

    // 같은 IP의 새 포트에서 Hello만 보내고(탈리가 다시 붙기 시작), 수락이 올 때까지 기다린다.
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket
        .send_to(&atem_proto::hello_request(), rig.server)
        .await
        .unwrap();
    let mut buf = [0u8; 64];
    let (n, _) = tokio::time::timeout(2 * SEC, socket.recv_from(&mut buf))
        .await
        .expect("Hello 수락이 와야 한다")
        .unwrap();
    assert_eq!(
        atem_proto::hello_code(&buf[..n]),
        Some(atem_proto::hello::ACCEPT)
    );
    // 수락을 받은 바로 그때, 목록에는 새 세션이 보이고 옛 번호는 이미 없다.
    assert_eq!(
        rig.engine.identify_start(TallyPick::Ip(ip)),
        Err(EngineError::Identify(IdentifyRefusal::NumberUnknown))
    );
    let device = rig.engine.snapshot().server.devices[0].clone();
    assert_eq!(device.tally_no, None);
    assert!(device.active_sessions >= 1);
    assert_eq!(rig.engine.snapshot().identify.active, None);
}

/// 송출 중인 탈리에는 번호를 읽는 요청을 보내지 않는다. 미룬 읽기는 송출이 끝나면 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tally_number_is_not_read_while_on_program_and_is_read_once_it_ends() {
    // 가짜 탈리 1번(가짜 ATEM의 처음 상태에서 송출 중). 처음 붙을 때는 알던 번호가 없어 읽는다.
    let (rig, page) = rig_with_number_page(1, false).await;
    let ip = Ipv4Addr::LOCALHOST;
    wait_until(6 * SEC, || known_number(&rig) == Some(1))
        .await
        .expect("탈리 번호가 읽혀야 한다");
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    let requests = page.requests();
    let connections = page.connections();

    // 앱이 번호를 바꿨다고 알려도, 송출 중이면 요청하지 않는다.
    assert!(rig.engine.tally_number_changed(ip, None));
    wait_until(SEC, || known_number(&rig).is_none())
        .await
        .expect("번호는 모름이 된다");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(page.requests(), requests, "송출 중인 탈리에 요청이 갔다");
    assert_eq!(page.connections(), connections, "접속조차 하지 않는다");
    assert_eq!(known_number(&rig), None);

    // 송출 중에 다시 붙어도 요청하지 않는다(접속 뒤 기다리는 1.5초가 지나도).
    rig.tallies[0].restart();
    wait_until(3 * SEC, || {
        rig.tallies[0].view().connects == 2 && rig.tallies[0].light() == PROGRAM
    })
    .await
    .expect("다시 붙어 송출 불을 받아야 한다");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(page.requests(), requests, "송출 중인 탈리에 요청이 갔다");
    assert_eq!(page.connections(), connections, "접속조차 하지 않는다");
    assert_eq!(known_number(&rig), None);

    // 송출이 끝나면 미뤄 둔 읽기가 나간다.
    rig.atem.cut(3, 2).await;
    wait_until(2 * SEC, || known_number(&rig) == Some(1))
        .await
        .expect("송출이 끝나면 번호를 읽어야 한다");
    assert_eq!(page.requests(), requests + 1, "요청은 한 번");
    assert_eq!(nonstandard_traffic(&rig.atem, &rig.tallies), None);
}

/// 번호가 **지금 송출 중인 번호로** 바뀐 탈리에는 읽기 요청을 보내지 않는다(R1-01). 옛 번호(5)만 보면 송출이
/// 아니어서 요청이 나간다. 앱이 알려 준 새 번호(1)도 함께 본다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tally_renumbered_to_a_number_on_program_is_not_read_until_it_ends() {
    // 가짜 탈리는 1번 칸을 보고, 가짜 ATEM의 처음 상태는 1번 송출이다. 설정 페이지의 번호는 5번에서 시작한다.
    let (rig, page) = rig_with_number_page(5, false).await;
    let ip = Ipv4Addr::LOCALHOST;
    wait_until(6 * SEC, || known_number(&rig) == Some(5))
        .await
        .expect("탈리 번호가 읽혀야 한다");
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    assert_eq!(
        rig.engine.snapshot().tally[4],
        0,
        "옛 번호(5)는 송출이 아니다"
    );
    let requests = page.requests();
    let connections = page.connections();

    // 앱이 이 탈리를 5번에서 1번으로 바꿨다고 알린다. 1번은 지금 송출 중이다.
    page.set(1);
    assert!(rig.engine.tally_number_changed(ip, Some(1)));
    assert_eq!(
        known_number(&rig),
        None,
        "새 번호가 송출 중이라 읽기가 나가지 않으므로 모름으로 남는다"
    );
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(
        page.requests(),
        requests,
        "송출 중인 번호로 바뀐 탈리에 요청이 갔다"
    );
    assert_eq!(page.connections(), connections);

    // 설정을 저장한 탈리가 재시작해 다시 붙어도 같다.
    rig.tallies[0].restart();
    wait_until(3 * SEC, || {
        rig.tallies[0].view().connects == 2 && rig.tallies[0].light() == PROGRAM
    })
    .await
    .expect("다시 붙어 송출 불을 받아야 한다");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(
        page.requests(),
        requests,
        "송출 중인 번호로 바뀐 탈리에 요청이 갔다"
    );
    assert_eq!(page.connections(), connections);
    assert_eq!(known_number(&rig), None);

    // 송출이 끝나면 읽어서 새 번호를 확인한다.
    rig.atem.cut(3, 2).await;
    wait_until(2 * SEC, || known_number(&rig) == Some(1))
        .await
        .expect("송출이 끝나면 번호를 읽어야 한다");
    assert_eq!(page.requests(), requests + 1, "요청은 한 번");
    assert_eq!(nonstandard_traffic(&rig.atem, &rig.tallies), None);
}

/// 기본으로 켜져 있는 신호 세기 주기 읽기도 같은 설정 페이지를 읽는다. 송출 중인 탈리에는 보내지 않는다(R1-04).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn signal_poll_leaves_a_tally_on_program_alone() {
    let begun = Instant::now();
    // 신호 세기 읽기를 끄지 않는다. 가짜 탈리 1번은 처음부터 송출 중이다.
    let (rig, page) = rig_with_number_page(1, true).await;
    wait_until(6 * SEC, || known_number(&rig) == Some(1))
        .await
        .expect("탈리 번호가 읽혀야 한다");
    rig.wait_lights(2 * SEC, |no| expected_light(no, 1, 2))
        .await
        .unwrap();
    let requests = page.requests();
    assert_eq!(requests, 1, "접속 뒤의 번호 읽기 한 번");
    // 첫 신호 세기 바퀴는 엔진 시작 5초 뒤다. 그때 이 탈리는 송출 중이다.
    tokio::time::sleep((begun + 7 * SEC).saturating_duration_since(Instant::now())).await;
    assert_eq!(
        page.requests(),
        requests,
        "송출 중인 탈리에 신호 세기 요청이 갔다"
    );
    assert_eq!(page.connections(), requests);
    assert_eq!(rig.engine.snapshot().server.devices[0].signal_dbm, None);

    // 송출이 끝난 뒤의 바퀴에서는 읽는다(주기 읽기가 실제로 돌고 있다는 대조).
    rig.atem.cut(3, 2).await;
    assert_eq!(rig.engine.set_signal_poll(10), 10);
    wait_until(14 * SEC, || {
        rig.engine.snapshot().server.devices[0].signal_dbm == Some(-60)
    })
    .await
    .expect("송출이 끝나면 신호 세기를 읽어야 한다");
    assert_eq!(page.requests(), requests + 1);
}
