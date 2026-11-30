//! 공개 API 시험(네트워크 상대 없이 엔진만).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tallybridge_engine::{
    AtemState, BindErrorKind, Command, DiagColor, DiagEndReason, DiagRefusal, Engine, EngineError,
    EngineHandle, EngineOptions, Event, IdentifyEndReason, IdentifyRefusal, IdentifyStatus,
    IdentifySweepState, Mode, ServerState, TallyPick, TargetOrigin, DEFAULT_MODE,
};

fn options() -> EngineOptions {
    EngineOptions {
        persist: false,
        tally_port: 0,
        discovery: false,
        netwatch: false,
        tally_probe_port: None,
        link_port: Some(0),
        ..EngineOptions::default()
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tallybridge-api-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn wait_for(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    check()
}

#[test]
fn handle_is_send_sync_clone() {
    fn assert_send_sync<T: Send + Sync>() {}
    fn assert_clone<T: Clone>() {}
    assert_send_sync::<EngineHandle>();
    assert_send_sync::<Engine>();
    assert_clone::<EngineHandle>();
}

#[test]
fn starts_idle_with_defaults() {
    let engine = Engine::start(options()).unwrap();
    assert!(wait_for(Duration::from_secs(3), || {
        engine.snapshot().server.socket == ServerState::Listening
    }));
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.mode, DEFAULT_MODE);
    assert_eq!(snapshot.default_mode, Mode::Tlin, "사용자가 확정한 기본값");
    assert_eq!(snapshot.atem.state, AtemState::Idle);
    assert_eq!(snapshot.atem.target, None);
    assert_eq!(snapshot.server.bind_ip, Ipv4Addr::UNSPECIFIED);
    assert_ne!(snapshot.server.port, 0);
    assert_eq!(snapshot.server.max_clients, 40);
    assert_eq!(snapshot.tally, vec![0u8; 40]);
    assert!(snapshot.mapping.identity);
    assert_eq!(snapshot.mapping.profile_key, None);
    assert_eq!(snapshot.mapping.table, (1..=40).collect::<Vec<u16>>());
    assert!(!snapshot.discovery.available, "검색을 끈 상태");
    assert!(snapshot.discovery.candidates.is_empty());
    assert!(!snapshot.discovery.needs_selection);
    assert_eq!(snapshot.data_dir, None);
    engine.shutdown();
}

#[test]
fn commands_via_json_and_errors() {
    let engine = Engine::start(options()).unwrap();
    let mut events = engine.subscribe();

    let command: Command = serde_json::from_str(r#"{"cmd":"set_mode","mode":"me1"}"#).unwrap();
    engine.execute(command).unwrap();
    assert_eq!(engine.snapshot().mode, Mode::Me1);
    // 시작 직후의 상태 이벤트가 섞여 올 수 있으니 모드 변경 이벤트를 찾아본다.
    let mut saw_mode_event = false;
    while let Ok(event) = events.try_recv() {
        saw_mode_event |= event == Event::ModeChanged { mode: Mode::Me1 };
    }
    assert!(saw_mode_event);

    // 연결된 장비가 없으면 매핑을 걸 곳이 없다.
    assert_eq!(
        engine.execute(Command::SetMappingEntry { slot: 1, input: 3 }),
        Err(EngineError::NoActiveDevice)
    );
    assert_eq!(engine.reset_mapping(), Err(EngineError::NoActiveDevice));
    assert_eq!(
        engine.set_mapping(&[0; 40], Some("없는 장비@1.2.3.4")),
        Err(EngineError::UnknownProfile("없는 장비@1.2.3.4".into()))
    );
    assert!(matches!(
        engine.delete_profile("x"),
        Err(EngineError::UnknownProfile(_))
    ));
    let error = engine
        .execute(Command::Connect {
            address: "atem.local".into(),
        })
        .unwrap_err();
    assert!(error.to_string().contains("atem.local"));

    // 응답이 없는 주소에 연결하면 접속 시도 상태로 남고, 끊으면 Idle로 돌아간다.
    engine
        .execute(Command::Connect {
            address: "127.0.0.1:9".into(),
        })
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || {
        engine.snapshot().atem.state == AtemState::Connecting
    }));
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.atem.origin, Some(TargetOrigin::Manual));
    assert_eq!(snapshot.atem.target.unwrap().port, 9);
    engine.execute(Command::Disconnect).unwrap();
    assert!(wait_for(Duration::from_secs(2), || {
        engine.snapshot().atem.state == AtemState::Idle
    }));
}

