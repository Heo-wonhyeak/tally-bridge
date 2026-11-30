//! 읽기 → 계획 → 전송의 실행부.
//!
//! 순서는 항상 같다.
//!
//! 1. [`Mover::prepare_move`]가 대상 탈리를 한 대씩 읽어 [`MovePlan`](미리보기)을 만든다.
//! 2. [`Mover::start`]로 [`MoveSession`]을 만든다.
//! 3. [`MoveSession::send_trial`]로 **한 대만** 보낸다.
//! 4. 그 탈리가 새 장소에 도착했는지는 엔진(중계 서버가 받는 탈리의 접속)으로 확인한다.
//!    확인되면 [`MoveSession::confirm_trial`]을 부른다. 이 크레이트는 도착을 확인하지 않는다.
//! 5. [`MoveSession::send_rest`]로 나머지를 순서대로 보낸다.
//!
//! 전송은 한 번에 한 대씩 순서대로 한다. 탈리마다 보내기 직전에 원래 설정을 백업 파일에 쓴다.
//! 백업을 쓰지 못하면 보내지 않는다.
//!
//! # 취소와 순서
//!
//! 한 단계(백업 기록 → 전송 → 결과 확정 → 백업 기록)는 세션이 소유한 작업에서 실행된다. 호출자가
//! 기다리던 future를 버려도 단계는 끝까지 진행하고, 다음 단계는 앞 단계가 끝난 뒤에 시작한다.
//! 그래서 전송 도중에 상태가 어중간하게 남거나, 늦게 끝난 백업 쓰기가 더 새 기록을 덮는 일이 없다.
//! 멈추는 길은 [`MoveSession::cancel_handle`]뿐이다.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{watch, Mutex as AsyncMutex};

use crate::addrcheck::{live_check_target, live_violation, AddressProbe, AddressProber};
use crate::backup::{BackupEntry, BackupRecord, BackupResult, BackupStore};
use crate::device_edit::{
    check_numbers, is_device_edit_revert, number_change, restore_of, DeviceEditOptions,
    DeviceEditTarget, OtherTally,
};
use crate::encode::encode_save_form;
use crate::error::FailureReason;
use crate::html::{parse_settings_page, TallyPage};
use crate::http::{AcceptEvidence, PostOutcome, TallyHttp};
use crate::plan::{
    build, DesiredSource, MovePlan, MoveTarget, PlanEntry, PlanInput, PlanKind, Readiness,
    TallyRead,
};
use crate::profile::SiteProfile;
use crate::settings::{DesiredAddressing, DesiredNetwork, TallySettings, WifiAuth};
use crate::validate::{ValidationOptions, Violation};

/// 실행 옵션.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoverOptions {
    /// 검증 옵션.
    pub validation: ValidationOptions,
    /// 읽은 설정을 믿는 최대 시간. 미리보기를 오래 띄워 둔 사이에 탈리 설정이 바뀌었을 수 있으므로
    /// 이보다 오래된 읽기로는 전송하지 않는다.
    pub max_snapshot_age: Duration,
}

impl Default for MoverOptions {
    fn default() -> Self {
        MoverOptions {
            validation: ValidationOptions::default(),
            max_snapshot_age: Duration::from_secs(10 * 60),
        }
    }
}

/// 탈리 한 대의 전송 상태.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MoveStatus {
    /// 대기.
    Pending,
    /// 전송 중.
    Sending,
    /// 전송이 수락됐다. **새 장소 도착을 뜻하지 않는다.** 도착은 엔진이 확인한다.
    Accepted {
        /// 수락으로 본 근거.
        evidence: AcceptEvidence,
    },
    /// 실패.
    Failed {
        /// 사유.
        reason: FailureReason,
        /// 요청이 탈리로 나갔을 수 있는지. `true`면 탈리 설정이 바뀌었을 수도 있다.
        request_sent: bool,
    },
    /// 검증에서 거부돼 전송하지 않았다.
    Rejected {
        /// 위반 목록.
        violations: Vec<Violation>,
    },
}

/// 탈리 한 대의 현재 상태(화면 표시용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TallyMoveState {
    /// 계획 안의 순번.
    pub index: usize,
    /// 요청을 보내는 주소.
    pub address: Ipv4Addr,
    /// 탈리 번호(읽었으면).
    pub tally_no: Option<u16>,
    /// 탈리 이름(읽었으면).
    pub tally_name: Option<String>,
    /// 새 고정 IP(DHCP거나 계산하지 못했으면 `None`).
    pub new_ip: Option<Ipv4Addr>,
    /// 상태.
    pub status: MoveStatus,
}

/// 세션 API를 잘못된 순서로 불렀을 때의 오류.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    /// 없는 순번.
    #[error("대상 순번 {index} 이(가) 범위를 벗어났습니다.")]
    IndexOutOfRange {
        /// 요청한 순번.
        index: usize,
    },
    /// 검증 거부·읽기 실패로 보낼 수 없는 탈리.
    #[error("이 탈리는 전송할 수 없습니다(검증 거부 또는 읽기 실패).")]
    NotSendable {
        /// 요청한 순번.
        index: usize,
    },
    /// 이미 수락된 탈리.
    #[error("이 탈리는 이미 전송이 수락됐습니다.")]
    AlreadyAccepted {
        /// 요청한 순번.
        index: usize,
    },
    /// 시험 이동이 수락돼 확인을 기다리는 중이다.
    #[error("시험 이동이 이미 수락됐습니다. 새 장소 도착을 확인한 뒤 확인 처리를 하세요.")]
    TrialAwaitingConfirmation,
    /// 시험 이동이 이미 확인됐다.
    #[error("시험 이동은 이미 확인됐습니다.")]
    TrialAlreadyConfirmed,
    /// 시험 이동이 수락·확인되지 않았다.
    #[error("시험 이동이 수락되고 확인돼야 나머지를 보낼 수 있습니다.")]
    TrialNotConfirmed,
    /// 단계를 실행하던 작업이 비정상 종료했다(프로그램 종료 중이거나 내부 오류).
    /// 보내는 중이던 탈리는 설정이 바뀌었을 수 있는 실패로 남는다.
    #[error(
        "전송 작업이 비정상 종료했습니다. 보내던 탈리의 설정이 바뀌었을 수 있으니 확인하세요."
    )]
    StepAborted,
    /// 탈리 번호를 바꾸는 다른 탈리를 보내지 못해(거부·실패) 이 탈리의 번호 변경을 보내지 않았다.
    /// 그 탈리가 옛 번호에 남아 있을 수 있어, 이어서 보내면 같은 번호가 두 대가 될 수 있다.
    #[error(
        "번호를 바꾸는 다른 탈리(순번 {blocked_by})를 보내지 못해 이 탈리의 번호는 바꾸지 않았습니다. 그 탈리를 먼저 다시 보내거나 미리보기를 다시 만드세요."
    )]
    RenumberHalted {
        /// 요청한 순번.
        index: usize,
        /// 보내지 못한 탈리의 순번.
        blocked_by: usize,
    },
}

