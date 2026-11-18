//! TallyBridge 데스크톱 앱 실행 파일.

// 윈도우 배포 빌드에서 콘솔 창이 뜨지 않게 한다.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    tallybridge_app::run()
}
