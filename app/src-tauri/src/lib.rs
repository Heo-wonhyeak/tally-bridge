//! TallyBridge 데스크톱 앱.
//!
//! - 엔진 기동: [`tallybridge_engine::Engine`]을 띄운다. 엔진은 자기 전용 런타임(별도 스레드)에서
//!   돌기 때문에 창이나 화면 코드가 멈춰도 중계는 계속된다.
//! - 창을 닫으면 종료하지 않고 트레이로 숨는다. 중계는 계속된다.
//! - 종료는 트레이 메뉴(맥은 ⌘Q 포함)의 "종료"로만 하고, "종료하면 탈리가 꺼진다"는 확인을 받는다.
//! - 중복 실행 방지: 두 번째로 실행하면 새로 뜨지 않고 이미 떠 있는 창을 앞으로 가져온다.
//! - 로그인 시 자동 실행(기본 끔)은 `--hidden` 인자로 창 없이 트레이에서 시작한다.
//! - 화면 명령은 [`commands`], 엔진 상태 전달은 [`pump`](초당 갱신 상한)에 있다.

mod commands;
mod core;
mod devices;
mod env;
mod finder;
mod fsutil;
mod jobs;
mod probe;
mod pump;
mod qa;
mod revert;
mod secrets;
mod shell;
mod sites;
mod ui_settings;

use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use tauri::{Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;
use tracing::{error, info, warn};

use crate::core::Core;
use crate::env::{RuntimeEnv, ARG_HIDDEN};

/// 엔진과 저장소를 띄우고 상태를 등록한다. 실패해도 panic하지 않고 사용자에게 알린 뒤 끝낸다.
fn start(app: &tauri::App) {
    let env = RuntimeEnv::from_process();
    let hidden = env.start_hidden;
    let core = match Core::start(env) {
        Ok(core) => Arc::new(core),
        Err(reason) => {
            error!(%reason, "엔진을 시작하지 못함");
            shell::fatal(app.handle(), &reason);
            return;
        }
    };
    // 예상하지 못한 panic도 로그에 남긴다(엔진 태스크는 스스로 다시 뜬다).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        error!(%panic, "예상하지 못한 오류(panic)");
        default_hook(panic);
    }));
    info!(
        version = env!("CARGO_PKG_VERSION"),
        data_dir = %core.env.data_dir.display(),
        simulated = core.env.simulated(),
        "TallyBridge 앱 시작"
    );
    for warning in &core.warnings {
        warn!(%warning, "시작 경고");
    }
    app.manage(core.clone());
    pump::spawn(app.handle().clone(), core);

    if let Err(e) = shell::install(app.handle()) {
        // 트레이가 없으면 창을 닫은 뒤 다시 열 길이 없어진다. 그래도 중계는 계속된다.
        error!(%e, "트레이·메뉴를 만들지 못함");
    }
    if !hidden {
        shell::show_main(app.handle());
    }
}

/// 앱을 실행한다.
pub fn run() -> ExitCode {
    let builder = tauri::Builder::default()
        // 중복 실행 방지는 맨 먼저 건다. 두 번째 프로세스는 엔진을 띄우기 전에 여기서 끝난다.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            info!("두 번째 실행을 감지해 기존 창을 앞으로 가져옴");
            shell::show_main(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![ARG_HIDDEN]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        // 맥 기본 메뉴의 "종료"는 확인 없이 바로 끝내므로 쓰지 않고 직접 만든 메뉴를 단다.
        .enable_macos_default_menu(false)
        .on_menu_event(shell::on_menu_event)
        .on_window_event(|window, event| {
            // 창 닫기 = 숨기기. 엔진은 계속 돈다.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if let Err(e) = window.hide() {
                    warn!(%e, "창을 숨기지 못함");
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_initial,
            commands::get_snapshot,
            commands::get_ui,
            commands::apply_control,
            commands::set_theme,
            commands::set_expected,
            commands::set_alias,
            commands::set_card_filter,
            commands::copy_text,
            commands::open_log_folder,
            commands::set_autostart,
            commands::list_sites,
            commands::save_site,
            commands::delete_site,
            commands::export_site,
            commands::import_site,
            commands::check_site_addresses,
            commands::revert_targets,
            commands::get_job,
            commands::start_move,
            commands::send_trial,
            commands::confirm_trial,
            commands::send_rest,
            commands::stop_rest,
            commands::send_one,
            commands::close_job,
            commands::list_backups,
            commands::start_revert,
            commands::start_recovery,
            commands::recovery_read,
            commands::recovery_send,
            commands::recovery_forget,
            commands::get_scan,
            commands::scan_tallies,
            commands::scan_address,
            commands::start_relink,
            commands::check_arrival,
            commands::get_tally_settings,
            commands::read_tally_settings,
            commands::brightness_scale,
            commands::tally_edit_history,
            commands::start_device_edit,
            commands::run_device_edit,
            commands::identify_start,
            commands::identify_all_start,
            commands::identify_stop,
            commands::dismiss_onboarding,
            commands::qa_flow,
            commands::qa_enabled,
            commands::qa_save,
            commands::qa_log,
            commands::show_window,
        ])
        .setup(|app| {
            start(app);
            Ok(())
        });

    let app = match builder.build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(e) => {
            eprintln!("TallyBridge를 시작하지 못했습니다: {e}");
            return ExitCode::FAILURE;
        }
    };
    app.run(|handle, event| match event {
        // 창이 모두 닫혀도, 맥에서 다른 경로로 종료 요청이 와도 확인 없이는 끝내지 않는다.
        RunEvent::ExitRequested { api, code, .. } => {
            let confirmed = handle
                .try_state::<Arc<Core>>()
                .is_none_or(|core| core.quitting.load(Ordering::SeqCst));
            if code.is_none() && !confirmed {
                api.prevent_exit();
            }
        }
        // 맥: 독 아이콘을 누르면 숨겨 둔 창을 다시 보여 준다.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => shell::show_main(handle),
        _ => {}
    });
    ExitCode::SUCCESS
}