/// 되돌리기 옵션.
#[derive(Debug, Clone, Default)]
pub struct RevertOptions {
    /// 되돌릴 와이파이의 인증 정보. `None`이면 백업에 저장된 비밀번호를 쓴다
    /// (백업에 없으면 검증에서 거부된다). 보통 원래 장소 프로필의 비밀번호를 준다.
    /// 되돌리는 **모든** 항목에 쓰이므로 원래 와이파이가 서로 다르면 `entry_auth`를 쓴다.
    pub wifi_auth: Option<WifiAuth>,
    /// 백업 항목 번호 → 그 항목의 원래 와이파이 인증 정보. 있으면 `wifi_auth`보다 먼저 쓴다.
    /// 원래 와이파이가 서로 다른 탈리를 한 번에 되돌릴 때 항목마다 맞는 비밀번호를 준다.
    pub entry_auth: BTreeMap<usize, WifiAuth>,
    /// 백업 항목 번호 → 지금 그 탈리에 닿는 주소. 주지 않으면 이동 때 넣은 새 고정 IP로 간다.
    /// 새 설정이 DHCP였다면 반드시 줘야 한다.
    pub address_overrides: BTreeMap<usize, Ipv4Addr>,
    /// 되돌릴 백업 항목 번호. `None`이면 설정이 바뀌었을 수 있는 항목 전부.
    pub entries: Option<Vec<usize>>,
    /// 기기 설정 변경 백업을 되돌릴 때만 쓴다: 지금 접속 중인 탈리(번호 중복 검사용,
    /// [`DeviceEditOptions::other_tallies`]와 같다). 되돌린 번호를 다른 탈리가 쓰면 오류다.
    pub other_tallies: Vec<OtherTally>,
    /// 기기 설정 변경 백업을 되돌릴 때만 쓴다: 되돌린 번호가 다른 탈리와 겹쳐도 경고로 본다
    /// ([`DeviceEditOptions::allow_duplicate_numbers`]와 같다).
    pub allow_duplicate_numbers: bool,
}

/// 되돌리기 계획을 만들 수 없는 이유.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RevertError {
    /// 되돌릴 항목이 없다.
    #[error("되돌릴 탈리가 없습니다(이 백업에서 설정이 바뀐 탈리가 없습니다).")]
    NothingToRevert,
    /// 없는 항목 번호.
    #[error("백업 항목 {entry} 이(가) 없습니다.")]
    EntryOutOfRange {
        /// 요청한 항목 번호.
        entry: usize,
    },
    /// 탈리의 현재 주소를 알 수 없다.
    #[error("백업 항목 {entry} 의 탈리는 DHCP로 옮겼기 때문에 현재 주소를 직접 알려 줘야 합니다.")]
    AddressUnknown {
        /// 항목 번호.
        entry: usize,
    },
    /// 기기 설정 변경 백업에서, 이 작업이 한 번도 보내지 않은 항목을 되돌리려 했다.
    #[error("백업 항목 {entry} 의 탈리에는 이 작업에서 아무것도 보내지 않았습니다. 되돌릴 것이 없습니다.")]
    NotApplied {
        /// 항목 번호.
        entry: usize,
    },
    /// 기기 설정(번호·밝기)을 되돌린 기록은 다시 되돌리지 않는다.
    #[error("이 백업은 기기 설정(탈리 번호·LED 막대 밝기)을 되돌린 기록이라 다시 되돌릴 수 없습니다. 번호·밝기는 기기 설정 변경으로 다시 바꾸세요.")]
    DeviceEditRevert,
}

/// 탈리 읽기·계획·전송의 진입점. 복제해도 같은 탈리에 대한 요청은 직렬화된다.
#[derive(Clone)]
pub struct Mover {
    http: TallyHttp,
    backups: BackupStore,
    options: MoverOptions,
    /// 같은 네트워크 안에서 주소를 바꿀 때 새 주소를 확인하는 함수([`crate::addrcheck`]).
    prober: Option<AddressProber>,
    /// 보내기 직전 목적지(새 중계 PC 주소) 확인([`Mover::with_destination_guard`]).
    destination_guard: Option<DestinationGuard>,
}

/// 탈리에 넣을 새 중계 PC 주소가 지금도 유효한지 확인하는 함수: (계획 종류, 탈리 주소, 새 중계 PC 주소) →
/// 보내도 되면 `Ok`, 아니면 사용자에게 보일 이유. 그 탈리의 요청 잠금을 얻은 **뒤**, 저장 요청(POST)을 보내는
/// 시도마다 바로 앞에서 부른다(잠금을 기다리거나 다시 시도하는 사이에 바뀐 것도 막는다).
pub type DestinationGuard =
    Arc<dyn Fn(PlanKind, Ipv4Addr, Ipv4Addr) -> Result<(), String> + Send + Sync>;

impl std::fmt::Debug for Mover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mover")
            .field("http", &self.http)
            .field("backups", &self.backups)
            .field("options", &self.options)
            .field("prober", &self.prober.is_some())
            .field("destination_guard", &self.destination_guard.is_some())
            .finish()
    }
}

impl Mover {
    /// 만든다.
    pub fn new(http: TallyHttp, backups: BackupStore, options: MoverOptions) -> Mover {
        Mover {
            http,
            backups,
            options,
            prober: None,
            destination_guard: None,
        }
    }

    /// 보내기 직전 목적지 확인을 정한다([`DestinationGuard`]). 거부하면 그 탈리는 보내지 않고
    /// [`FailureReason::DestinationRejected`]로 실패한다(요청은 나가지 않는다). 주지 않으면 확인하지 않는다.
    pub fn with_destination_guard(mut self, guard: DestinationGuard) -> Mover {
        self.destination_guard = Some(guard);
        self
    }

    /// 같은 네트워크 안에서 고정 IP를 바꿀 때(같은 와이파이로 다시 쓰기, 복구 모드) 새 주소를
    /// 미리보기에서 한 번, 보내기 직전에 한 번 더 확인한다. 탈리가 아닌 기기가 응답하면 그 탈리는
    /// 보내지 않는다. 주지 않으면 확인하지 않는다(대상 탈리끼리의 중복 검사는 그대로 한다).
    pub fn with_address_prober(mut self, prober: AddressProber) -> Mover {
        self.prober = Some(prober);
        self
    }

    /// 이 항목의 새 주소를 확인해 위반을 만든다. 확인할 항목이 아니거나 확인 함수가 없으면 `None`.
    async fn live_check(&self, kind: PlanKind, entry: &PlanEntry) -> Option<Violation> {
        let prober = self.prober.as_ref()?;
        let ip = live_check_target(kind, entry)?;
        let probe = prober(ip).await;
        // 응답한 기기가 그 탈리 자신인지 가리려고, 응답이 있을 때만 탈리의 지금 주소도 본다.
        let own = match &probe {
            AddressProbe::InUse { mac: Some(_) } => Some(prober(entry.address).await),
            _ => None,
        };
        live_violation(ip, &probe, own.as_ref())
    }

    /// 계획의 모든 항목에 보내기 전 주소 확인을 적용한다.
    async fn apply_live_checks(&self, mut plan: MovePlan) -> MovePlan {
        if self.prober.is_none() {
            return plan;
        }
        let kind = plan.kind;
        for entry in &mut plan.entries {
            if let Some(violation) = self.live_check(kind, entry).await {
                entry.add_violation(violation);
            }
        }
        plan
    }

    /// 백업 저장소.
    pub fn backups(&self) -> &BackupStore {
        &self.backups
    }

