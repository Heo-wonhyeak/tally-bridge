//! 파일 로그. 앱 데이터 폴더의 `logs/` 아래에 하루 단위로 돌리고 14개까지 남긴다.

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;

/// 남겨 두는 로그 파일 수.
pub const MAX_LOG_FILES: usize = 14;

/// 살아 있는 동안 로그가 파일로 흘러간다. 앱이 끝날 때까지 쥐고 있어야 한다.
#[must_use = "버리면 로그 기록이 멈춘다"]
pub struct LogGuard {
    _guard: WorkerGuard,
}

/// `data_dir/logs`에 파일 로그를 건다.
///
/// 로그 레벨은 `TALLYBRIDGE_LOG` 환경 변수(예: `debug`, `tallybridge_engine=trace`)로
/// 바꿀 수 있고 기본은 `info`다. 기록은 별도 스레드가 하므로 중계 루프를 막지 않는다.
/// 프로세스에서 한 번만 성공한다.
pub fn init_file_logging(data_dir: &Path) -> Result<LogGuard, String> {
    let dir = data_dir.join("logs");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("로그 폴더를 만들지 못했습니다({}): {e}", dir.display()))?;
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("tallybridge")
        .filename_suffix("log")
        .max_log_files(MAX_LOG_FILES)
        .build(&dir)
        .map_err(|e| format!("로그 파일을 열지 못했습니다({}): {e}", dir.display()))?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = std::env::var("TALLYBRIDGE_LOG")
        .ok()
        .and_then(|spec| EnvFilter::try_new(spec).ok())
        .unwrap_or_else(|| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .try_init()
        .map_err(|e| format!("로그 설정에 실패했습니다: {e}"))?;
    Ok(LogGuard { _guard: guard })
}
