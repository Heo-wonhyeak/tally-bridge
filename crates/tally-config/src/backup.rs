//! 전송 전 원래 설정 백업과 되돌리기 자료.
//!
//! 탈리마다 저장 요청을 보내기 **전에** 그 탈리의 원래 설정을 파일에 써 둔다. 파일은 OS의 앱 데이터
//! 폴더 아래 `tally-config/backups/`에 둔다(엔진의 `settings.json`과 같은 `TallyBridge` 폴더).
//!
//! # 비밀번호
//!
//! 탈리 설정 페이지는 접속 중일 때 와이파이 비밀번호를 평문으로 내보낸다. 기본 정책
//! ([`BackupPasswordPolicy::Omit`])은 이 비밀번호를 **파일에 쓰지 않는다.** 되돌릴 때는 원래 장소의
//! 프로필에서 비밀번호를 받아 쓴다. [`BackupPasswordPolicy::StorePlain`]을 고르면 평문으로 저장하되
//! 유닉스에서는 폴더 0700·파일 0600으로 만든다(윈도우는 사용자 프로필 폴더의 기본 접근 권한에 기댄다).
//!
//! # 쓰기 순서
//!
//! 한 세션은 같은 백업 파일을 여러 번 고쳐 쓴다(전송 전, 결과 확정 후). 옛 내용이 새 내용을 덮으면
//! 실제로 옮긴 탈리가 되돌리기 대상에서 빠진다. 그래서 세 겹으로 막는다.
//!
//! 1. 세션은 백업 쓰기를 한 번에 하나씩, 끝날 때까지 기다리며 순서대로 한다([`crate::mover`]).
//! 2. 기록마다 **개정 번호**(`revision`)가 있고 세션이 쓸 때마다 올린다. 파일에 이미 더 큰 번호가
//!    있으면 쓰지 않는다([`BackupError::Stale`]).
//! 3. 이 프로세스 안의 저장은 잠금 하나로 직렬화하고, 임시 파일 이름은 저장마다 다르다.

use std::fs;
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::http::AcceptEvidence;
use crate::plan::PlanKind;
use crate::secret;
use crate::settings::TallySettings;
use crate::unix_ms_now;

/// 백업 파일의 형식 이름.
pub const BACKUP_FORMAT: &str = "tallybridge.tally-config-backup";
/// 백업 파일의 형식 버전.
pub const BACKUP_VERSION: u32 = 1;

/// 백업에 와이파이 비밀번호를 넣을지.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackupPasswordPolicy {
    /// 넣지 않는다(기본). 되돌릴 때 비밀번호를 따로 줘야 한다.
    #[default]
    Omit,
    /// 평문으로 넣는다. 되돌리기가 백업만으로 된다.
    StorePlain,
}

/// 백업 한 건(이동·되돌리기·복구 세션 하나).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRecord {
    /// 형식 이름.
    pub format: String,
    /// 형식 버전.
    pub version: u32,
    /// 백업 ID(파일 이름).
    pub id: String,
    /// 개정 번호. 세션이 파일을 고쳐 쓸 때마다 1씩 올린다. 파일에 더 큰 번호가 있으면 덮어쓰지 않는다.
    #[serde(default)]
    pub revision: u64,
    /// 만든 시각(유닉스 ms).
    pub created_unix_ms: u64,
    /// 어떤 작업의 백업인지.
    pub kind: PlanKind,
    /// 작업 설명(목표 프로필 이름 등).
    pub label: String,
    /// 탈리별 기록.
    pub entries: Vec<BackupEntry>,
}

/// 탈리 한 대의 백업.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupEntry {
    /// 요청을 보낸 주소(이동 전 주소 또는 설정 AP 주소).
    pub address: Ipv4Addr,
    /// 전송 전에 읽은 원래 설정.
    pub original: TallySettings,
    /// 보낸(보내려던) 새 설정. 비밀번호는 저장하지 않는다.
    pub applied: TallySettings,
    /// 전송 결과.
    pub result: BackupResult,
}