    /// 실행 옵션.
    pub fn options(&self) -> &MoverOptions {
        &self.options
    }

    /// 탈리 한 대의 현재 설정을 읽는다(`GET /`).
    ///
    /// 탈리에 부담을 주므로 주기적으로 부르지 않는다(명세 §3.1).
    pub async fn read_tally(&self, address: Ipv4Addr) -> Result<TallyPage, FailureReason> {
        let html = self.http.get_root(address).await?;
        Ok(parse_settings_page(&html)?)
    }

    async fn read_all(&self, targets: &[MoveTarget]) -> Vec<TallyRead> {
        let mut seen = BTreeSet::new();
        let mut reads = Vec::with_capacity(targets.len());
        for &target in targets {
            let result = if seen.insert(target.address) {
                self.read_tally(target.address).await
            } else {
                Err(FailureReason::DuplicateTarget)
            };
            if let Err(reason) = &result {
                tracing::info!(address = %target.address, %reason, "탈리 설정 읽기 실패");
            }
            reads.push(TallyRead::new(target, result));
        }
        reads
    }

    /// 대상 탈리를 순서대로 읽고 목표 프로필로 이동 계획(미리보기)을 만든다. 아무것도 바꾸지 않는다.
    pub async fn prepare_move(&self, profile: &SiteProfile, targets: &[MoveTarget]) -> MovePlan {
        let reads = self.read_all(targets).await;
        let plan = MovePlan::for_move(profile, reads, &self.options.validation);
        self.apply_live_checks(plan).await
    }

    /// 이 PC로 연결: 대상 탈리를 읽고 ATEM switcher IP(`aIP`)만 `relay_ip`로 바꾸는 계획(미리보기)을
    /// 만든다. 아무것도 바꾸지 않는다.
    ///
    /// 나머지 필드는 읽은 값 그대로 전부 보낸다. 비밀번호는 접속 중인 탈리의 설정 페이지에서 읽은
    /// 값이다(없으면 거부). `relay_ip`가 탈리와 같은 네트워크가 아니면 거부한다([`crate::relink`]).
    /// 이 PC의 주소인지는 호출자가 확인한다.
    pub async fn prepare_relink(&self, relay_ip: Ipv4Addr, targets: &[MoveTarget]) -> MovePlan {
        let reads = self.read_all(targets).await;
        let inputs = reads
            .into_iter()
            .map(|read| PlanInput {
                read,
                desired: DesiredSource::Relink {
                    relay_ip,
                    check_subnet: true,
                },
            })
            .collect();
        let plan = build(
            PlanKind::Relink,
            format!("이 PC({relay_ip})로 연결"),
            inputs,
            &self.options.validation,
            &[],
        );
        self.apply_live_checks(plan).await
    }

    /// 기기 설정 변경: 대상 탈리를 읽고 탈리 번호(`tNo`)·LED 막대 밝기(`neoPxBright`)만 바꾸는
    /// 계획(미리보기)을 만든다. 아무것도 바꾸지 않는다.
    ///
    /// 나머지 필드는 읽은 값 그대로 전부 보낸다. 비밀번호는 접속 중인 탈리의 설정 페이지에서 읽은
    /// 값이다(없으면 거부). 번호는 1~40, 밝기는 1~255이고, 바꿀 것이 없는 탈리와 바꾼 뒤 번호가
    /// 다른 탈리와 겹치는 탈리는 거부한다([`crate::device_edit`]). 대상의 `expected_tally_no`는
    /// **바꾸기 전** 번호다.
    ///
    /// 저장하면 탈리가 재시작한다(10~20초). 송출 중인 탈리를 빼는 일은 호출자가 한다.
    pub async fn prepare_device_edit(
        &self,
        targets: &[DeviceEditTarget],
        options: &DeviceEditOptions,
    ) -> MovePlan {
        let addresses: Vec<MoveTarget> = targets.iter().map(|target| target.target).collect();
        let reads = self.read_all(&addresses).await;
        let plan = MovePlan::device_edit_before_numbers(
            reads
                .into_iter()
                .zip(targets.iter().map(|target| target.edit))
                .collect(),
            &self.options.validation,
        );
        // 번호 중복은 보내기 전 주소 확인까지 끝난 뒤에 본다(거기서 거부된 대상도 지금 번호에 남는다).
        let mut plan = self.apply_live_checks(plan).await;
        check_numbers(&mut plan.entries, options);
        plan
    }

    /// 설정 AP에 붙은 탈리 한 대를 읽어 복구 계획을 만든다([`crate::recovery`]가 쓴다).
    pub(crate) async fn prepare_recovery(
        &self,
        profile: &SiteProfile,
        target: MoveTarget,
        reserved: &[Ipv4Addr],
    ) -> MovePlan {
        let reads = self.read_all(&[target]).await;
        let inputs = reads
            .into_iter()
            .map(|read| PlanInput {
                read,
                desired: DesiredSource::Profile(profile),
            })
            .collect();
        let plan = build(
            PlanKind::Recovery,
            profile.name.clone(),
            inputs,
            &self.options.validation,
            reserved,
        );
        self.apply_live_checks(plan).await
    }