#[test]
fn bind_interface_can_be_changed() {
    let engine = Engine::start(options()).unwrap();
    assert!(wait_for(Duration::from_secs(3), || {
        engine.snapshot().server.socket == ServerState::Listening
    }));

    engine.set_bind_interface(Ipv4Addr::LOCALHOST);
    assert!(wait_for(Duration::from_secs(3), || {
        let server = engine.snapshot().server;
        server.bind_ip == Ipv4Addr::LOCALHOST && server.socket == ServerState::Listening
    }));

    // 이 PC에 없는 주소(문서용 대역)를 고르면 분명한 오류 상태가 된다.
    engine
        .execute(Command::SetBindInterface {
            ip: Ipv4Addr::new(203, 0, 113, 7),
        })
        .unwrap();
    assert!(wait_for(Duration::from_secs(3), || {
        matches!(
            engine.snapshot().server.socket,
            ServerState::BindFailed {
                kind: BindErrorKind::AddrNotAvailable,
                ..
            }
        )
    }));

    engine.set_bind_interface(Ipv4Addr::UNSPECIFIED);
    assert!(wait_for(Duration::from_secs(3), || {
        engine.snapshot().server.socket == ServerState::Listening
    }));
}

#[test]
fn settings_survive_restart() {
    let dir = temp_dir("restart");
    let with_dir = || EngineOptions {
        persist: true,
        data_dir: Some(dir.clone()),
        ..options()
    };
    {
        let engine = Engine::start(with_dir()).unwrap();
        assert_eq!(engine.snapshot().data_dir, Some(dir.display().to_string()));
        // 기본값(tlin)이 아닌 모드를 골라야 저장·복원이 확인된다.
        engine.set_mode(Mode::Me1);
        engine.set_bind_interface(Ipv4Addr::LOCALHOST);
        engine.set_auto_connect(false);
        engine.connect("127.0.0.1:9").unwrap();
        engine.shutdown();
    }
    let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
    assert!(text.contains("\"mode\": \"me1\""), "{text}");
    {
        let engine = Engine::start(with_dir()).unwrap();
        assert!(engine.startup_warning().is_none());
        let snapshot = engine.snapshot();
        assert_eq!(snapshot.mode, Mode::Me1);
        assert!(!snapshot.discovery.auto_connect);
        assert!(wait_for(Duration::from_secs(3), || {
            let s = engine.snapshot();
            s.server.bind_ip == Ipv4Addr::LOCALHOST && s.atem.target.is_some()
        }));
        let snapshot = engine.snapshot();
        assert_eq!(snapshot.atem.target.unwrap().port, 9);
        assert_eq!(snapshot.atem.origin, Some(TargetOrigin::Manual));
        // 끊기를 누르면 다음 실행 때 다시 붙지 않는다.
        engine.disconnect();
        engine.shutdown();
    }
    {
        let engine = Engine::start(with_dir()).unwrap();
        assert_eq!(engine.snapshot().atem.target, None);
    }

    // 깨진 설정 파일은 치워 두고 기본값으로 뜬다.
    std::fs::write(dir.join("settings.json"), b"{{{").unwrap();
    let engine = Engine::start(with_dir()).unwrap();
    assert!(engine.startup_warning().is_some());
    assert_eq!(engine.snapshot().mode, DEFAULT_MODE);
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

/// 백그라운드 저장이 도는 중에 종료해도 설정 파일은 온전하고 마지막 값이 남는다.
#[test]
fn shutdown_during_background_save_keeps_settings_intact() {
    let dir = temp_dir("save-race");
    for round in 0..20 {
        let engine = Engine::start(EngineOptions {
            persist: true,
            data_dir: Some(dir.clone()),
            ..options()
        })
        .unwrap();
        // 저장 요청을 잔뜩 쌓은 직후 바로 종료한다(백그라운드 저장과 종료 저장이 겹치는 상황).
        let last_mode = if round % 2 == 0 {
            Mode::Me1
        } else {
            Mode::Tlin
        };
        for i in 0..50 {
            engine.set_mode(if i % 2 == 0 { Mode::Me1 } else { Mode::Tlin });
            engine.set_auto_connect(i % 3 == 0);
        }
        engine.set_mode(last_mode);
        engine.set_auto_connect(round % 2 == 0);
        engine.shutdown();

        let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
        let saved: tallybridge_engine::config::Config =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{round}회: {e}\n{text}"));
        assert_eq!(saved.mode, Some(last_mode), "{round}회");
        assert_eq!(saved.auto_connect, round % 2 == 0, "{round}회");
    }
    // 뒤늦게 끝나는 저장이 있어도 임시 파일은 남지 않는다.
    assert!(wait_for(Duration::from_secs(3), || {
        std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .all(|e| e.file_name() == "settings.json")
    }));
    let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
    assert!(serde_json::from_str::<tallybridge_engine::config::Config>(&text).is_ok());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn file_logging_writes_to_data_dir() {
    let dir = temp_dir("logs");
    let guard = tallybridge_engine::logging::init_file_logging(&dir).unwrap();
    let engine = Engine::start(options()).unwrap();
    engine.shutdown();
    drop(guard);
    let files: Vec<String> = std::fs::read_dir(dir.join("logs"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(files[0].starts_with("tallybridge."), "{files:?}");
    assert!(files[0].ends_with(".log"), "{files:?}");
    let text = std::fs::read_to_string(dir.join("logs").join(&files[0])).unwrap();
    assert!(text.contains("TallyBridge 엔진 시작"), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn engine_can_be_dropped_inside_async_runtime() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let engine = Engine::start(options()).unwrap();
        let handle = engine.handle();
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(engine);
        // 엔진이 내려간 뒤에도 손잡이 호출은 panic하지 않는다.
        handle.set_mode(Mode::Tlin);
        let _ = handle.snapshot();
    });
}

#[test]
fn signal_poll_interval_is_clamped_and_remembered() {
    let dir = temp_dir("signal-poll");
    let persistent = || EngineOptions {
        data_dir: Some(dir.clone()),
        persist: true,
        ..options()
    };
    let engine = Engine::start(persistent()).unwrap();
    // 따로 정하지 않으면 기본 주기다.
    assert_eq!(
        engine.snapshot().signal_poll_secs,
        tallybridge_engine::DEFAULT_SIGNAL_POLL_SECS
    );
    // 너무 짧은 값은 하한으로 올리고, 0은 "끔"으로 둔다.
    assert_eq!(engine.set_signal_poll(3), 10);
    assert_eq!(engine.snapshot().signal_poll_secs, 10);
    assert_eq!(engine.set_signal_poll(100_000), 3600);
    engine
        .execute(
            serde_json::from_str::<Command>(r#"{"cmd":"set_signal_poll","seconds":0}"#).unwrap(),
        )
        .unwrap();
    assert_eq!(engine.snapshot().signal_poll_secs, 0);
    engine.set_signal_poll(120);
    engine.shutdown();

    let engine = Engine::start(persistent()).unwrap();
    assert_eq!(engine.snapshot().signal_poll_secs, 120);
    engine.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn address_watch_list_is_deduplicated_and_reported() {
    let engine = Engine::start(options()).unwrap();
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.address_watch.watching, 0);
    assert!(snapshot.address_watch.conflicts.is_empty());
    assert_eq!(snapshot.address_watch.interval_secs, 60);

    // 루프백 대역의 배정되지 않은 주소만 쓴다(밖으로 나가는 패킷이 없다).
    let a = Ipv4Addr::new(127, 77, 0, 1);
    let b = Ipv4Addr::new(127, 77, 0, 2);
    engine.set_address_watch(&[a, b, a]);
    assert_eq!(engine.snapshot().address_watch.watching, 2);

    engine
        .execute(
            serde_json::from_str::<Command>(r#"{"cmd":"set_address_watch","addresses":[]}"#)
                .unwrap(),
        )
        .unwrap();
    assert!(wait_for(Duration::from_secs(2), || engine
        .snapshot()
        .address_watch
        .watching
        == 0));

    // 너무 긴 목록은 상한까지만 받는다.
    let many: Vec<Ipv4Addr> = (0..200u8).map(|i| Ipv4Addr::new(127, 78, 0, i)).collect();
    engine.set_address_watch(&many);
    assert_eq!(
        engine.snapshot().address_watch.watching,
        tallybridge_engine::MAX_WATCHED
    );
    engine.set_address_watch(&[]);
}

#[test]
fn tally_devices_report_signal_fields_as_unknown_by_default() {
    let json = serde_json::to_value(Engine::start(options()).unwrap().snapshot()).unwrap();
    assert!(json["server"]["devices"].as_array().unwrap().is_empty());
    assert_eq!(json["signal_poll_secs"], 60);
    assert_eq!(json["address_watch"]["watching"], 0);
}

#[test]
fn r11_01_a_bind_change_is_shown_as_pending_until_the_server_applies_it() {
    // 바인딩 변경 요청 직후의 상태는 '바꾸는 중'이거나 이미 새 바인딩이다. 옛 바인딩을 다 된 것처럼 보이지 않는다.
    let engine = Engine::start(options()).unwrap();
    let handle = engine.handle();
    assert!(wait_for(Duration::from_secs(3), || {
        handle.snapshot().server.socket == ServerState::Listening
    }));
    let before = handle.snapshot().server;
    assert!(!before.bind_pending);
    assert_eq!(before.requested_bind_ip, before.bind_ip);
    handle.set_bind_interface(Ipv4Addr::LOCALHOST);
    let now = handle.snapshot().server;
    assert_eq!(now.requested_bind_ip, Ipv4Addr::LOCALHOST);
    assert!(
        now.bind_pending || (now.bind_ip == Ipv4Addr::LOCALHOST),
        "{now:?}"
    );
    assert!(wait_for(Duration::from_secs(3), || {
        let s = handle.snapshot().server;
        !s.bind_pending && s.bind_ip == Ipv4Addr::LOCALHOST && s.socket == ServerState::Listening
    }));
    engine.shutdown();
}

// ── 불 켜 보기 · 색 진단 · 번호 다시 읽기(S1-2) ─────────────────────────────

fn drain(events: &mut tokio::sync::broadcast::Receiver<Event>) -> Vec<Event> {
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }
    seen
}

#[test]
fn identify_targets_a_tally_number_and_refuses_what_it_cannot_blink() {
    let engine = Engine::start(options()).unwrap();
    // 범위 밖 번호(41 포함)는 거부한다.
    for tally_no in [0u8, 41, 200] {
        assert_eq!(
            engine.identify_start(TallyPick::Number(tally_no)),
            Err(EngineError::Identify(IdentifyRefusal::NumberOutOfRange)),
            "{tally_no}"
        );
    }
    // 접속해 있지 않은 탈리는 거부한다.
    let error = engine
        .identify_start(TallyPick::Ip(Ipv4Addr::new(127, 77, 1, 1)))
        .unwrap_err();
    assert_eq!(error, EngineError::Identify(IdentifyRefusal::NotConnected));
    assert!(error.to_string().contains("접속"), "{error}");
    // 차례로 모두: 번호를 아는 접속 탈리가 없으면 할 것이 없고, 범위 밖 번호가 섞여 있으면 시작하지 않는다.
    assert_eq!(
        engine.identify_all_start(None).unwrap_err(),
        EngineError::Identify(IdentifyRefusal::NoTallies)
    );
    assert_eq!(
        engine.identify_all_start(Some(&[1, 41])).unwrap_err(),
        EngineError::Identify(IdentifyRefusal::NumberOutOfRange)
    );
    assert_eq!(engine.snapshot().identify, IdentifyStatus::default());
    assert!(!engine.identify_stop());
    engine.shutdown();
}

#[test]
fn identify_is_shown_in_the_snapshot_but_never_in_the_real_tally_values() {
    let engine = Engine::start(options()).unwrap();
    let mut events = engine.subscribe();
    let started = engine.identify_start(TallyPick::Number(7)).unwrap();
    assert_eq!(started.tally_no, 7);
    assert_eq!(started.same_number, 0, "접속한 탈리가 없다");

    let begun = Instant::now();
    let mut saw_lit = false;
    let mut saw_dark = false;
    // 깜빡이는 내내 스냅샷의 탈리 40칸과 `tally()`는 실제 값(모두 꺼짐)이다.
    while begun.elapsed() < Duration::from_millis(1500) {
        let snapshot = engine.snapshot();
        assert_eq!(snapshot.tally, vec![0u8; 40]);
        assert_eq!(engine.tally(), vec![0u8; 40]);
        if let Some(active) = snapshot.identify.active {
            assert_eq!(active.tally_no, 7);
            assert_eq!(active.blinks, 5);
            assert!((1..=5).contains(&active.blink));
            saw_lit |= active.lit;
            saw_dark |= !active.lit;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_lit && saw_dark, "켬과 끔이 번갈아 보여야 한다");

    // 0.4초 켬/0.4초 끔 × 5번(4초) 뒤 스스로 끝난다.
    assert!(wait_for(Duration::from_secs(4), || {
        engine.snapshot().identify.active.is_none()
    }));
    let took = begun.elapsed();
    assert!(
        took >= Duration::from_millis(3900) && took < Duration::from_millis(5500),
        "{took:?}"
    );
    let last = engine.snapshot().identify.last.unwrap();
    assert_eq!(
        (last.tally_no, last.reason),
        (7, IdentifyEndReason::Completed)
    );
    let seen = drain(&mut events);
    assert!(seen.contains(&Event::TallyTestChanged));
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, Event::TallyChanged { .. })),
        "시험 신호는 탈리 변경 이벤트를 내지 않는다"
    );

    // 한 번에 하나: 새로 시작하면 앞의 것은 그만둔다. 멈출 수 있다.
    engine.identify_start(TallyPick::Number(1)).unwrap();
    engine.identify_start(TallyPick::Number(2)).unwrap();
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.identify.active.unwrap().tally_no, 2);
    assert_eq!(
        snapshot.identify.last.unwrap().reason,
        IdentifyEndReason::Replaced
    );
    assert!(engine.identify_stop());
    assert_eq!(engine.snapshot().identify.active, None);
    assert_eq!(
        engine.snapshot().identify.last.unwrap().reason,
        IdentifyEndReason::Stopped
    );
    engine.shutdown();
}

#[test]
fn identify_all_reports_progress_and_can_be_stopped() {
    let engine = Engine::start(options()).unwrap();
    let status = engine.identify_all_start(Some(&[9, 3, 3, 5])).unwrap();
    let sweep = status.sweep.unwrap();
    assert!(sweep.running);
    assert_eq!((sweep.done, sweep.total), (0, 3));
    assert_eq!(
        sweep
            .items
            .iter()
            .map(|item| item.tally_no)
            .collect::<Vec<_>>(),
        vec![3, 5, 9],
        "번호 순서"
    );
    assert_eq!(sweep.items[0].state, IdentifySweepState::Running);
    assert_eq!(sweep.items[1].state, IdentifySweepState::Waiting);
    assert_eq!(status.active.unwrap().tally_no, 3);

    // 3번이 끝나면 5번으로 넘어간다.
    assert!(wait_for(Duration::from_secs(6), || {
        engine
            .snapshot()
            .identify
            .active
            .is_some_and(|active| active.tally_no == 5)
    }));
    let sweep = engine.snapshot().identify.sweep.unwrap();
    assert_eq!(sweep.done, 1);
    assert_eq!(sweep.items[0].reason, Some(IdentifyEndReason::Completed));

    assert!(engine.identify_stop());
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.identify.active, None);
    let sweep = snapshot.identify.sweep.unwrap();
    assert!(!sweep.running);
    assert_eq!(sweep.items[1].reason, Some(IdentifyEndReason::Stopped));
    assert_eq!(sweep.items[2].state, IdentifySweepState::Waiting);
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(
        engine.snapshot().identify.active,
        None,
        "멈춘 뒤 남은 번호로 넘어가지 않는다"
    );
    engine.shutdown();
}