/// 백업에 남기는 전송 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BackupResult {
    /// 아직 보내지 않았다.
    NotSent,
    /// 보내는 중에 기록이 멈췄다(프로그램이 도중에 꺼졌을 수 있다). 저장됐을 수 있다.
    Sending,
    /// 전송이 수락됐다.
    Accepted {
        /// 근거.
        evidence: AcceptEvidence,
    },
    /// 전송이 실패했다.
    Failed {
        /// 요청이 탈리로 나갔을 수 있는지.
        request_sent: bool,
        /// 사유(사람이 읽는 문장).
        reason: String,
    },
}

impl BackupResult {
    /// 탈리 설정이 바뀌었을 수 있는지(되돌리기 대상인지).
    pub fn may_have_applied(&self) -> bool {
        match self {
            BackupResult::NotSent => false,
            BackupResult::Sending | BackupResult::Accepted { .. } => true,
            BackupResult::Failed { request_sent, .. } => *request_sent,
        }
    }
}

impl BackupRecord {
    pub(crate) fn new(kind: PlanKind, label: String, entries: Vec<BackupEntry>) -> BackupRecord {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let created_unix_ms = unix_ms_now();
        let id = format!(
            "{}-{created_unix_ms}-{}-{}",
            kind.slug(),
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        BackupRecord {
            format: BACKUP_FORMAT.to_string(),
            version: BACKUP_VERSION,
            id,
            revision: 0,
            created_unix_ms,
            kind,
            label,
            entries,
        }
    }

    /// 설정이 바뀌었을 수 있는 항목의 번호들.
    pub fn possibly_applied(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.result.may_have_applied())
            .map(|(index, _)| index)
            .collect()
    }
}

/// 백업 목록의 한 줄.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupSummary {
    /// 백업 ID.
    pub id: String,
    /// 만든 시각(유닉스 ms).
    pub created_unix_ms: u64,
    /// 작업 종류.
    pub kind: PlanKind,
    /// 작업 설명.
    pub label: String,
    /// 탈리 수.
    pub tally_count: usize,
    /// 설정이 바뀌었을 수 있는 탈리 수.
    pub possibly_applied: usize,
}

/// 백업 읽기 오류.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// ID에 파일 이름으로 쓸 수 없는 글자가 있다.
    #[error("백업 ID가 올바르지 않습니다.")]
    InvalidId,
    /// 파일 오류.
    #[error("백업 파일을 다루지 못했습니다: {0}")]
    Io(#[from] io::Error),
    /// 형식 오류.
    #[error("백업 파일 형식이 올바르지 않습니다: {0}")]
    Format(String),
    /// 파일에 이미 더 새 기록이 있어 쓰지 않았다.
    #[error("백업 파일에 더 새 기록(개정 {on_disk})이 있어 옛 기록(개정 {attempted})을 쓰지 않았습니다.")]
    Stale {
        /// 파일에 있는 개정 번호.
        on_disk: u64,
        /// 쓰려던 개정 번호.
        attempted: u64,
    },
}

/// 이 프로세스 안에서 백업 저장은 한 번에 하나만 한다(개정 번호 확인과 교체 사이에 끼어들지 못하게).
static SAVE_LOCK: Mutex<()> = Mutex::new(());
/// 임시 파일 이름을 저장마다 다르게 만드는 번호.
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 파일에 적힌 개정 번호. 파일이 없거나 읽을 수 없으면 `None`(그때는 덮어써도 된다).
fn revision_on_disk(path: &Path) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(
        value
            .get("revision")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
    )
}

