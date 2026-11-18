//! 설정 파일(JSON)과 장비별 매핑 프로필.
//!
//! 파일은 OS별 앱 데이터 폴더의 `settings.json`이다. 저장은 임시 파일에 쓰고 fsync한 뒤
//! 이름을 바꾸는 방식이라, 저장 도중 전원이 꺼져도 예전 파일이나 새 파일 중 하나가 남는다.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::defaults::{DEFAULT_MODE, TALLY_SLOTS};
use crate::mixer::{identity_table, MapTable};
use crate::model::{AtemTarget, Mode, ProfileMatch};
use crate::util::unix_ms_now;

/// 설정 파일 이름.
pub const SETTINGS_FILE: &str = "settings.json";

/// 장비 하나의 매핑 프로필.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// 제품명(`_pin`).
    pub product_name: String,
    /// 장비 IP.
    pub ip: Ipv4Addr,
    /// 슬롯 1..40이 보는 ATEM 입력 번호(0 = 꺼짐).
    pub mapping: Vec<u16>,
    /// 마지막 수정 시각(유닉스 ms).
    #[serde(default)]
    pub updated_unix_ms: u64,
}

/// [`Config::resolve_profile`]의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileResolution {
    /// 적용할 매핑 표.
    pub table: MapTable,
    /// 어떤 규칙으로 골랐는지.
    pub matched: ProfileMatch,
    /// 매핑을 가져온 프로필의 키.
    pub source_key: Option<String>,
}

/// 저장되는 설정.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 파일 형식 버전.
    pub version: u32,
    /// 사용자가 고른 모드. 없으면 [`DEFAULT_MODE`]를 따른다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// 탈리 서버 바인드 IP. 없으면 0.0.0.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bind_ip: Option<Ipv4Addr>,
    /// 사용자가 직접 고른 ATEM(수동 IP 또는 후보 선택). 다음 실행 때 다시 접속한다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atem_target: Option<AtemTarget>,
    /// 검색 후보가 하나면 자동 연결할지.
    pub auto_connect: bool,
    /// 탈리 신호 세기를 읽는 주기(초). 없으면 기본값, 0이면 끔.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal_poll_secs: Option<u32>,
    /// 장비별 매핑. 키는 [`profile_key`].
    pub profiles: BTreeMap<String, Profile>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: 1,
            mode: None,
            bind_ip: None,
            atem_target: None,
            auto_connect: true,
            signal_poll_secs: None,
            profiles: BTreeMap::new(),
        }
    }
}

impl Config {
    /// 실제로 쓸 모드.
    pub fn effective_mode(&self) -> Mode {
        self.mode.unwrap_or(DEFAULT_MODE)
    }

    /// 실제로 쓸 신호 세기 읽기 주기(초). 0이면 끔.
    pub fn effective_signal_poll_secs(&self) -> u32 {
        crate::defaults::clamp_signal_poll_secs(
            self.signal_poll_secs
                .unwrap_or(crate::defaults::DEFAULT_SIGNAL_POLL_SECS),
        )
    }

    /// 실제로 쓸 바인드 IP.
    pub fn effective_bind_ip(&self) -> Ipv4Addr {
        self.bind_ip.unwrap_or(Ipv4Addr::UNSPECIFIED)
    }

    /// 프로필의 매핑 표. 저장된 것이 없거나 형식이 틀리면 항등.
    pub fn table_for(&self, key: &str) -> MapTable {
        self.profiles
            .get(key)
            .and_then(|p| normalize_table(&p.mapping).ok())
            .unwrap_or_else(identity_table)
    }

    /// 연결된 장비에 쓸 매핑을 고른다.
    ///
    /// 1. `제품명@IP`가 정확히 같은 프로필이 있으면 그것.
    /// 2. 없고 제품명이 같은 프로필이 정확히 하나면 그것(ATEM의 IP만 바뀐 경우).
    /// 3. 제품명이 같은 프로필이 둘 이상이면 고르지 않고 항등.
    pub fn resolve_profile(&self, product_name: &str, ip: Ipv4Addr) -> ProfileResolution {
        let key = profile_key(product_name, ip);
        if self.profiles.contains_key(&key) {
            return ProfileResolution {
                table: self.table_for(&key),
                matched: ProfileMatch::Exact,
                source_key: Some(key),
            };
        }
        let name = product_name.trim();
        let mut same_name = self
            .profiles
            .iter()
            .filter(|(_, profile)| profile.product_name.trim() == name)
            .map(|(key, _)| key);
        match (same_name.next(), same_name.next()) {
            (Some(only), None) => ProfileResolution {
                table: self.table_for(only),
                matched: ProfileMatch::ProductName,
                source_key: Some(only.clone()),
            },
            (Some(_), Some(_)) => ProfileResolution {
                table: identity_table(),
                matched: ProfileMatch::Ambiguous,
                source_key: None,
            },
            _ => ProfileResolution {
                table: identity_table(),
                matched: ProfileMatch::None,
                source_key: None,
            },
        }
    }

