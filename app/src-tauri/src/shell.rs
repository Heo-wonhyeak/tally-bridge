//! 창·트레이·메뉴와 종료 절차.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tracing::{info, warn};

use crate::core::Core;

/// 메인 창의 이름표.
pub const MAIN_WINDOW: &str = "main";
const MENU_OPEN: &str = "open";
const MENU_QUIT: &str = "quit";

/// 메인 창을 보이게 하고 앞으로 가져온다.
pub fn show_main(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        warn!("메인 창을 찾지 못함");
        return;
    };
    let _ = window.unminimize();
    if let Err(e) = window.show() {
        warn!(%e, "창을 보이지 못함");
    }
    let _ = window.set_focus();
}

/// 트레이 아이콘과 메뉴를 단다.
pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, MENU_OPEN, "TallyBridge 열기", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "종료…", true, None::<&str>)?;
    let tray_menu = Menu::with_items(app, &[&open, &PredefinedMenuItem::separator(app)?, &quit])?;

    let tray = TrayIconBuilder::with_id("main")
        .tooltip("TallyBridge — 탈리 중계 중")
        .menu(&tray_menu)
        .show_menu_on_left_click(true);
    // 맥 메뉴 막대에는 단색 템플릿 아이콘을, 그 밖에는 앱 아이콘을 쓴다.
    #[cfg(target_os = "macos")]
    let tray = tray
        .icon(tauri::include_image!("icons/tray.png"))
        .icon_as_template(true);
    #[cfg(not(target_os = "macos"))]
    let tray = match app.default_window_icon() {
        Some(icon) => tray.icon(icon.clone()),
        None => tray,
    };
    tray.build(app)?;

    #[cfg(target_os = "macos")]
    install_app_menu(app)?;
    Ok(())
}

/// 맥 메뉴 막대. "종료"는 확인을 거치는 우리 항목으로 바꾸고, 글자 입력에 필요한 편집 메뉴를 둔다.
#[cfg(target_os = "macos")]
fn install_app_menu(app: &AppHandle) -> tauri::Result<()> {
    use tauri::menu::Submenu;

    let quit = MenuItem::with_id(
        app,
        MENU_QUIT,
        "TallyBridge 종료…",
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    let app_menu = Submenu::with_items(
        app,
        "TallyBridge",
        true,
        &[
            &PredefinedMenuItem::hide(app, Some("TallyBridge 가리기"))?,
            &PredefinedMenuItem::hide_others(app, Some("기타 가리기"))?,
            &PredefinedMenuItem::show_all(app, Some("모두 보기"))?,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    let edit_menu = Submenu::with_items(
        app,
        "편집",
        true,
        &[
            &PredefinedMenuItem::undo(app, Some("실행 취소"))?,
            &PredefinedMenuItem::redo(app, Some("실행 복귀"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, Some("오려두기"))?,
            &PredefinedMenuItem::copy(app, Some("복사하기"))?,
            &PredefinedMenuItem::paste(app, Some("붙여넣기"))?,
            &PredefinedMenuItem::select_all(app, Some("모두 선택"))?,
        ],
    )?;
    let window_menu = Submenu::with_items(
        app,
        "창",
        true,
        &[
            &PredefinedMenuItem::minimize(app, Some("최소화"))?,
            &PredefinedMenuItem::close_window(app, Some("창 닫기(중계는 계속)"))?,
        ],
    )?;
    app.set_menu(Menu::with_items(
        app,
        &[&app_menu, &edit_menu, &window_menu],
    )?)?;
    Ok(())
}

/// 트레이 메뉴와 메뉴 막대의 항목을 눌렀을 때.
pub fn on_menu_event(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        MENU_OPEN => show_main(app),
        MENU_QUIT => request_quit(app),
        _ => {}
    }
}

/// 종료를 요청받았다. 확인창을 띄우고, 사용자가 "종료"를 고른 경우에만 끝낸다.
pub fn request_quit(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<Core>>() else {
        // 엔진이 뜨지 못한 상태다. 막을 이유가 없다.
        app.exit(0);
        return;
    };
    if state.quit_dialog_open.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    app.dialog()
        .message(
            "TallyBridge를 종료하면 모든 탈리가 꺼집니다.\n방송 중에는 종료하지 마세요.\n\n창만 닫으면 종료되지 않고 탈리 중계는 계속됩니다.",
        )
        .title("TallyBridge 종료")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "종료".to_string(),
            "취소".to_string(),
        ))
        .show(move |confirmed| {
            if let Some(state) = handle.try_state::<Arc<Core>>() {
                state.quit_dialog_open.store(false, Ordering::SeqCst);
            }
            if confirmed {
                quit_now(&handle);
            } else {
                info!("종료 취소");
            }
        });
}

/// 탈리를 모두 끄고 설정을 저장한 뒤 앱을 끝낸다.
fn quit_now(app: &AppHandle) {
    let engine = app.try_state::<Arc<Core>>().and_then(|core| {
        core.quitting.store(true, Ordering::SeqCst);
        core.take_engine()
    });
    let handle = app.clone();
    // 엔진 종료는 소등 패킷이 나갈 시간(약 0.2초)을 기다리므로 화면 스레드 밖에서 한다.
    let spawned = std::thread::Builder::new()
        .name("tallybridge-quit".into())
        .spawn(move || {
            if let Some(engine) = engine {
                info!("사용자가 종료를 확인함: 탈리를 끄고 엔진을 내림");
                engine.shutdown();
            }
            handle.exit(0);
        });
    if let Err(e) = spawned {
        warn!(%e, "종료 스레드를 만들지 못해 바로 끝냄");
        app.exit(0);
    }
}

/// 엔진을 띄우지 못했을 때: 이유를 보여 주고 끝낸다.
pub fn fatal(app: &AppHandle, reason: &str) {
    let handle = app.clone();
    app.dialog()
        .message(format!(
            "TallyBridge를 시작하지 못했습니다.\n\n{reason}\n\n컴퓨터를 다시 켠 뒤에도 같으면 로그 폴더의 파일을 관리자에게 전달하세요."
        ))
        .title("TallyBridge")
        .kind(MessageDialogKind::Error)
        .show(move |_| handle.exit(1));
}
