//! 화면 자동 확인·캡처(개발용, `qa` 기능).
//!
//! `qa` 기능으로 빌드하고 `TALLYBRIDGE_QA_OUT=<폴더>`로 실행하면, 화면 쪽 자동 확인 스크립트가 실제 앱
//! 창의 화면(웹뷰가 그린 내용)을 PNG로 떠서 이 명령으로 넘긴다. 배포 빌드에는 들어가지 않는다.

use crate::core::Core;

/// 파일 이름에 쓸 수 있게 정리한다(영문·숫자·`-`·`_`만, 64자까지).
#[cfg_attr(not(feature = "qa"), allow(dead_code))]
fn clean_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// PNG 한 장을 저장하고 경로를 돌려준다.
#[cfg(feature = "qa")]
pub fn save(core: &Core, name: &str, data_url: &str) -> Result<String, String> {
    use base64::Engine as _;
    let dir = core
        .env
        .qa_out
        .as_ref()
        .ok_or_else(|| "TALLYBRIDGE_QA_OUT이 없습니다.".to_string())?;
    let name = clean_name(name).ok_or_else(|| "캡처 이름이 비어 있습니다.".to_string())?;
    let encoded = data_url
        .strip_prefix("data:image/png;base64,")
        .ok_or_else(|| "PNG 데이터가 아닙니다.".to_string())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|e| format!("PNG 데이터를 풀지 못했습니다: {e}"))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("폴더를 만들지 못했습니다: {e}"))?;
    let path = dir.join(format!("{name}.png"));
    std::fs::write(&path, bytes).map_err(|e| format!("파일을 쓰지 못했습니다: {e}"))?;
    Ok(path.display().to_string())
}

/// `qa` 기능 없이 빌드하면 쓸 수 없다.
#[cfg(not(feature = "qa"))]
pub fn save(_core: &Core, _name: &str, _data_url: &str) -> Result<String, String> {
    Err("이 빌드에서는 쓸 수 없는 기능입니다.".into())
}

/// 자동 확인 기록 한 줄을 `qa-log.txt`에 덧붙인다.
#[cfg(feature = "qa")]
pub fn log(core: &Core, line: &str) -> Result<(), String> {
    use std::io::Write as _;
    let dir = core
        .env
        .qa_out
        .as_ref()
        .ok_or_else(|| "TALLYBRIDGE_QA_OUT이 없습니다.".to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("폴더를 만들지 못했습니다: {e}"))?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("qa-log.txt"))
        .map_err(|e| format!("기록 파일을 열지 못했습니다: {e}"))?;
    writeln!(file, "{line}").map_err(|e| format!("기록하지 못했습니다: {e}"))
}

/// `qa` 기능 없이 빌드하면 쓸 수 없다.
#[cfg(not(feature = "qa"))]
pub fn log(_core: &Core, _line: &str) -> Result<(), String> {
    Err("이 빌드에서는 쓸 수 없는 기능입니다.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("01-main_view").as_deref(), Some("01-main_view"));
        assert_eq!(clean_name("../../etc/passwd").as_deref(), Some("etcpasswd"));
        assert_eq!(clean_name("메인"), None);
    }
}