    /// 프로필을 넣거나 고친다.
    pub fn upsert_profile(&mut self, product_name: &str, ip: Ipv4Addr, table: &MapTable) -> String {
        let key = profile_key(product_name, ip);
        self.profiles.insert(
            key.clone(),
            Profile {
                product_name: product_name.trim().to_string(),
                ip,
                mapping: table.to_vec(),
                updated_unix_ms: unix_ms_now(),
            },
        );
        key
    }
}

/// 장비 식별 키: `제품명@IP`.
pub fn profile_key(product_name: &str, ip: Ipv4Addr) -> String {
    format!("{}@{}", product_name.trim(), ip)
}

/// 길이 40인 매핑 표로 맞춘다. 길이가 다르면 오류.
pub fn normalize_table(values: &[u16]) -> Result<MapTable, String> {
    if values.len() != TALLY_SLOTS {
        return Err(format!(
            "매핑 표는 {TALLY_SLOTS}칸이어야 합니다(받은 칸 수 {}).",
            values.len()
        ));
    }
    let mut table = [0u16; TALLY_SLOTS];
    table.copy_from_slice(values);
    Ok(table)
}

/// 기본 앱 데이터 폴더.
///
/// macOS `~/Library/Application Support/TallyBridge`, Windows `%APPDATA%\TallyBridge\data`.
pub fn default_data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "TallyBridge").map(|d| d.data_dir().to_path_buf())
}

/// 설정을 읽는다. 파일이 없으면 기본값, 깨졌으면 옆으로 치워 두고 기본값으로 시작한다.
///
/// 두 번째 값은 사용자에게 알릴 경고다.
pub fn load(dir: &Path) -> (Config, Option<String>) {
    let path = dir.join(SETTINGS_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (Config::default(), None),
        Err(e) => {
            return (
                Config::default(),
                Some(format!(
                    "설정 파일을 읽지 못했습니다({}): {e}",
                    path.display()
                )),
            )
        }
    };
    match serde_json::from_str::<Config>(&text) {
        Ok(config) => (config, None),
        Err(e) => {
            let backup = dir.join(format!("settings.corrupt-{}.json", unix_ms_now()));
            let moved = fs::rename(&path, &backup).is_ok();
            let note = if moved {
                format!(
                    "설정 파일이 깨져 기본값으로 시작합니다. 원본은 {}에 보관했습니다: {e}",
                    backup.display()
                )
            } else {
                format!("설정 파일이 깨져 기본값으로 시작합니다: {e}")
            };
            (Config::default(), Some(note))
        }
    }
}

