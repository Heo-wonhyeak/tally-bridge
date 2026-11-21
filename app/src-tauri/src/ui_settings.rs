//! 화면 쪽 설정(`ui.json`).
//!
//! - 장비(ATEM 프로필 키 = 제품명@IP)마다: 있어야 하는 탈리 번호, 카메라 이름(별칭), 카드 표시 방식.
//! - 전체: 화면 밝기(시스템 따름/밝게/어둡게).
//!
//! 엔진의 `settings.json`과는 다른 파일이다. 엔진은 이 값을 모른다(중계에 쓰이지 않는다).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::fsutil;

/// 파일 이름.
pub const UI_SETTINGS_FILE: &str = "ui.json";
/// 탈리 번호의 최댓값(엔진의 탈리 슬롯 수).
const MAX_TALLY_NO: u8 = 40;
/// 카메라 이름의 최대 글자 수.
pub const MAX_ALIAS_CHARS: usize = 16;

/// 화면 밝기.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// 컴퓨터 설정을 따른다(기본).
    #[default]
    System,
    /// 밝게.
    Light,
    /// 어둡게.
    Dark,
}

/// 메인 화면 카드 표시 방식.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardFilter {
    /// 사용하는 탈리만(있어야 하는 탈리 + 접속한 탈리).
    Used,
    /// ATEM 입력 전체.
    All,
}

/// 장비 하나의 화면 설정.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DeviceUi {
    /// 제품명(ATEM의 IP만 바뀌었을 때 같은 장비로 알아보는 데 쓴다).
    pub product_name: String,
    /// 있어야 하는 탈리 번호(오름차순, 중복 없음).
    pub expected: Vec<u8>,
    /// 탈리 번호 → 카메라 이름. 비어 있으면 'CAM n'.
    pub aliases: BTreeMap<u8, String>,
    /// 카드 표시 방식. 없으면 있어야 하는 탈리가 있을 때 '사용하는 탈리만', 없으면 '전체'.
    pub card_filter: Option<CardFilter>,
}

impl DeviceUi {
    fn is_empty(&self) -> bool {
        self.expected.is_empty() && self.aliases.is_empty() && self.card_filter.is_none()
    }
}

/// 저장되는 화면 설정.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// 파일 형식 버전.
    pub version: u32,
    /// 화면 밝기.
    pub theme: Theme,
    /// 장비 프로필 키(제품명@IP) → 화면 설정.
    pub devices: BTreeMap<String, DeviceUi>,
    /// 첫 실행 안내('처음 시작하기' 권유)를 닫았는지. 닫으면 다시 띄우지 않는다.
    pub onboarding_dismissed: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        UiSettings {
            version: 2,
            theme: Theme::System,
            devices: BTreeMap::new(),
            onboarding_dismissed: false,
        }
    }
}

/// 지금 연결된 장비에 적용되는 화면 설정.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceUiView {
    /// 설정.
    pub ui: DeviceUi,
    /// 값을 가져온 장비 키. 없으면 아직 저장한 것이 없다.
    pub source_key: Option<String>,
    /// 지금 장비의 키와 정확히 같은지. 거짓이면 제품명이 같은 다른 IP의 값을 빌려 쓴 것이다.
    pub exact: bool,
}

impl UiSettings {
    /// 연결된 장비에 적용할 값을 고른다. 엔진의 매핑 프로필과 같은 규칙이다:
    /// 키가 정확히 같으면 그것, 없고 제품명이 같은 항목이 정확히 하나면 그것.
    pub fn resolve(&self, key: Option<&str>, product_name: Option<&str>) -> DeviceUiView {
        let empty = DeviceUiView {
            ui: DeviceUi::default(),
            source_key: None,
            exact: false,
        };
        let Some(key) = key else {
            return empty;
        };
        if let Some(ui) = self.devices.get(key) {
            return DeviceUiView {
                ui: ui.clone(),
                source_key: Some(key.to_string()),
                exact: true,
            };
        }
        let Some(name) = product_name.map(str::trim) else {
            return empty;
        };
        let mut same = self
            .devices
            .iter()
            .filter(|(_, ui)| ui.product_name.trim() == name);
        match (same.next(), same.next()) {
            (Some((source, ui)), None) => DeviceUiView {
                ui: ui.clone(),
                source_key: Some(source.clone()),
                exact: false,
            },
            _ => empty,
        }
    }
}

