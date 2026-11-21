//! 작은 JSON 파일을 안전하게 읽고 쓰는 도우미.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::Serialize;

/// JSON으로 원자적으로 쓴다(임시 파일 → fsync → 이름 바꾸기).
///
/// 쓰는 도중 전원이 꺼져도 예전 파일이나 새 파일 중 하나가 남는다. 임시 파일 이름은 저장마다 다르다.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut json = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    json.push(b'\n');
    write_bytes_atomic(path, &json)
}

/// 바이트를 같은 폴더의 임시 파일에 쓰고 이름을 바꿔 넣는다(쓰다 실패해도 예전 파일이 남는다).
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("저장할 폴더를 알 수 없습니다"))?;
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("data.json");
    let tmp = dir.join(format!(
        "{name}.tmp-{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// JSON 파일을 읽는다. 파일이 없으면 `Ok(None)`.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let text = match tallybridge_engine::config::read_settings_text(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "{} 을(를) 읽지 못했습니다: {error}",
                path.display()
            ))
        }
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|error| format!("{} 의 형식이 올바르지 않습니다: {error}", path.display()))
}

/// 깨진 파일을 옆으로 치워 둔다(덮어써서 잃지 않게). 치운 경로를 돌려준다.
pub fn set_aside(path: &Path) -> Option<std::path::PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let name = path.file_name()?.to_str()?;
    let aside = path.with_file_name(format!("{name}.corrupt-{stamp}"));
    fs::rename(path, &aside).ok().map(|()| aside)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod testing {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// 시험마다 다른 임시 폴더.
    pub fn temp_dir(tag: &str) -> PathBuf {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tallybridge-app-{tag}-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_missing_file() {
        let dir = testing::temp_dir("fsutil");
        let path = dir.join("nested").join("value.json");
        assert_eq!(read_json::<Vec<u8>>(&path).unwrap(), None);
        write_json_atomic(&path, &vec![1u8, 2, 3]).unwrap();
        assert_eq!(read_json::<Vec<u8>>(&path).unwrap(), Some(vec![1, 2, 3]));
        // 임시 파일이 남지 않는다.
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(names.len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_file_is_an_error_and_can_be_set_aside() {
        let dir = testing::temp_dir("fsutil-corrupt");
        let path = dir.join("value.json");
        fs::write(&path, "{not json").unwrap();
        assert!(read_json::<Vec<u8>>(&path).is_err());
        let aside = set_aside(&path).unwrap();
        assert!(aside.exists());
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }
}
