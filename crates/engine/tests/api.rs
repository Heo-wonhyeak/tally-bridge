//! 공개 API 시험(네트워크 상대 없이 엔진만).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tallybridge_engine::{
    AtemState, BindErrorKind, Command, Engine, EngineError, EngineHandle, EngineOptions, Event,
    Mode, ServerState, TargetOrigin, DEFAULT_MODE,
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
