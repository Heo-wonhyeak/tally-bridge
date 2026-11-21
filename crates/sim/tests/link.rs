//! 두 대 연동 통합 시험: 가짜 ATEM ↔ 보내는 엔진 ↔ (유실 중계기) ↔ 받는 엔진 ↔ 가짜 탈리.
//!
//! 실제 UDP(루프백)와 실제 타이머로 돈다. 링크 끊김 시험은 기본값(5초)을 그대로 쓴다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tallybridge_engine::{
    AtemState, Engine, EngineError, EngineOptions, LinkProblemCode, LinkState, Snapshot,
};
use tallybridge_sim::fake_atem::{FakeAtem, FakeAtemConfig};
use tallybridge_sim::fake_tally::{FakeTally, FakeTallyConfig};
use tallybridge_sim::hello_only::{carries_no_command, HelloOnlyService};
use tallybridge_sim::link_rig::{source_state, wait_listening, LinkRig, LinkRigConfig};
use tallybridge_sim::rig::{expected_light, sim_engine_options, wait_until};

const READY: Duration = Duration::from_secs(15);

fn lights(program: u16, preview: u16) -> impl Fn(u8) -> u8 {
    move |no| expected_light(no, program, preview)
}

fn source_problem(s: &Snapshot) -> Option<LinkProblemCode> {
    s.link
        .source
        .as_ref()
        .and_then(|src| src.problem.as_ref())
        .map(|p| p.code)
}

fn source_warnings(s: &Snapshot) -> Vec<LinkProblemCode> {
    s.link
        .source
        .as_ref()
        .map(|src| src.warnings.iter().map(|w| w.code).collect())
        .unwrap_or_default()
}

/// 실제 ATEM과 탈리에 새 명령이 가지 않았는지: 가짜 ATEM이 받은 패킷은 표준 Hello와 12바이트
/// 헤더뿐이고, 가짜 탈리가 받은 명령은 `TlIn`뿐이다.
fn assert_no_new_commands(atem: &FakeAtem, tallies: &[FakeTally]) {
    let unexpected = atem.unexpected_packets();
    assert!(
        unexpected.is_empty(),
        "가짜 ATEM이 표준이 아닌 패킷을 받음: {unexpected:02x?}"
    );
    assert!(atem.stats().received > 0, "가짜 ATEM이 아무것도 받지 않음");
    let only_tlin: BTreeSet<String> = ["TlIn".to_string()].into_iter().collect();
    for tally in tallies {
        let commands = tally.view().commands;
        assert!(
            commands.is_empty() || commands == only_tlin,
            "탈리 {}번이 TlIn 밖의 명령을 받음: {commands:?}",
            tally.tally_no()
        );
    }
}

/// '이 PC에서 보내기'를 켠 엔진 옵션(보내는 쪽).
fn sender_options() -> EngineOptions {
    EngineOptions {
        link_send: Some(true),
        ..sim_engine_options()
    }
}

/// 루프백에서 아무것도 받지 않는 UDP 주소.
/// 아무도 답하지 않는 주소. 소켓을 쥔 채 읽지도 답하지도 않는다(돌려준 소켓을 시험 끝까지 들고 있어야 한다).
/// 예전에는 빈 포트를 잠깐 열었다 닫고 주소만 돌려줘, 그 사이 병렬로 도는 다른 시험의 가짜 ATEM·서비스가 같은
/// 포트를 가져가 답하면 '무응답' 대신 'TallyBridge 아님'이 되는 경합이 있었다(revision 22, 110회 반복 중 1회).
fn silent_addr() -> (SocketAddr, std::net::UdpSocket) {
    let held = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap();
    (addr, held)
}

/// 탈리가 접속해 실제 `TlIn`을 받았는지(불 0이 '아직 아무것도 못 받음'과 구분되게 한다).
fn got_tlin(tally: &FakeTally) -> bool {
    let view = tally.view();
    view.connected && !view.flags.is_empty()
}

/// 시뮬레이터 전용 검색 후보(ATEM 하나). mDNS는 켜지 않고 아무 데도 접속하지 않는다.
fn seeded_candidate(ip: std::net::Ipv4Addr) -> tallybridge_engine::AtemCandidate {
    tallybridge_engine::AtemCandidate {
        name: "ATEM Constellation HD".into(),
        ip,
        port: 9910,
        services: vec!["_switcher_ctrl._udp".into()],
        host: None,
    }
}