/// 시험에서 백업 쓰기를 원하는 시점에 붙잡아 두는 갈고리(시험 빌드에만 있다).
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::{Arc, Mutex, PoisonError};

    use super::BackupRecord;

    /// 갈고리가 불리는 시점.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum SavePhase {
        /// 저장을 시작하기 직전(잠금을 잡기 전). 여기서 막으면 "늦게 도는 쓰기 작업"이 된다.
        Before,
        /// 저장이 끝난 직후(성공·실패 무관).
        After,
    }

    type Hook = Arc<dyn Fn(SavePhase, &BackupRecord) + Send + Sync>;

    static HOOKS: Mutex<Vec<Hook>> = Mutex::new(Vec::new());

    /// 갈고리를 단다. 모든 저장에서 불리므로 갈고리가 자기 백업 ID인지 직접 가려야 한다.
    pub(crate) fn add(hook: impl Fn(SavePhase, &BackupRecord) + Send + Sync + 'static) {
        HOOKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::new(hook));
    }

    pub(super) fn fire(phase: SavePhase, record: &BackupRecord) {
        // 갈고리가 오래 막고 있어도 다른 저장이 갈고리 목록 때문에 멈추지 않게 복사해서 부른다.
        let hooks: Vec<Hook> = HOOKS.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for hook in hooks {
            hook(phase, record);
        }
    }
}

/// 백업 저장소(폴더 하나).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupStore {
    dir: PathBuf,
    passwords: BackupPasswordPolicy,
}

impl BackupStore {
    /// 지정한 폴더를 쓰는 저장소.
    pub fn new(dir: impl Into<PathBuf>, passwords: BackupPasswordPolicy) -> BackupStore {
        BackupStore {
            dir: dir.into(),
            passwords,
        }
    }