    /// 백업으로 되돌리기 계획(미리보기)을 만든다. 탈리를 읽기만 하고 바꾸지 않는다.
    ///
    /// 되돌리는 것은 네트워크 설정(와이파이, 주소, 중계 PC 주소)이다. PC가 탈리의 **현재** 네트워크에
    /// 있어야 한다. 여러 탈리의 원래 와이파이가 서로 달랐다면 `wifi_auth`는 그 전부에 쓰이므로
    /// `entry_auth`로 항목마다 주거나 `entries`로 나눠서 되돌린다.
    ///
    /// 이 PC로 연결 백업은 `aIP`만, 기기 설정 변경 백업은 그때 바꾼 번호·LED 막대 밝기만 원래 값으로
    /// 돌린다. 둘 다 와이파이·주소는 건드리지 않고 비밀번호는 지금 탈리에서 읽은 값을 쓴다
    /// (`wifi_auth`·`entry_auth`는 쓰지 않는다). 기기 설정 변경 백업에서는 이 작업이 한 번도 보내지 않은
    /// 항목을 고를 수 없고([`RevertError::NotApplied`]), 기기 설정을 되돌린 세션이 남긴 백업은 다시
    /// 되돌릴 수 없다([`RevertError::DeviceEditRevert`]).
    pub async fn prepare_revert(
        &self,
        record: &BackupRecord,
        options: &RevertOptions,
    ) -> Result<MovePlan, RevertError> {
        // 기기 설정을 되돌린 기록을 일반 되돌리기로 다루면 네트워크 설정을 다시 쓰게 된다.
        if is_device_edit_revert(record) {
            return Err(RevertError::DeviceEditRevert);
        }
        let device_edit = record.kind == PlanKind::DeviceEdit;
        let mut indices = match &options.entries {
            Some(list) => list.clone(),
            None => record.possibly_applied(),
        };
        let mut seen = BTreeSet::new();
        indices.retain(|index| seen.insert(*index));
        if indices.is_empty() {
            return Err(RevertError::NothingToRevert);
        }

        let mut targets = Vec::with_capacity(indices.len());
        let mut desired = Vec::with_capacity(indices.len());
        for &index in &indices {
            let entry = record
                .entries
                .get(index)
                .ok_or(RevertError::EntryOutOfRange { entry: index })?;
            // 이 작업이 보내지 않은 탈리의 번호·밝기를 백업의 옛 값으로 덮지 않는다.
            if device_edit && !entry.result.may_have_applied() {
                return Err(RevertError::NotApplied { entry: index });
            }
            let address = options
                .address_overrides
                .get(&index)
                .copied()
                .or_else(|| entry.applied.static_ip.then_some(entry.applied.tally_ip))
                .ok_or(RevertError::AddressUnknown { entry: index })?;
            targets.push(MoveTarget {
                address,
                // 기기 설정 변경은 번호를 바꿨을 수 있다. 지금 탈리는 바꾼 뒤 번호여야 한다(저장되지
                // 않아 바꾸기 전 상태 그대로면 계획이 "되돌릴 것 없음"으로 끝낸다).
                expected_tally_no: Some(if device_edit {
                    entry.applied.tally_no
                } else {
                    entry.original.tally_no
                }),
            });
            desired.push(match record.kind {
                // 이 PC로 연결을 되돌릴 때는 와이파이를 바꾼 적이 없으므로 aIP만 원래 값으로 돌린다
                // (비밀번호는 지금 탈리에서 읽은 값). 원래 주소가 다른 네트워크였어도 그대로 돌린다.
                PlanKind::Relink => DesiredSource::Relink {
                    relay_ip: entry.original.relay_ip,
                    check_subnet: false,
                },
                // 기기 설정 변경을 되돌릴 때도 와이파이·주소는 건드리지 않고, 그때 바꾼 번호·밝기만
                // 원래 값으로 돌린다(비밀번호는 지금 탈리에서 읽은 값).
                PlanKind::DeviceEdit => {
                    let (edit, restore) = restore_of(&entry.original, &entry.applied);
                    DesiredSource::DeviceEdit {
                        edit,
                        restore: Some(restore),
                    }
                }
                PlanKind::Move | PlanKind::Revert | PlanKind::Recovery => {
                    DesiredSource::Fixed(desired_from_original(
                        &entry.original,
                        options
                            .entry_auth
                            .get(&index)
                            .or(options.wifi_auth.as_ref()),
                    ))
                }
            });
        }

        let reads = self.read_all(&targets).await;
        let inputs = reads
            .into_iter()
            .zip(desired)
            .map(|(read, desired)| PlanInput { read, desired })
            .collect();
        let plan = build(
            PlanKind::Revert,
            format!("되돌리기: {}", record.label),
            inputs,
            &self.options.validation,
            &[],
        );
        let mut plan = self.apply_live_checks(plan).await;
        if device_edit {
            // 번호를 되돌리는 계획이면 되돌린 뒤 번호로 중복을 본다(주소 확인이 끝난 뒤에).
            check_numbers(
                &mut plan.entries,
                &DeviceEditOptions {
                    other_tallies: options.other_tallies.clone(),
                    allow_duplicate_numbers: options.allow_duplicate_numbers,
                },
            );
        }
        Ok(plan)
    }

    /// 계획으로 전송 세션을 만든다. 아직 아무것도 보내지 않는다.
    pub fn start(&self, plan: MovePlan) -> MoveSession {
        MoveSession::new(self.clone(), plan)
    }
}

/// 백업의 원래 설정에서 되돌릴 네트워크 설정을 만든다.
fn desired_from_original(
    original: &TallySettings,
    auth_override: Option<&WifiAuth>,
) -> DesiredNetwork {
    let wifi_auth = match (auth_override, &original.wifi_password) {
        (Some(auth), _) => auth.clone(),
        (None, Some(password)) => WifiAuth::Password(password.clone()),
        (None, None) => WifiAuth::Missing,
    };
    let addressing = if original.static_ip {
        DesiredAddressing::Static {
            ip: original.tally_ip,
            subnet_mask: original.subnet_mask,
            gateway: original.gateway,
        }
    } else {
        DesiredAddressing::Dhcp
    };
    DesiredNetwork {
        wifi_ssid: original.wifi_ssid.clone(),
        wifi_auth,
        addressing,
        relay_ip: original.relay_ip,
    }
}

/// [`MoveSession::send_rest`]를 중간에 멈추는 손잡이.
#[derive(Debug, Clone)]
pub struct CancelHandle {
    flag: Arc<AtomicBool>,
}

impl CancelHandle {
    /// 다음 탈리부터 보내지 않게 한다. 이미 보내는 중인 탈리는 끝까지 처리한다.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    AwaitingTrial,
    TrialSent { index: usize },
    TrialConfirmed,
}

/// 한 단계를 **세션이 소유한 작업**으로 끝까지 실행한다.
///
/// 호출자가 이 future를 도중에 버려도(시간 제한, `select!`, 화면 닫기) 작업은 계속 돌아
/// 백업 기록 → 전송 → 결과 확정 → 백업 기록을 끝낸다. tokio 런타임 밖이면 그 자리에서 실행한다.
/// 작업이 비정상 종료(패닉, 런타임 종료)하면 `Err(())`.
pub(crate) async fn run_owned<T, F>(step: F) -> Result<T, ()>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime.spawn(step).await.map_err(|_| ()),
        Err(_) => Ok(step.await),
    }
}

/// 세션의 변하는 상태. 표준 뮤텍스로 감싸고 `await`를 넘겨 쥐지 않는다.
#[derive(Debug)]
struct SessionState {
    record: BackupRecord,
    states: Vec<TallyMoveState>,
    /// 계획 순번별: 이전 시도에서 요청이 탈리로 나갔을 수 있는지.
    sent_before: Vec<bool>,
    stage: Stage,
}

impl SessionState {
    fn is_accepted(&self, index: usize) -> bool {
        matches!(
            self.states.get(index).map(|state| &state.status),
            Some(MoveStatus::Accepted { .. })
        )
    }
}

/// 세션의 본체. 단계를 실행하는 작업과 [`MoveSession`] 손잡이가 함께 쥔다.
#[derive(Debug)]
struct SessionCore {
    mover: Mover,
    plan: MovePlan,
    backup_id: String,
    /// 계획 순번 → 백업 항목 번호.
    record_index: Vec<Option<usize>>,
    state: Mutex<SessionState>,
    /// 한 번에 한 단계만. 단계를 실행하는 작업이 처음부터 끝까지 쥔다. 그래서 전송과 백업 쓰기가
    /// 항상 순서대로, 한 번에 하나씩 일어난다.
    step: AsyncMutex<()>,
    updates: watch::Sender<Vec<TallyMoveState>>,
    cancel: Arc<AtomicBool>,
}

/// 전송 세션. 시험 1대 → 확인 → 나머지 순서를 강제한다.
///
/// # 단계는 끝까지 실행된다
///
/// `send_trial`·`send_rest`·`send_one`은 한 단계(백업 기록 → 전송 → 결과 확정 → 백업 기록)를
/// 세션이 소유한 작업에서 실행하고 그 결과를 기다린다. 기다리던 future를 버려도 단계는 멈추지
/// 않는다. 결과는 [`MoveSession::states`]·[`MoveSession::subscribe`]로 볼 수 있고, 다음 호출은 앞
/// 단계가 끝난 뒤에 시작한다. 진행을 멈추는 길은 [`MoveSession::cancel_handle`]뿐이며, 그것도
/// 보내는 중인 탈리는 끝까지 처리한 뒤 다음 탈리부터 멈춘다.
///
/// 복제한 손잡이는 같은 세션을 가리킨다.
#[derive(Debug, Clone)]
pub struct MoveSession {
    core: Arc<SessionCore>,
}