/// 설정을 원자적으로 저장한다.
pub fn save_atomic(dir: &Path, config: &Config) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let json = serde_json::to_vec_pretty(config).map_err(io::Error::other)?;
    let path = dir.join(SETTINGS_FILE);
    // 임시 파일 이름은 호출마다 다르게 한다. 같은 프로세스에서 저장이 겹쳐도 서로의 임시
    // 파일을 건드리지 않는다(엔진은 저장 잠금으로 직렬화하지만 이 함수만으로도 안전하게).
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        "{SETTINGS_FILE}.tmp-{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&json)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tallybridge-config-{tag}-{}-{}",
            std::process::id(),
            unix_ms_now()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = temp_dir("missing");
        let (config, warning) = load(&dir);
        assert_eq!(config, Config::default());
        assert!(warning.is_none());
        assert_eq!(config.effective_mode(), DEFAULT_MODE);
        assert_eq!(config.effective_bind_ip(), Ipv4Addr::UNSPECIFIED);
        assert!(config.auto_connect);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = temp_dir("roundtrip");
        let mut config = Config {
            mode: Some(Mode::Tlin),
            bind_ip: Some(Ipv4Addr::new(192, 168, 0, 10)),
            atem_target: AtemTarget::parse("192.168.0.240"),
            ..Config::default()
        };
        let mut table = identity_table();
        table[0] = 3;
        table[2] = 1;
        let key = config.upsert_profile(" ATEM Mini Pro ", Ipv4Addr::new(192, 168, 0, 240), &table);
        assert_eq!(key, "ATEM Mini Pro@192.168.0.240");
        save_atomic(&dir, &config).unwrap();
        // 임시 파일이 남지 않는다.
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec![SETTINGS_FILE.to_string()]);

        let (loaded, warning) = load(&dir);
        assert!(warning.is_none());
        assert_eq!(loaded, config);
        assert_eq!(loaded.table_for(&key), table);
        assert_eq!(loaded.table_for("없는 장비@1.2.3.4"), identity_table());

        // 덮어쓰기도 된다(윈도우의 rename 교체 포함).
        config.mode = None;
        save_atomic(&dir, &config).unwrap();
        assert_eq!(load(&dir).0.mode, None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_saves_never_corrupt_the_file() {
        // 여러 스레드가 동시에 저장해도 파일은 항상 온전한 설정 하나다.
        let dir = temp_dir("concurrent");
        let writers: Vec<_> = (0..8u8)
            .map(|writer| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    for round in 0..40u8 {
                        let mut config = Config::default();
                        let mut table = identity_table();
                        table[0] = u16::from(writer) * 100 + u16::from(round);
                        config.upsert_profile(
                            "ATEM Mini Pro",
                            Ipv4Addr::new(10, 0, 0, writer),
                            &table,
                        );
                        save_atomic(&dir, &config).unwrap();
                        let (loaded, warning) = load(&dir);
                        assert!(warning.is_none(), "{warning:?}");
                        assert_eq!(loaded.profiles.len(), 1);
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            vec![SETTINGS_FILE.to_string()],
            "임시 파일이 남지 않는다"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_file_is_set_aside() {
        let dir = temp_dir("corrupt");
        fs::write(dir.join(SETTINGS_FILE), b"{ not json").unwrap();
        let (config, warning) = load(&dir);
        assert_eq!(config, Config::default());
        assert!(warning.is_some());
        assert!(!dir.join(SETTINGS_FILE).exists());
        let kept = fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("settings.corrupt-")
        });
        assert!(kept);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_fields_and_partial_files_load() {
        let dir = temp_dir("partial");
        fs::write(
            dir.join(SETTINGS_FILE),
            br#"{"mode":"tlin","future_field":1}"#,
        )
        .unwrap();
        let (config, warning) = load(&dir);
        assert!(warning.is_none());
        assert_eq!(config.mode, Some(Mode::Tlin));
        assert!(config.auto_connect);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn profile_resolution_rules() {
        let mut table_a = identity_table();
        table_a[0] = 3;
        let mut table_b = identity_table();
        table_b[0] = 5;
        let ip_a = Ipv4Addr::new(192, 168, 10, 240);
        let ip_b = Ipv4Addr::new(192, 168, 10, 241);
        let ip_new = Ipv4Addr::new(10, 0, 0, 7);

        let mut config = Config::default();
        // 프로필이 없으면 항등.
        let none = config.resolve_profile("ATEM Mini Pro", ip_a);
        assert_eq!(none.matched, ProfileMatch::None);
        assert_eq!(none.table, identity_table());
        assert_eq!(none.source_key, None);

        let key_a = config.upsert_profile("ATEM Mini Pro", ip_a, &table_a);
        // 정확히 같은 키가 우선.
        let exact = config.resolve_profile("ATEM Mini Pro", ip_a);
        assert_eq!(exact.matched, ProfileMatch::Exact);
        assert_eq!(exact.table, table_a);
        assert_eq!(exact.source_key, Some(key_a.clone()));
        // IP만 바뀌었고 같은 제품명 프로필이 하나뿐이면 그 매핑을 쓴다.
        let by_name = config.resolve_profile(" ATEM Mini Pro ", ip_new);
        assert_eq!(by_name.matched, ProfileMatch::ProductName);
        assert_eq!(by_name.table, table_a);
        assert_eq!(by_name.source_key, Some(key_a.clone()));
        // 제품명이 다르면 쓰지 않는다.
        let other = config.resolve_profile("ATEM Mini", ip_new);
        assert_eq!(other.matched, ProfileMatch::None);
        assert_eq!(other.table, identity_table());

        // 같은 제품명 프로필이 둘이면 고르지 않는다.
        let key_b = config.upsert_profile("ATEM Mini Pro", ip_b, &table_b);
        let ambiguous = config.resolve_profile("ATEM Mini Pro", ip_new);
        assert_eq!(ambiguous.matched, ProfileMatch::Ambiguous);
        assert_eq!(ambiguous.table, identity_table());
        assert_eq!(ambiguous.source_key, None);
        // 그래도 정확히 같은 키는 계속 맞는다.
        let exact_b = config.resolve_profile("ATEM Mini Pro", ip_b);
        assert_eq!(exact_b.matched, ProfileMatch::Exact);
        assert_eq!(exact_b.table, table_b);
        assert_eq!(exact_b.source_key, Some(key_b));
    }

    #[test]
    fn bad_profile_mapping_falls_back_to_identity() {
        let mut config = Config::default();
        config.profiles.insert(
            "X@1.1.1.1".into(),
            Profile {
                product_name: "X".into(),
                ip: Ipv4Addr::new(1, 1, 1, 1),
                mapping: vec![1, 2, 3],
                updated_unix_ms: 0,
            },
        );
        assert_eq!(config.table_for("X@1.1.1.1"), identity_table());
        assert!(normalize_table(&[0; 39]).is_err());
        assert!(normalize_table(&[0; 40]).is_ok());
    }
}