/// 번호 목록을 정리한다(1~40, 오름차순, 중복 제거).
fn normalize(numbers: &[u8]) -> Result<Vec<u8>, String> {
    if let Some(bad) = numbers
        .iter()
        .find(|number| !(1..=MAX_TALLY_NO).contains(*number))
    {
        return Err(format!(
            "탈리 번호는 1~{MAX_TALLY_NO}이어야 합니다(받은 값 {bad})."
        ));
    }
    let mut clean = numbers.to_vec();
    clean.sort_unstable();
    clean.dedup();
    Ok(clean)
}

/// 장비 설정을 바꾸는 방법.
pub enum DeviceChange {
    /// 있어야 하는 탈리 번호.
    Expected(Vec<u8>),
    /// 카메라 이름 하나(빈 값이면 지운다).
    Alias {
        /// 탈리 번호.
        slot: u8,
        /// 이름.
        name: String,
    },
    /// 카드 표시 방식.
    Filter(CardFilter),
}

/// 화면 설정 저장소.
#[derive(Debug)]
pub struct UiSettingsStore {
    path: PathBuf,
    inner: Mutex<UiSettings>,
    /// 기존 파일을 읽지 못했고 옆으로 치우지도 못했다. 원본을 기본값으로 덮어쓰지 않게 저장을 막는다.
    blocked: Option<String>,
}

impl UiSettingsStore {
    /// 폴더에서 읽는다. 깨진 파일은 옆으로 치우고 기본값으로 시작한다(두 번째 값이 경고).
    pub fn load(dir: &Path) -> (UiSettingsStore, Option<String>) {
        let path = dir.join(UI_SETTINGS_FILE);
        let mut blocked = None;
        let (settings, warning) = match fsutil::read_json::<UiSettings>(&path) {
            Ok(Some(settings)) => (settings, None),
            Ok(None) => (UiSettings::default(), None),
            Err(error) => {
                let note = match fsutil::set_aside(&path) {
                    Some(aside) => format!(
                        "화면 설정 파일이 깨져 기본값으로 시작합니다. 원본은 {} 에 보관했습니다. ({error})",
                        aside.display()
                    ),
                    None => {
                        let note = format!(
                            "화면 설정 파일이 깨져 기본값으로 시작합니다. 원본을 옮기지 못해, 지키려고 이번 실행에서는 화면 설정을 저장하지 않습니다. ({error})"
                        );
                        blocked = Some(note.clone());
                        note
                    }
                };
                (UiSettings::default(), Some(note))
            }
        };
        (
            UiSettingsStore {
                path,
                inner: Mutex::new(settings),
                blocked,
            },
            warning,
        )
    }

    fn lock(&self) -> MutexGuard<'_, UiSettings> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 현재 설정.
    pub fn get(&self) -> UiSettings {
        self.lock().clone()
    }

    /// 고친 설정을 파일에 쓰고 반영한다. 잠금을 쥔 채 파일까지 써서 겹친 저장이 옛 내용으로 덮지 않게 한다.
    fn update(&self, change: impl FnOnce(&mut UiSettings)) -> Result<UiSettings, String> {
        if let Some(why) = &self.blocked {
            return Err(why.clone());
        }
        let mut settings = self.lock();
        let mut next = settings.clone();
        change(&mut next);
        fsutil::write_json_atomic(&self.path, &next)
            .map_err(|error| format!("화면 설정을 저장하지 못했습니다: {error}"))?;
        *settings = next.clone();
        Ok(next)
    }

    /// 화면 밝기를 정한다.
    pub fn set_theme(&self, theme: Theme) -> Result<UiSettings, String> {
        self.update(|settings| settings.theme = theme)
    }

    /// 첫 실행 안내를 닫는다(저장한다).
    pub fn dismiss_onboarding(&self) -> Result<UiSettings, String> {
        self.update(|settings| settings.onboarding_dismissed = true)
    }