impl MoveSession {
    fn new(mover: Mover, plan: MovePlan) -> MoveSession {
        let mut record_entries = Vec::new();
        let mut record_index = Vec::with_capacity(plan.entries.len());
        let mut states = Vec::with_capacity(plan.entries.len());
        for (index, entry) in plan.entries.iter().enumerate() {
            let status = match entry.readiness {
                Readiness::Ready => MoveStatus::Pending,
                Readiness::Rejected => MoveStatus::Rejected {
                    violations: entry.violations.clone(),
                },
                Readiness::ReadFailed => MoveStatus::Failed {
                    reason: entry
                        .read_error
                        .clone()
                        .unwrap_or(FailureReason::UnexpectedResponse {
                            detail: "현재 설정을 읽지 못했습니다.".into(),
                        }),
                    request_sent: false,
                },
            };
            let backup_entry = match (entry.readiness, &entry.current, &entry.new) {
                (Readiness::Ready, Some(current), Some(new)) => Some(BackupEntry {
                    address: entry.address,
                    original: current.clone(),
                    applied: new.clone(),
                    result: BackupResult::NotSent,
                }),
                _ => None,
            };
            record_index.push(backup_entry.map(|backup_entry| {
                record_entries.push(backup_entry);
                record_entries.len() - 1
            }));
            states.push(TallyMoveState {
                index,
                address: entry.address,
                tally_no: entry.current.as_ref().map(|current| current.tally_no),
                tally_name: entry
                    .current
                    .as_ref()
                    .map(|current| current.tally_name.clone()),
                new_ip: entry.new_ip(),
                status,
            });
        }
        let record = BackupRecord::new(plan.kind, plan.label.clone(), record_entries);
        let (updates, _) = watch::channel(states.clone());
        MoveSession {
            core: Arc::new(SessionCore {
                mover,
                backup_id: record.id.clone(),
                record_index,
                state: Mutex::new(SessionState {
                    record,
                    sent_before: vec![false; states.len()],
                    states,
                    stage: Stage::AwaitingTrial,
                }),
                plan,
                step: AsyncMutex::new(()),
                updates,
                cancel: Arc::new(AtomicBool::new(false)),
            }),
        }
    }

    /// 이 세션의 계획.
    pub fn plan(&self) -> &MovePlan {
        &self.core.plan
    }

    /// 탈리별 현재 상태.
    pub fn states(&self) -> Vec<TallyMoveState> {
        self.core.lock().states.clone()
    }

    /// 상태 변화를 받는 채널(화면 갱신용).
    pub fn subscribe(&self) -> watch::Receiver<Vec<TallyMoveState>> {
        self.core.updates.subscribe()
    }

    /// 이 세션의 백업 ID. 첫 전송 직전에 파일이 생긴다.
    pub fn backup_id(&self) -> &str {
        &self.core.backup_id
    }

    /// 지금까지의 백업 기록(메모리의 최신 상태).
    pub fn backup_record(&self) -> BackupRecord {
        self.core.lock().record.clone()
    }

    /// [`MoveSession::send_rest`]를 멈추는 손잡이.
    pub fn cancel_handle(&self) -> CancelHandle {
        CancelHandle {
            flag: Arc::clone(&self.core.cancel),
        }
    }

    /// 시험 이동이 확인됐는지.
    pub fn trial_confirmed(&self) -> bool {
        self.core.lock().stage == Stage::TrialConfirmed
    }

    /// 한 대만 시험으로 보낸다.
    ///
    /// 시험이 실패했으면 같은 탈리나 다른 탈리로 다시 부를 수 있다. 실패 사유의 `request_sent`가
    /// `true`면 탈리 설정이 바뀌었을 수 있으니 먼저 상태를 확인한다(명세 §5.5).
    ///
    /// 번호를 바꾸는 탈리인데 번호를 바꾸는 **다른** 탈리가 `Failed`·`Rejected`로 남아 있으면 보내지
    /// 않고 [`SessionError::RenumberHalted`]를 돌려준다(그 탈리가 옛 번호에 남아 있을 수 있다. 이 탈리의
    /// 상태는 바뀌지 않는다). 실패한 시험 탈리를 다시 보내거나, 번호를 바꾸지 않는 탈리로 시험한다.
    pub async fn send_trial(&self, index: usize) -> Result<TallyMoveState, SessionError> {
        let core = Arc::clone(&self.core);
        self.finish(run_owned(async move { core.step_send_trial(index).await }).await)
    }

    /// 시험으로 보낸 탈리가 새 장소에 도착했음을 호출자가 확인했다고 알린다.
    ///
    /// 도착 여부는 이 크레이트가 판단하지 않는다(엔진이 탈리의 접속을 본다).
    pub fn confirm_trial(&self) -> Result<(), SessionError> {
        let mut state = self.core.lock();
        match state.stage {
            Stage::TrialConfirmed => Err(SessionError::TrialAlreadyConfirmed),
            Stage::TrialSent { index } if state.is_accepted(index) => {
                state.stage = Stage::TrialConfirmed;
                Ok(())
            }
            _ => Err(SessionError::TrialNotConfirmed),
        }
    }

    /// 대기 중인 나머지 탈리를 순서대로 보낸다. 시험 이동이 확인된 뒤에만 된다.
    ///
    /// 한 대가 실패해도 다음 탈리로 넘어간다. 실패한 탈리는 자동으로 다시 보내지 않는다.
    ///
    /// **`Ok`는 "모두 보냈다"가 아니다.** 돌려준 상태 목록에서 탈리마다 확인한다. `Pending`으로 남은
    /// 탈리는 보내지 않은 것이다([`CancelHandle`]로 멈췄거나 아래 규칙으로 보내지 않았다).
    ///
    /// **번호 변경의 멈춤**: 번호를 바꾸는 탈리 하나를 보내지 못하면(`Failed`·`Rejected`) 번호를 바꾸는
    /// 나머지 탈리는 보내지 않고 `Pending`으로 남긴다. 못 보낸 탈리가 옛 번호에 남아 있을 수 있어, 이어서
    /// 보내면 같은 번호가 두 대가 될 수 있기 때문이다. 번호를 바꾸지 않는 탈리는 계속 보낸다. 이어 가는
    /// 길은 못 보낸 탈리의 상태에 따라 다르다.
    ///
    /// - `Failed`: [`MoveSession::send_one`]으로 그 탈리를 다시 보낸다. 수락되면 `send_rest`를 다시 불러
    ///   남은 탈리를 보낸다.
    /// - `Rejected`(보내기 직전 주소 확인에서 거부): 이 세션에서는 그 탈리를 다시 보낼 수 없고, 남은 번호
    ///   변경도 풀리지 않는다. 미리보기를 다시 만들어 새 세션으로 보낸다.
    pub async fn send_rest(&self) -> Result<Vec<TallyMoveState>, SessionError> {
        let core = Arc::clone(&self.core);
        self.finish(run_owned(async move { core.step_send_rest().await }).await)
    }