async fn engine(options: EngineOptions) -> (Engine, SocketAddr, SocketAddr) {
    let engine = Engine::start(options).unwrap();
    let (server, link) = wait_listening(&engine).await.unwrap();
    (engine, server, link)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relays_state_through_two_bridges() {
    let rig = LinkRig::start(LinkRigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    for (program, preview) in [(3, 4), (4, 1), (2, 2)] {
        rig.atem.cut(program, preview).await;
        rig.wait_lights(Duration::from_secs(3), lights(program, preview))
            .await
            .unwrap();
    }

    let receiver = rig.receiver.snapshot();
    let source = receiver.link.source.clone().unwrap();
    assert_eq!(source.state, LinkState::Connected);
    assert_eq!(
        source.product_name.as_deref(),
        Some("ATEM Television Studio HD8 ISO")
    );
    assert_eq!(source.input_count, Some(8));
    assert!(source.atem_connected);
    assert!(source.peer.is_some());
    assert!(source.warnings.is_empty(), "{:?}", source.warnings);
    assert_eq!(
        receiver.atem.state,
        AtemState::Idle,
        "받는 쪽은 ATEM에 붙지 않는다"
    );
    assert_eq!(receiver.mapping.profile_key, None);

    // 보내는 쪽 화면: 받는 PC 1대와 그 PC의 탈리 4대. 보내는 PC 자신에게는 탈리가 없다.
    let reported = wait_until(Duration::from_secs(3), || {
        let s = rig.sender.snapshot();
        s.link.receivers.len() == 1 && s.link.receivers[0].tally_count == 4
    })
    .await;
    assert!(
        reported.is_some(),
        "{:?}",
        rig.sender.snapshot().link.receivers
    );
    let sender = rig.sender.snapshot();
    assert_eq!(sender.link.receivers[0].name, receiver.link.name);
    assert!(sender.server.devices.iter().all(|d| d.active_sessions == 0));
    assert_eq!(
        sender.server.clients.len(),
        0,
        "받는 PC는 보내는 쪽 탈리 세션이 아니다"
    );

    assert_no_new_commands(&rig.atem, &rig.tallies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mapping_is_applied_once_on_the_sender() {
    let rig = LinkRig::start(LinkRigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();

    // 받는 엔진이 예전에 다른 ATEM에서 쓰던 매핑(탈리 1 ← 입력 2, 탈리 2 ← 입력 1)을 쥐고 있게 한다.
    let other = FakeAtem::start(FakeAtemConfig {
        product_name: "ATEM Constellation HD".into(),
        inputs: 8,
        ..FakeAtemConfig::default()
    })
    .await
    .unwrap();
    rig.receiver.connect(&other.addr().to_string()).unwrap();
    wait_until(Duration::from_secs(5), || {
        rig.receiver.snapshot().atem.state == AtemState::Connected
    })
    .await
    .unwrap();
    rig.receiver.set_mapping_entry(1, 2).unwrap();
    rig.receiver.set_mapping_entry(2, 1).unwrap();
    assert!(!rig.receiver.snapshot().mapping.identity);
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    rig.wait_ready(READY).await.unwrap();

    // 보내는 쪽 매핑: 탈리 1 ← 입력 3, 탈리 3 ← 입력 1.
    rig.sender.set_mapping_entry(1, 3).unwrap();
    rig.sender.set_mapping_entry(3, 1).unwrap();
    rig.atem.cut(3, 1).await;
    // 입력 3 = PGM, 입력 1 = PVW → 탈리 1 = PGM, 탈리 3 = PVW, 2·4 = 꺼짐.
    let once = |no: u8| match no {
        1 => 1,
        3 => 2,
        _ => 0,
    };
    rig.wait_lights(Duration::from_secs(3), once).await.unwrap();
    // 잠깐 더 지켜봐도 그대로다(받는 쪽이 매핑을 다시 적용하지 않는다).
    tokio::time::sleep(Duration::from_millis(500)).await;
    // 불은 상태 본문(표)보다 먼저 바뀌므로 불과 받는 쪽 표를 함께 기다린다.
    let applied =
        wait_until(Duration::from_secs(2), || {
            rig.lights_are(once)
                && rig.receiver.snapshot().link.source.is_some_and(|src| {
                    src.table.first() == Some(&3) && src.table.get(2) == Some(&1)
                })
        })
        .await;
    assert!(
        applied.is_some(),
        "{:?}",
        rig.receiver.snapshot().link.source
    );
    assert_eq!(
        rig.receiver.set_mapping_entry(1, 5),
        Err(EngineError::MappingLocked)
    );
    assert_eq!(
        rig.receiver.reset_mapping(),
        Err(EngineError::MappingLocked)
    );
    assert_no_new_commands(&rig.atem, &rig.tallies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn link_silence_turns_lights_off_after_five_seconds_and_reconnects() {
    let rig = LinkRig::start(LinkRigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(2, 3).await;
    rig.wait_lights(Duration::from_secs(3), lights(2, 3))
        .await
        .unwrap();

    rig.proxy.set_blocked(true);
    let blocked_at = Instant::now();
    rig.wait_dark(Duration::from_secs(9)).await.unwrap();
    let dark_after = blocked_at.elapsed();
    println!("링크 끊김 → 받는 쪽 소등: {dark_after:?}");
    assert!(dark_after >= Duration::from_millis(4500), "{dark_after:?}");
    assert!(dark_after <= Duration::from_millis(6500), "{dark_after:?}");
    assert!(
        rig.tallies.iter().all(|t| t.view().connected),
        "탈리 접속은 유지(모두 끈 상태)"
    );
    // 엔진은 소등을 먼저 하고 받기 상태를 그다음에 게시한다: 두 조건을 같은 제한 시간 안에서 함께 기다린다.
    let lost = wait_until(Duration::from_secs(2), || {
        let s = rig.receiver.snapshot();
        rig.lights_are(|_| 0)
            && source_state(&s) == Some(LinkState::Reconnecting)
            && source_problem(&s) == Some(LinkProblemCode::LinkLost)
    })
    .await;
    assert!(lost.is_some(), "{:?}", rig.receiver.snapshot().link.source);

    rig.proxy.set_blocked(false);
    let back = rig
        .wait_lights(Duration::from_secs(8), lights(2, 3))
        .await
        .unwrap();
    println!("링크 복구 → 다시 켜짐: {back:?}");
    // 불을 먼저 바꾸고 상태(연결됨)를 그다음에 게시하므로 함께 기다린다.
    let connected = wait_until(Duration::from_secs(2), || {
        let s = rig.receiver.snapshot();
        rig.lights_are(lights(2, 3))
            && source_state(&s) == Some(LinkState::Connected)
            && s.link
                .source
                .as_ref()
                .is_some_and(|src| src.reconnect_count >= 1)
    })
    .await;
    assert!(
        connected.is_some(),
        "{:?}",
        rig.receiver.snapshot().link.source
    );
    assert_no_new_commands(&rig.atem, &rig.tallies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sender_losing_atem_turns_receiver_off_immediately() {
    let mut cfg = LinkRigConfig::new(4, 8);
    cfg.sender.timings.atem_timeout = Duration::from_millis(1500);
    let rig = LinkRig::start(cfg).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();

    // ATEM 전원이 꺼진다: 보내는 쪽이 끊김을 판정하는 순간 받는 쪽도 꺼져야 한다(마지막 불 유지 금지).
    rig.atem.set_online(false);
    let sender_dark = wait_until(Duration::from_secs(4), || {
        rig.sender.tally().iter().all(|f| *f == 0)
    })
    .await
    .unwrap();
    let marked = Instant::now();
    rig.wait_dark(Duration::from_secs(2)).await.unwrap();
    let gap = marked.elapsed();
    println!("보내는 쪽 소등 {sender_dark:?} 뒤 받는 쪽 소등까지 {gap:?}");
    assert!(gap < Duration::from_millis(300), "{gap:?}");
    let warned = wait_until(Duration::from_secs(1), || {
        source_warnings(&rig.receiver.snapshot()).contains(&LinkProblemCode::PeerAtemLost)
    })
    .await;
    assert!(
        warned.is_some(),
        "{:?}",
        source_warnings(&rig.receiver.snapshot())
    );

    // ATEM이 돌아오면 다시 켜진다.
    rig.atem.set_online(true);
    rig.wait_lights(Duration::from_secs(8), lights(1, 2))
        .await
        .unwrap();

    // 보내는 쪽에서 연결 끊기를 누르면 바로 꺼지고 "ATEM 없음"(방향 반대 가능) 경고가 뜬다.
    rig.sender.disconnect();
    let marked = Instant::now();
    rig.wait_dark(Duration::from_secs(2)).await.unwrap();
    let gap = marked.elapsed();
    println!("보내는 쪽 연결 끊기 → 받는 쪽 소등 {gap:?}");
    assert!(gap < Duration::from_millis(300), "{gap:?}");
    let warned = wait_until(Duration::from_secs(1), || {
        source_warnings(&rig.receiver.snapshot()).contains(&LinkProblemCode::PeerNoAtem)
    })
    .await;
    assert!(warned.is_some());
    assert_no_new_commands(&rig.atem, &rig.tallies);
}

async fn lossy_run(loss: f64, seed: u64) {
    let mut cfg = LinkRigConfig::new(4, 8).with_loss(loss);
    cfg.atem.seed = seed;
    let rig = LinkRig::start(cfg).await.unwrap();
    rig.wait_ready(Duration::from_secs(40)).await.unwrap();
    let mut slow = Vec::new();
    for change in 0..20u16 {
        let program = change % 8 + 1;
        let preview = (change + 3) % 8 + 1;
        let sent = Instant::now();
        rig.atem.cut(program, preview).await;
        let arrived = rig
            .wait_lights(Duration::from_secs(10), lights(program, preview))
            .await;
        assert!(
            arrived.is_ok(),
            "유실 {loss}: 변경 {change} 미도착: {arrived:?}"
        );
        slow.push(sent.elapsed());
    }
    slow.sort();
    println!(
        "유실 {loss}: 변경 20회 모두 도착, 중앙값 {:?}, 최대 {:?}, 중계기 (넘김, 버림) = {:?}",
        slow[slow.len() / 2],
        slow[slow.len() - 1],
        rig.proxy.counts()
    );
    // 유실 중 다시 붙었으면 불을 먼저 켜고 상태를 그다음에 게시하므로 함께 기다린다.
    let connected = wait_until(Duration::from_secs(5), || {
        source_state(&rig.receiver.snapshot()) == Some(LinkState::Connected)
    })
    .await;
    assert!(
        connected.is_some(),
        "{:?}",
        rig.receiver.snapshot().link.source
    );
    assert_no_new_commands(&rig.atem, &rig.tallies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn survives_ten_percent_loss_on_every_hop() {
    lossy_run(0.1, 11).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn survives_thirty_percent_loss_on_every_hop() {
    lossy_run(0.3, 13).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b1_sender_without_atem_is_flagged_as_possibly_reversed() {
    // B1 조합: 보내는 쪽에 ATEM이 없고 받는 쪽(탈리 쪽)에서는 ATEM이 보인다 → 방향이 반대일 수 있다.
    // 받는 쪽에만 검색 후보를 넣는다(시뮬레이터 전용, 아무 데도 접속하지 않음). 대조군으로 ATEM이 안 보이는 받는
    // PC도 붙여, 보내는 쪽이 받은 보고(sees_atem)가 실제 받는 쪽 상태를 따른다는 것을 확인한다.
    let (sender, _, sender_link) = engine(sender_options()).await;
    let (receiver, receiver_server, _) = engine(EngineOptions {
        discovery_seed: vec![seeded_candidate(std::net::Ipv4Addr::new(192, 0, 2, 50))],
        link_name: Some("비전홀 윈도우 PC".into()),
        ..sim_engine_options()
    })
    .await;
    let (plain, _, _) = engine(EngineOptions {
        link_name: Some("로비 PC".into()),
        ..sim_engine_options()
    })
    .await;
    let tally = FakeTally::spawn(0, FakeTallyConfig::new(receiver_server, 1), None);
    receiver.connect_link(&sender_link.to_string()).unwrap();
    plain.connect_link(&sender_link.to_string()).unwrap();
    let receiver_name = receiver.snapshot().link.name;
    let plain_name = plain.snapshot().link.name;
    let reports = |s: &Snapshot, name: &str| {
        s.link
            .receivers
            .iter()
            .find(|r| r.name == name)
            .map(|r| (r.reported, r.sees_atem))
    };
    // 받는 쪽 후보·경고, 보내는 쪽 "ATEM 없음", 보내는 쪽이 받은 최신 보고(두 PC)를 같은 제한 시간 안에서 함께 기다린다.
    let flagged = wait_until(Duration::from_secs(8), || {
        let s = receiver.snapshot();
        let sender_view = sender.snapshot();
        !s.discovery.candidates.is_empty()
            && source_state(&s) == Some(LinkState::Connected)
            && source_warnings(&s).contains(&LinkProblemCode::PeerNoAtem)
            && sender_view.atem.target.is_none()
            && reports(&sender_view, &receiver_name) == Some((true, true))
            && reports(&sender_view, &plain_name) == Some((true, false))
    })
    .await;
    assert!(
        flagged.is_some(),
        "{:?} / {:?}",
        receiver.snapshot().link.source,
        sender.snapshot().link.receivers
    );
    // 탈리는 접속해 실제 TlIn을 받았고, ATEM이 없는 출처라 꺼져 있다(그 뒤로도 켜지지 않는다: 부재 확인 창).
    let dark = wait_until(Duration::from_secs(3), || {
        got_tlin(&tally) && tally.light() == 0
    })
    .await;
    assert!(dark.is_some(), "{:?}", tally.view());
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(got_tlin(&tally));
    assert_eq!(tally.light(), 0, "ATEM이 없는 출처에서는 모두 꺼짐");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b2_chains_and_loops_are_refused() {
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (a, _, a_link) = engine(sender_options()).await;
    let (b, _, b_link) = engine(sender_options()).await;
    let (c, c_server, _) = engine(sim_engine_options()).await;
    let c_tally = FakeTally::spawn(0, FakeTallyConfig::new(c_server, 1), None);
    a.connect(&atem.addr().to_string()).unwrap();
    b.connect_link(&a_link.to_string()).unwrap();
    // B가 A에서 받는 중이고, A의 ATEM 동기화까지 끝나 1번 탈리에 실제 PGM을 받았다(두 조건을 함께 기다린 뒤 C를
    // 시도한다: 링크는 ATEM 동기화 전 소등 상태 한 건으로도 연결됨이 된다).
    let lit = wait_until(Duration::from_secs(8), || {
        source_state(&b.snapshot()) == Some(LinkState::Connected) && b.tally()[0] == 1
    })
    .await;
    assert!(
        lit.is_some(),
        "{:?} / {:?}",
        b.snapshot().link.source,
        b.tally()
    );

    // 받는 중인 B는 출처가 될 수 없다(연쇄).
    c.connect_link(&b_link.to_string()).unwrap();
    // C는 스스로 거절하고 바로 게시하고, B의 거절 기록은 C의 통지를 받아 게시된다: 양쪽을 함께 기다린다.
    let refused = wait_until(Duration::from_secs(5), || {
        let s = c.snapshot();
        source_state(&s) == Some(LinkState::Refused)
            && source_problem(&s) == Some(LinkProblemCode::PeerReceiving)
            && b.snapshot()
                .link
                .refusals
                .iter()
                .any(|r| r.code == LinkProblemCode::PeerReceiving)
    })
    .await;
    assert!(
        refused.is_some(),
        "{:?} / {:?}",
        c.snapshot().link.source,
        b.snapshot().link.refusals
    );
    // C의 탈리는 접속해 실제 TlIn을 받았지만, 거절된 연쇄 출처의 불(입력 1 송출 중)은 켜지지 않는다.
    assert_eq!(b.tally()[0], 1, "연쇄 출처 B는 불을 받고 있다(대조)");
    let dark = wait_until(Duration::from_secs(3), || {
        got_tlin(&c_tally) && c_tally.light() == 0
    })
    .await;
    assert!(dark.is_some(), "{:?}", c_tally.view());

    // A가 B에서 받으려 하면(서로 받기) 바로 거절하고 A의 ATEM 연결은 그대로다.
    assert_eq!(
        a.connect_link(&b_link.to_string()),
        Err(EngineError::LinkLoop("127.0.0.1".into()))
    );
    assert!(a.snapshot().atem.target.is_some());
    assert!(a.snapshot().link.source.is_none());
    assert_eq!(source_state(&b.snapshot()), Some(LinkState::Connected));
    assert_eq!(atem.unexpected_packets(), Vec::<Vec<u8>>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b3_atem_address_is_recognised_without_sending_anything_to_it() {
    // 이 PC가 예전에 연결했던 ATEM의 주소를 '다른 TallyBridge에서 받기'에 넣는다.
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (receiver, receiver_server, _) = engine(sim_engine_options()).await;
    let tally = FakeTally::spawn(0, FakeTallyConfig::new(receiver_server, 1), None);
    receiver.connect(&atem.addr().to_string()).unwrap();
    // 그 ATEM에서 탈리가 실제로 켜진 것을 먼저 본다(뒤의 '꺼짐'이 기본값 0과 구분되게).
    wait_until(Duration::from_secs(5), || {
        receiver.snapshot().atem.state == AtemState::Connected
            && got_tlin(&tally)
            && tally.light() == 1
    })
    .await
    .unwrap();
    let hellos_before = atem.stats().hellos;
    // 9911 자리(연동 포트)에는 아무것도 없다. ATEM의 9910으로는 아무것도 보내지 않는다.
    let (silent, _held) = silent_addr();
    receiver.connect_link(&silent.to_string()).unwrap();
    let found = wait_until(Duration::from_secs(10), || {
        source_problem(&receiver.snapshot()) == Some(LinkProblemCode::LooksLikeAtem)
    })
    .await;
    let s = receiver.snapshot();
    assert!(found.is_some(), "{:?}", s.link.source);
    let problem = s.link.source.unwrap().problem.unwrap();
    assert_eq!(
        problem.product_name.as_deref(),
        Some("ATEM Television Studio HD8 ISO")
    );
    let dark = wait_until(Duration::from_secs(2), || tally.light() == 0).await;
    assert!(dark.is_some(), "받기로 바꾸면 켜져 있던 탈리가 꺼진다");
    assert_eq!(
        atem.stats().hellos,
        hellos_before,
        "받기로 바꾼 뒤 ATEM에는 Hello조차 보내지 않는다"
    );
    assert_eq!(atem.unexpected_packets(), Vec::<Vec<u8>>::new());

    // 모르는 주소: 무응답 + 포트 닫힘 단서.
    let (lonely, _, _) = engine(sim_engine_options()).await;
    let (lonely_addr, _lonely_held) = silent_addr();
    lonely.connect_link(&lonely_addr.to_string()).unwrap();
    let silent = wait_until(Duration::from_secs(10), || {
        source_problem(&lonely.snapshot()) == Some(LinkProblemCode::NoAnswer)
    })
    .await;
    let s = lonely.snapshot();
    assert!(silent.is_some(), "{:?}", s.link.source);
    let problem = s.link.source.unwrap().problem.unwrap();
    assert!(!problem.not_tailscale, "루프백은 이 PC다");
    println!("무응답 단서: 포트 닫힘 응답 {}", problem.refused);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b3_other_network_lan_address_is_hinted() {
    // 시뮬레이터 전용 옵션으로 이 PC 주소(루프백)를 "이 PC 네트워크가 아님"으로 본다. 패킷은 밖으로 나가지 않는다.
    let options = EngineOptions {
        link_foreign_addrs: vec![std::net::Ipv4Addr::LOCALHOST],
        ..sim_engine_options()
    };
    let (receiver, _, _) = engine(options).await;
    let (silent, _held) = silent_addr();
    receiver.connect_link(&silent.to_string()).unwrap();
    let hinted = wait_until(Duration::from_secs(10), || {
        receiver
            .snapshot()
            .link
            .source
            .and_then(|src| src.problem)
            .is_some_and(|p| p.code == LinkProblemCode::NoAnswer && p.not_tailscale)
    })
    .await;
    assert!(hinted.is_some(), "{:?}", receiver.snapshot().link.source);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b4_tallies_on_the_sender_are_reported_to_both_sides() {
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    // 탈리 한 대가 잘못해서 보내는 PC에 붙었다.
    let sender_server = SocketAddr::from(([127, 0, 0, 1], rig.sender.snapshot().server.port));
    let stray = FakeTally::spawn(9, FakeTallyConfig::new(sender_server, 5), None);
    // 받는 쪽 경고와 보내는 쪽 탈리 세션은 각 엔진이 따로 게시하므로 함께 기다린다.
    let warned = wait_until(Duration::from_secs(5), || {
        rig.receiver.snapshot().link.source.is_some_and(|src| {
            src.warnings
                .iter()
                .any(|w| w.code == LinkProblemCode::PeerHasTallies && w.count == Some(1))
        }) && rig
            .sender
            .snapshot()
            .server
            .devices
            .iter()
            .filter(|d| d.active_sessions > 0)
            .count()
            == 1
    })
    .await;
    assert!(
        warned.is_some(),
        "{:?} / {:?}",
        source_warnings(&rig.receiver.snapshot()),
        rig.sender.snapshot().server.devices
    );
    // 보내는 쪽의 "탈리 미접속" 판단은 받는 PC가 보고한 정보로 한다.
    let reported = wait_until(Duration::from_secs(3), || {
        rig.sender
            .snapshot()
            .link
            .receivers
            .first()
            .is_some_and(|r| r.reported && r.tally_count == 2)
    })
    .await;
    // 받는 PC가 보고한 2대만 센다. 보내는 PC에 잘못 붙은 탈리(5번)는 들어가지 않는다(3대가 아님).
    assert!(
        reported.is_some(),
        "{:?}",
        rig.sender.snapshot().link.receivers
    );
    drop(stray);
    // 받는 쪽 탈리가 0대인 경우: 받는 PC가 0대로 보고한다.
    for tally in &rig.tallies {
        tally.set_power(false);
    }
    let zero = wait_until(Duration::from_secs(8), || {
        rig.sender
            .snapshot()
            .link
            .receivers
            .first()
            .is_some_and(|r| r.reported && r.tally_count == 0 && r.tally_unknown == 0)
    })
    .await;
    assert!(zero.is_some(), "{:?}", rig.sender.snapshot().link.receivers);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b5_two_receivers_are_allowed_with_a_warning() {
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let (second, second_server, _) = engine(sim_engine_options()).await;
    let tally = FakeTally::spawn(0, FakeTallyConfig::new(second_server, 1), None);
    second.connect_link(&rig.sender_link.to_string()).unwrap();
    let both = wait_until(Duration::from_secs(5), || {
        let many = |s: &Snapshot| {
            s.link.source.as_ref().is_some_and(|src| {
                src.warnings
                    .iter()
                    .any(|w| w.code == LinkProblemCode::ManyReceivers && w.count == Some(2))
            })
        };
        rig.sender.snapshot().link.receivers.len() == 2
            && many(&rig.receiver.snapshot())
            && many(&second.snapshot())
    })
    .await;
    assert!(both.is_some(), "{:?}", rig.sender.snapshot().link.receivers);
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    assert!(wait_until(Duration::from_secs(3), || tally.light() == 1)
        .await
        .is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b6_version_range_is_enforced_and_mismatch_is_warned() {
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    // 연동 프로토콜 범위가 맞지 않는 보내는 쪽: 거절.
    let mut newer = sim_engine_options();
    newer.link_proto_version = 4;
    newer.link_min_peer_proto = 4;
    newer.link_app_version = "0.3.0".into();
    newer.link_send = Some(true);
    let (incompatible, _, incompatible_link) = engine(newer).await;
    incompatible.connect(&atem.addr().to_string()).unwrap();
    let (receiver, receiver_server, _) = engine(sim_engine_options()).await;
    let tally = FakeTally::spawn(0, FakeTallyConfig::new(receiver_server, 1), None);
    receiver
        .connect_link(&incompatible_link.to_string())
        .unwrap();
    // 받는 쪽 거절 안내와 보내는 쪽 거절 기록을 함께 기다린다.
    let refused = wait_until(Duration::from_secs(5), || {
        source_problem(&receiver.snapshot()) == Some(LinkProblemCode::VersionIncompatible)
            && incompatible
                .snapshot()
                .link
                .refusals
                .iter()
                .any(|r| r.code == LinkProblemCode::VersionIncompatible)
    })
    .await;
    assert!(
        refused.is_some(),
        "{:?} / {:?}",
        receiver.snapshot().link.source,
        incompatible.snapshot().link.refusals
    );
    let problem = receiver.snapshot().link.source.unwrap().problem.unwrap();
    assert_eq!(problem.peer_version.as_deref(), Some("0.3.0"));
    // 탈리는 접속해 TlIn을 받았지만 거절된 출처(입력 1 송출 중)의 불은 켜지지 않는다.
    let dark = wait_until(Duration::from_secs(3), || {
        got_tlin(&tally) && tally.light() == 0
    })
    .await;
    assert!(dark.is_some(), "{:?}", tally.view());

    // 반대 방향: 받는 쪽이 새 버전(범위 밖)이고 보내는 쪽이 지금 버전이어도 거절된다.
    let normal_atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (normal, _, normal_link) = engine(sender_options()).await;
    normal.connect(&normal_atem.addr().to_string()).unwrap();
    let mut newer_receiver = sim_engine_options();
    newer_receiver.link_proto_version = 4;
    newer_receiver.link_min_peer_proto = 4;
    newer_receiver.link_app_version = "0.3.0".into();
    let (newer_rx, _, _) = engine(newer_receiver).await;
    newer_rx.connect_link(&normal_link.to_string()).unwrap();
    let reverse = wait_until(Duration::from_secs(5), || {
        source_problem(&newer_rx.snapshot()) == Some(LinkProblemCode::VersionIncompatible)
            && normal
                .snapshot()
                .link
                .refusals
                .iter()
                .any(|r| r.code == LinkProblemCode::VersionIncompatible)
            && normal.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(
        reverse.is_some(),
        "{:?} / {:?}",
        newer_rx.snapshot().link.source,
        normal.snapshot().link.refusals
    );

    // 범위는 맞고 앱 버전만 다른 보내는 쪽: 연결하고 양쪽에 경고.
    let mut patch = sender_options();
    patch.link_app_version = "0.1.9".into();
    let (sender, _, sender_link) = engine(patch).await;
    sender.connect(&atem.addr().to_string()).unwrap();
    receiver.connect_link(&sender_link.to_string()).unwrap();
    // 받는 쪽 경고와 보내는 쪽 목록(첫 상태를 보낸 뒤 게시)을 함께 기다린다. 빈 목록을 인덱싱하지 않는다.
    let warned = wait_until(Duration::from_secs(5), || {
        let s = receiver.snapshot();
        source_state(&s) == Some(LinkState::Connected)
            && source_warnings(&s).contains(&LinkProblemCode::VersionMismatch)
            && sender
                .snapshot()
                .link
                .receivers
                .first()
                .is_some_and(|r| r.version_mismatch)
    })
    .await;
    assert!(
        warned.is_some(),
        "{:?} / {:?}",
        receiver.snapshot().link.source,
        sender.snapshot().link.receivers
    );
    // 범위가 맞으면 실제로 중계된다(앞의 '꺼짐'과 대조).
    let lit = wait_until(Duration::from_secs(3), || tally.light() == 1).await;
    assert!(lit.is_some(), "{:?}", tally.view());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b7_own_address_is_refused() {
    let (engine, _, link) = engine(sim_engine_options()).await;
    assert_eq!(
        engine.connect_link(&link.to_string()),
        Err(EngineError::LinkSelfAddress("127.0.0.1".into()))
    );
    assert!(engine.snapshot().link.source.is_none());
    assert!(matches!(
        engine.connect_link("127.0.0.1:9910"),
        Err(EngineError::InvalidLinkAddress(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kicked_receiver_goes_dark_and_stays_stopped() {
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    let receiver = rig.sender.snapshot().link.receivers[0].clone();
    let request = rig
        .sender
        .kick_link_receiver(receiver.ip, receiver.port)
        .unwrap();
    rig.wait_dark(Duration::from_secs(1)).await.unwrap();
    // R19-01: 공개 끊기 경로도 조회한 행의 설치 번호를 서버까지 싣고, 결과는 돌려받은 요청 번호로 찾는다.
    // (소등은 받는 쪽 게시, 결과 기록은 보내는 쪽 게시이므로 결과도 같은 방식으로 기다린다.)
    let found = wait_until(Duration::from_secs(1), || {
        rig.sender
            .snapshot()
            .link
            .kicks
            .iter()
            .any(|k| k.request == request)
    })
    .await;
    assert!(found.is_some(), "{:?}", rig.sender.snapshot().link.kicks);
    let row = rig
        .sender
        .snapshot()
        .link
        .kicks
        .into_iter()
        .find(|k| k.request == request)
        .expect("요청 번호로 결과를 찾는다");
    assert_eq!(row.install, receiver.install);
    assert_eq!(row.result, tallybridge_engine::KickOutcome::Kicked);
    let stopped = wait_until(Duration::from_secs(2), || {
        let s = rig.receiver.snapshot();
        source_state(&s) == Some(LinkState::Stopped)
            && source_problem(&s) == Some(LinkProblemCode::Kicked)
    })
    .await;
    assert!(
        stopped.is_some(),
        "{:?}",
        rig.receiver.snapshot().link.source
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        source_state(&rig.receiver.snapshot()),
        Some(LinkState::Stopped)
    );
    assert!(rig.sender.snapshot().link.receivers.is_empty());
    assert!(rig
        .sender
        .kick_link_receiver(receiver.ip, receiver.port)
        .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_back_to_a_local_atem_ends_receiving() {
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    // 20ch로 돌아가기: 받는 PC가 자기 네트워크의 ATEM에 바로 연결한다.
    let local = FakeAtem::start(FakeAtemConfig {
        product_name: "ATEM Constellation HD".into(),
        inputs: 20,
        ..FakeAtemConfig::default()
    })
    .await
    .unwrap();
    local.cut(2, 1).await;
    rig.receiver.connect(&local.addr().to_string()).unwrap();
    // 불과 ATEM 연결 상태를 같은 제한 시간 안에서 함께 기다린다.
    let switched = wait_until(Duration::from_secs(5), || {
        let s = rig.receiver.snapshot();
        rig.lights_are(lights(2, 1))
            && s.link.source.is_none()
            && s.atem.state == AtemState::Connected
    })
    .await;
    assert!(switched.is_some(), "{:?}", rig.receiver.snapshot().atem);
    // 보내는 쪽은 바로(끊음 패킷으로) 목록에서 뺀다.
    let gone = wait_until(Duration::from_secs(2), || {
        rig.sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(gone.is_some());
    // 보내는 쪽 ATEM이 바뀌어도 받는 쪽은 따라가지 않는다.
    rig.atem.cut(5, 6).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.wait_lights(Duration::from_millis(50), lights(2, 1))
        .await
        .unwrap();
    assert_no_new_commands(&local, &rig.tallies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acks_alone_do_not_keep_lights_on() {
    // 상태 패킷만 끊기고 Ack(받는 쪽 보고에 대한 확인)는 계속 오가도 5초 뒤 모두 꺼진다.
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    rig.proxy.set_drop_state(true);
    let started = Instant::now();
    rig.wait_dark(Duration::from_secs(9)).await.unwrap();
    let dark_after = started.elapsed();
    println!("상태 패킷만 막힘 → 받는 쪽 소등: {dark_after:?}");
    assert!(dark_after >= Duration::from_millis(4500), "{dark_after:?}");
    assert!(dark_after <= Duration::from_millis(6500), "{dark_after:?}");
    rig.proxy.set_drop_state(false);
    rig.wait_lights(Duration::from_secs(8), lights(1, 2))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plain_atem_client_on_the_link_port_gets_no_app_commands() {
    // 표준 ATEM 클라이언트(탈리 펌웨어 흉내)가 연동 포트로 붙어도 TallyBridge 명령은 하나도 받지 않는다.
    let (_sender, _, sender_link) = engine(sender_options()).await;
    let stray = FakeTally::spawn(0, FakeTallyConfig::new(sender_link, 1), None);
    let connected = wait_until(Duration::from_secs(3), || stray.view().connected).await;
    assert!(connected.is_some(), "표준 Hello 수락은 받는다");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let view = stray.view();
    assert!(view.commands.is_empty(), "받은 명령: {:?}", view.commands);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn loop_through_another_address_is_not_reverted_and_offers_the_previous_atem() {
    // A의 ATEM을 B가 받는 중에, A에서 B를 다른 주소(중계기)로 넣는다. B가 거절(순환)해도 A는 저절로 되돌리지 않고
    // 거절 이유와 '이전 출처로 다시 연결'(마지막으로 연결됐던 ATEM)을 보인다. 사용자가 그 ATEM에 다시 연결하면 B도
    // 다시 받는다.
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    let (_, b_link) = wait_listening(&rig.receiver).await.unwrap();
    let b_proxy = tallybridge_sim::proxy::UdpProxy::start(b_link, 0.0, 5)
        .await
        .unwrap();
    rig.sender
        .connect_link(&b_proxy.addr().to_string())
        .unwrap();
    let refused = wait_until(Duration::from_secs(8), || {
        source_problem(&rig.sender.snapshot()) == Some(LinkProblemCode::Loop)
    })
    .await;
    let s = rig.sender.snapshot();
    assert!(refused.is_some(), "{:?}", s.link.source);
    assert!(s.atem.target.is_none(), "저절로 ATEM으로 되돌리지 않는다");
    let previous = s.link.previous.expect("이전 출처를 보인다");
    assert!(matches!(
        previous.source,
        tallybridge_engine::SourceRef::Atem { .. }
    ));
    // 사용자가 '이전 출처로 다시 연결'을 누른다.
    rig.sender.connect(&rig.atem.addr().to_string()).unwrap();
    let back = wait_until(Duration::from_secs(12), || {
        rig.lights_are(lights(1, 2))
            && source_state(&rig.receiver.snapshot()) == Some(LinkState::Connected)
    })
    .await;
    assert!(back.is_some(), "{:?}", rig.receiver.snapshot().link.source);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_camera_name_arrives_even_when_long() {
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let names: std::collections::BTreeMap<u8, String> = (1..=40u8)
        .map(|n| (n, format!("{n:02}가나다라마바사아자차카타파하")))
        .collect();
    rig.sender.set_link_labels(None, &names);
    let arrived = wait_until(Duration::from_secs(5), || {
        rig.receiver
            .snapshot()
            .link
            .source
            .is_some_and(|src| src.aliases.len() == 40)
    })
    .await;
    let aliases = rig.receiver.snapshot().link.source.unwrap().aliases;
    assert!(arrived.is_some(), "{} 개만 도착", aliases.len());
    assert_eq!(
        aliases.get(&40).map(String::as_str),
        names.get(&40).map(String::as_str)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sender_list_shows_fresh_last_receive_time() {
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let receivers = rig.sender.snapshot().link.receivers;
        assert_eq!(receivers.len(), 1);
        assert!(
            receivers[0].last_recv_age_ms < 1500,
            "마지막 수신 {}ms 전",
            receivers[0].last_recv_age_ms
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sending_must_be_turned_on_by_the_sender() {
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (sender, _, sender_link) = engine(sim_engine_options()).await;
    sender.connect(&atem.addr().to_string()).unwrap();
    let (receiver, _, _) = engine(sim_engine_options()).await;
    receiver.connect_link(&sender_link.to_string()).unwrap();
    // 받는 쪽 문제와 보내는 쪽 거절 기록은 각 엔진이 따로 게시하므로 함께 기다린다.
    let refused = wait_until(Duration::from_secs(5), || {
        source_problem(&receiver.snapshot()) == Some(LinkProblemCode::SendDisabled)
            && sender
                .snapshot()
                .link
                .refusals
                .iter()
                .any(|r| r.code == LinkProblemCode::SendDisabled)
    })
    .await;
    assert!(
        refused.is_some(),
        "{:?} / {:?}",
        receiver.snapshot().link.source,
        sender.snapshot().link.refusals
    );
    assert!(sender.snapshot().link.receivers.is_empty());
    // 보내기를 켜면 다음 재시도(5초)에 붙는다.
    sender.set_link_send(true);
    let connected = wait_until(Duration::from_secs(8), || {
        source_state(&receiver.snapshot()) == Some(LinkState::Connected)
    })
    .await;
    assert!(connected.is_some(), "{:?}", receiver.snapshot().link.source);
    // 끄면 받는 PC는 바로 끊긴다.
    sender.set_link_send(false);
    let dropped = wait_until(Duration::from_secs(2), || {
        source_problem(&receiver.snapshot()) == Some(LinkProblemCode::SendDisabled)
    })
    .await;
    assert!(dropped.is_some(), "{:?}", receiver.snapshot().link.source);
    assert_eq!(atem.unexpected_packets(), Vec::<Vec<u8>>::new());
}

// ---- 송신 게이트: 상대가 TallyBridge라고 밝히기 전에는 TB 명령이 하나도 나가지 않는다 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_hello_only_service_gets_no_app_commands() {
    // 표준 Hello에만 답하는 서비스를 '다른 TallyBridge에서 받기'에 넣는다. 받는 쪽은 자기 TBid도,
    // 출처를 바꿀 때의 TBby도 보내지 않고 "TallyBridge가 아님"으로 알린다.
    let service = HelloOnlyService::start().await.unwrap();
    let (receiver, receiver_server, _) = engine(sim_engine_options()).await;
    let tally = FakeTally::spawn(0, FakeTallyConfig::new(receiver_server, 1), None);
    receiver.connect_link(&service.addr().to_string()).unwrap();
    let named = wait_until(Duration::from_secs(9), || {
        source_problem(&receiver.snapshot()) == Some(LinkProblemCode::NotTallyBridge)
    })
    .await;
    assert!(named.is_some(), "{:?}", receiver.snapshot().link.source);
    println!("TallyBridge 아님 판정까지: {:?}", named.unwrap());
    // 출처를 바꾸고 받기를 끊어도 그 상대에게는 끊음 통지를 보내지 않는다.
    let (silent, _held) = silent_addr();
    receiver.connect_link(&silent.to_string()).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    receiver.disconnect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let received = service.received();
    assert!(!received.is_empty());
    assert!(
        received.iter().all(|p| carries_no_command(p)),
        "명령이 실린 패킷: {:02x?}",
        received
            .iter()
            .filter(|p| !carries_no_command(p))
            .collect::<Vec<_>>()
    );
    assert!(service.commands().is_empty(), "{:?}", service.commands());
    // 탈리는 접속해 TlIn을 받았고(기본값 0과 구분), TallyBridge가 아닌 상대에게서 불을 받지 않았다.
    assert!(got_tlin(&tally), "{:?}", tally.view());
    assert_eq!(tally.light(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_atem_style_service_on_another_port_gets_only_hello_and_acks() {
    // ATEM 방식으로 답하는 서비스(가짜 ATEM)가 9910이 아닌 포트에 있고, 그 주소를 받기에 넣었다.
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (receiver, _, _) = engine(sim_engine_options()).await;
    receiver.connect_link(&atem.addr().to_string()).unwrap();
    let named = wait_until(Duration::from_secs(9), || {
        source_problem(&receiver.snapshot()) == Some(LinkProblemCode::NotTallyBridge)
    })
    .await;
    assert!(named.is_some(), "{:?}", receiver.snapshot().link.source);
    receiver.disconnect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(atem.stats().hellos > 0);
    let unexpected = atem.unexpected_packets();
    assert!(
        unexpected.iter().all(|p| carries_no_command(p)),
        "Hello·Ack 밖의 패킷: {unexpected:02x?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_stray_tally_on_the_link_port_through_send_off_and_role_switch() {
    // 보내는 PC의 연동 포트에 탈리(표준 ATEM 클라이언트)가 잘못 붙어 있는 채로 보내기를 끄고 켜고,
    // 받는 쪽으로 바꿨다가 ATEM으로 돌아온다. 그 탈리는 TB 명령(TBby 포함)을 하나도 받지 않는다.
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let stray = FakeTally::spawn(9, FakeTallyConfig::new(rig.sender_link, 2), None);
    let connected = wait_until(Duration::from_secs(3), || stray.view().connected).await;
    assert!(connected.is_some());

    rig.sender.set_link_send(false);
    let refused = wait_until(Duration::from_secs(5), || {
        source_problem(&rig.receiver.snapshot()) == Some(LinkProblemCode::SendDisabled)
    })
    .await;
    assert!(
        refused.is_some(),
        "{:?}",
        rig.receiver.snapshot().link.source
    );
    rig.sender.set_link_send(true);

    let (other, _, other_link) = engine(sender_options()).await;
    rig.sender.connect_link(&other_link.to_string()).unwrap();
    let receiving = wait_until(Duration::from_secs(5), || {
        source_state(&rig.sender.snapshot()) == Some(LinkState::Connected)
    })
    .await;
    assert!(
        receiving.is_some(),
        "{:?}",
        rig.sender.snapshot().link.source
    );
    rig.sender.connect(&rig.atem.addr().to_string()).unwrap();
    rig.wait_ready(Duration::from_secs(20)).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let view = stray.view();
    assert!(
        view.commands.is_empty(),
        "잘못 붙은 탈리가 받은 명령: {:?}",
        view.commands
    );
    drop(other);
    assert_no_new_commands(&rig.atem, &rig.tallies);
}

// ---- 끊기는 저장되고, 자동 재연결과 사용자가 누른 다시 받기를 구분한다 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kick_during_a_link_outage_holds_until_the_receiver_retries() {
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    let row = rig.sender.snapshot().link.receivers[0].clone();
    // 링크가 끊긴 순간 '끊기'를 누른다. 받는 PC는 끊기 통지(TBby 3번)를 모두 놓친다. 시간 지연에 기대지 않고
    // 서버 처리 결과와 통지 폐기를 직접 확인한다(R23-02와 같은 방식).
    let (byes_passed, byes_dropped) = rig.proxy.bye_counts();
    rig.proxy.set_blocked(true);
    let request = rig.sender.kick_link_receiver(row.ip, row.port).unwrap();
    let processed =
        wait_until(Duration::from_secs(3), || {
            rig.sender.snapshot().link.kicks.iter().any(|k| {
                k.request == request && k.result == tallybridge_engine::KickOutcome::Kicked
            })
        })
        .await;
    assert!(
        processed.is_some(),
        "{:?}",
        rig.sender.snapshot().link.kicks
    );
    let lost = wait_until(Duration::from_secs(3), || {
        rig.proxy.bye_counts().1 >= byes_dropped + 3
    })
    .await;
    assert!(lost.is_some(), "{:?}", rig.proxy.bye_counts());
    assert_eq!(
        rig.proxy.bye_counts().0,
        byes_passed,
        "끊음 통지가 전달되면 안 된다"
    );
    rig.wait_dark(Duration::from_secs(9)).await.unwrap();
    assert_ne!(
        source_state(&rig.receiver.snapshot()),
        Some(LinkState::Stopped),
        "통지를 받지 못했으니 아직 멈추지 않았다(무수신으로 꺼졌을 뿐)"
    );
    // 망이 돌아오면 받는 PC는 자동으로 다시 붙으려 하지만 Kicked로 거절되고(거절 기록·TBrj), 멈춘 채로 저장된다.
    let (rejects_passed, _) = rig.proxy.reject_counts();
    rig.proxy.set_blocked(false);
    let stopped = wait_until(Duration::from_secs(12), || {
        let s = rig.receiver.snapshot();
        source_state(&s) == Some(LinkState::Stopped)
            && source_problem(&s) == Some(LinkProblemCode::Kicked)
            && rig
                .sender
                .snapshot()
                .link
                .refusals
                .iter()
                .any(|r| r.code == LinkProblemCode::Kicked)
            && rig.proxy.reject_counts().0 > rejects_passed
    })
    .await;
    assert!(
        stopped.is_some(),
        "{:?} / {:?} / {:?}",
        rig.receiver.snapshot().link.source,
        rig.sender.snapshot().link.refusals,
        rig.proxy.reject_counts()
    );
    assert_eq!(
        rig.proxy.bye_counts().0,
        byes_passed,
        "멈춤은 끊음 통지가 아니라 자동 재접속 거절로 생겼다"
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    rig.wait_dark(Duration::from_millis(50)).await.unwrap();
    assert_eq!(
        source_state(&rig.receiver.snapshot()),
        Some(LinkState::Stopped)
    );
    // 보내는 쪽 목록은 보내는 쪽이 따로 게시한다: 기다려서 확인한다.
    let gone = wait_until(Duration::from_secs(2), || {
        rig.sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(gone.is_some(), "{:?}", rig.sender.snapshot().link.receivers);
    // 그 PC에서 사용자가 '다시 받기'를 누르면 붙는다.
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    rig.wait_lights(Duration::from_secs(8), lights(1, 2))
        .await
        .unwrap();
    assert_no_new_commands(&rig.atem, &rig.tallies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn receiver_that_restarts_is_not_left_as_departed() {
    // 받는 PC가 갑자기 꺼졌다가(통지 없이) 다시 켜져 같은 이름·주소로 붙으면, 실행 번호가 바뀌어도
    // 보내는 쪽의 "연결이 끊겼습니다" 기록은 바로 지워진다(설치 번호로 같은 PC를 알아본다).
    let dir = std::env::temp_dir().join(format!(
        "tallybridge-sim-restart-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    ));
    let mut cfg = LinkRigConfig::new(1, 8);
    cfg.receiver = EngineOptions {
        persist: true,
        data_dir: Some(dir.clone()),
        ..sim_engine_options()
    };
    let rig = LinkRig::start(cfg.clone()).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let LinkRig {
        sender,
        receiver,
        proxy,
        tallies,
        atem,
        ..
    } = rig;
    proxy.set_blocked(true);
    drop(tallies);
    receiver.shutdown();
    let departed = wait_until(Duration::from_secs(9), || {
        sender.snapshot().link.departed.len() == 1
    })
    .await;
    assert!(departed.is_some(), "{:?}", sender.snapshot().link);
    proxy.set_blocked(false);
    let again = Engine::start(cfg.receiver.clone()).unwrap();
    // R21-02: 보내는 쪽 목록 복구와 받는 쪽 연결됨을 같은 제한 시간 안에서 함께 기다린다(보내는 쪽 목록이 먼저
    // 보이고 받는 쪽은 첫 상태를 받아 처리한 뒤에 연결됨을 게시한다).
    let back = wait_until(Duration::from_secs(8), || {
        let s = sender.snapshot();
        s.link.receivers.len() == 1
            && s.link.departed.is_empty()
            && source_state(&again.snapshot()) == Some(LinkState::Connected)
    })
    .await;
    assert!(
        back.is_some(),
        "{:?} / {:?}",
        sender.snapshot().link,
        again.snapshot().link.source
    );
    assert_eq!(
        source_state(&again.snapshot()),
        Some(LinkState::Connected),
        "저장된 출처로 다시 받는다"
    );
    drop(atem);
    again.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- 받는 화면의 'ATEM 입력 전체'는 매핑 전 입력별 상태를 따로 받는다 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn receiver_sees_every_input_before_mapping() {
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    // 탈리 1·2가 모두 입력 1을 본다. 입력 2를 송출해도 탈리는 둘 다 꺼진다.
    rig.sender.set_mapping_entry(2, 1).unwrap();
    rig.atem.cut(2, 3).await;
    rig.wait_lights(Duration::from_secs(3), |_| 0)
        .await
        .unwrap();
    let seen =
        wait_until(Duration::from_secs(3), || {
            rig.receiver.snapshot().link.source.is_some_and(|src| {
                src.inputs.len() == 8 && src.inputs[1] == 1 && src.inputs[2] == 2
            })
        })
        .await;
    let source = rig.receiver.snapshot().link.source.unwrap();
    assert!(seen.is_some(), "입력별 상태: {:?}", source.inputs);
    assert_eq!(source.inputs[0], 0);
    assert_eq!(&source.table[..2], &[1, 1]);
    assert_no_new_commands(&rig.atem, &rig.tallies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r4_03_kick_before_the_first_state_is_not_lifted_by_auto_retry() {
    // 사용자가 다시 받기를 눌러 보내는 쪽 목록에 올랐지만 첫 상태를 받기 전에 보내는 쪽이 끊었고, 끊기 통지도
    // 잃었다. 받는 쪽 자동 재시도가 같은 '다시 받기' 번호를 실어 와도 끊기는 풀리지 않는다.
    // 시간 지연에 기대지 않고 각 단계를 직접 관찰한다(R23-02): 이전 행이 사라진 뒤 새 세션 행 확보 → 끊기의 서버
    // 처리 결과 → 그 세션의 끊음 통지(TBby)가 중계기에서 모두 버려짐 → 자동 재접속이 Kicked로 거절됨(거절 기록·TBrj).
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let old = rig.sender.snapshot().link.receivers[0].clone();
    rig.proxy.set_drop_state(true);
    // 같은 출처에서 정상으로 받는 중에 같은 주소를 다시 내는 것은 새 세션이 아니다(R14-01). 받기를 끊은 뒤 사용자가
    // 그 주소를 다시 넣어(새 1회용 번호) 붙는 경우로 만든다. 이전 행이 보내는 쪽 목록에서 사라진 뒤에 다시 넣는다.
    rig.receiver.disconnect();
    // 이전 행(같은 설치 번호)이 목록에서 사라질 때까지 기다린다. 그 뒤 같은 설치 번호가 다시 나타나면 새 세션이다
    // (OS가 같은 포트를 다시 줘도 된다: 포트로 구분하지 않는다).
    let old_gone = wait_until(Duration::from_secs(5), || {
        !rig.sender
            .snapshot()
            .link
            .receivers
            .iter()
            .any(|r| r.install == old.install)
    })
    .await;
    assert!(
        old_gone.is_some(),
        "{:?}",
        rig.sender.snapshot().link.receivers
    );
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    // 새 세션 행이 올라오고, 받는 쪽은 아직 첫 상태를 받지 못했다(상태는 중계기가 버림).
    let new_session = |s: &tallybridge_engine::Snapshot| {
        s.link
            .receivers
            .iter()
            .find(|r| r.install == old.install)
            .cloned()
    };
    let listed = wait_until(Duration::from_secs(5), || {
        new_session(&rig.sender.snapshot()).is_some()
            && source_state(&rig.receiver.snapshot()) != Some(LinkState::Connected)
    })
    .await;
    assert!(
        listed.is_some(),
        "{:?}",
        rig.sender.snapshot().link.receivers
    );
    let row = new_session(&rig.sender.snapshot()).expect("새 세션 행");
    let (byes_passed, byes_dropped) = rig.proxy.bye_counts();
    rig.proxy.set_blocked(true);
    let request = rig.sender.kick_link_receiver(row.ip, row.port).unwrap();
    // 서버가 그 세션을 끊었다(처리 결과).
    let processed =
        wait_until(Duration::from_secs(3), || {
            rig.sender.snapshot().link.kicks.iter().any(|k| {
                k.request == request && k.result == tallybridge_engine::KickOutcome::Kicked
            })
        })
        .await;
    assert!(
        processed.is_some(),
        "{:?}",
        rig.sender.snapshot().link.kicks
    );
    // 그 세션의 끊음 통지는 모두(3개) 중계기에서 버려졌고 하나도 넘어가지 않았다.
    let lost = wait_until(Duration::from_secs(3), || {
        rig.proxy.bye_counts().1 >= byes_dropped + 3
    })
    .await;
    assert!(lost.is_some(), "{:?}", rig.proxy.bye_counts());
    assert_eq!(
        rig.proxy.bye_counts().0,
        byes_passed,
        "끊음 통지가 전달되면 안 된다"
    );
    assert_ne!(
        source_state(&rig.receiver.snapshot()),
        Some(LinkState::Stopped),
        "통지를 받지 못했으니 아직 멈추지 않았다"
    );
    let (rejects_passed, _) = rig.proxy.reject_counts();
    rig.proxy.set_blocked(false);
    rig.proxy.set_drop_state(false);
    // 받는 쪽 자동 재시도(같은 '다시 받기' 번호)는 Kicked로 거절된다: 보내는 쪽 거절 기록, 중계기를 넘어간 거절
    // 패킷(TBrj), 받는 쪽 멈춤을 같은 제한 시간 안에서 함께 기다린다.
    let refused = wait_until(Duration::from_secs(15), || {
        let s = rig.receiver.snapshot();
        source_state(&s) == Some(LinkState::Stopped)
            && source_problem(&s) == Some(LinkProblemCode::Kicked)
            && rig
                .sender
                .snapshot()
                .link
                .refusals
                .iter()
                .any(|r| r.code == LinkProblemCode::Kicked)
            && rig.proxy.reject_counts().0 > rejects_passed
    })
    .await;
    assert!(
        refused.is_some(),
        "{:?} / {:?} / {:?}",
        rig.receiver.snapshot().link.source,
        rig.sender.snapshot().link.refusals,
        rig.proxy.reject_counts()
    );
    assert_eq!(
        rig.proxy.bye_counts().0,
        byes_passed,
        "멈춤은 끊음 통지가 아니라 자동 재접속 거절로 생겼다"
    );
    let gone = wait_until(Duration::from_secs(2), || {
        rig.sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(gone.is_some(), "{:?}", rig.sender.snapshot().link.receivers);
    rig.wait_dark(Duration::from_millis(50)).await.unwrap();
}

// ---- revision 6 재현: 늦거나 중복된 패킷이 정상 세션을 끊거나 상태를 되돌리면 안 된다 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r5_01_a_late_duplicate_accept_does_not_drop_a_live_link() {
    // 보내는 쪽은 Hello Ack를 기다리는 동안 같은 수락을 250ms마다 다시 보낸다. 그 사본이 첫 상태 뒤에 늦게
    // 도착해도, 전환 전 상태 사본이 새 상태 뒤에 늦게 도착해도(순번 역전) 받는 쪽 불은 한순간도 바뀌지 않는다.
    // 탈리별 관찰 기록(TlIn이 바뀔 때마다 남음)으로 주입 구간 전체를 본다(짧은 오점등도 잡는다).
    let mut rig = LinkRig::start(LinkRigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let numbers: Vec<u8> = rig.tallies.iter().map(|t| t.tally_no()).collect();
    let drain = |rx: &mut tokio::sync::mpsc::UnboundedReceiver<
        tallybridge_sim::fake_tally::Observation,
    >| {
        let mut seen = Vec::new();
        while let Ok(observation) = rx.try_recv() {
            seen.push(observation);
        }
        seen
    };
    drain(&mut rig.observations);
    let before = rig.receiver.snapshot().link.source.unwrap().reconnect_count;

    // 구간 1: 늦은 수락 사본 3개. 불은 1·2 그대로여야 하고 바뀐 기록이 하나도 없어야 한다.
    for _ in 0..3 {
        assert!(
            rig.proxy.replay_hello().await,
            "중계기가 수락 사본을 기억해야 한다"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    let window1 = drain(&mut rig.observations);
    assert!(
        window1.is_empty(),
        "늦은 수락 사본으로 불이 바뀌었다: {:?}",
        window1
            .iter()
            .map(|o| (
                numbers[o.index],
                o.flags.get(usize::from(numbers[o.index]) - 1).copied()
            ))
            .collect::<Vec<_>>()
    );

    // 구간 2: 1·2 상태 사본을 보관하고 3·4로 바꾼 뒤, 옛 사본을 늦게 넣는다.
    assert!(rig.proxy.stash_state(), "1·2 상태 사본을 보관");
    rig.atem.cut(3, 4).await;
    rig.wait_lights(Duration::from_secs(3), lights(3, 4))
        .await
        .unwrap();
    // 3·4 도착 직후부터 관찰한다(도착까지의 정상 변화는 버린다). 관찰 기록이 실제로 남는지 대조: 1·2 → 3·4
    // 정상 변화는 기록돼 있어야 한다(아래 '변화 없음'이 기록이 안 되는 것과 구분되게).
    let arrived = drain(&mut rig.observations);
    assert!(
        !arrived.is_empty(),
        "정상 변화(1·2 → 3·4)가 관찰 기록에 남아야 한다"
    );
    for _ in 0..3 {
        assert!(rig.proxy.replay_stashed().await);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let window2 = drain(&mut rig.observations);
    let wrong: Vec<(u8, u8)> = window2
        .iter()
        .filter_map(|o| {
            let no = numbers[o.index];
            let light = o.flags.get(usize::from(no) - 1).copied().unwrap_or(0);
            (light != lights(3, 4)(no)).then_some((no, light))
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "옛 상태 사본으로 잠깐이라도 불이 바뀌었다: {wrong:?}"
    );
    rig.wait_lights(Duration::from_millis(50), lights(3, 4))
        .await
        .unwrap();
    let source = rig.receiver.snapshot().link.source.unwrap();
    assert_eq!(source.state, LinkState::Connected);
    assert_eq!(source.reconnect_count, before, "다시 붙지 않는다");
    assert_no_new_commands(&rig.atem, &rig.tallies);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r5_06_warnings_from_the_last_state_are_dropped_when_the_link_is_lost() {
    // 받는 쪽 경고(보내는 PC에도 탈리가 있음 등)는 직전 상태에 근거한다. 링크가 끊기면 그 경고를 지금
    // 상태처럼 계속 보이면 안 된다.
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let sender_server = SocketAddr::from(([127, 0, 0, 1], rig.sender.snapshot().server.port));
    let stray = FakeTally::spawn(9, FakeTallyConfig::new(sender_server, 5), None);
    let warned = wait_until(Duration::from_secs(5), || {
        source_warnings(&rig.receiver.snapshot()).contains(&LinkProblemCode::PeerHasTallies)
    })
    .await;
    assert!(warned.is_some());
    rig.proxy.set_blocked(true);
    let lost = wait_until(Duration::from_secs(9), || {
        source_state(&rig.receiver.snapshot()) == Some(LinkState::Reconnecting)
    })
    .await;
    assert!(lost.is_some());
    let s = rig.receiver.snapshot();
    assert!(
        source_warnings(&s).is_empty(),
        "끊긴 뒤 옛 상태의 경고가 남음: {:?}",
        source_warnings(&s)
    );
    drop(stray);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r7_04_older_state_copies_do_not_postpone_the_five_second_blackout() {
    // 최신 상태를 받은 뒤 새 상태가 끊겼다. 그 사이 늦게 도착하는 옛 상태 사본(순번이 작음)은 수신으로 치지
    // 않아야 한다. 그래야 마지막 유효 상태 뒤 5초에 탈리가 꺼진다.
    let rig = LinkRig::start(LinkRigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(rig.proxy.stash_state(), "1·2 상태 사본 보관");
    rig.atem.cut(3, 4).await;
    rig.wait_lights(Duration::from_secs(3), lights(3, 4))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        rig.tallies.iter().any(|t| t.light() != 0),
        "3·4가 켜져 있어야 한다"
    );
    // 이제부터 보내는 쪽 상태 패킷은 모두 막히고, 옛 사본만 0.5초마다 늦게 도착한다.
    rig.proxy.set_drop_state(true);
    let blocked_at = Instant::now();
    let dark = {
        let mut dark_after = None;
        while blocked_at.elapsed() < Duration::from_secs(10) {
            rig.proxy.replay_stashed().await;
            if rig.tallies.iter().all(|t| t.light() == 0) {
                dark_after = Some(blocked_at.elapsed());
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        dark_after
    };
    println!("상태 끊김(옛 사본만 도착) → 소등: {dark:?}");
    let dark = dark.expect("옛 사본이 와도 5초 무수신이면 꺼져야 한다");
    assert!(dark <= Duration::from_millis(6500), "{dark:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r8_01_duplicate_copies_of_the_current_state_do_not_keep_lights_on() {
    // 마지막으로 받은 상태와 똑같은 패킷(같은 순번·같은 packet id)의 사본만 늦게 계속 온다. 보내는 쪽의 진짜
    // 주기 갱신은 새 packet id를 쓰므로, 이런 중복 사본은 살아 있다는 근거가 아니다. 5초에 꺼져야 한다.
    let rig = LinkRig::start(LinkRigConfig::new(4, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(3, 4).await;
    rig.wait_lights(Duration::from_secs(3), lights(3, 4))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.proxy.set_drop_state(true);
    // 막기 직전에 지나간 마지막 상태 패킷을 보관해, 그 똑같은 사본만 0.5초마다 넣는다.
    assert!(rig.proxy.stash_state());
    let blocked_at = Instant::now();
    let mut dark_after = None;
    while blocked_at.elapsed() < Duration::from_secs(10) {
        rig.proxy.replay_stashed().await;
        if rig.tallies.iter().all(|t| t.light() == 0) {
            dark_after = Some(blocked_at.elapsed());
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    println!("상태 끊김(같은 상태의 중복 사본만 도착) → 소등: {dark_after:?}");
    let dark = dark_after.expect("중복 사본만 와도 5초 무수신이면 꺼져야 한다");
    assert!(dark <= Duration::from_millis(6500), "{dark:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r8_04_reconnecting_to_the_same_source_keeps_the_link_lost_diagnosis() {
    // 이 PC가 예전에 같은 IP(127.0.0.1)의 ATEM에 연결한 적이 있다. 그 IP의 보내는 PC에서 받다가 끊겨 다시 붙는
    // 중이면, 무응답을 'ATEM으로 보임'으로 바꾸지 않고 링크 끊김 진단을 유지한다(그 주소는 이미 TallyBridge였다).
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let other = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    rig.receiver.connect(&other.addr().to_string()).unwrap();
    wait_until(Duration::from_secs(5), || {
        rig.receiver.snapshot().atem.state == AtemState::Connected
    })
    .await
    .unwrap();
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.proxy.set_blocked(true);
    let lost = wait_until(Duration::from_secs(8), || {
        source_problem(&rig.receiver.snapshot()) == Some(LinkProblemCode::LinkLost)
    })
    .await;
    assert!(lost.is_some());
    // 다시 붙으려는 동안(무응답 판정 시간 3초를 넘겨) 진단이 바뀌지 않는다.
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(6) {
        let problem = source_problem(&rig.receiver.snapshot());
        assert_eq!(
            problem,
            Some(LinkProblemCode::LinkLost),
            "같은 출처 재연결 중 진단이 바뀜"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

// ---- revision 18 재현: 화면이 그린 상태 버전으로 명령을 검사한다 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r19_kick_result_is_settled_by_the_server_with_the_install_number() {
    use tallybridge_engine::{Control, ControlOutcome, KickOutcome};
    // 받는 PC 끊기는 설치 번호를 서버까지 싣고, 세션을 가진 서버가 그 PC일 때만 끊고 결과를 남긴다(화면은 그때까지
    // 처리 중으로 보이다 실제 결과로 확정한다).
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let row = rig.sender.snapshot().link.receivers[0].clone();
    let wrong = rig
        .sender
        .apply(Control::KickReceiver {
            ip: row.ip,
            port: row.port,
            install: "00000000deadbeef".into(),
        })
        .unwrap();
    let wrong = match wrong {
        ControlOutcome::KickRequested { request } => Some(request),
        _ => None,
    }
    .expect("끊기를 맡기면 요청 번호를 돌려준다");
    let settled = wait_until(Duration::from_secs(5), || {
        rig.sender
            .snapshot()
            .link
            .kicks
            .iter()
            .any(|k| k.request == wrong && k.result == KickOutcome::Other)
    })
    .await;
    assert!(settled.is_some(), "{:?}", rig.sender.snapshot().link.kicks);
    assert_eq!(
        rig.sender.snapshot().link.receivers.len(),
        1,
        "다른 설치 번호면 끊지 않는다"
    );
    rig.sender
        .apply(Control::KickReceiver {
            ip: row.ip,
            port: row.port,
            install: row.install.clone(),
        })
        .unwrap();
    let kicked = wait_until(Duration::from_secs(5), || {
        let s = rig.sender.snapshot();
        s.link.receivers.is_empty()
            && s.link
                .kicks
                .iter()
                .any(|k| k.install == row.install && k.result == KickOutcome::Kicked)
    })
    .await;
    assert!(kicked.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r19_sending_off_cuts_every_receiver_now_and_later() {
    use tallybridge_engine::Control;
    // 보내기 끄기는 확인 문구대로 지금 붙은 PC와 이후 붙으려는 PC 모두에 적용된다(붙은 PC 집합을 따로 맞추지 않는다).
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let (second, _, _) = engine(sim_engine_options()).await;
    second.connect_link(&rig.sender_link.to_string()).unwrap();
    assert!(wait_until(Duration::from_secs(5), || rig
        .sender
        .snapshot()
        .link
        .receivers
        .len()
        == 2)
    .await
    .is_some());
    rig.sender
        .apply(Control::SetLinkSend { enabled: false })
        .unwrap();
    let cut = wait_until(Duration::from_secs(5), || {
        rig.sender.snapshot().link.receivers.is_empty()
            && source_problem(&second.snapshot()) == Some(LinkProblemCode::SendDisabled)
            && source_problem(&rig.receiver.snapshot()) == Some(LinkProblemCode::SendDisabled)
    })
    .await;
    assert!(cut.is_some(), "지금 붙은 두 PC 모두 끊긴다");
    let (third, _, _) = engine(sim_engine_options()).await;
    third.connect_link(&rig.sender_link.to_string()).unwrap();
    let refused = wait_until(Duration::from_secs(5), || {
        source_problem(&third.snapshot()) == Some(LinkProblemCode::SendDisabled)
    })
    .await;
    assert!(refused.is_some(), "이후 붙으려는 PC도 거절된다");
}

// ---- revision 21 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r20_01_an_atem_that_only_names_itself_does_not_replace_the_previous_source() {
    // 정상으로 받던 링크 A에서 ATEM B로 바꿨는데 B가 제품명(_pin)만 보내고 초기 동기화를 마치지 못한다. 이때
    // 복구용 이전 출처는 그대로 A여야 한다(제품명을 안 순간이 아니라 연결됨이 됐을 때만 갱신).
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let a = rig.receiver.snapshot().link.source.unwrap().target;
    let b = FakeAtem::start(FakeAtemConfig {
        product_name: "ATEM Mini Pro".into(),
        // 덤프의 두 번째 패킷(제품명 다음)을 오래 붙잡아 초기 동기화가 끝나지 않게 한다.
        withhold_dump_packet: Some((1, Duration::from_secs(600))),
        ..FakeAtemConfig::default()
    })
    .await
    .unwrap();
    rig.receiver.connect(&b.addr().to_string()).unwrap();
    let named = wait_until(Duration::from_secs(5), || {
        rig.receiver.snapshot().atem.product_name.as_deref() == Some("ATEM Mini Pro")
    })
    .await;
    assert!(named.is_some(), "{:?}", rig.receiver.snapshot().atem);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let s = rig.receiver.snapshot();
    assert_ne!(s.atem.state, tallybridge_engine::AtemState::Connected);
    let previous = s.link.previous.expect("이전 출처(링크 A)가 남아 있다");
    assert_eq!(
        previous.source,
        tallybridge_engine::SourceRef::Link {
            ip: a.ip,
            port: a.port
        },
        "동기화하지 못한 ATEM이 정상 출처를 덮지 않는다"
    );
}

// ---- revision 24 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r23_01_the_recovery_label_follows_the_name_of_the_latest_session() {
    // 보내는 PC가 이름을 바꾸고 같은 주소에서 다시 켜지면 받는 쪽은 자동으로 다시 붙는다. 그 세션의 첫 상태에서
    // 복구용 이전 출처의 이름도 새 이름으로 바뀌어야 한다(자동 재시도 토큰 처리와 무관).
    let mut cfg = LinkRigConfig::new(1, 8);
    cfg.sender.link_name = Some("청년부 예전 PC".into());
    let rig = LinkRig::start(cfg.clone()).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let LinkRig {
        sender,
        receiver,
        proxy,
        tallies,
        atem,
        sender_link,
        ..
    } = rig;
    sender.shutdown();
    let renamed = Engine::start(EngineOptions {
        link_port: Some(sender_link.port()),
        link_name: Some("청년부 새 PC".into()),
        ..cfg.sender.clone()
    })
    .unwrap();
    wait_link_reopened(&renamed).await;
    renamed.connect(&atem.addr().to_string()).unwrap();
    let again = wait_until(Duration::from_secs(15), || {
        let s = receiver.snapshot();
        source_state(&s) == Some(LinkState::Connected)
            && s.link
                .source
                .as_ref()
                .and_then(|src| src.peer.as_ref())
                .is_some_and(|peer| peer.name == "청년부 새 PC")
    })
    .await;
    assert!(again.is_some(), "{:?}", receiver.snapshot().link.source);
    // 다른(응답 없는) 출처로 바꾸면 이전 출처 버튼은 새 이름을 보인다.
    let (silent, _held) = silent_addr();
    receiver.connect_link(&silent.to_string()).unwrap();
    let offered = wait_until(Duration::from_secs(2), || {
        receiver.snapshot().link.previous.is_some()
    })
    .await;
    assert!(offered.is_some());
    assert_eq!(
        receiver.snapshot().link.previous.unwrap().label,
        "청년부 새 PC"
    );
    drop((proxy, tallies));
    renamed.shutdown();
    receiver.shutdown();
}

// ---- revision 25 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b3_a_discovered_atem_address_is_refused_before_switching() {
    // B3: 검색된 ATEM의 주소를 '다른 TallyBridge에서 받기'에 넣으면 바꾸기 전에 바로 거절하고(ATEM 직접 연결 안내),
    // 지금 ATEM 연결과 켜진 탈리는 그대로다. 검색 후보는 시뮬레이터 전용 옵션으로 넣는다(그 주소로는 아무것도
    // 보내지 않는다).
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (receiver, receiver_server, _) = engine(EngineOptions {
        discovery_seed: vec![seeded_candidate(std::net::Ipv4Addr::new(192, 0, 2, 60))],
        ..sim_engine_options()
    })
    .await;
    let tally = FakeTally::spawn(0, FakeTallyConfig::new(receiver_server, 1), None);
    receiver.connect(&atem.addr().to_string()).unwrap();
    let lit = wait_until(Duration::from_secs(5), || {
        receiver.snapshot().atem.state == AtemState::Connected
            && got_tlin(&tally)
            && tally.light() == 1
    })
    .await;
    assert!(lit.is_some(), "{:?}", receiver.snapshot().atem);
    let result = receiver.connect_link("192.0.2.60");
    assert!(
        matches!(&result, Err(EngineError::LinkLooksLikeAtem { ip, name }) if ip == "192.0.2.60" && name == "ATEM Constellation HD"),
        "{result:?}"
    );
    let s = receiver.snapshot();
    assert!(s.link.source.is_none(), "받기로 바뀌지 않는다");
    assert_eq!(s.atem.state, AtemState::Connected, "ATEM 연결은 그대로");
    assert_eq!(tally.light(), 1, "켜진 탈리도 그대로");
    assert!(
        s.link.previous.is_none(),
        "출처가 바뀌지 않았으니 복구 버튼도 없다"
    );
}

// ---- revision 26 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r25_01_a_late_notice_from_an_old_session_does_not_stop_the_new_one() {
    // 끊긴 세션의 끊음 통지(TBby Kicked)를 받는 PC가 놓쳤다. 사용자가 '다시 받기'로 새로 붙어 정상으로 받는 중에
    // 그 옛 통지가 뒤늦게 새 연결로 도착해도(같은 주소·포트에 다시 붙은 경우와 같다) 새 연결은 그대로여야 한다.
    let rig = LinkRig::start(LinkRigConfig::new(1, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let row = rig.sender.snapshot().link.receivers[0].clone();
    // 옛 세션: 막은 채 끊어 통지(TBby Kicked)를 중계기가 버리고 사본을 남긴다.
    let (_, byes_dropped) = rig.proxy.bye_counts();
    rig.proxy.set_blocked(true);
    let request = rig.sender.kick_link_receiver(row.ip, row.port).unwrap();
    let lost = wait_until(Duration::from_secs(3), || {
        rig.proxy.bye_counts().1 >= byes_dropped + 3
            && rig
                .sender
                .snapshot()
                .link
                .kicks
                .iter()
                .any(|k| k.request == request)
    })
    .await;
    assert!(lost.is_some(), "{:?}", rig.proxy.bye_counts());
    rig.proxy.set_blocked(false);
    // 사용자가 그 PC에서 받기를 끊고 다시 넣는다(새 '다시 받기' 번호 → 보내는 쪽이 받아 준다).
    rig.receiver.disconnect();
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    rig.atem.cut(1, 2).await;
    let fresh = wait_until(Duration::from_secs(10), || {
        rig.lights_are(lights(1, 2))
            && source_state(&rig.receiver.snapshot()) == Some(LinkState::Connected)
            && !rig.sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(fresh.is_some(), "{:?}", rig.receiver.snapshot().link.source);
    // 옛 세션의 끊음 통지가 새 연결에 늦게 도착한다.
    assert!(
        rig.proxy.replay_bye_to_latest().await.is_some(),
        "옛 통지 사본"
    );
    // 새 연결은 그대로: 받는 중·켜진 불이 유지되고 멈추지 않는다(부재 확인 창).
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let s = rig.receiver.snapshot();
    assert_eq!(
        source_state(&s),
        Some(LinkState::Connected),
        "{:?}",
        s.link.source
    );
    assert_eq!(source_problem(&s), None);
    assert!(rig.lights_are(lights(1, 2)));
    assert!(!rig.sender.snapshot().link.receivers.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r25_02_switching_away_from_a_live_unidentified_peer_sends_it_nothing_but_hello_and_acks() {
    // Hello에만 답하는 서비스에 붙어 Hello 수락을 받고(확인 중, 아직 TallyBridge라고 밝히지 않음) 소켓이 살아 있는
    // 동안 출처를 바꾼다. 살아 있는 접속의 출처 변경 분기를 지나도 그 서비스에는 Hello·Ack 밖의 패킷이 가지 않는다.
    // (밝히지 않아 시간 초과로 끝난 뒤 바꾸는 경우는 gate_hello_only_service_gets_no_app_commands가 본다.)
    let service = HelloOnlyService::start().await.unwrap();
    let (receiver, _, _) = engine(sim_engine_options()).await;
    receiver.connect_link(&service.addr().to_string()).unwrap();
    let accepted = wait_until(Duration::from_secs(3), || {
        source_state(&receiver.snapshot()) == Some(LinkState::Handshaking)
            && !service.received().is_empty()
    })
    .await;
    assert!(accepted.is_some(), "{:?}", receiver.snapshot().link.source);
    // 아직 시간 초과(5초) 전이고 'TallyBridge 아님' 판정 전이다.
    assert_eq!(source_problem(&receiver.snapshot()), None);
    let before = service.received().len();
    let (silent, _held) = silent_addr();
    receiver.connect_link(&silent.to_string()).unwrap();
    let switched = wait_until(Duration::from_secs(2), || {
        receiver
            .snapshot()
            .link
            .source
            .is_some_and(|src| src.target.port == silent.port())
    })
    .await;
    assert!(switched.is_some());
    // 바꾸는 순간 나갈 수 있는 패킷이 도착할 시간을 준다(부재 확인 창).
    tokio::time::sleep(Duration::from_millis(500)).await;
    let received = service.received();
    assert!(
        received.len() >= before && before > 0,
        "Hello 수락 전후 기록"
    );
    assert!(
        received.iter().all(|p| carries_no_command(p)),
        "명령이 실린 패킷: {:02x?}",
        received
            .iter()
            .filter(|p| !carries_no_command(p))
            .collect::<Vec<_>>()
    );
    assert!(service.commands().is_empty(), "{:?}", service.commands());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r25_04_a_forty_character_pc_name_reaches_the_other_side_whole() {
    // 엔진이 받아 주는 PC 이름(40글자)은 상대 화면에 온전히 보인다(한글 22글자 이상이 바이트로 잘리던 문제).
    let name: String = "청년부맥미니방송실".chars().cycle().take(40).collect();
    let mut cfg = LinkRigConfig::new(1, 8);
    cfg.sender.link_name = Some(name.clone());
    cfg.receiver.link_name = Some(name.clone());
    let rig = LinkRig::start(cfg).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    let both = wait_until(Duration::from_secs(3), || {
        rig.receiver
            .snapshot()
            .link
            .source
            .and_then(|src| src.peer)
            .is_some_and(|peer| peer.name == name)
            && rig
                .sender
                .snapshot()
                .link
                .receivers
                .first()
                .is_some_and(|r| r.name == name)
    })
    .await;
    assert!(
        both.is_some(),
        "{:?} / {:?}",
        rig.receiver.snapshot().link.source.and_then(|s| s.peer),
        rig.sender.snapshot().link.receivers
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r26_04_an_older_protocol_peer_is_refused_with_version_guidance_on_both_sides() {
    // 프로토콜은 지금 버전 하나만 받는다(하한 = 지금). 옛 버전 번호의 받는 PC는 'TallyBridge 아님'이 아니라 버전
    // 안내로 거절되고, 보내는 쪽에도 그 PC의 버전과 함께 거절 기록이 남는다.
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (sender, _, sender_link) = engine(sender_options()).await;
    sender.connect(&atem.addr().to_string()).unwrap();
    let mut old = sim_engine_options();
    old.link_proto_version = 1;
    old.link_min_peer_proto = 1;
    old.link_app_version = "0.1.0".into();
    let (old_receiver, _, _) = engine(old).await;
    old_receiver.connect_link(&sender_link.to_string()).unwrap();
    let refused = wait_until(Duration::from_secs(5), || {
        source_problem(&old_receiver.snapshot()) == Some(LinkProblemCode::VersionIncompatible)
            && sender
                .snapshot()
                .link
                .refusals
                .iter()
                .any(|r| r.code == LinkProblemCode::VersionIncompatible)
            && sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(
        refused.is_some(),
        "{:?} / {:?}",
        old_receiver.snapshot().link.source,
        sender.snapshot().link.refusals
    );
}

// ---- revision 27: 연동 패킷 전부를 접속 번호로 가린다 ----

fn all_lights(tallies: &[FakeTally], expected: impl Fn(u8) -> u8) -> bool {
    tallies.iter().all(|t| t.light() == expected(t.tally_no()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r26_01_a_state_copy_from_the_previous_sender_run_is_dropped_by_the_new_connection() {
    // 보내는 PC가 같은 포트로 다시 시작하면 상태 순번이 0부터 다시 센다. 옛 실행의 점등 상태 사본(순번이 큼)이 새
    // 연결에 늦게 도착해도 새 연결은 그것을 버려야 한다(순번 비교·점등·타이머 전에 접속 번호로 가린다).
    let cfg = LinkRigConfig::new(4, 8);
    let rig = LinkRig::start(cfg.clone()).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    // 옛 실행: 여러 번 바꿔 순번을 키우고 3·4 점등 상태 사본을 보관한다.
    for step in 0..12u16 {
        let (program, preview) = (step % 8 + 1, (step + 1) % 8 + 1);
        rig.atem.cut(program, preview).await;
        rig.wait_lights(Duration::from_secs(3), lights(program, preview))
            .await
            .unwrap();
    }
    rig.atem.cut(3, 4).await;
    rig.wait_lights(Duration::from_secs(3), lights(3, 4))
        .await
        .unwrap();
    assert!(rig.proxy.stash_state(), "옛 실행의 3·4 상태 사본");
    let LinkRig {
        sender,
        receiver,
        proxy,
        tallies,
        atem,
        sender_link,
        ..
    } = rig;
    sender.shutdown();
    atem.cut(1, 2).await;
    let again = Engine::start(EngineOptions {
        link_port: Some(sender_link.port()),
        ..cfg.sender.clone()
    })
    .unwrap();
    wait_link_reopened(&again).await;
    again.connect(&atem.addr().to_string()).unwrap();
    let fresh = wait_until(Duration::from_secs(15), || {
        all_lights(&tallies, lights(1, 2))
            && source_state(&receiver.snapshot()) == Some(LinkState::Connected)
    })
    .await;
    assert!(
        fresh.is_some(),
        "{:?} / 새 보내는 쪽 연동 {:?} ATEM {:?}",
        receiver.snapshot().link.source,
        again.snapshot().link.socket,
        again.snapshot().atem.state
    );
    assert!(
        proxy.replay_stashed_to_latest().await,
        "옛 실행의 상태 사본을 새 연결에 넣음"
    );
    // 새 연결의 불은 그대로 1·2(부재 확인 창).
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        all_lights(&tallies, lights(1, 2)),
        "옛 실행의 상태 사본으로 불이 바뀌었다: {:?}",
        tallies.iter().map(|t| t.light()).collect::<Vec<_>>()
    );
    assert_eq!(
        source_state(&receiver.snapshot()),
        Some(LinkState::Connected)
    );
    again.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r26_02_a_stale_receiver_ident_does_not_make_a_new_slot_live() {
    // 같은 주소·포트로 다시 붙을 때 옛 세션의 받는 쪽 식별(TBid) 사본이 진짜보다 먼저 도착해도 보내는 쪽은 그것으로
    // 자리를 Live로 만들지 않는다(받는 쪽 TBid가 보내는 쪽이 방금 준 자리 번호를 되돌려 줄 때만). 그래야 그 뒤
    // 운영자가 누른 끊기가 진짜 받는 PC에 닿는다.
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    let (stale_ident, _) = rig.proxy.stash_up();
    let stale_ident = stale_ident.expect("옛 세션의 받는 쪽 식별 사본");
    rig.proxy.set_sticky(true);
    rig.receiver.disconnect();
    let gone = wait_until(Duration::from_secs(3), || {
        rig.sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(gone.is_some());
    // 새 접속: 진짜 TBid는 잠시 막고(보내는 쪽 자리는 식별 대기), 옛 사본을 먼저 넣는다.
    rig.proxy.set_drop_up_ident(true);
    let dropped = rig.proxy.dropped_up_idents();
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    let waiting = wait_until(Duration::from_secs(3), || {
        rig.proxy.dropped_up_idents() > dropped
    })
    .await;
    assert!(
        waiting.is_some(),
        "받는 쪽이 식별을 보냄(보내는 쪽 자리는 식별 대기)"
    );
    assert!(rig.proxy.replay_up(&stale_ident).await);
    rig.proxy.set_drop_up_ident(false);
    let live = wait_until(Duration::from_secs(5), || {
        rig.sender.snapshot().link.receivers.len() == 1
            && source_state(&rig.receiver.snapshot()) == Some(LinkState::Connected)
            && rig.lights_are(lights(1, 2))
    })
    .await;
    assert!(live.is_some(), "{:?}", rig.sender.snapshot().link.receivers);
    // 운영자가 끊는다: 진짜 받는 PC가 끊기 통지를 받아 바로 멈추고 꺼진다.
    let row = rig.sender.snapshot().link.receivers[0].clone();
    rig.sender.kick_link_receiver(row.ip, row.port).unwrap();
    let stopped = wait_until(Duration::from_secs(2), || {
        let s = rig.receiver.snapshot();
        source_state(&s) == Some(LinkState::Stopped)
            && source_problem(&s) == Some(LinkProblemCode::Kicked)
            && rig.lights_are(|_| 0)
    })
    .await;
    assert!(
        stopped.is_some(),
        "끊기 통지가 진짜 받는 PC에 닿지 않음: {:?}",
        rig.receiver.snapshot().link.source
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r26_03_a_stale_report_from_the_previous_connection_is_ignored() {
    // 같은 주소·포트로 다시 붙은 뒤 이전 연결의 탈리 접속 보고(TBrp, packet id가 큼)가 늦게 도착해도 보내는 쪽은
    // 그것을 반영하지 않고, 지금 연결의 보고를 계속 받아 '확인 중'으로 빠지지 않는다.
    // 보고를 0.1초마다 보내게 해, 이전 연결의 packet id가 새 연결보다 크게 앞서도록 만든다.
    let mut cfg = LinkRigConfig::new(2, 8);
    cfg.receiver.timings.link_report = Duration::from_millis(100);
    let rig = LinkRig::start(cfg).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    // 이전 연결이 보고를 여러 번 보내 packet id가 커지게 한다(준비 시간, 단정 아님).
    tokio::time::sleep(Duration::from_secs(4)).await;
    let (_, stale_report) = rig.proxy.stash_up();
    let stale_report = stale_report.expect("이전 연결의 보고 사본");
    rig.proxy.set_sticky(true);
    rig.receiver.disconnect();
    let gone = wait_until(Duration::from_secs(3), || {
        rig.sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(gone.is_some());
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    let one = |s: &Snapshot| {
        s.link
            .receivers
            .first()
            .is_some_and(|r| r.reported && r.tally_count == 2)
    };
    let fresh = wait_until(Duration::from_secs(8), || one(&rig.sender.snapshot())).await;
    assert!(
        fresh.is_some(),
        "{:?}",
        rig.sender.snapshot().link.receivers
    );
    let (_, current_report) = rig.proxy.stash_up();
    println!(
        "옛 보고 id {:?}, 지금 보고 id {:?}",
        atem_proto::Header::parse(&stale_report)
            .map(|h| h.packet_id)
            .ok(),
        current_report.and_then(|p| atem_proto::Header::parse(&p).ok().map(|h| h.packet_id))
    );
    assert!(rig.proxy.replay_up(&stale_report).await);
    // 옛 보고(packet id가 크게 앞섬)를 반영하면 그 뒤 지금 연결의 보고가 모두 '옛 것'으로 버려져 3초 뒤 '확인 중'이
    // 된다. 4초 동안(보고 만료 3초를 넘겨) 계속 '보고됨, 2대'여야 한다.
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(4) {
        let s = rig.sender.snapshot();
        assert!(one(&s), "이전 연결의 보고가 반영됨: {:?}", s.link.receivers);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// 형식이 다른(미래) 버전의 `TBid`: 앞부분(마법 값·버전 9·하한 9·역할)만 같고 나머지는 알 수 없는 형식, 봉투 없음.
fn future_ident(role: u8) -> Vec<u8> {
    let mut body = b"TBLK".to_vec();
    body.extend_from_slice(&9u16.to_be_bytes());
    body.extend_from_slice(&9u16.to_be_bytes());
    body.push(role);
    body.extend_from_slice(&[0xEE; 12]);
    atem_proto::encode_command(b"TBid", &body)
}

/// 형식이 다른 버전의 끊음·거절 앞부분(이유·버전·앱 버전), 봉투 없음.
fn future_notice(name: &[u8; 4], reason: u8) -> Vec<u8> {
    let mut body = vec![reason];
    body.extend_from_slice(&9u16.to_be_bytes());
    body.push(5);
    body.extend_from_slice(b"9.0.0");
    atem_proto::encode_command(name, &body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r26_04_a_different_format_sender_is_diagnosed_by_its_version_prefix() {
    // 받는 쪽이 형식이 다른(미래) 버전의 보내는 PC에 붙는다. 그 PC의 TBid는 봉투도 없고 뒤쪽 형식도 다르지만, 고정
    // 앞부분의 버전으로 'TallyBridge 아님'이 아니라 버전 안내를 보이고, 그 PC에는 지금 형식의 버전 거절을 보낸다.
    let fake = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let fake_addr = fake.local_addr().unwrap();
    let (receiver, _, _) = engine(sim_engine_options()).await;
    receiver.connect_link(&fake_addr.to_string()).unwrap();
    let mut buf = [0u8; 2048];
    let mut declined: Option<Vec<u8>> = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && declined.is_none() {
        let Ok(Ok((n, from))) =
            tokio::time::timeout(Duration::from_millis(500), fake.recv_from(&mut buf)).await
        else {
            continue;
        };
        let data = &buf[..n];
        let Ok(header) = atem_proto::Header::parse(data) else {
            continue;
        };
        if header.has(atem_proto::flag::HELLO) {
            // 수락하고, 다른 형식의 TBid를 보낸다.
            fake.send_to(
                &atem_proto::hello_response(header.session, atem_proto::hello::ACCEPT),
                from,
            )
            .await
            .unwrap();
            let ident = atem_proto::packet(
                atem_proto::flag::ACK_REQUEST,
                header.session,
                1,
                &future_ident(1),
            )
            .unwrap();
            fake.send_to(&ident, from).await.unwrap();
            continue;
        }
        if atem_proto::commands(&data[atem_proto::HEADER_LEN..]).any(|c| &c.name == b"TBby") {
            declined = Some(data.to_vec());
        }
    }
    // 받는 쪽은 거절(TBby)을 먼저 보내고 버전 안내를 그다음에 게시한다: 안내는 기다려서 확인한다.
    let shown = wait_until(Duration::from_secs(2), || {
        source_problem(&receiver.snapshot()) == Some(LinkProblemCode::VersionIncompatible)
    })
    .await;
    let s = receiver.snapshot();
    assert!(shown.is_some(), "{:?}", s.link.source);
    let problem = s.link.source.as_ref().and_then(|src| src.problem.clone());
    assert_eq!(problem.unwrap().peer_proto, Some(9));
    // 그 PC가 받은 거절의 고정 앞부분: 이유(버전 맞지 않음)와 우리 프로토콜 버전.
    let declined = declined.expect("버전 거절을 보낸다");
    let bye = atem_proto::commands(&declined[atem_proto::HEADER_LEN..])
        .find(|c| &c.name == b"TBby")
        .unwrap();
    assert_eq!(bye.body[0], 1, "이유: 버전이 맞지 않음");
    assert_eq!(
        u16::from_be_bytes([bye.body[1], bye.body[2]]),
        tallybridge_engine::LINK_PROTO_VERSION
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r26_04_a_different_format_receiver_refusal_is_recorded_on_the_sender() {
    // 형식이 다른(미래) 버전의 받는 PC가 우리 TBid를 보고 버전 거절을 보낸다(봉투 없음, 이유·버전 앞부분만 같음).
    // 보내는 쪽 화면에는 그 PC의 버전과 함께 거절 기록이 남는다(자리는 바꾸지 않고 진단만).
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (sender, _, sender_link) = engine(sender_options()).await;
    sender.connect(&atem.addr().to_string()).unwrap();
    let fake = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    fake.connect(sender_link).await.unwrap();
    let mut hello = atem_proto::hello_request();
    hello[atem_proto::HELLO_LEN - 4..].copy_from_slice(b"TBLK");
    fake.send(&hello).await.unwrap();
    let mut buf = [0u8; 2048];
    let mut refused_sent = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !refused_sent {
        let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(500), fake.recv(&mut buf)).await
        else {
            continue;
        };
        let data = &buf[..n];
        let Ok(header) = atem_proto::Header::parse(data) else {
            continue;
        };
        if header.has(atem_proto::flag::HELLO) {
            fake.send(&atem_proto::hello_ack_for(header.session, header.packet_id))
                .await
                .unwrap();
            continue;
        }
        if atem_proto::commands(&data[atem_proto::HEADER_LEN..]).any(|c| &c.name == b"TBid") {
            // 보내는 쪽 TBid를 받았다: 다른 형식으로 버전 거절을 보낸다(세 번).
            for id in 1..=3u16 {
                let packet = atem_proto::packet(
                    atem_proto::flag::ACK_REQUEST,
                    header.session,
                    id,
                    &future_notice(b"TBby", 1),
                )
                .unwrap();
                fake.send(&packet).await.unwrap();
            }
            refused_sent = true;
        }
    }
    assert!(refused_sent, "보내는 쪽 TBid를 받아야 한다");
    let recorded = wait_until(Duration::from_secs(3), || {
        sender.snapshot().link.refusals.iter().any(|r| {
            r.code == LinkProblemCode::VersionIncompatible
                && r.peer_version.as_deref() == Some("9.0.0")
        })
    })
    .await;
    assert!(recorded.is_some(), "{:?}", sender.snapshot().link.refusals);
    assert_eq!(
        sender
            .snapshot()
            .link
            .refusals
            .iter()
            .filter(|r| r.code == LinkProblemCode::VersionIncompatible)
            .map(|r| r.count)
            .sum::<u32>(),
        1,
        "사본 세 개로 기록을 늘리지 않는다"
    );
    assert!(sender.snapshot().link.receivers.is_empty());
}

// ---- revision 28: 버전은 정확히 같은 번호만, 식별 중에는 늘 버전 앞부분부터 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r27_01_a_peer_with_version_four_and_minimum_three_is_refused_both_ways() {
    // 상대가 하한을 3으로 알려도 프로토콜 4는 받지 않는다(지금 버전 하나만). 양쪽 화면에 버전 안내와 상대 번호가 남는다.
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let four = |send: bool| {
        let mut options = if send {
            sender_options()
        } else {
            sim_engine_options()
        };
        options.link_proto_version = 4;
        options.link_min_peer_proto = 3;
        options
    };
    // 보내는 쪽이 4·3.
    let (newer_sender, _, newer_link) = engine(four(true)).await;
    newer_sender.connect(&atem.addr().to_string()).unwrap();
    let (receiver, _, _) = engine(sim_engine_options()).await;
    receiver.connect_link(&newer_link.to_string()).unwrap();
    let refused =
        wait_until(Duration::from_secs(5), || {
            receiver
                .snapshot()
                .link
                .source
                .and_then(|src| src.problem)
                .is_some_and(|p| {
                    p.code == LinkProblemCode::VersionIncompatible && p.peer_proto == Some(4)
                })
                && newer_sender.snapshot().link.refusals.iter().any(|r| {
                    r.code == LinkProblemCode::VersionIncompatible && r.peer_proto == Some(3)
                })
        })
        .await;
    assert!(
        refused.is_some(),
        "{:?} / {:?}",
        receiver.snapshot().link.source,
        newer_sender.snapshot().link.refusals
    );
    // 받는 쪽이 4·3.
    let (sender, _, sender_link) = engine(sender_options()).await;
    sender.connect(&atem.addr().to_string()).unwrap();
    let (newer_receiver, _, _) = engine(four(false)).await;
    newer_receiver
        .connect_link(&sender_link.to_string())
        .unwrap();
    let reverse =
        wait_until(Duration::from_secs(5), || {
            newer_receiver
                .snapshot()
                .link
                .source
                .and_then(|src| src.problem)
                .is_some_and(|p| {
                    p.code == LinkProblemCode::VersionIncompatible && p.peer_proto == Some(3)
                })
                && sender.snapshot().link.refusals.iter().any(|r| {
                    r.code == LinkProblemCode::VersionIncompatible && r.peer_proto == Some(4)
                })
                && sender.snapshot().link.receivers.is_empty()
        })
        .await;
    assert!(
        reverse.is_some(),
        "{:?} / {:?}",
        newer_receiver.snapshot().link.source,
        sender.snapshot().link.refusals
    );
}

/// 같은 포트로 다시 띄운 엔진의 연동 포트가 실제로 열릴 때까지 기다린다. 앞 엔진의 소켓은 종료 뒤 잠깐 남을 수
/// 있고, 열지 못하면 엔진은 2초마다 다시 연다(bind_retry). 그 사이를 재연결 시간에 넣지 않는다.
async fn wait_link_reopened(engine: &Engine) {
    let open = wait_until(Duration::from_secs(10), || {
        engine.snapshot().link.socket == tallybridge_engine::ServerState::Listening
    })
    .await;
    assert!(
        open.is_some(),
        "연동 포트: {:?}",
        engine.snapshot().link.socket
    );
}

/// 지금 형식의 접속 봉투(`TBcn`).
fn envelope_cmd(from: u64, to: u64) -> Vec<u8> {
    let mut numbers = from.to_be_bytes().to_vec();
    numbers.extend_from_slice(&to.to_be_bytes());
    atem_proto::encode_command(b"TBcn", &numbers)
}

fn envelope_in(packet: &[u8]) -> Option<(u64, u64)> {
    let first = atem_proto::commands(&packet[atem_proto::HEADER_LEN..]).next()?;
    if &first.name != b"TBcn" || first.body.len() < 16 {
        return None;
    }
    let mut from = [0u8; 8];
    let mut to = [0u8; 8];
    from.copy_from_slice(&first.body[..8]);
    to.copy_from_slice(&first.body[8..16]);
    Some((u64::from_be_bytes(from), u64::from_be_bytes(to)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r27_02_a_future_sender_with_a_current_envelope_is_diagnosed_at_once() {
    // 봉투는 지금 형식(TBcn)인데 TBid 뒤쪽 형식이 다른 미래 버전(9)의 보내는 PC. 받는 쪽은 전체 해석 전에 버전 앞부분을
    // 보고 바로 버전 안내(5초 뒤 'TallyBridge 아님'이 아니다)를 하고, 그 PC에 봉투로 주소를 맞춘 버전 거절을 보낸다.
    let fake = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let fake_addr = fake.local_addr().unwrap();
    let (receiver, _, _) = engine(sim_engine_options()).await;
    let started = Instant::now();
    receiver.connect_link(&fake_addr.to_string()).unwrap();
    let mut buf = [0u8; 2048];
    let mut declined: Option<Vec<u8>> = None;
    while started.elapsed() < Duration::from_secs(5) && declined.is_none() {
        let Ok(Ok((n, from))) =
            tokio::time::timeout(Duration::from_millis(500), fake.recv_from(&mut buf)).await
        else {
            continue;
        };
        let data = &buf[..n];
        let Ok(header) = atem_proto::Header::parse(data) else {
            continue;
        };
        if header.has(atem_proto::flag::HELLO) {
            fake.send_to(
                &atem_proto::hello_response(header.session, atem_proto::hello::ACCEPT),
                from,
            )
            .await
            .unwrap();
            let mut payload = envelope_cmd(0x99, 0);
            payload.extend_from_slice(&future_ident(1));
            let ident =
                atem_proto::packet(atem_proto::flag::ACK_REQUEST, header.session, 1, &payload)
                    .unwrap();
            fake.send_to(&ident, from).await.unwrap();
            continue;
        }
        if atem_proto::commands(&data[atem_proto::HEADER_LEN..]).any(|c| &c.name == b"TBby") {
            declined = Some(data.to_vec());
        }
    }
    let shown = wait_until(Duration::from_secs(2), || {
        receiver
            .snapshot()
            .link
            .source
            .and_then(|src| src.problem)
            .is_some_and(|p| {
                p.code == LinkProblemCode::VersionIncompatible && p.peer_proto == Some(9)
            })
    })
    .await;
    assert!(shown.is_some(), "{:?}", receiver.snapshot().link.source);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "식별 시간 초과 전에 버전으로 판정"
    );
    let declined = declined.expect("버전 거절을 보낸다");
    assert_eq!(
        envelope_in(&declined).map(|(_, to)| to),
        Some(0x99),
        "그 PC가 알린 번호로 주소를 맞춘다"
    );
    let bye = atem_proto::commands(&declined[atem_proto::HEADER_LEN..])
        .find(|c| &c.name == b"TBby")
        .unwrap();
    assert_eq!(bye.body[0], 1);
    assert_eq!(
        u16::from_be_bytes([bye.body[1], bye.body[2]]),
        tallybridge_engine::LINK_PROTO_VERSION
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r27_02_a_future_receiver_with_a_current_envelope_is_refused_and_recorded() {
    // 받는 PC가 지금 형식의 봉투(자리 번호를 되돌려 줌)로 미래 형식의 TBid(버전 9)를 보낸다. 보내는 쪽은 전체 해석
    // 전에 버전 앞부분을 보고 거절 기록(연동 방식 9)을 남기고, 지금 형식의 버전 거절(TBrj)을 보내고, 자리를 정리한다.
    let atem = FakeAtem::start(FakeAtemConfig::default()).await.unwrap();
    let (sender, _, sender_link) = engine(sender_options()).await;
    sender.connect(&atem.addr().to_string()).unwrap();
    let fake = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    fake.connect(sender_link).await.unwrap();
    let mut hello = atem_proto::hello_request();
    hello[atem_proto::HELLO_LEN - 4..].copy_from_slice(b"TBLK");
    fake.send(&hello).await.unwrap();
    let mut buf = [0u8; 2048];
    let mut sent_ident = false;
    let mut rejected: Option<Vec<u8>> = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && rejected.is_none() {
        let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(500), fake.recv(&mut buf)).await
        else {
            continue;
        };
        let data = &buf[..n];
        let Ok(header) = atem_proto::Header::parse(data) else {
            continue;
        };
        if header.has(atem_proto::flag::HELLO) {
            fake.send(&atem_proto::hello_ack_for(header.session, header.packet_id))
                .await
                .unwrap();
            continue;
        }
        let names: Vec<[u8; 4]> = atem_proto::commands(&data[atem_proto::HEADER_LEN..])
            .map(|c| c.name)
            .collect();
        if names.contains(b"TBrj") {
            rejected = Some(data.to_vec());
        } else if names.contains(b"TBid") && !sent_ident {
            let (slot, _) = envelope_in(data).expect("보내는 쪽 TBid에는 봉투가 있다");
            let mut payload = envelope_cmd(0x77, slot);
            payload.extend_from_slice(&future_ident(0));
            let packet =
                atem_proto::packet(atem_proto::flag::ACK_REQUEST, header.session, 1, &payload)
                    .unwrap();
            fake.send(&packet).await.unwrap();
            sent_ident = true;
        }
    }
    assert!(sent_ident);
    let rejected = rejected.expect("지금 형식의 버전 거절(TBrj)");
    // R28-03: 거절의 목적지 번호는 받은 봉투의 from(그 PC가 알린 0x77).
    assert_eq!(envelope_in(&rejected).map(|(_, to)| to), Some(0x77));
    let rj = atem_proto::commands(&rejected[atem_proto::HEADER_LEN..])
        .find(|c| &c.name == b"TBrj")
        .unwrap();
    assert_eq!(rj.body[0], 1);
    assert_eq!(
        u16::from_be_bytes([rj.body[1], rj.body[2]]),
        tallybridge_engine::LINK_PROTO_VERSION
    );
    let recorded = wait_until(Duration::from_secs(2), || {
        let s = sender.snapshot();
        s.link.receivers.is_empty()
            && s.link
                .refusals
                .iter()
                .any(|r| r.code == LinkProblemCode::VersionIncompatible && r.peer_proto == Some(9))
    })
    .await;
    assert!(recorded.is_some(), "{:?}", sender.snapshot().link.refusals);
}

// ---- revision 29: 봉투 대조 → 버전 앞부분 → 본문 순서 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r28_01_a_stale_envelope_is_dropped_before_its_version_is_read() {
    // 식별 대기 중 다른 접속을 명시한 봉투(옛 사본)의 미래 버전 TBid는 버전을 읽기 전에 버린다: 버전 안내도 시도
    // 종료도 없다. 그 뒤 지금 접속의 봉투로 온 같은 TBid는 버전 안내로 이어진다(순서 확인).
    let fake = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let fake_addr = fake.local_addr().unwrap();
    let (receiver, _, _) = engine(sim_engine_options()).await;
    receiver.connect_link(&fake_addr.to_string()).unwrap();
    let mut buf = [0u8; 2048];
    let (session, from) = loop {
        let (n, from) = tokio::time::timeout(Duration::from_secs(3), fake.recv_from(&mut buf))
            .await
            .expect("Hello")
            .unwrap();
        let header = atem_proto::Header::parse(&buf[..n]).unwrap();
        if header.has(atem_proto::flag::HELLO) {
            break (header.session, from);
        }
    };
    fake.send_to(
        &atem_proto::hello_response(session, atem_proto::hello::ACCEPT),
        from,
    )
    .await
    .unwrap();
    let handshaking = wait_until(Duration::from_secs(2), || {
        source_state(&receiver.snapshot()) == Some(LinkState::Handshaking)
    })
    .await;
    assert!(handshaking.is_some());
    // 옛 사본: 봉투 to가 이 시도의 번호가 아님을 명시.
    let mut stale = envelope_cmd(0x99, 0xDEAD_BEEF);
    stale.extend_from_slice(&future_ident(1));
    let packet = atem_proto::packet(atem_proto::flag::ACK_REQUEST, session, 1, &stale).unwrap();
    fake.send_to(&packet, from).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let s = receiver.snapshot();
    assert_eq!(
        source_problem(&s),
        None,
        "옛 사본으로 버전 안내를 하지 않는다: {:?}",
        s.link.source
    );
    assert_eq!(
        source_state(&s),
        Some(LinkState::Handshaking),
        "시도를 끝내지 않는다"
    );
    // 지금 접속의 봉투(to = 0: 아직 받는 쪽 번호를 모름): 버전 안내.
    let mut current = envelope_cmd(0x99, 0);
    current.extend_from_slice(&future_ident(1));
    let packet = atem_proto::packet(atem_proto::flag::ACK_REQUEST, session, 2, &current).unwrap();
    fake.send_to(&packet, from).await.unwrap();
    let shown = wait_until(Duration::from_secs(2), || {
        receiver
            .snapshot()
            .link
            .source
            .and_then(|src| src.problem)
            .is_some_and(|p| {
                p.code == LinkProblemCode::VersionIncompatible && p.peer_proto == Some(9)
            })
    })
    .await;
    assert!(shown.is_some(), "{:?}", receiver.snapshot().link.source);
}

// ---- revision 30 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r29_01_a_version_refusal_alone_gets_guidance_but_no_reply() {
    // 식별 대기 중 보내는 쪽 TBid 없이 버전 거절 통지(TBrj, 지금 형식 봉투)만 왔다: 받는 쪽은 버전 안내만 남기고 어떤
    // TB 명령도 보내지 않는다(상대가 보내는 쪽 TBid로 밝히기 전에는 공통 게이트가 막는다).
    let fake = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let fake_addr = fake.local_addr().unwrap();
    let (receiver, _, _) = engine(sim_engine_options()).await;
    receiver.connect_link(&fake_addr.to_string()).unwrap();
    let mut buf = [0u8; 2048];
    let (session, from) = loop {
        let (n, from) = tokio::time::timeout(Duration::from_secs(3), fake.recv_from(&mut buf))
            .await
            .expect("Hello")
            .unwrap();
        let header = atem_proto::Header::parse(&buf[..n]).unwrap();
        if header.has(atem_proto::flag::HELLO) {
            break (header.session, from);
        }
    };
    fake.send_to(
        &atem_proto::hello_response(session, atem_proto::hello::ACCEPT),
        from,
    )
    .await
    .unwrap();
    let handshaking = wait_until(Duration::from_secs(2), || {
        source_state(&receiver.snapshot()) == Some(LinkState::Handshaking)
    })
    .await;
    assert!(handshaking.is_some());
    // 지금 형식의 봉투 + 버전 거절(이유 1 = 버전, 프로토콜 9, 앱 버전 빈 문자열).
    let mut notice = envelope_cmd(0x99, 0);
    let mut body = vec![1u8];
    body.extend_from_slice(&9u16.to_be_bytes());
    body.push(0);
    notice.extend_from_slice(&atem_proto::encode_command(b"TBrj", &body));
    let packet = atem_proto::packet(atem_proto::flag::ACK_REQUEST, session, 1, &notice).unwrap();
    fake.send_to(&packet, from).await.unwrap();
    // 받는 쪽 화면: 버전 안내(번호 9).
    let shown = wait_until(Duration::from_secs(2), || {
        receiver
            .snapshot()
            .link
            .source
            .and_then(|src| src.problem)
            .is_some_and(|p| {
                p.code == LinkProblemCode::VersionIncompatible && p.peer_proto == Some(9)
            })
    })
    .await;
    assert!(shown.is_some(), "{:?}", receiver.snapshot().link.source);
    // 가짜 PC가 받은 것: TB 명령이 든 패킷은 하나도 없다(표준 Ack·Hello만).
    let mut tb = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    while let Ok(Ok((n, _))) = tokio::time::timeout_at(deadline, fake.recv_from(&mut buf)).await {
        if n > atem_proto::HEADER_LEN
            && atem_proto::commands(&buf[atem_proto::HEADER_LEN..n])
                .any(|c| c.name.starts_with(b"TB"))
        {
            tb.push(buf[..n].to_vec());
        }
    }
    assert!(
        tb.is_empty(),
        "버전 거절만 받고 TB 명령을 보냈다: {} 통",
        tb.len()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r29_02_an_old_slot_ident_arriving_first_does_not_pin_the_new_attempt() {
    // 같은 주소·포트로 다시 붙을 때, 받는 쪽이 상대 자리 번호를 확정하기 전에 옛 자리의 첫 TBid 사본(봉투 to 0)이
    // 지금 자리의 TBid보다 먼저 와도, 지금 자리의 TBid가 오면 그 자리와 이어져 바로 받는 중이 된다(시도 시간 초과
    // 5초를 기다리지 않는다). 그 자리가 이번 접속 번호를 봉투 to에 실어 돌려준 TB 응답을 받아야 자리를 확정한다.
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    let old_ident = rig
        .proxy
        .take_first_down_ident()
        .expect("옛 자리의 첫 TBid 사본");
    let old_slot = envelope_in(&old_ident).expect("봉투");
    assert_eq!(
        old_slot.1, 0,
        "보내는 쪽 첫 TBid는 받는 PC 번호를 모를 때 to 0"
    );
    rig.proxy.set_sticky(true);
    rig.receiver.disconnect();
    let gone = wait_until(Duration::from_secs(3), || {
        rig.sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(gone.is_some());
    // 새 접속: 지금 자리의 TBid는 잠시 붙잡고(받는 쪽은 식별 대기), 옛 자리 사본을 먼저 넣은 뒤 늦게 넘긴다.
    rig.proxy.set_drop_down_ident(true);
    let dropped = rig.proxy.dropped_down_idents();
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    let waiting = wait_until(Duration::from_secs(3), || {
        rig.proxy.dropped_down_idents() > dropped
    })
    .await;
    assert!(waiting.is_some(), "보내는 쪽이 새 자리의 TBid를 보냄");
    assert!(rig.proxy.replay_down_to_latest(&old_ident).await);
    // 받는 쪽이 옛 자리로 자기 TBid를 보낼 때까지(버그 조건이 만들어졌는지 확인).
    let addressed_old = wait_until(Duration::from_secs(2), || {
        rig.proxy
            .stash_up()
            .0
            .and_then(|p| envelope_in(&p))
            .is_some_and(|(_, to)| to == old_slot.0)
    })
    .await;
    assert!(
        addressed_old.is_some(),
        "받는 쪽이 옛 자리 사본에 답하지 않음"
    );
    let released = tokio::time::Instant::now();
    assert!(
        rig.proxy.release_down_idents().await > 0,
        "지금 자리의 TBid가 늦게 도착"
    );
    let live = wait_until(Duration::from_secs(3), || {
        rig.sender.snapshot().link.receivers.len() == 1
            && source_state(&rig.receiver.snapshot()) == Some(LinkState::Connected)
            && rig.lights_are(lights(1, 2))
    })
    .await;
    assert!(
        live.is_some(),
        "지금 자리와 이어지지 않음: {:?} / {:?}",
        rig.receiver.snapshot().link.source,
        rig.sender.snapshot().link.receivers
    );
    println!("막힘을 푼 뒤 받는 중까지 {:?}", released.elapsed());
}

// ---- revision 31 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r30_01_a_delayed_ack_from_the_previous_connection_does_not_confirm_the_old_slot() {
    // 같은 주소·포트로 다시 붙을 때, 새 시도가 옛 자리 사본(봉투 to 0)에 1번 TBid를 보낸 뒤 이전 연결에서 늦게 온
    // 표준 Ack(같은 번호, 봉투 없음)가 도착해도 받는 쪽은 그것으로 옛 자리를 확정하지 않는다. 지금 자리의 TBid는
    // 유실 없이(늦을 뿐) 도착하고, 받는 쪽은 지금 자리와 이어진다. 확정은 이번 시도의 접속 번호를 봉투 to로 되돌려 준
    // TB 응답만.
    let rig = LinkRig::start(LinkRigConfig::new(2, 8)).await.unwrap();
    rig.wait_ready(READY).await.unwrap();
    rig.atem.cut(1, 2).await;
    rig.wait_lights(Duration::from_secs(3), lights(1, 2))
        .await
        .unwrap();
    let old_ident = rig
        .proxy
        .take_first_down_ident()
        .expect("옛 자리의 첫 TBid 사본");
    let old_slot = envelope_in(&old_ident).expect("봉투");
    assert_eq!(old_slot.1, 0);
    let old_ack = rig
        .proxy
        .take_ack_of_first_up_ident()
        .expect("이전 시도의 첫 받는 쪽 TBid를 확인한 표준 Ack");
    let old_acked = atem_proto::Header::parse(&old_ack).unwrap().acked_id;
    let previous_attempt = rig
        .proxy
        .stash_up()
        .0
        .and_then(|p| envelope_in(&p))
        .map(|(from, _)| from)
        .expect("이전 시도의 받는 쪽 TBid");
    rig.proxy.set_sticky(true);
    rig.receiver.disconnect();
    let gone = wait_until(Duration::from_secs(3), || {
        rig.sender.snapshot().link.receivers.is_empty()
    })
    .await;
    assert!(gone.is_some());
    rig.proxy.set_drop_down_ident(true);
    let held = rig.proxy.dropped_down_idents();
    rig.receiver
        .connect_link(&rig.proxy.addr().to_string())
        .unwrap();
    let waiting = wait_until(Duration::from_secs(3), || {
        rig.proxy.dropped_down_idents() > held
    })
    .await;
    assert!(
        waiting.is_some(),
        "보내는 쪽이 새 자리의 TBid를 보냄(붙잡음)"
    );
    assert!(rig.proxy.replay_down_to_latest(&old_ident).await);
    // 새 시도가 옛 자리로 첫 TBid를 보냈는지(이전 시도의 송신이 아니고, packet id가 늦은 Ack와 같다).
    let addressed_old = wait_until(Duration::from_secs(2), || {
        rig.proxy.stash_up().0.is_some_and(|p| {
            envelope_in(&p).is_some_and(|(from, to)| from != previous_attempt && to == old_slot.0)
                && atem_proto::Header::parse(&p).is_ok_and(|h| h.packet_id == old_acked)
        })
    })
    .await;
    assert!(
        addressed_old.is_some(),
        "새 시도의 첫 TBid가 옛 자리로 가지 않음"
    );
    // 이전 연결의 늦은 표준 Ack가 도착한다.
    assert!(rig.proxy.replay_down_to_latest(&old_ack).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    // 지금 자리의 TBid가 (유실 없이) 늦게 도착한다.
    let released = tokio::time::Instant::now();
    assert!(rig.proxy.release_down_idents().await > 0);
    let live = wait_until(Duration::from_secs(3), || {
        rig.sender.snapshot().link.receivers.len() == 1
            && source_state(&rig.receiver.snapshot()) == Some(LinkState::Connected)
            && rig.lights_are(lights(1, 2))
    })
    .await;
    assert!(
        live.is_some(),
        "늦은 옛 Ack로 옛 자리가 확정됨: {:?} / {:?}",
        rig.receiver.snapshot().link.source,
        rig.sender.snapshot().link.receivers
    );
    println!(
        "지금 자리 TBid 도착 뒤 받는 중까지 {:?}",
        released.elapsed()
    );
}
