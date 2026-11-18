//! 와이파이 비밀번호 보관: OS 자격증명 저장소(맥 키체인, 윈도우 자격 증명 관리자).
//!
//! 비밀번호는 프로필 파일(`sites.json`)에 쓰지 않고 여기에만 둔다. 저장소를 쓸 수 없으면 이유를
//! 사용자 문구로 돌려준다(조용히 평문 파일로 대신 저장하지 않는다).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use tallybridge_tally_config::Secret;

/// 자격증명 저장소에 쓰는 서비스 이름.
pub const KEYRING_SERVICE: &str = "org.church.tallybridge.site-wifi";

/// 비밀번호 저장소.
pub trait SecretStore: Send + Sync {
    /// 읽는다. 저장된 것이 없으면 `Ok(None)`.
    fn get(&self, id: &str) -> Result<Option<Secret>, String>;
    /// 저장한다(있으면 바꾼다).
    fn set(&self, id: &str, secret: &Secret) -> Result<(), String>;
    /// 지운다. 없어도 성공이다.
    fn delete(&self, id: &str) -> Result<(), String>;
}

/// OS 자격증명 저장소.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsKeyring;

/// 이 OS에서 저장소를 부르는 이름.
fn store_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "키체인"
    } else if cfg!(target_os = "windows") {
        "자격 증명 관리자"
    } else {
        "자격증명 저장소"
    }
}

/// 오류를 사용자 문구로 바꾼다. 비밀번호 내용은 어떤 경우에도 넣지 않는다.
fn explain(action: &str, error: &keyring::Error) -> String {
    let store = store_name();
    let reason = match error {
        keyring::Error::NoStorageAccess(cause) => format!(
            "{store}에 접근할 수 없습니다(잠겨 있거나 접근이 거부됨). {store}의 잠금을 풀고 다시 시도하세요. ({cause})"
        ),
        keyring::Error::PlatformFailure(cause) => {
            format!("{store}가 오류를 돌려줬습니다. ({cause})")
        }
        keyring::Error::BadEncoding(_) => {
            format!("{store}에 저장된 값이 글자로 읽히지 않습니다. 비밀번호를 다시 입력해 저장하세요.")
        }
        keyring::Error::TooLong(name, limit) => {
            format!("{name} 값이 너무 깁니다({store}의 한도 {limit}).")
        }
        keyring::Error::Invalid(name, why) => format!("{name} 값이 올바르지 않습니다: {why}"),
        keyring::Error::Ambiguous(_) => {
            format!("{store}에 같은 이름의 항목이 여러 개 있습니다. {store}에서 TallyBridge 항목을 정리한 뒤 다시 저장하세요.")
        }
        keyring::Error::NoEntry => "저장된 비밀번호가 없습니다.".to_string(),
        other => format!("{store} 오류: {other}"),
    };
    format!("와이파이 비밀번호를 {action}하지 못했습니다. {reason}")
}

impl OsKeyring {
    fn entry(id: &str, action: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(KEYRING_SERVICE, id).map_err(|error| explain(action, &error))
    }
}

impl SecretStore for OsKeyring {
    fn get(&self, id: &str) -> Result<Option<Secret>, String> {
        match OsKeyring::entry(id, "읽기")?.get_password() {
            Ok(password) => Ok(Some(Secret::new(password))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(explain("읽기", &error)),
        }
    }

    fn set(&self, id: &str, secret: &Secret) -> Result<(), String> {
        OsKeyring::entry(id, "저장")?
            .set_password(secret.expose())
            .map_err(|error| explain("저장", &error))
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        match OsKeyring::entry(id, "삭제")?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(explain("삭제", &error)),
        }
    }
}

/// 메모리에만 두는 저장소. 프로그램을 끄면 사라진다.
///
/// 시뮬레이터 모드에서 쓴다(시험하는 동안 실제 키체인에 가짜 비밀번호를 남기지 않게).
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<String, String>>,
    fail: Mutex<bool>,
}

impl MemoryStore {
    fn check(&self) -> Result<(), String> {
        if *self.fail.lock().unwrap_or_else(PoisonError::into_inner) {
            return Err("키체인이 잠겨 있습니다(시험)".into());
        }
        Ok(())
    }

    fn items(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 모든 호출이 실패하게 한다(시험용).
    #[cfg(test)]
    pub fn set_failing(&self, failing: bool) {
        *self.fail.lock().unwrap_or_else(PoisonError::into_inner) = failing;
    }

    /// 저장된 값(시험용).
    #[cfg(test)]
    pub fn value(&self, id: &str) -> Option<String> {
        self.items().get(id).cloned()
    }

    /// 저장된 항목 수(시험용).
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items().len()
    }

    /// 모두 지운다(시험용).
    #[cfg(test)]
    pub fn clear(&self) {
        self.items().clear();
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, id: &str) -> Result<Option<Secret>, String> {
        self.check()?;
        Ok(self.items().get(id).map(|value| Secret::new(value.clone())))
    }

    fn set(&self, id: &str, secret: &Secret) -> Result<(), String> {
        self.check()?;
        self.items()
            .insert(id.to_string(), secret.expose().to_string());
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        self.check()?;
        self.items().remove(id);
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn error_messages_name_the_store_and_never_include_secrets() {
        let message = explain(
            "저장",
            &keyring::Error::NoStorageAccess("locked".to_string().into()),
        );
        assert!(message.contains("저장하지 못했습니다"));
        assert!(message.contains(store_name()));
        assert!(message.contains("locked"));
        let message = explain("읽기", &keyring::Error::BadEncoding(b"hunter2".to_vec()));
        assert!(!message.contains("hunter2"));
    }

    /// 실제 OS 자격증명 저장소에 쓰고 읽고 지운다. 사용자 키체인을 건드리므로 평소에는 돌리지 않는다.
    ///
    /// `cargo test -p tallybridge-app -- --ignored os_keyring_round_trip`
    #[test]
    #[ignore = "실제 OS 자격증명 저장소를 건드린다"]
    fn os_keyring_round_trip() {
        let store = OsKeyring;
        let id = format!("selftest-{}", std::process::id());
        store.delete(&id).unwrap();
        assert!(store.get(&id).unwrap().is_none());
        store.set(&id, &Secret::new("self-test-pass-1234")).unwrap();
        assert_eq!(
            store.get(&id).unwrap().unwrap().expose(),
            "self-test-pass-1234"
        );
        store.delete(&id).unwrap();
        assert!(store.get(&id).unwrap().is_none());
        // 없는 것을 지워도 성공이다.
        store.delete(&id).unwrap();
    }
}