    /// 실패한(또는 멈춰서 대기 중인) 탈리 한 대를 다시 보낸다. 시험 이동이 확인된 뒤에만 된다.
    ///
    /// 번호를 바꾸는 탈리인데 번호를 바꾸는 **다른** 탈리가 `Failed`·`Rejected`로 남아 있으면 보내지
    /// 않고 [`SessionError::RenumberHalted`]를 돌려준다(이 탈리의 상태는 `Pending` 그대로다).
    /// `blocked_by`의 탈리를 먼저 다시 보내 수락되게 한다. 그 탈리가 `Rejected`면 다시 보낼 수 없으므로
    /// 미리보기를 다시 만든다([`MoveSession::send_rest`]의 설명).
    pub async fn send_one(&self, index: usize) -> Result<TallyMoveState, SessionError> {
        let core = Arc::clone(&self.core);
        self.finish(run_owned(async move { core.step_send_one(index).await }).await)
    }

    /// 단계 작업의 결과를 풀어 준다. 작업이 비정상 종료했으면 "전송 중"으로 남은 항목을 정리한다.
    fn finish<T>(&self, outcome: Result<Result<T, SessionError>, ()>) -> Result<T, SessionError> {
        match outcome {
            Ok(result) => result,
            Err(()) => {
                self.core.mark_aborted();
                Err(SessionError::StepAborted)
            }
        }
    }
}