#[test]
fn colour_diag_needs_no_source_and_reports_progress() {
    let engine = Engine::start(options()).unwrap();
    // 간격·횟수는 허용 범위로 맞춘다.
    let started = engine
        .diag_start(TallyPick::Number(2), Some(50), Some(0))
        .unwrap();
    assert_eq!(
        (started.tally_no, started.interval_ms, started.count),
        (2, 200, 1)
    );
    assert!(wait_for(Duration::from_secs(2), || {
        engine.snapshot().diag.running.is_none()
    }));
    let last = engine.snapshot().diag.last.unwrap();
    assert_eq!(
        (last.reason, last.sent, last.count),
        (DiagEndReason::Completed, 1, 1)
    );
    let started = engine
        .diag_start(TallyPick::Number(2), Some(99_999), Some(99_999))
        .unwrap();
    assert_eq!((started.interval_ms, started.count), (10_000, 10_000));
    assert!(engine.diag_stop());
    let started = engine.diag_start(TallyPick::Number(2), None, None).unwrap();
    assert_eq!((started.interval_ms, started.count), (1000, 300));
    assert!(engine.diag_stop());
    assert!(!engine.diag_stop());

    // 초록 → 빨강 → 꺼짐 순서로 단계가 올라간다. 그동안에도 스냅샷의 탈리 40칸은 실제 값(모두 꺼짐)이다.
    let mut events = engine.subscribe();
    engine
        .diag_start(TallyPick::Number(2), Some(200), Some(300))
        .unwrap();
    let mut colours = Vec::new();
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_millis(1300) {
        let snapshot = engine.snapshot();
        assert_eq!(snapshot.tally, vec![0u8; 40]);
        let running = snapshot.diag.running.unwrap();
        assert_eq!(running.remaining, 300 - running.step);
        if colours.last() != Some(&(running.step, running.color)) {
            colours.push((running.step, running.color));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(colours.len() >= 5, "{colours:?}");
    for (step, colour) in &colours {
        let expected = [DiagColor::Green, DiagColor::Red, DiagColor::Off][(*step as usize - 1) % 3];
        assert_eq!(*colour, expected, "{colours:?}");
    }
    assert!(
        colours.windows(2).all(|pair| pair[1].0 == pair[0].0 + 1),
        "단계를 건너뛰지 않는다: {colours:?}"
    );
    // 진단 중에는 불 켜 보기를 받지 않고, 진단을 겹쳐 시작하지 않는다.
    assert_eq!(
        engine.identify_start(TallyPick::Number(5)),
        Err(EngineError::Identify(IdentifyRefusal::DiagRunning))
    );
    assert_eq!(
        engine.diag_start(TallyPick::Number(5), None, None),
        Err(EngineError::Diag(DiagRefusal::AlreadyRunning))
    );

    // ATEM 접속 대상을 정하는 명령이 돌아오면 진단은 이미 끝나 있다.
    engine.connect("127.0.0.1:9").unwrap();
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.diag.running, None);
    assert_eq!(
        snapshot.diag.last.unwrap().reason,
        DiagEndReason::SourceConnected
    );
    let error = engine
        .diag_start(TallyPick::Number(2), None, None)
        .unwrap_err();
    assert_eq!(error, EngineError::Diag(DiagRefusal::SourceConnected));
    assert!(error.to_string().contains("연결"), "{error}");
    engine.disconnect();

    // 다른 TallyBridge에서 받기 시작해도 끝난다.
    engine.diag_start(TallyPick::Number(2), None, None).unwrap();
    engine.connect_link("127.0.0.1:9").unwrap();
    assert_eq!(engine.snapshot().diag.running, None);
    assert_eq!(
        engine.diag_start(TallyPick::Number(2), None, None),
        Err(EngineError::Diag(DiagRefusal::SourceConnected))
    );
    engine.disconnect();
    engine.diag_start(TallyPick::Number(2), None, None).unwrap();
    assert!(engine.diag_stop());

    let seen = drain(&mut events);
    assert!(seen.contains(&Event::TallyTestChanged));
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, Event::TallyChanged { .. })),
        "진단 색은 탈리 변경 이벤트를 내지 않는다"
    );
    engine.shutdown();
}

