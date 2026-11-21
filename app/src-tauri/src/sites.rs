//! 장소 프로필 저장소(`sites.json`).
//!
//! 프로필의 내용(이름, 와이파이 이름, 주소 규칙)은 파일에, 와이파이 비밀번호는 OS 자격증명 저장소에
//! 둔다([`crate::secrets`]). 파일에는 비밀번호가 들어가지 않는다(`SiteProfile`의 직렬화가 뺀다).
//!
//! # 바꾸는 순서(파일과 자격증명 저장소를 함께 바꾸는 절차)
//!
//! 두 곳을 한 번에 바꿀 수는 없으므로, 바꾸는 작업은 하나씩(`commit` 잠금) 하고 실패하면 되돌린다.
//!
//! - **저장·가져오기**: 바꾸기 전 비밀번호를 읽어 두고 → 자격증명 저장소를 바꾸고 → 파일을 쓴다.
//!   파일 쓰기가 실패하면 자격증명 저장소를 읽어 둔 값으로 되돌린다. 되돌리기도 실패하면 그 항목을
//!   지워서, 예전 프로필이 새 비밀번호와 조용히 묶이지 않게 한다(이동할 때 "비밀번호 없음"으로 막힌다).
//!   예전 비밀번호를 읽지 못하면 아무것도 바꾸지 않는다.
//! - **삭제**: 파일에서 먼저 지운 뒤 자격증명 저장소에서 지운다. 파일 쓰기가 실패하면 아무것도 바뀌지
//!   않는다. 뒤의 삭제가 실패하면 쓰이지 않는 비밀번호가 남을 뿐이다(ID는 다시 쓰지 않는다).
//!
//! # 읽는 순서(revision 5)
//!
//! 이동·복구·내보내기·되돌리기에 쓰는 "프로필 + 비밀번호"는 [`SiteStore::snapshot`](되돌리기는
//! [`SiteStore::auth_by_ssid`])로만 읽는다. 이 함수들은 바꾸는 작업과 **같은 `commit` 잠금을 쥔 채**
//! 파일 쪽 프로필과 자격증명 저장소의 비밀번호를 함께 읽는다. 그래서 바꾸는 도중(새 비밀번호는 넣었고
//! 파일은 아직, 또는 실패해서 되돌리는 중)의 상태를 볼 수 없고, 옛 와이파이 이름과 새 비밀번호가
//! 섞여 나오지 않는다. 스냅샷에는 그 프로필의 개정 번호(`revision`, 바꿀 때마다 1씩 늘어남)가 붙는다.
//!
//! 또 탈리 이동·복구·되돌리기 작업이 준비 중이거나 열려 있으면 프로필 저장·가져오기·삭제·주소 점검
//! 저장을 막는다([`SiteStore::set_edit_gate`], 같은 `commit` 잠금 안에서 확인한다).

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tallybridge_tally_config::{
    parse_ipv4_strict, validate_profile, AddressCheck, Addressing, CheckedNetwork, PasswordExport,
    Secret, Severity, SiteProfile, TallyIpEntry, TallyIpRule, ValidationOptions, Violation,
    WifiAuth,
};

use crate::fsutil;
use crate::secrets::SecretStore;

/// 파일 이름.
pub const SITES_FILE: &str = "sites.json";
/// 장소의 탈리 수 기본값(주소를 "1번부터 번호순"으로 정할 때 점검할 범위).
pub const DEFAULT_TALLY_COUNT: u16 = 8;
/// 탈리 번호의 최댓값.
const MAX_TALLY_COUNT: u16 = 40;
/// 내보내기 파일에 장소의 탈리 수를 적는 칸(프로필 형식 밖, 파일 맨 위).
const EXPORT_TALLY_COUNT: &str = "tally_count";

fn default_tally_count() -> u16 {
    DEFAULT_TALLY_COUNT
}

/// 이 장소에서 탈리가 쓰는 주소(번호, 주소). DHCP면 빈 목록.
pub fn site_addresses(profile: &SiteProfile, tally_count: u16) -> Vec<(u16, Ipv4Addr)> {
    match &profile.addressing {
        Addressing::Dhcp => Vec::new(),
        Addressing::Static {
            tally_ips: TallyIpRule::Table { entries },
            ..
        } => {
            let mut rows: Vec<(u16, Ipv4Addr)> =
                entries.iter().map(|row| (row.tally_no, row.ip)).collect();
            rows.sort();
            rows.dedup();
            rows
        }
        Addressing::Static {
            tally_ips: TallyIpRule::Sequential { .. },
            ..
        } => (1..=tally_count.clamp(1, MAX_TALLY_COUNT))
            .filter_map(|number| profile.tally_ip_for(number).map(|ip| (number, ip)))
            .collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredSite {
    id: String,
    profile: SiteProfile,
    /// 자격증명 저장소에 비밀번호를 넣어 뒀는지.
    #[serde(default)]
    has_password: bool,
    #[serde(default)]
    updated_unix_ms: u64,
    /// 이 장소에서 쓰는 탈리 수("1번부터 번호순" 주소의 점검 범위).
    #[serde(default = "default_tally_count")]
    tally_count: u16,
    /// 개정 번호. 프로필을 바꿀 때마다 1씩 는다(예전 파일은 0부터).
    #[serde(default)]
    revision: u64,
}

/// 한 시점의 프로필과 비밀번호(같은 개정).
#[derive(Debug, Clone)]
pub struct ProfileSnapshot {
    /// 비밀번호까지 채운 프로필.
    pub profile: SiteProfile,
    /// 개정 번호.
    pub revision: u64,
    /// 이 장소의 탈리 수.
    pub tally_count: u16,
}

/// 와이파이 이름 → 그 이름의 장소 프로필들의 (이름, 인증, 개정 번호).
pub type AuthBySsid = HashMap<String, Vec<(String, WifiAuth, u64)>>;

/// 편집을 막을지 정하는 함수. `Err`이면 그 이유로 막는다.
pub type EditGate = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct SitesFile {
    version: u32,
    sites: Vec<StoredSite>,
}

impl Default for SitesFile {
    fn default() -> Self {
        SitesFile {
            version: 1,
            sites: Vec::new(),
        }
    }
}

/// 검증 위반 하나(화면 표시용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViolationView {
    /// 규칙 번호(N1, W3 …).
    pub code: &'static str,
    /// 전송을 막는 오류인지(거짓이면 경고).
    pub error: bool,
    /// 설명.
    pub message: String,
}

impl From<&Violation> for ViolationView {
    fn from(violation: &Violation) -> Self {
        ViolationView {
            code: violation.rule.code(),
            error: violation.severity == Severity::Error,
            message: violation.message.clone(),
        }
    }
}

/// 화면에 보여 줄 장소 프로필. 비밀번호는 들어 있지 않다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SiteView {
    /// 프로필 ID.
    pub id: String,
    /// 장소 이름.
    pub name: String,
    /// 와이파이 이름.
    pub wifi_ssid: String,
    /// 비밀번호 없는 열린 네트워크인지.
    pub open_network: bool,
    /// 비밀번호가 저장돼 있는지.
    pub has_password: bool,
    /// 중계 PC 주소.
    pub relay_ip: Ipv4Addr,
    /// 주소 방식.
    pub addressing: Addressing,
    /// 이 프로필의 문제(오류가 있으면 이 프로필로는 이동할 수 없다).
    pub violations: Vec<ViolationView>,
    /// 마지막 수정 시각(유닉스 ms).
    pub updated_unix_ms: u64,
    /// 이 장소에서 쓰는 탈리 수.
    pub tally_count: u16,
    /// 이 장소의 탈리 주소(번호, 주소). DHCP면 비어 있다.
    pub addresses: Vec<(u16, Ipv4Addr)>,
    /// 마지막 주소 점검 결과(지금 네트워크의 것만). 점검 뒤 와이파이 이름·중계 PC·주소 규칙이
    /// 바뀌었으면 `None`이고 `address_check_stale`이 참이다.
    pub address_check: Option<AddressCheck>,
    /// 점검 결과가 있지만 그 뒤 장소 설정이 바뀌어 쓰지 않는지(다시 점검해야 한다).
    pub address_check_stale: bool,
}