impl SessionCore {
    fn lock(&self) -> MutexGuard<'_, SessionState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_status(&self, index: usize, status: MoveStatus) {
        let mut state = self.lock();
        if let Some(entry) = state.states.get_mut(index) {
            entry.status = status;
        }
        self.updates.send_replace(state.states.clone());
    }

    fn set_record_result(&self, state: &mut SessionState, index: usize, result: BackupResult) {
        let slot = self
            .record_index
            .get(index)
            .copied()
            .flatten()
            .and_then(|record_index| state.record.entries.get_mut(record_index));
        if let Some(entry) = slot {
            entry.result = result;
        }
    }

    /// 보낼 수 있는 항목인지 확인한다(대기 중이거나 실패 후 다시 보내는 경우).
    fn check_sendable(&self, state: &SessionState, index: usize) -> Result<(), SessionError> {
        let entry = self
            .plan
            .entries
            .get(index)
            .ok_or(SessionError::IndexOutOfRange { index })?;
        if entry.readiness != Readiness::Ready {
            return Err(SessionError::NotSendable { index });
        }
        match state.states.get(index).map(|entry| &entry.status) {
            Some(MoveStatus::Pending) | Some(MoveStatus::Failed { .. }) => Ok(()),
            Some(MoveStatus::Accepted { .. }) => Err(SessionError::AlreadyAccepted { index }),
            _ => Err(SessionError::NotSendable { index }),
        }
    }

    /// 번호를 바꾸는 항목을 지금 보내면 안 되는 이유가 되는 항목의 순번.
    ///
    /// 번호를 바꾸는 **다른** 항목 중 보내려다 못 보낸 것(거부·실패)이 있으면 그 탈리는 옛 번호에 남아
    /// 있을 수 있다. 그 상태에서 번호를 바꾸는 항목을 더 보내면 같은 번호가 두 대가 될 수 있으므로
    /// 보내지 않는다. 못 보낸 항목을 다시 보내 수락되면 풀린다. 번호를 바꾸지 않는 항목은 해당 없다.
    fn renumber_blocker(&self, state: &SessionState, index: usize) -> Option<usize> {
        let renumbers = |entry: &PlanEntry| number_change(entry).is_some();
        if !self.plan.entries.get(index).is_some_and(renumbers) {
            return None;
        }
        self.plan
            .entries
            .iter()
            .enumerate()
            .find(|(other, entry)| {
                *other != index
                    && entry.readiness == Readiness::Ready
                    && renumbers(entry)
                    && matches!(
                        state.states.get(*other).map(|state| &state.status),
                        Some(MoveStatus::Failed { .. } | MoveStatus::Rejected { .. })
                    )
            })
            .map(|(other, _)| other)
    }

    fn state_of(&self, index: usize) -> Result<TallyMoveState, SessionError> {
        self.lock()
            .states
            .get(index)
            .cloned()
            .ok_or(SessionError::IndexOutOfRange { index })
    }

    async fn step_send_trial(&self, index: usize) -> Result<TallyMoveState, SessionError> {
        let _step = self.step.lock().await;
        {
            let mut state = self.lock();
            match state.stage {
                Stage::TrialConfirmed => return Err(SessionError::TrialAlreadyConfirmed),
                Stage::TrialSent { index: sent } if state.is_accepted(sent) => {
                    return Err(SessionError::TrialAwaitingConfirmation)
                }
                _ => {}
            }
            self.check_sendable(&state, index)?;
            if let Some(blocked_by) = self.renumber_blocker(&state, index) {
                return Err(SessionError::RenumberHalted { index, blocked_by });
            }
            state.stage = Stage::TrialSent { index };
        }
        self.send_entry(index).await;
        self.state_of(index)
    }

    async fn step_send_rest(&self) -> Result<Vec<TallyMoveState>, SessionError> {
        let _step = self.step.lock().await;
        if self.lock().stage != Stage::TrialConfirmed {
            return Err(SessionError::TrialNotConfirmed);
        }
        for index in 0..self.plan.entries.len() {
            if self.cancel.load(Ordering::SeqCst) {
                tracing::info!("일괄 이동을 중간에 멈췄습니다");
                break;
            }
            // 번호를 바꾸는 항목은, 번호를 바꾸는 다른 항목을 못 보낸 뒤에는 보내지 않고 대기로 둔다.
            let pending = {
                let state = self.lock();
                state
                    .states
                    .get(index)
                    .is_some_and(|entry| entry.status == MoveStatus::Pending)
                    && self.renumber_blocker(&state, index).is_none()
            };
            if pending {
                self.send_entry(index).await;
            }
        }
        self.cancel.store(false, Ordering::SeqCst);
        Ok(self.lock().states.clone())
    }

    async fn step_send_one(&self, index: usize) -> Result<TallyMoveState, SessionError> {
        let _step = self.step.lock().await;
        {
            let state = self.lock();
            if state.stage != Stage::TrialConfirmed {
                return Err(SessionError::TrialNotConfirmed);
            }
            self.check_sendable(&state, index)?;
            if let Some(blocked_by) = self.renumber_blocker(&state, index) {
                return Err(SessionError::RenumberHalted { index, blocked_by });
            }
        }
        self.send_entry(index).await;
        self.state_of(index)
    }

    /// 지금의 기록을 개정 번호를 올려 백업 파일에 쓴다. 끝날 때까지 기다린다.
    ///
    /// 단계 잠금 안에서만 불리고 단계는 버려지지 않으므로, 한 세션의 백업 쓰기는 겹치지 않고
    /// 개정 번호 순서대로 일어난다.
    async fn save_record(&self) -> Result<(), String> {
        let snapshot = {
            let mut state = self.lock();
            state.record.revision += 1;
            state.record.clone()
        };
        let store = self.mover.backups.clone();
        let saved = match tokio::runtime::Handle::try_current() {
            Ok(runtime) => runtime
                .spawn_blocking(move || store.save(&snapshot))
                .await
                .map_err(|error| error.to_string())?,
            Err(_) => store.save(&snapshot),
        };
        saved.map(|_| ()).map_err(|error| error.to_string())
    }

    /// 검증을 통과한 항목 하나를 보낸다. 단계 잠금을 쥔 채로, `check_sendable`을 통과한 뒤에 부른다.
    async fn send_entry(&self, index: usize) {
        let Some(entry) = self.plan.entries.get(index) else {
            return;
        };
        let (Readiness::Ready, Some(new)) = (entry.readiness, entry.new.as_ref()) else {
            return;
        };
        let address = entry.address;
        // 이전 시도에서 요청이 나갔으면 그 탈리는 이미 바뀌었을 수 있다. 이번 시도가 보내기 전에
        // 실패해도 그 사실은 지우지 않는다(되돌리기 대상에서 빠지면 안 된다).
        let sent_before = self.lock().sent_before.get(index).copied().unwrap_or(false);
        if entry.read_at.elapsed() > self.mover.options.max_snapshot_age {
            self.set_status(
                index,
                MoveStatus::Failed {
                    reason: FailureReason::SnapshotStale,
                    request_sent: sent_before,
                },
            );
            return;
        }
        // 같은 네트워크 안에서 주소를 바꾸면 보내기 직전에 새 주소를 한 번 더 확인한다.
        // (미리보기 뒤에 다른 기기가 그 주소를 쓰기 시작했을 수 있다.)
        if let Some(violation) = self
            .mover
            .live_check(self.plan.kind, entry)
            .await
            .filter(Violation::is_error)
        {
            tracing::warn!(%address, message = %violation.message, "새 주소를 다른 기기가 쓰고 있어 보내지 않습니다");
            let status = if sent_before {
                // 앞선 시도에서 요청이 나갔을 수 있다는 사실은 지우지 않는다.
                MoveStatus::Failed {
                    reason: FailureReason::AddressInUse {
                        detail: violation.message.clone(),
                    },
                    request_sent: true,
                }
            } else {
                MoveStatus::Rejected {
                    violations: vec![violation],
                }
            };
            self.set_status(index, status);
            return;
        }
        let body = encode_save_form(new);

        self.set_status(index, MoveStatus::Sending);

        // 보내기 전에 원래 설정이 디스크에 있어야 한다.
        let previous = {
            let mut state = self.lock();
            let previous = self
                .record_index
                .get(index)
                .copied()
                .flatten()
                .and_then(|record_index| state.record.entries.get(record_index))
                .map(|entry| entry.result.clone());
            self.set_record_result(&mut state, index, BackupResult::Sending);
            previous
        };
        if let Err(detail) = self.save_record().await {
            tracing::warn!(%address, %detail, "백업을 쓰지 못해 전송하지 않습니다");
            if let Some(previous) = previous {
                let mut state = self.lock();
                self.set_record_result(&mut state, index, previous);
            }
            self.set_status(
                index,
                MoveStatus::Failed {
                    reason: FailureReason::BackupFailed { detail },
                    request_sent: sent_before,
                },
            );
            return;
        }

        let relay_ip = new.relay_ip;
        let kind = self.plan.kind;
        let guard = self.mover.destination_guard.clone();
        let check = move || match &guard {
            Some(guard) => guard(kind, address, relay_ip),
            None => Ok(()),
        };
        let outcome = self.mover.http.post_save(address, &body, &check).await;
        let (status, result) = match outcome {
            PostOutcome::Accepted(evidence) => {
                tracing::info!(%address, ?evidence, "설정 전송이 수락됐습니다");
                (
                    MoveStatus::Accepted { evidence },
                    BackupResult::Accepted { evidence },
                )
            }
            PostOutcome::Failed {
                reason,
                request_sent,
            } => {
                let request_sent = request_sent || sent_before;
                tracing::warn!(%address, %reason, request_sent, "설정 전송 실패");
                let result = BackupResult::Failed {
                    request_sent,
                    reason: reason.to_string(),
                };
                (
                    MoveStatus::Failed {
                        reason,
                        request_sent,
                    },
                    result,
                )
            }
        };
        {
            let mut state = self.lock();
            if let (Some(flag), BackupResult::Failed { request_sent, .. }) =
                (state.sent_before.get_mut(index), &result)
            {
                *flag = *request_sent;
            }
            self.set_record_result(&mut state, index, result);
        }
        self.set_status(index, status);
        if let Err(detail) = self.save_record().await {
            // 원래 설정은 이미 기록돼 있다. 파일에는 결과가 "전송 중"으로 남는다(되돌리기 대상).
            tracing::warn!(%address, %detail, "전송 결과를 백업에 쓰지 못했습니다");
        }
    }

    /// 단계 작업이 비정상 종료했을 때: "전송 중"으로 남은 항목을 결과 불명 실패로 바꾼다.
    fn mark_aborted(&self) {
        let mut state = self.lock();
        let stuck: Vec<usize> = state
            .states
            .iter()
            .filter(|entry| entry.status == MoveStatus::Sending)
            .map(|entry| entry.index)
            .collect();
        for index in stuck {
            if let Some(flag) = state.sent_before.get_mut(index) {
                *flag = true;
            }
            let reason = FailureReason::Interrupted;
            self.set_record_result(
                &mut state,
                index,
                BackupResult::Failed {
                    request_sent: true,
                    reason: reason.to_string(),
                },
            );
            if let Some(entry) = state.states.get_mut(index) {
                entry.status = MoveStatus::Failed {
                    reason,
                    request_sent: true,
                };
            }
        }
        self.updates.send_replace(state.states.clone());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::secret::Secret;
    use crate::settings::sample_settings;

    #[test]
    fn revert_target_uses_backup_password_or_override() {
        let original = sample_settings();
        let desired = desired_from_original(&original, None);
        assert_eq!(desired.wifi_ssid, "VisionHall-AP");
        assert_eq!(
            desired.wifi_auth,
            WifiAuth::Password(Secret::new("old-pass-1234"))
        );
        assert_eq!(
            desired.addressing,
            DesiredAddressing::Static {
                ip: original.tally_ip,
                subnet_mask: original.subnet_mask,
                gateway: original.gateway,
            }
        );
        assert_eq!(desired.relay_ip, original.relay_ip);

        let mut without_password = original.clone();
        without_password.wifi_password = None;
        without_password.static_ip = false;
        let desired = desired_from_original(&without_password, None);
        assert_eq!(desired.wifi_auth, WifiAuth::Missing);
        assert_eq!(desired.addressing, DesiredAddressing::Dhcp);

        let supplied = WifiAuth::Password(Secret::new("typed-by-user"));
        let desired = desired_from_original(&without_password, Some(&supplied));
        assert_eq!(desired.wifi_auth, supplied);
    }

    // ───────── 취소와 백업 쓰기 순서(TC-R7) ─────────

    use std::collections::HashMap;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Condvar;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::backup::test_hooks::{self, SavePhase};
    use crate::backup::BackupPasswordPolicy;
    use crate::html::{FirmwareFamily, TallyStatus};
    use crate::http::HttpOptions;
    use crate::profile::sample_profile;

    /// 저장 요청에 항상 "저장됨"으로 답하는 아주 작은 서버. 받은 POST 수를 센다.
    async fn saved_responder() -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let posts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&posts);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let counter = Arc::clone(&counter);
                tokio::spawn(async move {
                    let mut data = Vec::new();
                    let mut buffer = [0u8; 1024];
                    loop {
                        let Ok(read) = stream.read(&mut buffer).await else {
                            return;
                        };
                        if read == 0 {
                            return;
                        }
                        data.extend_from_slice(&buffer[..read]);
                        let text = String::from_utf8_lossy(&data);
                        let Some(head_end) = text.find("\r\n\r\n") else {
                            continue;
                        };
                        let length = text[..head_end]
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if data.len() >= head_end + 4 + length {
                            break;
                        }
                    }
                    counter.fetch_add(1, Ordering::SeqCst);
                    let body = "Settings saved successfully.";
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        (port, posts)
    }

    /// 백업 쓰기 하나를 붙잡아 두는 문.
    #[derive(Default)]
    struct Gate {
        reached: AtomicBool,
        finished: AtomicBool,
        open: Mutex<bool>,
        opened: Condvar,
    }

    impl Gate {
        fn wait_until_open(&self) {
            let mut open = self.open.lock().unwrap();
            while !*open {
                open = self.opened.wait(open).unwrap();
            }
        }

        fn release(&self) {
            *self.open.lock().unwrap() = true;
            self.opened.notify_all();
        }
    }

    async fn wait_for(what: &str, condition: impl Fn() -> bool) {
        for _ in 0..1000 {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("시간 안에 일어나지 않음: {what}");
    }

    /// 비전홀의 `number`번 탈리를 읽은 결과.
    fn read_of(number: u16) -> TallyRead {
        let mut settings = sample_settings();
        settings.tally_no = number;
        settings.tally_name = format!("tally-{number:02}");
        settings.tally_ip = Ipv4Addr::new(192, 168, 0, 50 + number as u8);
        TallyRead::new(
            MoveTarget {
                address: settings.tally_ip,
                expected_tally_no: Some(number),
            },
            Ok(TallyPage {
                settings,
                firmware: FirmwareFamily::V3_2OrNewer,
                status: TallyStatus::default(),
                extra_fields: Vec::new(),
            }),
        )
    }

    /// TC-R7: A의 결과를 백업에 쓰는 도중에 호출자가 기다리기를 그만두고 B를 보낸다.
    ///
    /// 예전 구조에서는 버려진 A의 쓰기 작업(B가 "안 보냄"으로 적힌 옛 기록)이 뒤늦게 끝나면서
    /// B의 기록을 덮어, 실제로 옮긴 B가 되돌리기 대상에서 빠졌다.
    #[tokio::test]
    async fn late_backup_write_cannot_overwrite_a_newer_one() {
        let (port_a, _posts_a) = saved_responder().await;
        let (port_b, posts_b) = saved_responder().await;
        let dir = std::env::temp_dir().join(format!(
            "tallybridge-tally-config-tcr7-{}-{}",
            std::process::id(),
            crate::unix_ms_now()
        ));
        let store = BackupStore::new(dir.join("backups"), BackupPasswordPolicy::Omit);
        let http = TallyHttp::with_loopback_routes(
            HttpOptions::default(),
            HashMap::from([
                (Ipv4Addr::new(192, 168, 0, 51), port_a),
                (Ipv4Addr::new(192, 168, 0, 52), port_b),
            ]),
        );
        let mover = Mover::new(http, store.clone(), MoverOptions::default());
        let plan = MovePlan::for_move(
            &sample_profile(),
            vec![read_of(1), read_of(2)],
            &ValidationOptions::default(),
        );
        assert_eq!(plan.ready_count(), 2);
        let session = mover.start(plan);

        // A의 "결과 확정" 백업 쓰기(A=수락, B=안 보냄)를 시작 직전에 붙잡는다.
        let gate = Arc::new(Gate::default());
        let hook_gate = Arc::clone(&gate);
        let backup_id = session.backup_id().to_string();
        test_hooks::add(move |phase, record| {
            let ours = record.id == backup_id
                && matches!(record.entries[0].result, BackupResult::Accepted { .. })
                && record.entries[1].result == BackupResult::NotSent;
            if !ours {
                return;
            }
            match phase {
                SavePhase::Before => {
                    hook_gate.reached.store(true, Ordering::SeqCst);
                    hook_gate.wait_until_open();
                }
                SavePhase::After => hook_gate.finished.store(true, Ordering::SeqCst),
            }
        });

        // A를 시험으로 보내고, 결과 백업 쓰기가 붙잡힌 시점에 기다리던 호출을 버린다.
        tokio::select! {
            _ = session.send_trial(0) => panic!("A의 결과 백업이 붙잡혀 있어 끝나면 안 된다"),
            _ = wait_for("A의 결과 백업 쓰기 시작", || gate.reached.load(Ordering::SeqCst)) => {}
        }
        // 전송 결과는 이미 메모리에 확정돼 있다.
        assert!(matches!(
            session.states()[0].status,
            MoveStatus::Accepted { .. }
        ));
        session.confirm_trial().unwrap();

        // A의 백업 쓰기가 아직 끝나지 않은 상태에서 B 전송을 시작한다.
        let rest = tokio::spawn({
            let session = session.clone();
            async move { session.send_rest().await }
        });
        tokio::time::sleep(Duration::from_millis(250)).await;
        let b_posts_while_a_pending = posts_b.load(Ordering::SeqCst);
        let rest_finished_while_a_pending = rest.is_finished();

        // A의 백업 쓰기를 풀어 준다.
        gate.release();
        wait_for("A의 결과 백업 쓰기 끝", || {
            gate.finished.load(Ordering::SeqCst)
        })
        .await;
        let states = rest.await.unwrap().unwrap();
        assert!(states
            .iter()
            .all(|state| matches!(state.status, MoveStatus::Accepted { .. })));
        assert_eq!(posts_b.load(Ordering::SeqCst), 1);

        // 파일은 유효한 JSON이고, B는 되돌리기 대상으로 남아 있다.
        let record = store.load(session.backup_id()).unwrap();
        assert_eq!(record.possibly_applied(), vec![0, 1]);
        assert!(matches!(
            record.entries[1].result,
            BackupResult::Accepted { .. }
        ));
        // A 전송 전·후, B 전송 전·후 = 4번 썼고 마지막 것이 남았다.
        assert_eq!(record.revision, 4);
        // 파일의 결과가 메모리의 최신 상태와 같다(파일에는 비밀번호만 빠져 있다).
        let in_memory = session.backup_record();
        assert_eq!(record.revision, in_memory.revision);
        for (on_disk, latest) in record.entries.iter().zip(&in_memory.entries) {
            assert_eq!(on_disk.result, latest.result);
        }

        // 순서: A의 백업 쓰기가 끝나기 전에는 B를 보내지 않았다.
        assert_eq!(
            b_posts_while_a_pending, 0,
            "A의 백업 쓰기가 끝나기 전에 B가 전송됐다"
        );
        assert!(!rest_finished_while_a_pending);

        // 임시 파일이 남지 않았다.
        let leftovers: Vec<String> = std::fs::read_dir(store.dir())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.ends_with(".json"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