#[test]
fn test_commands_have_stable_json_shapes() {
    let engine = Engine::start(options()).unwrap();
    let run = |json: &str| engine.execute(serde_json::from_str::<Command>(json).unwrap());
    run(r#"{"cmd":"identify_start","target":{"number":3}}"#).unwrap();
    assert_eq!(engine.snapshot().identify.active.unwrap().tally_no, 3);
    run(r#"{"cmd":"identify_stop"}"#).unwrap();
    assert_eq!(
        run(r#"{"cmd":"identify_start","target":{"ip":"127.77.1.2"}}"#),
        Err(EngineError::Identify(IdentifyRefusal::NotConnected))
    );
    run(r#"{"cmd":"identify_all_start","numbers":[2,1]}"#).unwrap();
    assert_eq!(engine.snapshot().identify.sweep.unwrap().total, 2);
    run(r#"{"cmd":"identify_stop"}"#).unwrap();
    assert_eq!(
        run(r#"{"cmd":"identify_all_start"}"#),
        Err(EngineError::Identify(IdentifyRefusal::NoTallies))
    );
    run(r#"{"cmd":"diag_start","target":{"number":4},"interval_ms":500,"count":10}"#).unwrap();
    let running = engine.snapshot().diag.running.unwrap();
    assert_eq!(
        (running.tally_no, running.interval_ms, running.count),
        (4, 500, 10)
    );
    run(r#"{"cmd":"diag_stop"}"#).unwrap();
    assert_eq!(
        run(r#"{"cmd":"diag_start","target":{"ip":"127.77.1.2"}}"#),
        Err(EngineError::Diag(DiagRefusal::NotConnected))
    );
    // 접속해 있지 않은 주소의 번호 변경 알림은 조용히 지나간다.
    // 탈리 목록에 없는 주소의 번호 변경 알림은 받지 않았다고 돌려준다(새 번호를 조용히 버리고 성공하지 않는다).
    let unknown = Ipv4Addr::new(127, 77, 1, 2);
    for json in [
        r#"{"cmd":"tally_number_changed","ip":"127.77.1.2"}"#,
        r#"{"cmd":"tally_number_changed","ip":"127.77.1.2","new_number":5}"#,
    ] {
        let error = run(json).unwrap_err();
        assert_eq!(error, EngineError::UnknownTally(unknown));
        assert!(error.to_string().contains("127.77.1.2"), "{error}");
    }
    assert!(!engine.tally_number_changed(unknown, Some(5)));

    // 결과를 돌려주는 진입점: 시작한 순간의 결과가 JSON으로 그대로 나간다.
    let detailed = |json: &str| {
        engine
            .execute_detailed(serde_json::from_str::<Command>(json).unwrap())
            .map(|outcome| serde_json::to_value(outcome).unwrap())
    };
    assert_eq!(
        detailed(r#"{"cmd":"identify_start","target":{"number":8}}"#).unwrap(),
        serde_json::json!({"result": "identify_started", "tally_no": 8, "same_number": 0})
    );
    assert_eq!(
        detailed(r#"{"cmd":"identify_stop"}"#).unwrap(),
        serde_json::json!({"result": "stopped", "was_running": true})
    );
    assert_eq!(
        detailed(r#"{"cmd":"diag_start","target":{"number":4},"interval_ms":50}"#).unwrap(),
        serde_json::json!({
            "result": "diag_started",
            "tally_no": 4,
            "same_number": 0,
            "interval_ms": 200,
            "count": 300
        })
    );
    assert_eq!(
        detailed(r#"{"cmd":"diag_stop"}"#).unwrap(),
        serde_json::json!({"result": "stopped", "was_running": true})
    );
    let sweep = detailed(r#"{"cmd":"identify_all_start","numbers":[2,1]}"#).unwrap();
    assert_eq!(sweep["result"], "identify_all_started");
    assert_eq!(sweep["active"]["tally_no"], 1);
    assert_eq!(sweep["sweep"]["total"], 2);
    assert_eq!(
        detailed(r#"{"cmd":"identify_stop"}"#).unwrap(),
        serde_json::json!({"result": "stopped", "was_running": true})
    );
    assert_eq!(
        detailed(r#"{"cmd":"set_mode","mode":"tlin"}"#).unwrap(),
        serde_json::json!({"result": "done"})
    );
    assert_eq!(
        detailed(r#"{"cmd":"identify_start","target":{"number":41}}"#),
        Err(EngineError::Identify(IdentifyRefusal::NumberOutOfRange))
    );

    // 스냅샷 JSON 모양.
    engine.identify_start(TallyPick::Number(6)).unwrap();
    let json = serde_json::to_value(engine.snapshot()).unwrap();
    assert_eq!(json["identify"]["active"]["tally_no"], 6);
    assert_eq!(json["identify"]["active"]["blinks"], 5);
    // 같은 번호인 접속 탈리 대수는 스냅샷에서 읽는다(JSON 명령은 시작 결과를 돌려주지 않는다).
    assert_eq!(json["identify"]["active"]["same_number"], 0);
    assert_eq!(json["identify"]["sweep"]["items"][0]["same_number"], 0);
    assert!(json["identify"]["sweep"]["items"].is_array());
    assert!(json["diag"]["running"].is_null());
    assert_eq!(json["diag"]["last"]["reason"], "stopped");
    assert_eq!(
        serde_json::to_value(Event::TallyTestChanged).unwrap()["type"],
        "tally_test_changed"
    );
    engine.shutdown();
}

#[test]
fn shutdown_and_drop_end_tests_and_refuse_new_ones() {
    // 정상 종료.
    let engine = Engine::start(options()).unwrap();
    let handle = engine.handle();
    engine
        .diag_start(TallyPick::Number(1), Some(200), None)
        .unwrap();
    engine.shutdown();
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.diag.running, None);
    assert_eq!(snapshot.diag.last.unwrap().reason, DiagEndReason::Shutdown);
    assert_eq!(
        handle.diag_start(TallyPick::Number(1), None, None),
        Err(EngineError::ShuttingDown)
    );
    assert_eq!(
        handle.identify_start(TallyPick::Number(1)),
        Err(EngineError::ShuttingDown)
    );
    assert_eq!(
        handle.identify_all_start(Some(&[1])).unwrap_err(),
        EngineError::ShuttingDown
    );

    // 그냥 버려도(Drop) 같다.
    let engine = Engine::start(options()).unwrap();
    let handle = engine.handle();
    engine.identify_start(TallyPick::Number(4)).unwrap();
    drop(engine);
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.identify.active, None);
    assert_eq!(
        snapshot.identify.last.unwrap().reason,
        IdentifyEndReason::Shutdown
    );
    assert_eq!(
        handle.identify_start(TallyPick::Number(4)),
        Err(EngineError::ShuttingDown)
    );
    assert_eq!(handle.snapshot().identify.active, None);
}
