//! TallyBridge 탈리 장소 이동 라이브러리.
//!
//! D1 탈리(ATEM_tally_light_with_ESP8266 v3.2.0 이상, 기준 v3.3.3)의 웹 설정을 와이파이로 읽고,
//! 장소 프로필에 맞춰 검증한 뒤 한 대씩 다시 써서 탈리 세트를 다른 장소(다른 와이파이·주소)로
//! 옮긴다. 같은 흐름으로 접속 중인 탈리의 번호·LED 막대 밝기도 바꾼다. 탈리 펌웨어는 고치지 않는다. 동작 근거는 `README.md`와 명세
//! (`/Volumes/External-SSD/Hermes 문서/탈리/tally-config-api.md`)에 있다.
//!
//! # 흐름
//!
//! ```no_run
//! use std::net::Ipv4Addr;
//! use tallybridge_tally_config::{
//!     BackupPasswordPolicy, BackupStore, MoveTarget, Mover, MoverOptions, SiteProfile, TallyHttp,
//! };
//!
//! # async fn run(profile_json: &str) -> Result<(), Box<dyn std::error::Error>> {
//! let profile = SiteProfile::import_json(profile_json)?;
//! let backups = BackupStore::in_default_dir(BackupPasswordPolicy::Omit).ok_or("앱 데이터 폴더 없음")?;
//! let mover = Mover::new(TallyHttp::default(), backups, MoverOptions::default());
//!
//! // 1) 읽고 미리보기를 만든다(아무것도 바꾸지 않는다).
//! let targets = [
//!     MoveTarget { address: Ipv4Addr::new(192, 168, 0, 51), expected_tally_no: Some(1) },
//!     MoveTarget { address: Ipv4Addr::new(192, 168, 0, 52), expected_tally_no: Some(2) },
//! ];
//! let plan = mover.prepare_move(&profile, &targets).await;
//! for entry in plan.entries() {
//!     println!("{} {:?} {:?}", entry.address(), entry.readiness(), entry.changes());
//! }
//!
//! // 2) 한 대만 시험으로 보낸다.
//! let session = mover.start(plan);
//! let trial = session.send_trial(0).await?;
//! println!("{:?}", trial.status);
//!
//! // 3) 엔진에서 그 탈리가 새 장소에 붙은 것을 확인한 뒤 나머지를 보낸다.
//! session.confirm_trial()?;
//! session.send_rest().await?;
//! # Ok(())
//! # }
//! ```
//!
//! # 기기 설정 변경(탈리 번호·LED 막대 밝기)
//!
//! 장소 이동·이 PC로 연결·복구는 탈리 번호와 LED 설정을 바꾸지 않는다. 번호(`tNo`)와 LED 막대
//! 밝기(`neoPxBright`)는 [`Mover::prepare_device_edit`]로만 바꾼다([`device_edit`]). 읽기 → 미리보기 →
//! 백업 → 한 대씩 전송 → 되돌리기는 위와 같은 흐름이다. 저장하면 탈리가 재시작한다(10~20초).
//!
//! ```no_run
//! use std::net::Ipv4Addr;
//! use tallybridge_tally_config::{
//!     brightness_from_percent, DeviceEdit, DeviceEditOptions, DeviceEditTarget, MoveTarget, Mover,
//! };
//!
//! # async fn run(mover: &Mover) -> Result<(), Box<dyn std::error::Error>> {
//! let half = brightness_from_percent(50).map_err(|violation| violation.to_string())?;
//! let targets = [DeviceEditTarget {
//!     // 목록 번호는 바꾸기 전 번호다.
//!     target: MoveTarget { address: Ipv4Addr::new(192, 168, 0, 53), expected_tally_no: Some(3) },
//!     // 화면의 50%를 값(128)으로 바꿔 넣는다. 번호는 그대로 둔다.
//!     edit: DeviceEdit { tally_no: None, neopixel_brightness: Some(half) },
//! }];
//! let plan = mover.prepare_device_edit(&targets, &DeviceEditOptions::default()).await;
//! let session = mover.start(plan);
//! session.send_trial(0).await?;
//! # Ok(())
//! # }
//! ```
//!
//! # 지키는 것
//!
//! - 검증([`validate`])에서 오류가 하나라도 나온 탈리에는 요청을 보내지 않는다.
//! - 항상 현재값을 읽어 **전체 필드**를 보낸다. `ssid`와 `pwd`는 늘 함께 보낸다.
//! - 탈리 번호와 LED 막대 밝기는 기기 설정 변경 계획에서만 바뀐다. 다른 계획은 읽은 값 그대로 보낸다.
//! - 보내기 전에 원래 설정을 백업한다([`backup`]). 백업을 못 쓰면 보내지 않는다.
//! - HTTP 200은 "전송 수락"일 뿐이다. 새 장소 도착은 엔진이 확인한다.
//! - 비밀번호는 `Debug`·직렬화·로그·오류 메시지에 나오지 않는다([`Secret`]).

pub mod addrcheck;
pub mod backup;
pub mod device_edit;
pub mod encode;
pub mod error;
pub mod html;
pub mod http;
pub mod mover;
pub mod plan;
pub mod profile;
pub mod recovery;
pub mod relink;
pub mod scan;
pub mod secret;
pub mod settings;
pub mod validate;

pub use addrcheck::{AddressProbe, AddressProber};
pub use backup::{
    BackupEntry, BackupError, BackupPasswordPolicy, BackupRecord, BackupResult, BackupStore,
    BackupSummary,
};
pub use device_edit::{
    brightness_from_percent, brightness_to_percent, is_device_edit_revert, DeviceEdit,
    DeviceEditOptions, DeviceEditTarget, OtherTally,
};
pub use error::FailureReason;
pub use html::{parse_settings_page, FirmwareFamily, PageError, TallyPage, TallyStatus, WifiState};
pub use http::{AcceptEvidence, HttpOptions, TallyHttp};
pub use mover::{
    CancelHandle, DestinationGuard, MoveSession, MoveStatus, Mover, MoverOptions, RevertError,
    RevertOptions, SessionError, TallyMoveState,
};
pub use plan::{FieldChange, MovePlan, MoveTarget, PlanEntry, PlanKind, Readiness, TallyRead};
pub use profile::{
    AddressCheck, AddressInUse, Addressing, CheckedNetwork, PasswordExport, ProfileError,
    SiteProfile, TallyIpEntry, TallyIpRule,
};
pub use recovery::{
    recovery_guide, RecoveredTally, RecoveryError, RecoverySession, RecoveryStep, RecoveryStepId,
    StepActor, SETUP_AP_ADDRESS, SETUP_AP_SSID,
};
pub use relink::relay_subnet_violation;
pub use scan::{
    auto_scan_range, manual_scan_range, scan_addresses, scan_http_options, ScanOutcome, ScanResult,
    DEFAULT_SCAN_CONCURRENCY, MAX_SCAN_ADDRESSES,
};
pub use secret::Secret;
pub use settings::{DesiredAddressing, DesiredNetwork, TallySettings, WifiAuth};
pub use validate::{
    parse_ipv4_strict, validate_profile, Rule, Severity, ValidationOptions, Violation,
};

/// 지금 시각(유닉스 ms).
pub(crate) fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