    /// 연결된 장비의 화면 설정 하나를 바꾼다.
    ///
    /// 그 장비의 설정이 아직 없고 제품명이 같은 다른 장비(IP만 다른)의 설정을 빌려 쓰고 있었다면,
    /// 빌려 온 값을 이 장비의 것으로 복사한 뒤 고친다.
    pub fn change_device(
        &self,
        key: &str,
        product_name: &str,
        change: DeviceChange,
    ) -> Result<UiSettings, String> {
        let key = key.trim();
        if key.is_empty() {
            return Err("연결된 ATEM이 없어 어느 장비의 설정인지 알 수 없습니다.".into());
        }
        let change = match change {
            DeviceChange::Expected(numbers) => DeviceChange::Expected(normalize(&numbers)?),
            DeviceChange::Alias { slot, name } => {
                if !(1..=MAX_TALLY_NO).contains(&slot) {
                    return Err(format!(
                        "탈리 번호는 1~{MAX_TALLY_NO}이어야 합니다(받은 값 {slot})."
                    ));
                }
                let name = name.trim().to_string();
                if name.chars().count() > MAX_ALIAS_CHARS {
                    return Err(format!(
                        "카메라 이름은 {MAX_ALIAS_CHARS}자까지 쓸 수 있습니다."
                    ));
                }
                if name.chars().any(char::is_control) {
                    return Err("카메라 이름에 쓸 수 없는 글자가 있습니다.".into());
                }
                DeviceChange::Alias { slot, name }
            }
            other => other,
        };
        let base = self.lock().resolve(Some(key), Some(product_name)).ui;
        self.update(|settings| {
            let mut ui = settings.devices.get(key).cloned().unwrap_or(base);
            ui.product_name = product_name.trim().to_string();
            match change {
                DeviceChange::Expected(numbers) => ui.expected = numbers,
                DeviceChange::Alias { slot, name } if name.is_empty() => {
                    ui.aliases.remove(&slot);
                }
                DeviceChange::Alias { slot, name } => {
                    ui.aliases.insert(slot, name);
                }
                DeviceChange::Filter(filter) => ui.card_filter = Some(filter),
            }
            if ui.is_empty() {
                settings.devices.remove(key);
            } else {
                settings.devices.insert(key.to_string(), ui);
            }
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::fsutil::testing::temp_dir;

    const KEY: &str = "ATEM Mini@10.0.0.5";

    #[cfg(unix)]
    #[test]
    fn unreadable_settings_that_cannot_be_set_aside_are_never_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("ui-unreadable");
        let path = dir.join(UI_SETTINGS_FILE);
        std::fs::write(&path, r#"{"version":2,"theme":"dark","devices":{}}"#).unwrap();
        let original = std::fs::read(&path).unwrap();
        // 파일은 읽을 수 없고, 폴더도 잠시 바꿀 수 없어 원본을 옆으로 옮기지 못한다.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let readable = std::fs::read(&path).is_ok();
        let (store, warning) = UiSettingsStore::load(&dir);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            // 관리자 권한 등으로 권한을 막을 수 없는 환경.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            return;
        }
        assert!(warning.unwrap().contains("저장하지 않습니다"));
        // 폴더 권한이 돌아와도 이번 실행에서는 원본을 기본값으로 덮어쓰지 않는다.
        assert!(store.set_theme(Theme::Light).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    #[test]
    fn onboarding_notice_stays_closed_after_dismiss() {
        let dir = temp_dir("ui-onboarding");
        // 이 칸이 없던 예전 파일도 읽히고, 안내는 아직 닫히지 않은 것으로 본다.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(UI_SETTINGS_FILE),
            r#"{"version":2,"theme":"dark","devices":{}}"#,
        )
        .unwrap();
        let (store, warning) = UiSettingsStore::load(&dir);
        assert!(warning.is_none());
        assert!(!store.get().onboarding_dismissed);
        assert_eq!(store.get().theme, Theme::Dark);
        assert!(store.dismiss_onboarding().unwrap().onboarding_dismissed);
        let (reloaded, _) = UiSettingsStore::load(&dir);
        assert!(reloaded.get().onboarding_dismissed);
        assert_eq!(reloaded.get().theme, Theme::Dark);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stores_and_reloads_device_settings() {
        let dir = temp_dir("ui-settings");
        let (store, warning) = UiSettingsStore::load(&dir);
        assert!(warning.is_none());
        store
            .change_device(KEY, "ATEM Mini", DeviceChange::Expected(vec![3, 1, 2, 3]))
            .unwrap();
        store
            .change_device(
                KEY,
                "ATEM Mini",
                DeviceChange::Alias {
                    slot: 3,
                    name: " 지미집 ".into(),
                },
            )
            .unwrap();
        store
            .change_device(KEY, "ATEM Mini", DeviceChange::Filter(CardFilter::All))
            .unwrap();
        let saved = store.set_theme(Theme::Dark).unwrap();
        let ui = &saved.devices[KEY];
        assert_eq!(ui.expected, vec![1, 2, 3]);
        assert_eq!(ui.aliases[&3], "지미집");
        assert_eq!(ui.card_filter, Some(CardFilter::All));
        assert_eq!(saved.theme, Theme::Dark);

        let (reloaded, warning) = UiSettingsStore::load(&dir);
        assert!(warning.is_none());
        assert_eq!(reloaded.get(), saved);

        // 빈 이름은 지운다. 모두 비면 장비 항목도 지운다.
        reloaded
            .change_device(
                KEY,
                "ATEM Mini",
                DeviceChange::Alias {
                    slot: 3,
                    name: String::new(),
                },
            )
            .unwrap();
        assert!(reloaded.get().devices[KEY].aliases.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_bad_input() {
        let dir = temp_dir("ui-settings-range");
        let (store, _) = UiSettingsStore::load(&dir);
        assert!(store
            .change_device("k", "p", DeviceChange::Expected(vec![0]))
            .is_err());
        assert!(store
            .change_device("k", "p", DeviceChange::Expected(vec![41]))
            .is_err());
        assert!(store
            .change_device("  ", "p", DeviceChange::Expected(vec![1]))
            .is_err());
        let long = DeviceChange::Alias {
            slot: 1,
            name: "가".repeat(MAX_ALIAS_CHARS + 1),
        };
        assert!(store.change_device("k", "p", long).is_err());
        let control = DeviceChange::Alias {
            slot: 1,
            name: "a\u{7}".into(),
        };
        assert!(store.change_device("k", "p", control).is_err());
        assert!(store.get().devices.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resolve_prefers_exact_then_unique_product_name() {
        let mut settings = UiSettings::default();
        let entry = |name: &str, numbers: &[u8]| DeviceUi {
            product_name: name.to_string(),
            expected: numbers.to_vec(),
            ..DeviceUi::default()
        };
        settings
            .devices
            .insert("HD8@10.0.0.5".into(), entry("HD8", &[1, 2]));
        settings
            .devices
            .insert("Mini@10.0.0.9".into(), entry("Mini", &[1]));

        let exact = settings.resolve(Some("HD8@10.0.0.5"), Some("HD8"));
        assert!(exact.exact);
        assert_eq!(exact.ui.expected, vec![1, 2]);

        // IP만 바뀐 같은 제품: 하나뿐이면 빌려 쓴다.
        let borrowed = settings.resolve(Some("HD8@10.0.0.77"), Some("HD8"));
        assert!(!borrowed.exact);
        assert_eq!(borrowed.source_key.as_deref(), Some("HD8@10.0.0.5"));

        // 같은 제품이 둘이면 고르지 않는다.
        settings
            .devices
            .insert("HD8@10.0.0.6".into(), entry("HD8", &[1, 2, 3]));
        assert_eq!(
            settings
                .resolve(Some("HD8@10.0.0.77"), Some("HD8"))
                .source_key,
            None
        );
        assert_eq!(settings.resolve(None, Some("HD8")).source_key, None);
    }

    #[test]
    fn editing_a_borrowed_setting_copies_it_to_the_new_device() {
        let dir = temp_dir("ui-settings-borrow");
        let (store, _) = UiSettingsStore::load(&dir);
        store
            .change_device("HD8@10.0.0.5", "HD8", DeviceChange::Expected(vec![1, 2, 3]))
            .unwrap();
        // ATEM의 IP가 바뀐 뒤 이름 하나를 붙이면, 빌려 쓰던 번호 목록도 함께 새 키로 남는다.
        let saved = store
            .change_device(
                "HD8@10.0.0.77",
                "HD8",
                DeviceChange::Alias {
                    slot: 1,
                    name: "중앙".into(),
                },
            )
            .unwrap();
        assert_eq!(saved.devices["HD8@10.0.0.77"].expected, vec![1, 2, 3]);
        assert_eq!(saved.devices["HD8@10.0.0.77"].aliases[&1], "중앙");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_file_starts_from_defaults_with_warning() {
        let dir = temp_dir("ui-settings-corrupt");
        std::fs::write(dir.join(UI_SETTINGS_FILE), "{oops").unwrap();
        let (store, warning) = UiSettingsStore::load(&dir);
        assert!(warning.unwrap().contains("깨져"));
        assert!(store.get().devices.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