/// 장소의 프로필 이름, 탈리 주소(번호, 주소), 점검할 네트워크.
pub type SiteAddresses = (String, Vec<(u16, Ipv4Addr)>, CheckedNetwork);

/// 가져오기 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportResult {
    /// 들여온 프로필.
    pub site: SiteView,
    /// 사용자에게 알릴 것(예: 옛 형식이라 탈리 수를 기본값으로 정함).
    pub note: Option<String>,
}

/// 파일 쓰기가 실패했을 때 자격증명 저장소를 어떻게 되돌릴지.
enum Undo {
    /// 바꾸지 않았다.
    Nothing,
    /// 이 값으로 다시 넣는다(없었으면 지운다).
    Restore(Option<Secret>),
}

/// 편집 화면에서 받은 비밀번호 처리.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PasswordInput {
    /// 저장된 것을 그대로 둔다.
    Keep,
    /// 새 값으로 바꾼다.
    Set {
        /// 새 비밀번호.
        value: Secret,
    },
    /// 저장된 것을 지운다.
    Clear,
}

/// 편집 화면에서 받은 주소 표의 한 줄.
#[derive(Debug, Clone, Deserialize)]
pub struct TableRowInput {
    /// 탈리 번호.
    pub tally_no: u16,
    /// 주소(문자열 그대로).
    pub ip: String,
}

/// 편집 화면에서 받은 주소 방식.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AddressingInput {
    /// 공유기가 주소를 준다.
    Dhcp,
    /// 고정 IP, 1번 탈리 주소부터 번호순.
    Sequential {
        /// 서브넷 마스크.
        subnet_mask: String,
        /// 게이트웨이.
        gateway: String,
        /// 1번 탈리의 주소.
        first_ip: String,
    },
    /// 고정 IP, 번호별 주소 표.
    Table {
        /// 서브넷 마스크.
        subnet_mask: String,
        /// 게이트웨이.
        gateway: String,
        /// 번호 → 주소.
        entries: Vec<TableRowInput>,
    },
}

/// 편집 화면에서 받은 장소 프로필.
#[derive(Debug, Clone, Deserialize)]
pub struct SiteInput {
    /// 고치는 프로필의 ID. 없으면 새로 만든다.
    #[serde(default)]
    pub id: Option<String>,
    /// 장소 이름.
    pub name: String,
    /// 와이파이 이름.
    pub wifi_ssid: String,
    /// 열린 네트워크인지.
    #[serde(default)]
    pub open_network: bool,
    /// 비밀번호 처리.
    pub password: PasswordInput,
    /// 중계 PC 주소.
    pub relay_ip: String,
    /// 주소 방식.
    pub addressing: AddressingInput,
    /// 이 장소에서 쓰는 탈리 수.
    #[serde(default = "default_tally_count")]
    pub tally_count: u16,
}

fn parse_ip(label: &str, text: &str) -> Result<Ipv4Addr, String> {
    parse_ipv4_strict(text.trim()).map_err(|violation| format!("{label}: {}", violation.message))
}

impl AddressingInput {
    fn into_addressing(self) -> Result<Addressing, String> {
        match self {
            AddressingInput::Dhcp => Ok(Addressing::Dhcp),
            AddressingInput::Sequential {
                subnet_mask,
                gateway,
                first_ip,
            } => Ok(Addressing::Static {
                subnet_mask: parse_ip("서브넷 마스크", &subnet_mask)?,
                gateway: parse_ip("게이트웨이", &gateway)?,
                tally_ips: TallyIpRule::Sequential {
                    first_ip: parse_ip("1번 탈리 주소", &first_ip)?,
                },
            }),
            AddressingInput::Table {
                subnet_mask,
                gateway,
                entries,
            } => {
                let mut rows = Vec::with_capacity(entries.len());
                for row in entries {
                    rows.push(TallyIpEntry {
                        tally_no: row.tally_no,
                        ip: parse_ip(&format!("{}번 탈리 주소", row.tally_no), &row.ip)?,
                    });
                }
                Ok(Addressing::Static {
                    subnet_mask: parse_ip("서브넷 마스크", &subnet_mask)?,
                    gateway: parse_ip("게이트웨이", &gateway)?,
                    tally_ips: TallyIpRule::Table { entries: rows },
                })
            }
        }
    }
}

fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn new_id() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    format!(
        "site-{}-{}-{}",
        unix_ms_now(),
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

/// 장소 프로필 저장소. 복제하면 같은 저장소를 가리킨다.
#[derive(Clone)]
pub struct SiteStore {
    path: PathBuf,
    secrets: Arc<dyn SecretStore>,
    inner: Arc<Mutex<SitesFile>>,
    /// 바꾸는 작업(파일 + 자격증명 저장소)과 일관된 읽기([`SiteStore::snapshot`])를 하나씩 하게 하는
    /// 잠금. 화면 목록 읽기(`inner`)는 막지 않는다.
    commit: Arc<Mutex<()>>,
    /// 편집을 막을지 정하는 함수(탈리 작업이 열려 있으면 막는다).
    gate: Arc<std::sync::OnceLock<EditGate>>,
    /// 기존 파일을 읽지 못했고 옆으로 치우지도 못했다. 원본을 빈 목록으로 덮어쓰지 않게 저장을 막는다.
    blocked: Option<String>,
}

impl std::fmt::Debug for SiteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiteStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl SiteStore {
    /// 폴더에서 읽는다. 깨진 파일은 옆으로 치우고 빈 목록으로 시작한다(두 번째 값이 경고).
    pub fn load(dir: &Path, secrets: Arc<dyn SecretStore>) -> (SiteStore, Option<String>) {
        let path = dir.join(SITES_FILE);
        let mut blocked = None;
        let (file, warning) = match fsutil::read_json::<SitesFile>(&path) {
            Ok(Some(file)) => (file, None),
            Ok(None) => (SitesFile::default(), None),
            Err(error) => {
                let note = match fsutil::set_aside(&path) {
                    Some(aside) => format!(
                        "장소 프로필 파일이 깨져 빈 목록으로 시작합니다. 원본은 {} 에 보관했습니다. ({error})",
                        aside.display()
                    ),
                    None => {
                        let note = format!(
                            "장소 프로필 파일이 깨져 빈 목록으로 시작합니다. 원본을 옮기지 못해, 지키려고 이번 실행에서는 장소 프로필을 저장하지 않습니다. ({error})"
                        );
                        blocked = Some(note.clone());
                        note
                    }
                };
                (SitesFile::default(), Some(note))
            }
        };
        (
            SiteStore {
                path,
                secrets,
                inner: Arc::new(Mutex::new(file)),
                commit: Arc::new(Mutex::new(())),
                gate: Arc::new(std::sync::OnceLock::new()),
                blocked,
            },
            warning,
        )
    }

    fn lock(&self) -> MutexGuard<'_, SitesFile> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn commit_lock(&self) -> MutexGuard<'_, ()> {
        self.commit.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 편집을 막을지 정하는 함수를 한 번 정한다(앱은 "탈리 작업이 열려 있으면 막기"를 넣는다).
    pub fn set_edit_gate(&self, gate: EditGate) {
        let _ = self.gate.set(gate);
    }

    /// 편집하려고 `commit` 잠금을 잡는다. 편집이 막혀 있으면 그 이유로 오류.
    fn edit_lock(&self) -> Result<MutexGuard<'_, ()>, String> {
        let guard = self.commit_lock();
        if let Some(gate) = self.gate.get() {
            gate()?;
        }
        Ok(guard)
    }

    fn persist(&self, file: &SitesFile) -> Result<(), String> {
        if let Some(why) = &self.blocked {
            return Err(why.clone());
        }
        fsutil::write_json_atomic(&self.path, file)
            .map_err(|error| format!("장소 프로필을 저장하지 못했습니다: {error}"))
    }

    /// `next`를 파일에 쓰고 메모리에도 반영한다. 쓰기가 실패하면 자격증명 저장소를 `undo`대로
    /// 되돌리고 오류를 돌려준다. `commit` 잠금을 쥔 채 부른다.
    fn persist_or_undo(&self, id: &str, next: SitesFile, undo: Undo) -> Result<(), String> {
        let mut file = self.lock();
        match self.persist(&next) {
            Ok(()) => {
                *file = next;
                Ok(())
            }
            Err(error) => {
                drop(file);
                let undone = match &undo {
                    Undo::Nothing => return Err(error),
                    Undo::Restore(Some(previous)) => self.secrets.set(id, previous),
                    Undo::Restore(None) => self.secrets.delete(id),
                };
                match undone {
                    Ok(()) => Err(format!(
                        "{error} 와이파이 비밀번호도 바꾸기 전 상태로 되돌렸습니다."
                    )),
                    Err(undo_error) => {
                        // 예전 프로필이 새 비밀번호와 묶이지 않게 지운다.
                        let cleared = self.secrets.delete(id).is_ok();
                        Err(if cleared {
                            format!(
                                "{error} 와이파이 비밀번호를 되돌리지 못해({undo_error}) 지웠습니다. 프로필을 열어 비밀번호를 다시 입력하세요."
                            )
                        } else {
                            format!(
                                "{error} 와이파이 비밀번호를 되돌리지도 지우지도 못했습니다({undo_error}). 이 프로필로 옮기기 전에 프로필을 열어 비밀번호를 다시 입력하세요."
                            )
                        })
                    }
                }
            }
        }
    }

    fn view(site: &StoredSite) -> SiteView {
        // 비밀번호 자체는 여기서 읽지 않는다. "있다"는 표시만으로 검증한다(길이·글자 검사는
        // 저장할 때와 이동 계획을 만들 때 실제 값으로 한다).
        let mut probe = site.profile.clone();
        let mut violations: Vec<ViolationView> = Vec::new();
        if site.has_password && !probe.open_network {
            // 자리만 채운 값으로 "비밀번호 없음" 오류만 피한다. 이 값은 어디에도 쓰이지 않는다.
            probe.wifi_password = Some(Secret::new("placeholder-only"));
        }
        violations.extend(
            validate_profile(&probe, &ValidationOptions::default())
                .iter()
                .map(ViolationView::from),
        );
        SiteView {
            id: site.id.clone(),
            name: site.profile.name.clone(),
            wifi_ssid: site.profile.wifi_ssid.clone(),
            open_network: site.profile.open_network,
            has_password: site.has_password,
            relay_ip: site.profile.relay_ip,
            addressing: site.profile.addressing.clone(),
            violations,
            updated_unix_ms: site.updated_unix_ms,
            tally_count: site.tally_count,
            addresses: site_addresses(&site.profile, site.tally_count),
            address_check: site.profile.valid_address_check().cloned(),
            address_check_stale: site.profile.address_check_is_stale(),
        }
    }

    /// 프로필 목록(이름순).
    pub fn list(&self) -> Vec<SiteView> {
        let file = self.lock();
        let mut views: Vec<SiteView> = file.sites.iter().map(SiteStore::view).collect();
        views.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        views
    }

    /// 프로필을 새로 만들거나 고친다. 비밀번호는 자격증명 저장소에 먼저 넣고, 그것이 실패하면
    /// 프로필도 바꾸지 않는다(이유를 돌려준다). 파일 쓰기가 실패하면 비밀번호도 되돌린다(모듈 설명).
    ///
    /// 자격증명 저장소 호출이 느릴 수 있으므로 블로킹 스레드에서 부른다.
    pub fn save(&self, input: SiteInput) -> Result<SiteView, String> {
        let _commit = self.edit_lock()?;
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err("장소 이름을 입력하세요.".into());
        }
        let relay_ip = parse_ip("중계 PC 주소", &input.relay_ip)?;
        let addressing = input.addressing.into_addressing()?;
        if !(1..=MAX_TALLY_COUNT).contains(&input.tally_count) {
            return Err(format!(
                "탈리 수는 1~{MAX_TALLY_COUNT}이어야 합니다(받은 값 {}).",
                input.tally_count
            ));
        }

        let existing = match &input.id {
            Some(id) => Some(
                self.lock()
                    .sites
                    .iter()
                    .find(|site| &site.id == id)
                    .cloned()
                    .ok_or_else(|| {
                        "고치려는 프로필이 없습니다. 목록을 새로 고치세요.".to_string()
                    })?,
            ),
            None => None,
        };
        if self.lock().sites.iter().any(|site| {
            site.profile.name == name && existing.as_ref().is_none_or(|own| own.id != site.id)
        }) {
            return Err(format!(
                "\"{name}\" 이름의 장소가 이미 있습니다. 다른 이름을 쓰세요."
            ));
        }
        let id = existing
            .as_ref()
            .map_or_else(new_id, |site| site.id.clone());

        let mut profile = SiteProfile {
            name,
            wifi_ssid: input.wifi_ssid,
            wifi_password: None,
            open_network: input.open_network,
            relay_ip,
            addressing,
            address_check: None,
        };
        // 점검한 네트워크(와이파이 이름·중계 PC·주소 규칙)와 탈리 수가 그대로면 예전 주소 점검 결과를
        // 남기고, 바뀌었으면 지운다(다른 네트워크·다른 주소를 점검한 결과다).
        let network = CheckedNetwork::of(&profile);
        profile.address_check = existing
            .as_ref()
            .filter(|site| site.tally_count == input.tally_count)
            .and_then(|site| site.profile.address_check.clone())
            .filter(|check| check.network.as_ref() == Some(&network));

        // 비밀번호: 새 값은 저장 전에 검증한다(틀린 값이 키체인에 들어가지 않게).
        let had_password = existing.as_ref().is_some_and(|site| site.has_password);
        let mut new_secret: Option<&Secret> = None;
        let has_password = match (&input.password, input.open_network) {
            (_, true) => false,
            (PasswordInput::Set { value }, false) => {
                if value.is_empty() {
                    return Err("와이파이 비밀번호를 입력하세요.".into());
                }
                profile.wifi_password = Some(value.clone());
                let blocking: Vec<String> =
                    validate_profile(&profile, &ValidationOptions::default())
                        .into_iter()
                        .filter(|violation| violation.is_error() && violation.field == Some("pwd"))
                        .map(|violation| violation.message)
                        .collect();
                profile.wifi_password = None;
                if !blocking.is_empty() {
                    return Err(blocking.join(" "));
                }
                new_secret = Some(value);
                true
            }
            (PasswordInput::Keep, false) => had_password,
            (PasswordInput::Clear, false) => false,
        };
        let removes_secret = had_password && !has_password;

        // 자격증명 저장소를 바꾸기 전 값을 읽어 둔다(파일 쓰기가 실패하면 되돌린다).
        let undo = if new_secret.is_some() || removes_secret {
            let previous = if had_password {
                self.secrets.get(&id).map_err(|error| {
                    format!("저장돼 있던 와이파이 비밀번호를 읽지 못해 프로필을 바꾸지 않았습니다. {error}")
                })?
            } else {
                None
            };
            Undo::Restore(previous)
        } else {
            Undo::Nothing
        };
        if let Some(secret) = new_secret {
            self.secrets.set(&id, secret)?;
        } else if removes_secret {
            self.secrets.delete(&id)?;
        }

        let stored = StoredSite {
            id: id.clone(),
            profile,
            has_password,
            updated_unix_ms: unix_ms_now(),
            tally_count: input.tally_count,
            revision: existing.as_ref().map_or(1, |site| site.revision + 1),
        };
        let mut next = self.lock().clone();
        match next.sites.iter_mut().find(|site| site.id == id) {
            Some(slot) => *slot = stored.clone(),
            None => next.sites.push(stored.clone()),
        }
        self.persist_or_undo(&id, next, undo)?;
        Ok(SiteStore::view(&stored))
    }

    /// 주소 점검 결과를 저장한다. 점검하는 사이에 주소 목록이나 네트워크(와이파이 이름·중계 PC·
    /// 주소 규칙)가 바뀌었으면 저장하지 않는다. `check.network`는 점검을 시작할 때의 네트워크다.
    pub fn set_address_check(
        &self,
        id: &str,
        checked_for: &[(u16, Ipv4Addr)],
        check: AddressCheck,
    ) -> Result<SiteView, String> {
        let _commit = self.edit_lock()?;
        let mut file = self.lock();
        let mut next = file.clone();
        let site = next
            .sites
            .iter_mut()
            .find(|site| site.id == id)
            .ok_or_else(|| "점검한 프로필이 없습니다. 목록을 새로 고치세요.".to_string())?;
        if site_addresses(&site.profile, site.tally_count) != checked_for
            || check.network.as_ref() != Some(&CheckedNetwork::of(&site.profile))
        {
            return Err(
                "점검하는 사이에 프로필의 탈리 주소나 와이파이 이름·중계 PC가 바뀌었습니다. 다시 점검하세요."
                    .to_string(),
            );
        }
        site.profile.address_check = Some(check);
        site.revision += 1;
        let view = SiteStore::view(site);
        self.persist(&next)?;
        *file = next;
        Ok(view)
    }

    /// 이 장소의 프로필 이름, 주소 목록, 점검할 네트워크.
    pub fn addresses_of(&self, id: &str) -> Result<SiteAddresses, String> {
        self.lock()
            .sites
            .iter()
            .find(|site| site.id == id)
            .map(|site| {
                (
                    site.profile.name.clone(),
                    site_addresses(&site.profile, site.tally_count),
                    CheckedNetwork::of(&site.profile),
                )
            })
            .ok_or_else(|| "고른 장소 프로필이 없습니다. 목록을 새로 고치세요.".to_string())
    }

    /// 중계 PC 주소가 `local` 중 하나인 장소들(= 이 PC가 있는 장소)의 탈리 주소.
    pub fn local_site_addresses(&self, local: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
        let mut out: Vec<Ipv4Addr> = self
            .lock()
            .sites
            .iter()
            .filter(|site| local.contains(&site.profile.relay_ip))
            .flat_map(|site| site_addresses(&site.profile, site.tally_count))
            .map(|(_, ip)| ip)
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// 프로필을 지운다. 파일에서 먼저 지우고, 그다음 저장된 비밀번호를 지운다(모듈 설명).
    pub fn delete(&self, id: &str) -> Result<(), String> {
        let _commit = self.edit_lock()?;
        let mut next = self.lock().clone();
        let had_password = next
            .sites
            .iter()
            .find(|site| site.id == id)
            .map(|site| site.has_password)
            .ok_or_else(|| "지우려는 프로필이 없습니다. 목록을 새로 고치세요.".to_string())?;
        next.sites.retain(|site| site.id != id);
        self.persist_or_undo(id, next, Undo::Nothing)?;
        if had_password {
            if let Err(error) = self.secrets.delete(id) {
                // 프로필은 지워졌다. 남은 비밀번호는 어디에서도 쓰이지 않는다.
                tracing::warn!(%error, "지운 프로필의 비밀번호를 자격증명 저장소에서 지우지 못함");
            }
        }
        Ok(())
    }

    /// 비밀번호까지 채운 프로필 하나를 읽는다. `commit` 잠금을 쥔 채 부른다.
    fn read_locked(&self, id: &str) -> Result<ProfileSnapshot, String> {
        let site = self
            .lock()
            .sites
            .iter()
            .find(|site| site.id == id)
            .cloned()
            .ok_or_else(|| "고른 장소 프로필이 없습니다. 목록을 새로 고치세요.".to_string())?;
        let mut profile = site.profile;
        if site.has_password && !profile.open_network {
            profile.wifi_password = Some(self.secrets.get(id)?.ok_or_else(|| {
                format!(
                    "\"{}\"의 와이파이 비밀번호가 OS 자격증명 저장소에 없습니다. 프로필을 열어 비밀번호를 다시 입력하세요.",
                    profile.name
                )
            })?);
        }
        Ok(ProfileSnapshot {
            profile,
            revision: site.revision,
            tally_count: site.tally_count,
        })
    }

    /// 이동·복구·내보내기에 쓸 프로필을 비밀번호까지 채워 **한 시점의 것으로** 읽는다(모듈 설명
    /// "읽는 순서"). 비밀번호가 저장돼 있다고 적혀 있는데 자격증명 저장소에서 읽지 못하면 오류다.
    ///
    /// 자격증명 저장소 호출이 느릴 수 있으므로 블로킹 스레드에서 부른다.
    pub fn snapshot(&self, id: &str) -> Result<ProfileSnapshot, String> {
        let _commit = self.commit_lock();
        self.read_locked(id)
    }

    /// 되돌리기용: 와이파이 이름 → 그 이름의 장소 프로필들의 (이름, 인증, 개정)을 **한 시점의 것으로**
    /// 읽는다.
    pub fn auth_by_ssid(&self, ssids: &[String]) -> Result<AuthBySsid, String> {
        let _commit = self.commit_lock();
        let ids: Vec<String> = self
            .lock()
            .sites
            .iter()
            .filter(|site| ssids.contains(&site.profile.wifi_ssid))
            .map(|site| site.id.clone())
            .collect();
        let mut out: AuthBySsid = HashMap::new();
        for id in ids {
            let snapshot = self.read_locked(&id)?;
            out.entry(snapshot.profile.wifi_ssid.clone())
                .or_default()
                .push((
                    snapshot.profile.name.clone(),
                    snapshot.profile.wifi_auth(),
                    snapshot.revision,
                ));
        }
        Ok(out)
    }

    /// 내보낼 JSON을 만든다. `include_password`가 참일 때만 비밀번호가 평문으로 들어간다.
    /// 장소의 탈리 수는 파일 맨 위 `tally_count` 칸에 함께 들어간다. 한 시점의 스냅샷에서 만든다.
    pub fn export_json(&self, id: &str, include_password: bool) -> Result<String, String> {
        let policy = if include_password {
            PasswordExport::Include
        } else {
            PasswordExport::Omit
        };
        let snapshot = if include_password {
            self.snapshot(id)?
        } else {
            // 비밀번호를 넣지 않으면 자격증명 저장소를 읽지 않는다(파일 쪽만 한 번에 읽는다).
            self.lock()
                .sites
                .iter()
                .find(|site| site.id == id)
                .map(|site| ProfileSnapshot {
                    profile: site.profile.clone(),
                    revision: site.revision,
                    tally_count: site.tally_count,
                })
                .ok_or_else(|| "내보낼 프로필이 없습니다. 목록을 새로 고치세요.".to_string())?
        };
        let text = snapshot
            .profile
            .export_json(policy)
            .map_err(|error| error.to_string())?;
        let mut value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|error| format!("내보낼 파일을 만들지 못했습니다: {error}"))?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| "내보낼 파일을 만들지 못했습니다.".to_string())?;
        object.insert(EXPORT_TALLY_COUNT.into(), snapshot.tally_count.into());
        serde_json::to_string_pretty(&value)
            .map_err(|error| format!("내보낼 파일을 만들지 못했습니다: {error}"))
    }

    /// 가져올 파일의 탈리 수. 칸이 없으면(옛 형식) `Ok(None)`.
    fn imported_tally_count(text: &str) -> Result<Option<u16>, String> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| format!("프로필 파일을 읽지 못했습니다: {error}"))?;
        match value.get(EXPORT_TALLY_COUNT) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(count) => count
                .as_u64()
                .and_then(|count| u16::try_from(count).ok())
                .filter(|count| (1..=MAX_TALLY_COUNT).contains(count))
                .map(Some)
                .ok_or_else(|| {
                    format!(
                        "프로필 파일의 탈리 수({count})가 올바르지 않습니다(1~{MAX_TALLY_COUNT})."
                    )
                }),
        }
    }

    /// 내보낸 JSON을 새 프로필로 들여온다. 파일에 비밀번호가 있으면 자격증명 저장소에 넣는다
    /// (파일 쓰기가 실패하면 다시 지운다).
    pub fn import_json(&self, text: &str) -> Result<ImportResult, String> {
        let _commit = self.edit_lock()?;
        let mut profile = SiteProfile::import_json(text).map_err(|error| error.to_string())?;
        let file_tally_count = SiteStore::imported_tally_count(text)?;
        let password = profile
            .wifi_password
            .take()
            .filter(|secret| !secret.is_empty());
        profile.name = profile.name.trim().to_string();
        if profile.name.is_empty() {
            return Err("프로필 파일에 장소 이름이 없습니다.".into());
        }
        // 이름이 겹치면 구분되게 바꾼다(있던 프로필을 덮어쓰지 않는다).
        let taken: Vec<String> = self
            .lock()
            .sites
            .iter()
            .map(|site| site.profile.name.clone())
            .collect();
        if taken.contains(&profile.name) {
            let base = profile.name.clone();
            let mut counter = 1u32;
            loop {
                let candidate = if counter == 1 {
                    format!("{base} (가져옴)")
                } else {
                    format!("{base} (가져옴 {counter})")
                };
                if !taken.contains(&candidate) {
                    profile.name = candidate;
                    break;
                }
                counter += 1;
            }
        }
        // 탈리 수: 파일에 있으면 그대로. 옛 형식 파일(칸 없음)이면 주소 표의 가장 큰 번호, 아니면
        // 기본값으로 정하고 사용자에게 알린다.
        let (tally_count, note) = match file_tally_count {
            Some(count) => (count, None),
            None => {
                let count = match &profile.addressing {
                    Addressing::Static {
                        tally_ips: TallyIpRule::Table { entries },
                        ..
                    } => entries
                        .iter()
                        .map(|row| row.tally_no)
                        .max()
                        .unwrap_or(DEFAULT_TALLY_COUNT)
                        .clamp(1, MAX_TALLY_COUNT),
                    _ => DEFAULT_TALLY_COUNT,
                };
                let note = matches!(
                    profile.addressing,
                    Addressing::Static {
                        tally_ips: TallyIpRule::Sequential { .. },
                        ..
                    }
                )
                .then(|| {
                    format!(
                        "탈리 수가 적혀 있지 않은 예전 형식 파일이라 탈리 수를 {count}대로 정했습니다. 다르면 프로필을 열어 고치세요."
                    )
                });
                (count, note)
            }
        };
        let id = new_id();
        let has_password = match (&password, profile.open_network) {
            (Some(secret), false) => {
                self.secrets.set(&id, secret)?;
                true
            }
            _ => false,
        };
        let undo = if has_password {
            Undo::Restore(None)
        } else {
            Undo::Nothing
        };
        let stored = StoredSite {
            id: id.clone(),
            profile,
            has_password,
            updated_unix_ms: unix_ms_now(),
            tally_count,
            revision: 1,
        };
        let mut next = self.lock().clone();
        next.sites.push(stored.clone());
        self.persist_or_undo(&id, next, undo)?;
        Ok(ImportResult {
            site: SiteStore::view(&stored),
            note,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::fsutil::testing::temp_dir;
    use crate::secrets::MemoryStore;

    fn input(name: &str, password: PasswordInput) -> SiteInput {
        SiteInput {
            id: None,
            name: name.to_string(),
            wifi_ssid: "RackCase-AP".into(),
            open_network: false,
            password,
            relay_ip: "192.168.50.10".into(),
            addressing: AddressingInput::Sequential {
                subnet_mask: "255.255.255.0".into(),
                gateway: "192.168.50.1".into(),
                first_ip: "192.168.50.51".into(),
            },
            tally_count: DEFAULT_TALLY_COUNT,
        }
    }

    fn set(value: &str) -> PasswordInput {
        PasswordInput::Set {
            value: Secret::new(value),
        }
    }

    fn store(tag: &str) -> (SiteStore, Arc<MemoryStore>, PathBuf) {
        let dir = temp_dir(tag);
        let secrets = Arc::new(MemoryStore::default());
        let (store, warning) = SiteStore::load(&dir, secrets.clone());
        assert!(warning.is_none());
        (store, secrets, dir)
    }

    #[test]
    fn password_goes_to_the_secret_store_not_the_file() {
        let (store, secrets, dir) = store("sites-secret");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();
        assert!(view.has_password);
        assert!(view.violations.iter().all(|v| !v.error), "{view:?}");

        let text = std::fs::read_to_string(dir.join(SITES_FILE)).unwrap();
        assert!(!text.contains("rack-pass-5678"));
        assert!(!text.contains("wifi_password"));
        assert_eq!(secrets.value(&view.id).as_deref(), Some("rack-pass-5678"));

        // 다시 읽어도 그대로고, 이동용 프로필에는 비밀번호가 채워진다.
        let (reloaded, _) = SiteStore::load(&dir, secrets.clone());
        assert_eq!(reloaded.list(), vec![view.clone()]);
        let profile = reloaded.snapshot(&view.id).unwrap().profile;
        assert_eq!(profile.wifi_password.unwrap().expose(), "rack-pass-5678");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn secret_store_failure_is_reported_and_nothing_is_saved() {
        let (store, secrets, dir) = store("sites-fail");
        secrets.set_failing(true);
        let error = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap_err();
        assert!(error.contains("잠겨"), "{error}");
        assert!(store.list().is_empty());
        assert!(!dir.join(SITES_FILE).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keep_clear_and_open_network_passwords() {
        let (store, secrets, dir) = store("sites-keep");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();

        // 그대로 두기: 이름만 바꿔도 비밀번호는 남는다.
        let mut edit = input("렉케이스 2", PasswordInput::Keep);
        edit.id = Some(view.id.clone());
        let kept = store.save(edit).unwrap();
        assert!(kept.has_password);
        assert_eq!(kept.name, "렉케이스 2");
        assert_eq!(secrets.len(), 1);

        // 열린 네트워크로 바꾸면 저장된 비밀번호를 지운다.
        let mut open = input("렉케이스 2", PasswordInput::Keep);
        open.id = Some(view.id.clone());
        open.open_network = true;
        let opened = store.save(open).unwrap();
        assert!(!opened.has_password);
        assert_eq!(secrets.len(), 0);

        // 비밀번호 없는 보안 네트워크는 저장은 되지만 오류로 표시된다.
        let mut missing = input("렉케이스 2", PasswordInput::Clear);
        missing.id = Some(view.id.clone());
        let without = store.save(missing).unwrap();
        assert!(without.violations.iter().any(|v| v.error && v.code == "W1"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_bad_input_before_touching_storage() {
        let (store, secrets, dir) = store("sites-bad");
        assert!(store.save(input("  ", set("rack-pass-5678"))).is_err());
        let mut bad_ip = input("A", set("rack-pass-5678"));
        bad_ip.relay_ip = "192.168.50.300".into();
        assert!(store.save(bad_ip).unwrap_err().contains("중계 PC 주소"));
        // 너무 짧은 비밀번호는 키체인에 넣기 전에 막는다.
        let error = store.save(input("A", set("short"))).unwrap_err();
        assert!(!error.contains("short"));
        assert_eq!(secrets.len(), 0);
        assert!(store.list().is_empty());

        store.save(input("A", set("rack-pass-5678"))).unwrap();
        assert!(store
            .save(input("A", set("rack-pass-5678")))
            .unwrap_err()
            .contains("이미"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn export_omits_password_unless_asked_and_import_round_trips() {
        let (store, secrets, dir) = store("sites-export");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();

        let without = store.export_json(&view.id, false).unwrap();
        assert!(!without.contains("rack-pass-5678"));
        let with = store.export_json(&view.id, true).unwrap();
        assert!(with.contains("rack-pass-5678"));

        // 비밀번호 없이 들여오면 "비밀번호 없음"으로 표시되고 이름이 겹치지 않게 바뀐다.
        let imported = store.import_json(&without).unwrap();
        assert_eq!(imported.site.name, "렉케이스 (가져옴)");
        assert!(!imported.site.has_password);
        assert!(imported.site.violations.iter().any(|v| v.error));

        // 비밀번호와 함께 들여오면 자격증명 저장소에 들어간다.
        let imported = store.import_json(&with).unwrap();
        assert_eq!(imported.site.name, "렉케이스 (가져옴 2)");
        assert!(imported.site.has_password);
        assert_eq!(
            secrets.value(&imported.site.id).as_deref(),
            Some("rack-pass-5678")
        );
        let text = std::fs::read_to_string(dir.join(SITES_FILE)).unwrap();
        assert!(!text.contains("rack-pass-5678"));

        assert!(store.import_json("{}").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn delete_removes_profile_and_password() {
        let (store, secrets, dir) = store("sites-delete");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();
        store.delete(&view.id).unwrap();
        assert!(store.list().is_empty());
        assert_eq!(secrets.len(), 0);
        assert!(store.delete(&view.id).is_err());
        assert!(store.snapshot(&view.id).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_secret_is_an_error_when_loading_for_a_move() {
        let (store, secrets, dir) = store("sites-missing");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();
        secrets.clear();
        let error = store.snapshot(&view.id).unwrap_err();
        assert!(error.contains("다시 입력"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn table_addressing_is_parsed_strictly() {
        let (store, _, dir) = store("sites-table");
        let mut table = input("표", set("rack-pass-5678"));
        table.addressing = AddressingInput::Table {
            subnet_mask: "255.255.255.0".into(),
            gateway: "192.168.50.1".into(),
            entries: vec![
                TableRowInput {
                    tally_no: 1,
                    ip: "192.168.50.61".into(),
                },
                TableRowInput {
                    tally_no: 2,
                    ip: "192.168.50.062x".into(),
                },
            ],
        };
        assert!(store.save(table).unwrap_err().contains("2번 탈리 주소"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn address_check_is_kept_only_while_addresses_stay_the_same() {
        let (store, _, dir) = store("sites-check");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();
        assert_eq!(view.addresses.len(), 8);
        assert_eq!(view.addresses[2], (3, "192.168.50.53".parse().unwrap()));
        let check = AddressCheck {
            checked_unix_ms: 42,
            checked: view.addresses.iter().map(|(_, ip)| *ip).collect(),
            in_use: Vec::new(),
            network: Some(store.addresses_of(&view.id).unwrap().2),
        };
        let saved = store
            .set_address_check(&view.id, &view.addresses, check.clone())
            .unwrap();
        assert_eq!(saved.address_check, Some(check.clone()));
        // 점검한 주소 목록이 지금과 다르면 저장하지 않는다.
        assert!(store
            .set_address_check(&view.id, &view.addresses[..2], check.clone())
            .is_err());

        // 이름만 바꾸면 점검 결과가 남는다.
        let mut rename = input("렉케이스 B", PasswordInput::Keep);
        rename.id = Some(view.id.clone());
        assert_eq!(
            store.save(rename).unwrap().address_check,
            Some(check.clone())
        );
        // 탈리 수를 바꾸면(점검 범위가 바뀌면) 지운다.
        let mut more = input("렉케이스 B", PasswordInput::Keep);
        more.id = Some(view.id.clone());
        more.tally_count = 10;
        let changed = store.save(more).unwrap();
        assert_eq!(changed.address_check, None);
        assert_eq!(changed.addresses.len(), 10);

        // 이 PC가 있는 장소의 주소: 중계 PC 주소가 이 PC 주소인 장소만.
        let local = ["192.168.50.10".parse().unwrap()];
        assert_eq!(store.local_site_addresses(&local).len(), 10);
        assert!(store
            .local_site_addresses(&["10.0.0.1".parse().unwrap()])
            .is_empty());

        // 내보낸 점검 결과는 가져온 쪽에 남는다.
        store
            .set_address_check(&view.id, &changed.addresses, check.clone())
            .unwrap();
        let exported = store.export_json(&view.id, false).unwrap();
        let imported = store.import_json(&exported).unwrap();
        assert_eq!(imported.site.address_check, Some(check.clone()));
        // 탈리 수도 함께 옮겨진다(10대).
        assert_eq!(imported.site.tally_count, 10);
        assert_eq!(imported.site.addresses.len(), 10);
        assert_eq!(imported.note, None);

        // 와이파이 이름을 바꾸면 다른 네트워크다: 점검 결과를 지운다.
        let mut renamed = input("렉케이스 B", PasswordInput::Keep);
        renamed.id = Some(view.id.clone());
        renamed.tally_count = 10;
        renamed.wifi_ssid = "OtherSite-AP".into();
        let renamed = store.save(renamed).unwrap();
        assert_eq!(renamed.address_check, None);
        assert!(!renamed.address_check_stale);
        // 점검을 시작한 뒤 장소 설정이 바뀌었으면(점검할 때의 네트워크가 지금과 다르면) 저장하지 않는다.
        let error = store
            .set_address_check(&view.id, &renamed.addresses, check.clone())
            .unwrap_err();
        assert!(error.contains("다시 점검"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_or_legacy_address_check_is_not_shown_as_valid() {
        let (store, _, dir) = store("sites-stale");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();
        // 다른 네트워크(와이파이 이름이 다른 곳)에서 한 점검이 파일에 들어 있는 경우.
        let mut other = store.addresses_of(&view.id).unwrap().2;
        other.wifi_ssid = "VisionHall-AP".into();
        {
            let mut file = store.lock();
            file.sites[0].profile.address_check = Some(AddressCheck {
                checked_unix_ms: 1,
                checked: view.addresses.iter().map(|(_, ip)| *ip).collect(),
                in_use: Vec::new(),
                network: Some(other),
            });
        }
        let listed = store.list();
        assert_eq!(listed[0].address_check, None);
        assert!(listed[0].address_check_stale);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 파일 쓰기가 실패하게 만든다: 파일 자리에 비어 있지 않은 폴더를 둔다.
    fn break_file(dir: &Path) {
        let path = dir.join(SITES_FILE);
        let _ = std::fs::remove_file(&path);
        std::fs::create_dir_all(path.join("blocker")).unwrap();
    }

    #[test]
    fn failed_file_write_restores_the_previous_password() {
        let (store, secrets, dir) = store("sites-rollback");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();
        break_file(&dir);

        // 비밀번호 바꾸기: 파일 쓰기가 실패하면 키체인도 예전 값으로 돌아간다.
        let mut edit = input("렉케이스", set("new-pass-9999"));
        edit.id = Some(view.id.clone());
        let error = store.save(edit).unwrap_err();
        assert!(error.contains("되돌렸습니다"), "{error}");
        assert_eq!(secrets.value(&view.id).as_deref(), Some("rack-pass-5678"));
        assert_eq!(store.list(), vec![view.clone()]);
        assert_eq!(
            store
                .snapshot(&view.id)
                .unwrap()
                .profile
                .wifi_password
                .unwrap()
                .expose(),
            "rack-pass-5678"
        );

        // 열린 네트워크로 바꾸기(비밀번호 삭제): 실패하면 비밀번호가 돌아온다.
        let mut open = input("렉케이스", PasswordInput::Keep);
        open.id = Some(view.id.clone());
        open.open_network = true;
        assert!(store.save(open).is_err());
        assert_eq!(secrets.value(&view.id).as_deref(), Some("rack-pass-5678"));

        // 삭제: 파일을 쓰지 못하면 비밀번호도 프로필도 그대로다.
        assert!(store.delete(&view.id).is_err());
        assert_eq!(secrets.value(&view.id).as_deref(), Some("rack-pass-5678"));
        assert_eq!(store.list().len(), 1);

        // 가져오기: 파일을 쓰지 못하면 넣었던 비밀번호를 다시 지운다.
        let exported = store.export_json(&view.id, true).unwrap();
        assert!(store.import_json(&exported).is_err());
        assert_eq!(secrets.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn password_that_cannot_be_read_back_blocks_the_change() {
        let (store, secrets, dir) = store("sites-unreadable");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();
        secrets.set_failing(true);
        let mut edit = input("렉케이스", set("new-pass-9999"));
        edit.id = Some(view.id.clone());
        let error = store.save(edit).unwrap_err();
        assert!(error.contains("바꾸지 않았습니다"), "{error}");
        secrets.set_failing(false);
        assert_eq!(secrets.value(&view.id).as_deref(), Some("rack-pass-5678"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn import_keeps_tally_count_and_explains_the_default_for_old_files() {
        let (store, _, dir) = store("sites-count-import");
        let mut twenty = input("비전홀", set("rack-pass-5678"));
        twenty.tally_count = 20;
        let view = store.save(twenty).unwrap();
        let exported = store.export_json(&view.id, false).unwrap();
        let value: serde_json::Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(value["tally_count"], 20);
        let imported = store.import_json(&exported).unwrap();
        assert_eq!(imported.site.tally_count, 20);
        assert_eq!(imported.site.addresses.len(), 20);

        // 예전 형식(탈리 수 칸 없음): 기본값으로 정하고 알린다.
        let mut legacy = value.clone();
        legacy.as_object_mut().unwrap().remove("tally_count");
        let imported = store.import_json(&legacy.to_string()).unwrap();
        assert_eq!(imported.site.tally_count, DEFAULT_TALLY_COUNT);
        assert!(imported.note.unwrap().contains("8대"));

        // 말이 안 되는 값은 들여오지 않는다.
        let mut bad = value;
        bad["tally_count"] = 99.into();
        assert!(store
            .import_json(&bad.to_string())
            .unwrap_err()
            .contains("탈리 수"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `set`·`delete`를 하는 도중에 멈출 수 있는 자격증명 저장소(경합 시험용).
    struct GatedStore {
        inner: MemoryStore,
        armed: std::sync::atomic::AtomicBool,
        entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl GatedStore {
        fn new() -> Arc<GatedStore> {
            Arc::new(GatedStore {
                inner: MemoryStore::default(),
                armed: std::sync::atomic::AtomicBool::new(false),
                entered: Mutex::new(None),
                release: Mutex::new(None),
            })
        }

        /// 다음 `set`·`delete`가 값을 바꾼 **뒤** 멈추게 한다. (들어옴 알림, 풀어 주기) 손잡이.
        fn arm(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            *self.entered.lock().unwrap() = Some(entered_tx);
            *self.release.lock().unwrap() = Some(release_rx);
            self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
            (entered_rx, release_tx)
        }

        fn pause(&self) {
            if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                if let Some(tx) = self.entered.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let rx = self.release.lock().unwrap().take();
                if let Some(rx) = rx {
                    let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
                }
            }
        }
    }

    impl SecretStore for GatedStore {
        fn get(&self, id: &str) -> Result<Option<Secret>, String> {
            self.inner.get(id)
        }
        fn set(&self, id: &str, secret: &Secret) -> Result<(), String> {
            self.inner.set(id, secret)?;
            self.pause();
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.inner.delete(id)?;
            self.pause();
            Ok(())
        }
    }

    fn gated_store(tag: &str) -> (SiteStore, Arc<GatedStore>, PathBuf) {
        let dir = temp_dir(tag);
        let secrets = GatedStore::new();
        let (store, warning) = SiteStore::load(&dir, secrets.clone());
        assert!(warning.is_none());
        (store, secrets, dir)
    }

    /// 편집을 끼워 넣는다: 저장이 새 비밀번호를 자격증명 저장소에 넣은 직후(파일은 아직) 멈춘 사이에
    /// 스냅샷을 읽게 하고, 읽은 (와이파이 이름, 비밀번호)를 돌려준다.
    fn snapshot_during_save(
        store: &SiteStore,
        secrets: &GatedStore,
        edit: SiteInput,
        read: impl FnOnce(&SiteStore) -> (String, String) + Send + 'static,
    ) -> (Result<SiteView, String>, (String, String), bool) {
        let (entered, release) = secrets.arm();
        let writer = {
            let store = store.clone();
            std::thread::spawn(move || store.save(edit))
        };
        entered
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        // 저장이 멈춘 사이에 읽는다.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let reader = {
            let store = store.clone();
            std::thread::spawn(move || {
                let pair = read(&store);
                let _ = done_tx.send(());
                pair
            })
        };
        // 일관된 읽기라면 저장이 끝날 때까지 기다려야 한다.
        let waited = done_rx
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err();
        release.send(()).unwrap();
        let saved = writer.join().unwrap();
        let pair = reader.join().unwrap();
        (saved, pair, waited)
    }

    fn rack_edit(id: &str, ssid: &str, password: &str) -> SiteInput {
        let mut edit = input("렉케이스", set(password));
        edit.id = Some(id.to_string());
        edit.wifi_ssid = ssid.into();
        edit
    }

    fn pair(snapshot: ProfileSnapshot) -> (String, String) {
        (
            snapshot.profile.wifi_ssid.clone(),
            snapshot
                .profile
                .wifi_password
                .map(|secret| secret.expose().to_string())
                .unwrap_or_default(),
        )
    }

    #[test]
    fn snapshot_never_mixes_old_wifi_name_with_new_password() {
        let (store, secrets, dir) = gated_store("sites-race");
        let view = store
            .save(rack_edit_new("OldSite-AP", "old-pass-1111"))
            .unwrap();
        assert_eq!(store.snapshot(&view.id).unwrap().revision, 1);
        let id = view.id.clone();
        let (saved, read, waited) = snapshot_during_save(
            &store,
            &secrets,
            rack_edit(&view.id, "NewSite-AP", "new-pass-2222"),
            move |store| pair(store.snapshot(&id).unwrap()),
        );
        saved.unwrap();
        assert!(waited, "스냅샷이 저장 도중의 상태를 읽었다");
        assert_eq!(
            read,
            ("NewSite-AP".to_string(), "new-pass-2222".to_string())
        );
        assert_eq!(store.snapshot(&view.id).unwrap().revision, 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn snapshot_during_a_failed_save_sees_the_old_pair() {
        let (store, secrets, dir) = gated_store("sites-race-fail");
        let view = store
            .save(rack_edit_new("OldSite-AP", "old-pass-1111"))
            .unwrap();
        break_file(&dir);
        let id = view.id.clone();
        let (saved, read, waited) = snapshot_during_save(
            &store,
            &secrets,
            rack_edit(&view.id, "NewSite-AP", "new-pass-2222"),
            move |store| pair(store.snapshot(&id).unwrap()),
        );
        assert!(saved.unwrap_err().contains("되돌렸습니다"));
        assert!(waited);
        assert_eq!(
            read,
            ("OldSite-AP".to_string(), "old-pass-1111".to_string())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn revert_auth_snapshot_is_also_consistent() {
        let (store, secrets, dir) = gated_store("sites-race-auth");
        let view = store
            .save(rack_edit_new("OldSite-AP", "old-pass-1111"))
            .unwrap();
        let (saved, read, waited) = snapshot_during_save(
            &store,
            &secrets,
            rack_edit(&view.id, "NewSite-AP", "new-pass-2222"),
            |store| {
                let map = store
                    .auth_by_ssid(&["OldSite-AP".to_string(), "NewSite-AP".to_string()])
                    .unwrap();
                let (ssid, list) = map.into_iter().next().unwrap();
                match &list[0].1 {
                    WifiAuth::Password(secret) => (ssid, secret.expose().to_string()),
                    _ => (ssid, String::new()),
                }
            },
        );
        saved.unwrap();
        assert!(waited);
        assert_eq!(
            read,
            ("NewSite-AP".to_string(), "new-pass-2222".to_string())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    fn rack_edit_new(ssid: &str, password: &str) -> SiteInput {
        let mut edit = input("렉케이스", set(password));
        edit.wifi_ssid = ssid.into();
        edit
    }

    #[test]
    fn edits_are_refused_while_a_tally_job_is_open() {
        let (store, _, dir) = store("sites-gate");
        let view = store
            .save(input("렉케이스", set("rack-pass-5678")))
            .unwrap();
        let exported = store.export_json(&view.id, false).unwrap();
        let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
        {
            let open = open.clone();
            store.set_edit_gate(Arc::new(move || {
                if open.load(std::sync::atomic::Ordering::SeqCst) {
                    Err("탈리 작업('렉케이스'(으)로 이동)이 열려 있는 동안에는 장소 프로필을 바꿀 수 없습니다.".into())
                } else {
                    Ok(())
                }
            }));
        }
        let mut edit = input("렉케이스", PasswordInput::Keep);
        edit.id = Some(view.id.clone());
        edit.wifi_ssid = "Other-AP".into();
        assert!(store
            .save(edit.clone())
            .unwrap_err()
            .contains("열려 있는 동안"));
        assert!(store.import_json(&exported).is_err());
        assert!(store.delete(&view.id).is_err());
        let check = AddressCheck {
            checked_unix_ms: 1,
            checked: Vec::new(),
            in_use: Vec::new(),
            network: Some(store.addresses_of(&view.id).unwrap().2),
        };
        assert!(store
            .set_address_check(&view.id, &view.addresses, check)
            .is_err());
        // 읽기(스냅샷·내보내기)는 된다.
        assert_eq!(
            store.snapshot(&view.id).unwrap().profile.wifi_ssid,
            "RackCase-AP"
        );
        assert!(store.export_json(&view.id, true).is_ok());
        assert_eq!(store.list().len(), 1);
        // 작업을 닫으면 다시 된다.
        open.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(store.save(edit).unwrap().wifi_ssid, "Other-AP");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tally_count_is_range_checked() {
        let (store, _, dir) = store("sites-count");
        let mut zero = input("A", set("rack-pass-5678"));
        zero.tally_count = 0;
        assert!(store.save(zero).is_err());
        let mut many = input("A", set("rack-pass-5678"));
        many.tally_count = 41;
        assert!(store.save(many).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