    /// OS 앱 데이터 폴더 아래의 기본 백업 폴더.
    ///
    /// macOS `~/Library/Application Support/TallyBridge/tally-config/backups`,
    /// Windows `%APPDATA%\TallyBridge\data\tally-config\backups`.
    pub fn default_dir() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "TallyBridge")
            .map(|dirs| dirs.data_dir().join("tally-config").join("backups"))
    }

    /// 기본 폴더를 쓰는 저장소. 홈 폴더를 알 수 없으면 `None`.
    pub fn in_default_dir(passwords: BackupPasswordPolicy) -> Option<BackupStore> {
        BackupStore::default_dir().map(|dir| BackupStore::new(dir, passwords))
    }

    /// 저장 폴더.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 비밀번호 정책.
    pub fn password_policy(&self) -> BackupPasswordPolicy {
        self.passwords
    }

    fn path_for(&self, id: &str) -> Result<PathBuf, BackupError> {
        let valid = !id.is_empty()
            && id.len() <= 100
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !valid {
            return Err(BackupError::InvalidId);
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    /// 백업을 원자적으로 쓴다(임시 파일 → fsync → 이름 바꾸기). 같은 ID면 덮어쓴다.
    ///
    /// 파일에 이미 **더 큰 개정 번호**의 기록이 있으면 쓰지 않고 [`BackupError::Stale`]을 돌려준다
    /// (늦게 끝난 옛 쓰기가 새 기록을 덮지 못하게). 같은 번호는 덮어쓴다.
    pub fn save(&self, record: &BackupRecord) -> Result<PathBuf, BackupError> {
        #[cfg(test)]
        test_hooks::fire(test_hooks::SavePhase::Before, record);
        let result = self.save_serialized(record);
        #[cfg(test)]
        test_hooks::fire(test_hooks::SavePhase::After, record);
        result
    }

    fn save_serialized(&self, record: &BackupRecord) -> Result<PathBuf, BackupError> {
        let path = self.path_for(&record.id)?;
        let mut value =
            serde_json::to_value(record).map_err(|e| BackupError::Format(e.to_string()))?;
        if self.passwords == BackupPasswordPolicy::StorePlain {
            for (index, entry) in record.entries.iter().enumerate() {
                let Some(password) = &entry.original.wifi_password else {
                    continue;
                };
                let original = value
                    .get_mut("entries")
                    .and_then(|entries| entries.get_mut(index))
                    .and_then(|entry| entry.get_mut("original"));
                let inserted = original.is_some_and(|original| {
                    secret::insert_plain(original, "wifi_password", password)
                });
                if !inserted {
                    return Err(BackupError::Format("백업 구조가 예상과 다릅니다".into()));
                }
            }
        }
        let mut json =
            serde_json::to_vec_pretty(&value).map_err(|e| BackupError::Format(e.to_string()))?;
        json.push(b'\n');

        // 여기부터 끝까지 한 번에 하나만: 개정 번호 확인과 파일 교체가 한 덩어리여야 한다.
        let _serialized = SAVE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        create_private_dir(&self.dir)?;
        if let Some(on_disk) = revision_on_disk(&path) {
            if on_disk > record.revision {
                return Err(BackupError::Stale {
                    on_disk,
                    attempted: record.revision,
                });
            }
        }
        // 임시 파일은 저장마다 고유하다(다른 저장의 임시 파일을 지우거나 바꿔치기하지 않는다).
        let tmp = self.dir.join(format!(
            "{}.json.tmp-{}-{}",
            record.id,
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = create_private_file(&tmp)?;
            file.write_all(&json)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &path)
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&tmp);
            return Err(BackupError::Io(error));
        }
        Ok(path)
    }

    /// 백업 하나를 읽는다.
    pub fn load(&self, id: &str) -> Result<BackupRecord, BackupError> {
        let path = self.path_for(id)?;
        let text = fs::read_to_string(path)?;
        let record: BackupRecord =
            serde_json::from_str(&text).map_err(|e| BackupError::Format(e.to_string()))?;
        if record.format != BACKUP_FORMAT {
            return Err(BackupError::Format(
                "TallyBridge 백업 파일이 아닙니다".into(),
            ));
        }
        if record.version != BACKUP_VERSION {
            return Err(BackupError::Format(format!(
                "버전 {} 은(는) 읽을 수 없습니다",
                record.version
            )));
        }
        if record.id != id {
            return Err(BackupError::Format("파일 이름과 백업 ID가 다릅니다".into()));
        }
        Ok(record)
    }

    /// 백업 목록(최신 먼저). 읽지 못하는 파일은 건너뛴다.
    pub fn list(&self) -> Result<Vec<BackupSummary>, BackupError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(BackupError::Io(error)),
        };
        let mut summaries = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
                continue;
            };
            let Ok(record) = self.load(id) else {
                continue;
            };
            summaries.push(BackupSummary {
                possibly_applied: record.possibly_applied().len(),
                tally_count: record.entries.len(),
                id: record.id,
                created_unix_ms: record.created_unix_ms,
                kind: record.kind,
                label: record.label,
            });
        }
        summaries.sort_by(|a, b| {
            b.created_unix_ms
                .cmp(&a.created_unix_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(summaries)
    }

    /// 백업 하나를 지운다(비밀번호가 든 백업을 정리할 때).
    pub fn delete(&self, id: &str) -> Result<(), BackupError> {
        fs::remove_file(self.path_for(id)?)?;
        Ok(())
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn create_private_file(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::settings::sample_settings;

    fn temp_store(tag: &str, policy: BackupPasswordPolicy) -> BackupStore {
        let dir = std::env::temp_dir().join(format!(
            "tallybridge-tally-config-{tag}-{}-{}",
            std::process::id(),
            unix_ms_now()
        ));
        BackupStore::new(dir.join("nested").join("backups"), policy)
    }

    /// `temp_store`가 만든 임시 폴더를 뿌리째 지운다.
    fn cleanup(store: &BackupStore) {
        if let Some(root) = store.dir().parent().and_then(Path::parent) {
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn older_revision_never_overwrites_a_newer_file() {
        let store = temp_store("stale", BackupPasswordPolicy::Omit);
        let mut newer = sample_record();
        newer.revision = 5;
        newer.entries[0].result = BackupResult::Accepted {
            evidence: AcceptEvidence::SavedMessage,
        };
        store.save(&newer).unwrap();

        // 늦게 도착한 옛 기록(개정 3, "안 보냄")은 쓰이지 않는다.
        let mut older = newer.clone();
        older.revision = 3;
        older.entries[0].result = BackupResult::NotSent;
        match store.save(&older) {
            Err(BackupError::Stale {
                on_disk: 5,
                attempted: 3,
            }) => {}
            other => panic!("옛 기록이 거부돼야 한다: {other:?}"),
        }
        let loaded = store.load(&newer.id).unwrap();
        assert_eq!(loaded.revision, 5);
        assert_eq!(loaded.possibly_applied(), vec![0]);

        // 같은 번호와 더 큰 번호는 쓴다.
        let mut same = newer.clone();
        same.label = "같은 개정".into();
        store.save(&same).unwrap();
        assert_eq!(store.load(&newer.id).unwrap().label, "같은 개정");
        let mut next = newer.clone();
        next.revision = 6;
        store.save(&next).unwrap();
        assert_eq!(store.load(&newer.id).unwrap().revision, 6);
        cleanup(&store);
    }

    #[test]
    fn files_without_a_revision_or_unreadable_files_can_be_replaced() {
        let store = temp_store("norev", BackupPasswordPolicy::Omit);
        let record = sample_record();
        store.save(&record).unwrap();
        let path = store.dir().join(format!("{}.json", record.id));

        // 개정 번호가 없는 옛 형식 파일은 0으로 본다.
        let text = fs::read_to_string(&path).unwrap();
        let without = text.replace("\"revision\": 0,", "");
        assert_ne!(without, text);
        fs::write(&path, without).unwrap();
        assert_eq!(revision_on_disk(&path), Some(0));
        assert_eq!(store.load(&record.id).unwrap().revision, 0);
        store.save(&record).unwrap();

        // 깨진 파일은 백업을 막지 않는다.
        fs::write(&path, b"{ broken").unwrap();
        assert_eq!(revision_on_disk(&path), None);
        store.save(&record).unwrap();
        assert!(store.load(&record.id).is_ok());
        cleanup(&store);
    }

    #[test]
    fn concurrent_saves_leave_the_newest_valid_record_and_no_temp_files() {
        let store = temp_store("concurrent", BackupPasswordPolicy::StorePlain);
        let base = sample_record();
        // 개정 1..=24를 뒤섞인 순서로 여러 스레드에서 동시에 쓴다.
        let mut handles = Vec::new();
        for worker in 0..4u64 {
            let store = store.clone();
            let base = base.clone();
            handles.push(std::thread::spawn(move || {
                for step in 0..6u64 {
                    let mut record = base.clone();
                    // 스레드마다 다른 순서: 큰 번호가 먼저 나가기도 한다.
                    record.revision = 1 + (worker * 6 + (5 - step) * 7) % 24;
                    record.label = format!("rev-{}", record.revision);
                    match store.save(&record) {
                        Ok(_) | Err(BackupError::Stale { .. }) => {}
                        Err(other) => panic!("{other:?}"),
                    }
                }
            }));
        }
        let mut top = base.clone();
        top.revision = 24;
        top.label = "rev-24".into();
        for handle in handles {
            handle.join().unwrap();
        }
        store.save(&top).unwrap();

        let loaded = store.load(&base.id).unwrap();
        assert_eq!(loaded.revision, 24);
        assert_eq!(loaded.label, "rev-24");
        let names: Vec<String> = fs::read_dir(store.dir())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![format!("{}.json", base.id)]);
        cleanup(&store);
    }

    fn sample_record() -> BackupRecord {
        let original = sample_settings();
        let mut applied = original.clone();
        applied.wifi_ssid = "RackCase-AP".into();
        applied.wifi_password = Some(crate::secret::Secret::new("new-pass-5678"));
        applied.tally_ip = Ipv4Addr::new(192, 168, 50, 53);
        BackupRecord::new(
            PlanKind::Move,
            "렉케이스".into(),
            vec![BackupEntry {
                address: original.tally_ip,
                original,
                applied,
                result: BackupResult::NotSent,
            }],
        )
    }

    #[test]
    fn omit_policy_never_writes_passwords() {
        let store = temp_store("omit", BackupPasswordPolicy::Omit);
        let record = sample_record();
        let path = store.save(&record).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("old-pass"));
        assert!(!text.contains("new-pass"));
        assert!(!text.contains("wifi_password"));

        let loaded = store.load(&record.id).unwrap();
        assert_eq!(loaded.entries[0].original.wifi_password, None);
        assert_eq!(loaded.entries[0].original.wifi_ssid, "VisionHall-AP");
        assert_eq!(
            loaded.entries[0].applied.tally_ip,
            Ipv4Addr::new(192, 168, 50, 53)
        );
        cleanup(&store);
    }

    #[test]
    fn store_plain_policy_keeps_original_password_only() {
        let store = temp_store("plain", BackupPasswordPolicy::StorePlain);
        let record = sample_record();
        let path = store.save(&record).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("old-pass-1234"));
        // 새 장소 비밀번호는 프로필에 있으므로 백업에 넣지 않는다.
        assert!(!text.contains("new-pass"));

        let loaded = store.load(&record.id).unwrap();
        assert_eq!(
            loaded.entries[0]
                .original
                .wifi_password
                .as_ref()
                .unwrap()
                .expose(),
            "old-pass-1234"
        );
        assert_eq!(loaded.entries[0].original, record.entries[0].original);
        cleanup(&store);
    }

    #[cfg(unix)]
    #[test]
    fn files_are_private_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let store = temp_store("perm", BackupPasswordPolicy::StorePlain);
        let path = store.save(&sample_record()).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(store.dir()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        cleanup(&store);
    }

    #[test]
    fn overwrite_list_and_delete() {
        let store = temp_store("list", BackupPasswordPolicy::Omit);
        assert!(store.list().unwrap().is_empty());

        let mut record = sample_record();
        store.save(&record).unwrap();
        record.entries[0].result = BackupResult::Accepted {
            evidence: AcceptEvidence::SavedMessage,
        };
        store.save(&record).unwrap();
        let other = sample_record();
        store.save(&other).unwrap();
        fs::write(store.dir().join("junk.json"), b"{").unwrap();
        fs::write(store.dir().join("note.txt"), b"x").unwrap();

        let list = store.list().unwrap();
        assert_eq!(list.len(), 2);
        let first = list.iter().find(|s| s.id == record.id).unwrap();
        assert_eq!(first.possibly_applied, 1);
        assert_eq!(first.tally_count, 1);
        assert_eq!(first.label, "렉케이스");
        assert_eq!(
            list.iter()
                .find(|s| s.id == other.id)
                .unwrap()
                .possibly_applied,
            0
        );
        // 임시 파일이 남지 않는다.
        let leftovers = fs::read_dir(store.dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(leftovers, 0);

        store.delete(&other.id).unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
        assert!(matches!(store.load(&other.id), Err(BackupError::Io(_))));
        cleanup(&store);
    }

    #[test]
    fn ids_cannot_escape_the_backup_folder() {
        let store = temp_store("id", BackupPasswordPolicy::Omit);
        for bad in ["", "../x", "a/b", "a\\b", "a.b", "a b"] {
            assert!(
                matches!(store.load(bad), Err(BackupError::InvalidId)),
                "{bad:?}"
            );
            assert!(matches!(store.delete(bad), Err(BackupError::InvalidId)));
        }
    }

    #[test]
    fn may_have_applied_classification() {
        assert!(!BackupResult::NotSent.may_have_applied());
        assert!(BackupResult::Sending.may_have_applied());
        assert!(BackupResult::Accepted {
            evidence: AcceptEvidence::ConnectionLostAfterSend
        }
        .may_have_applied());
        assert!(BackupResult::Failed {
            request_sent: true,
            reason: "x".into()
        }
        .may_have_applied());
        assert!(!BackupResult::Failed {
            request_sent: false,
            reason: "x".into()
        }
        .may_have_applied());
    }

    #[test]
    fn default_dir_is_under_tallybridge_app_data() {
        if let Some(dir) = BackupStore::default_dir() {
            let text = dir.to_string_lossy();
            assert!(text.contains("TallyBridge"));
            assert!(text.ends_with("backups"));
        }
    }
}
