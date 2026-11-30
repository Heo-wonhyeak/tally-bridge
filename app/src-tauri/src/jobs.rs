//! 탈리 설정을 바꾸는 작업(장소 이동·되돌리기·복구) 관리.
//!
//! **한 번에 한 작업만 열린다.** 같은 탈리를 두 작업이 함께 다루면 설정이 두 번 전송될 수 있어
//! (`tally-config`는 이것을 막지 못한다) 화면 쪽에서 자리 하나([`JobSlot`])로 막는다. 준비(탈리 읽기)를
//! 시작할 때 자리를 잡고, 사용자가 작업을 닫을 때 비운다.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use tallybridge_tally_config::{
    AcceptEvidence, FieldChange, MovePlan, MoveSession, MoveStatus, PlanEntry, PlanKind, Readiness,
    RecoveredTally, RecoverySession, RecoveryStep, TallyMoveState, TallySettings, WifiState,
};

use crate::devices::{DeviceRun, DeviceRunView, DeviceValues};
use crate::sites::ViolationView;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 탈리 한 대의 네트워크 설정(미리보기용). 비밀번호는 없다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetView {
    /// 와이파이 이름.
    pub wifi_ssid: String,
    /// 고정 IP를 쓰는지.
    pub static_ip: bool,
    /// 탈리 주소(고정 IP일 때 뜻이 있다).
    pub tally_ip: Ipv4Addr,
    /// 서브넷 마스크.
    pub subnet_mask: Ipv4Addr,
    /// 게이트웨이.
    pub gateway: Ipv4Addr,
    /// 중계 PC 주소.
    pub relay_ip: Ipv4Addr,
}

impl From<&TallySettings> for NetView {
    fn from(settings: &TallySettings) -> Self {
        NetView {
            wifi_ssid: settings.wifi_ssid.clone(),
            static_ip: settings.static_ip,
            tally_ip: settings.tally_ip,
            subnet_mask: settings.subnet_mask,
            gateway: settings.gateway,
            relay_ip: settings.relay_ip,
        }
    }
}

/// 미리보기의 탈리 한 대.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntryView {
    /// 계획 안의 순번.
    pub index: usize,
    /// 요청을 보낼 주소.
    pub address: Ipv4Addr,
    /// 목록에 적힌 번호.
    pub expected_tally_no: Option<u16>,
    /// 읽은 탈리 번호.
    pub tally_no: Option<u16>,
    /// 읽은 탈리 이름.
    pub tally_name: Option<String>,
    /// 지금 설정.
    pub current: Option<NetView>,
    /// 바꿀 설정.
    pub new: Option<NetView>,
    /// 바뀌는 값.
    pub changes: Vec<FieldChange>,
    /// 검증 결과(오류와 경고).
    pub violations: Vec<ViolationView>,
    /// 읽기 실패 사유.
    pub read_error: Option<String>,
    /// 보낼 수 있는지.
    pub readiness: Readiness,
    /// 탈리가 와이파이에 붙어 있다고 보고했는지.
    pub wifi_connected: Option<bool>,
    /// 탈리가 보고한 신호 세기(dBm).
    pub signal_dbm: Option<i32>,
    /// 지금 기기 설정(탈리 번호·LED 막대 밝기). 기기 설정 미리보기에 쓴다.
    pub device_current: Option<DeviceValues>,
    /// 바꿀 기기 설정.
    pub device_new: Option<DeviceValues>,
}

impl EntryView {
    fn from_plan(index: usize, entry: &PlanEntry) -> EntryView {
        let status = entry.device_status();
        EntryView {
            index,
            address: entry.address(),
            expected_tally_no: entry.expected_tally_no(),
            tally_no: entry.current().map(|current| current.tally_no),
            tally_name: entry.current().map(|current| current.tally_name.clone()),
            current: entry.current().map(NetView::from),
            new: entry.new_settings().map(NetView::from),
            changes: entry.changes().to_vec(),
            violations: entry.violations().iter().map(ViolationView::from).collect(),
            read_error: entry.read_error().map(ToString::to_string),
            readiness: entry.readiness(),
            wifi_connected: status
                .and_then(|status| status.wifi)
                .map(|wifi| wifi == WifiState::Connected),
            signal_dbm: status.and_then(|status| status.signal_dbm),
            device_current: entry.current().map(DeviceValues::from),
            device_new: entry.new_settings().map(DeviceValues::from),
        }
    }

    /// 계획 전체를 화면용으로 바꾼다.
    pub fn from_plan_entries(plan: &MovePlan) -> Vec<EntryView> {
        plan.entries()
            .iter()
            .enumerate()
            .map(|(index, entry)| EntryView::from_plan(index, entry))
            .collect()
    }
}

/// 탈리 한 대의 전송 상태(화면용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateView {
    /// 계획 안의 순번.
    pub index: usize,
    /// 요청을 보낸 주소.
    pub address: Ipv4Addr,
    /// 탈리 번호.
    pub tally_no: Option<u16>,
    /// 탈리 이름.
    pub tally_name: Option<String>,
    /// 새 고정 IP.
    pub new_ip: Option<Ipv4Addr>,
    /// `pending` · `sending` · `accepted` · `failed` · `rejected`.
    pub state: &'static str,
    /// 사용자에게 보일 설명.
    pub message: String,
    /// 실패했더라도 요청이 탈리로 나갔을 수 있는지(설정이 바뀌었을 수 있다).
    pub request_sent: bool,
    /// 탈리가 "저장했다"고 직접 답했는지(수락일 때).
    pub explicit: bool,
}

fn evidence_text(evidence: AcceptEvidence) -> &'static str {
    match evidence {
        AcceptEvidence::SavedMessage => "탈리가 설정을 저장했다고 답했습니다.",
        AcceptEvidence::Status200Only => {
            "탈리가 받았다고 답하던 중 재시작해 응답이 끊겼습니다. 저장된 것으로 봅니다."
        }
        AcceptEvidence::ConnectionLostAfterSend => {
            "설정을 다 보낸 뒤 응답 없이 연결이 끊겼습니다. 저장됐을 수 있습니다."
        }
    }
}

impl From<&TallyMoveState> for StateView {
    fn from(state: &TallyMoveState) -> Self {
        let (name, message, request_sent, explicit) = match &state.status {
            MoveStatus::Pending => (
                "pending",
                "아직 보내지 않았습니다.".to_string(),
                false,
                false,
            ),
            MoveStatus::Sending => (
                "sending",
                "보내는 중입니다. 탈리 전원을 끄지 마세요.".to_string(),
                true,
                false,
            ),
            MoveStatus::Accepted { evidence } => (
                "accepted",
                evidence_text(*evidence).to_string(),
                true,
                evidence.is_explicit(),
            ),
            MoveStatus::Failed {
                reason,
                request_sent,
            } => ("failed", reason.to_string(), *request_sent, false),
            MoveStatus::Rejected { violations } => (
                "rejected",
                violations
                    .iter()
                    .filter(|violation| violation.is_error())
                    .map(|violation| violation.message.clone())
                    .collect::<Vec<_>>()
                    .join(" "),
                false,
                false,
            ),
        };
        StateView {
            index: state.index,
            address: state.address,
            tally_no: state.tally_no,
            tally_name: state.tally_name.clone(),
            new_ip: state.new_ip,
            state: name,
            message,
            request_sent,
            explicit,
        }
    }
}

/// 복구 작업의 진행 상황.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecoveryView {
    /// 사용자에게 보여 줄 단계.
    pub guide: Vec<RecoveryStep>,
    /// 이번 복구에서 전송이 수락된 탈리.
    pub done: Vec<RecoveredTally>,
    /// 요청은 나갔지만 결과를 모르는 탈리.
    pub uncertain: Vec<RecoveredTally>,
    /// 읽어 둔(아직 보내지 않은) 미리보기가 있는지.
    pub has_preview: bool,
}

/// 열려 있는 작업 하나(화면용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobView {
    /// 작업 번호.
    pub id: u64,
    /// 종류.
    pub kind: PlanKind,
    /// 설명(목표 장소 이름 등).
    pub label: String,
    /// 목표 장소 이름.
    pub site_name: Option<String>,
    /// 지금 탈리로 보내는 중인지.
    pub busy: bool,
    /// 진행 중인 일괄 전송의 실행 번호(없으면 `None`).
    pub rest_run: Option<u64>,
    /// 시험으로 보낸 탈리의 순번.
    pub trial_index: Option<usize>,
    /// 시험 이동을 사용자가 확인했는지.
    pub trial_confirmed: bool,
    /// 백업 ID(되돌리기에 쓴다).
    pub backup_id: Option<String>,
    /// 미리보기.
    pub entries: Vec<EntryView>,
    /// 탈리별 전송 상태.
    pub states: Vec<StateView>,
    /// 복구 작업일 때의 진행 상황.
    pub recovery: Option<RecoveryView>,
    /// 이 작업에 쓴 장소 프로필의 개정 번호(이동·복구).
    pub site_revision: Option<u64>,
    /// '이 PC로 연결'을 되돌리는 작업인지(되돌리면 탈리가 예전 중계기 주소를 다시 본다).
    pub reverts_relink: bool,
    /// 기기 설정(밝기·번호) 작업이면 그 진행 상태. 이 작업은 '탈리 설정' 화면에서 진행한다.
    pub device_edit: Option<DeviceRunView>,
}

/// 복구 작업의 내용.
pub struct RecoveryJob {
    /// 복구 세션.
    pub session: RecoverySession,
    guide: Vec<RecoveryStep>,
    pending: Mutex<Option<MovePlan>>,
    entries: Mutex<Vec<EntryView>>,
    states: Mutex<Vec<StateView>>,
}

impl RecoveryJob {
    /// 새 복구 작업.
    pub fn new(session: RecoverySession) -> RecoveryJob {
        RecoveryJob {
            guide: session.guide(),
            session,
            pending: Mutex::new(None),
            entries: Mutex::new(Vec::new()),
            states: Mutex::new(Vec::new()),
        }
    }

    /// 방금 읽은 미리보기를 보관한다(이전 것은 버린다).
    pub fn set_preview(&self, plan: MovePlan) {
        *lock(&self.entries) = EntryView::from_plan_entries(&plan);
        lock(&self.states).clear();
        *lock(&self.pending) = Some(plan);
    }

    /// 보관한 미리보기를 꺼낸다(한 번만 보낼 수 있다).
    pub fn take_preview(&self) -> Option<MovePlan> {
        lock(&self.pending).take()
    }

    /// 전송 결과를 기록한다.
    pub fn set_result(&self, state: &TallyMoveState) {
        *lock(&self.states) = vec![StateView::from(state)];
    }
}

/// 작업의 내용.
pub enum JobBody {
    /// 장소 이동 또는 되돌리기(시험 1대 → 확인 → 나머지).
    Session {
        /// 전송 세션.
        session: MoveSession,
        /// 미리보기(계획은 바뀌지 않는다).
        entries: Vec<EntryView>,
    },
    /// 설정용 와이파이로 한 대씩 복구.
    Recovery(RecoveryJob),
}

/// 열려 있는 작업.
pub struct Job {
    /// 작업 번호.
    pub id: u64,
    /// 종류.
    pub kind: PlanKind,
    /// 설명.
    pub label: String,
    /// 목표 장소 이름.
    pub site_name: Option<String>,
    /// 내용.
    pub body: JobBody,
    busy: AtomicBool,
    trial_index: Mutex<Option<usize>>,
    /// 이 작업에 쓴 장소 프로필 스냅샷의 개정 번호(이동·복구).
    site_revision: Option<u64>,
    /// 이 PC로 연결: 시험 1대의 도착을 기다리는 기록(보낼 때의 접속 목록).
    arrival: Mutex<Option<crate::finder::ArrivalWatch>>,
    /// 일괄 전송 실행과 멈춤 요청(실행 번호로 묶는다. 한 잠금 안에서 기록·확인·소비한다).
    rest: Mutex<RestRun>,
    /// '이 PC로 연결'을 되돌리는 작업인지.
    reverts_relink: AtomicBool,
    /// 기기 설정(밝기·번호) 작업의 진행 기록(그 작업과 그 되돌리기에만 있다).
    device_run: Option<DeviceRun>,
}

/// 작업 자리 잠금 안에서 잡은 '보내는 중' 표시([`JobSlot::begin_current`]). 버리면 풀린다. 탈리에 보내는 모든
/// 명령이 이것 하나로 보내는 중을 잡는다(같은 보내기 직전 확인이 보는 열린 작업이 곧 보내는 작업이 되게).
pub struct OwnedBusy(Arc<Job>);

impl Drop for OwnedBusy {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::SeqCst);
    }
}

impl Job {
    /// 지금 탈리로 보내는 중인지.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// 시험으로 보낸 탈리를 기억한다.
    pub fn set_trial_index(&self, index: usize) {
        *lock(&self.trial_index) = Some(index);
    }

    /// '이 PC로 연결'을 되돌리는 작업으로 표시한다.
    pub fn mark_reverts_relink(&self) {
        self.reverts_relink.store(true, Ordering::SeqCst);
    }

    /// 시험으로 보낸 탈리의 순번.
    pub fn trial_index(&self) -> Option<usize> {
        *lock(&self.trial_index)
    }

    /// 기기 설정(밝기·번호) 작업이면 그 진행 기록.
    pub fn device_run(&self) -> Option<&DeviceRun> {
        self.device_run.as_ref()
    }

    /// 장소 이동·이 PC로 연결·되돌리기의 단계 명령(시험 → 확인 → 나머지)이 다룰 수 있는 작업인지.
    /// 기기 설정 작업은 한 대마다 다시 접속을 확인하는 자기 진행 명령으로만 보낸다.
    pub fn ensure_network_job(&self) -> Result<(), String> {
        match self.device_run {
            None => Ok(()),
            Some(_) => Err(
                "이 작업은 밝기·번호를 바꾸는 작업입니다. '탈리 설정' 화면에서 진행하세요."
                    .to_string(),
            ),
        }
    }

    /// 도착 기다리기 기록을 읽고 고친다.
    /// 실행 번호 `run`의 일괄 전송을 멈추라고 한다. 화면이 '나머지 보내기'를 누를 때 만든 번호를 그대로 쓰므로,
    /// 서버가 그 실행을 시작하기 전에 온 요청도 그 실행에 적용되고(지워지지 않음), 끝난 실행의 늦은 요청은 다음
    /// 실행(다른 번호)에 남지 않는다.
    pub fn request_stop(&self, run: u64) {
        let mut rest = lock(&self.rest);
        // 끝난 실행의 늦은 요청은 버린다(다른 실행의 멈춤을 덮지도, 남지도 않는다).
        if rest.finished.contains(&run) {
            return;
        }
        rest.stops.insert(run);
        // 시작하지 않은 실행의 요청이 쌓이지 않게 오래된 것부터 버린다(진행 중인 실행의 요청은 지킨다).
        while rest.stops.len() > REST_MEMORY {
            let Some(oldest) = rest
                .stops
                .iter()
                .copied()
                .find(|r| Some(*r) != rest.current)
            else {
                break;
            };
            rest.stops.remove(&oldest);
        }
    }

    /// 실행 번호 `run`의 일괄 전송을 시작한다(그 번호로 먼저 온 멈춤 요청은 그대로 둔다).
    pub fn begin_rest(&self, run: u64) {
        lock(&self.rest).current = Some(run);
    }

    /// 실행 `run`을 멈춰야 하는지.
    pub fn stop_pending(&self, run: u64) -> bool {
        lock(&self.rest).stops.contains(&run)
    }

    /// 실행 `run`을 끝낸다. 그 실행에 대한 멈춤 요청을 소비한다(다른 실행의 요청은 그대로 둔다).
    pub fn finish_rest(&self, run: u64) {
        let mut rest = lock(&self.rest);
        if rest.current == Some(run) {
            rest.current = None;
        }
        rest.stops.remove(&run);
        rest.finished.push_back(run);
        while rest.finished.len() > REST_MEMORY {
            rest.finished.pop_front();
        }
    }

    /// 지금 진행 중인 일괄 전송의 실행 번호(화면을 다시 열었을 때 멈추기 버튼이 쓴다).
    pub fn rest_run(&self) -> Option<u64> {
        lock(&self.rest).current
    }

    pub fn with_arrival<R>(
        &self,
        work: impl FnOnce(&mut Option<crate::finder::ArrivalWatch>) -> R,
    ) -> R {
        work(&mut lock(&self.arrival))
    }

    /// 이동·되돌리기 세션. 복구 작업이면 오류.
    pub fn session(&self) -> Result<&MoveSession, String> {
        match &self.body {
            JobBody::Session { session, .. } => Ok(session),
            JobBody::Recovery(_) => Err("복구 작업에서는 쓸 수 없는 기능입니다.".to_string()),
        }
    }

    /// 복구 작업. 이동·되돌리기 작업이면 오류.
    pub fn recovery(&self) -> Result<&RecoveryJob, String> {
        match &self.body {
            JobBody::Recovery(recovery) => Ok(recovery),
            JobBody::Session { .. } => Err("복구 작업이 열려 있지 않습니다.".to_string()),
        }
    }

    /// 화면용 상태.
    pub fn view(&self) -> JobView {
        let (entries, states, trial_confirmed, backup_id, recovery) = match &self.body {
            JobBody::Session { session, entries } => (
                entries.clone(),
                session.states().iter().map(StateView::from).collect(),
                session.trial_confirmed(),
                Some(session.backup_id().to_string()),
                None,
            ),
            JobBody::Recovery(recovery) => (
                lock(&recovery.entries).clone(),
                lock(&recovery.states).clone(),
                false,
                None,
                Some(RecoveryView {
                    guide: recovery.guide.clone(),
                    done: recovery.session.done(),
                    uncertain: recovery.session.uncertain(),
                    has_preview: lock(&recovery.pending).is_some(),
                }),
            ),
        };
        JobView {
            id: self.id,
            kind: self.kind,
            label: self.label.clone(),
            site_name: self.site_name.clone(),
            busy: self.is_busy(),
            rest_run: self.rest_run(),
            trial_index: *lock(&self.trial_index),
            trial_confirmed,
            backup_id,
            entries,
            states,
            recovery,
            site_revision: self.site_revision,
            reverts_relink: self.reverts_relink.load(Ordering::SeqCst),
            device_edit: self.device_run.as_ref().map(DeviceRun::view),
        }
    }
}

enum Slot {
    Empty,
    Preparing(String),
    Open(Arc<Job>),
}

/// 작업 자리. 한 번에 하나만 들어간다.
pub struct JobSlot {
    state: Mutex<Slot>,
    next_id: AtomicU64,
}

impl Default for JobSlot {
    fn default() -> Self {
        JobSlot {
            state: Mutex::new(Slot::Empty),
            next_id: AtomicU64::new(1),
        }
    }
}

/// 잡아 둔 자리. 작업을 넣지 않고 버리면(읽기 실패, 오류) 자리가 다시 빈다.
pub struct Reservation {
    slot: Arc<JobSlot>,
    committed: bool,
    site_revision: Option<u64>,
    device_run: Option<DeviceRun>,
}

impl Reservation {
    /// 이 작업에 쓴 장소 프로필 스냅샷의 개정 번호를 적어 둔다.
    pub fn with_site_revision(mut self, revision: u64) -> Reservation {
        self.site_revision = Some(revision);
        self
    }

    /// 기기 설정(밝기·번호) 작업으로 연다: 진행 기록을 붙인다.
    pub fn with_device_run(mut self, run: DeviceRun) -> Reservation {
        self.device_run = Some(run);
        self
    }

    /// 준비가 끝난 작업을 자리에 넣는다.
    pub fn commit(
        mut self,
        kind: PlanKind,
        label: String,
        site_name: Option<String>,
        body: JobBody,
    ) -> Arc<Job> {
        let job = Arc::new(Job {
            id: self.slot.next_id.fetch_add(1, Ordering::Relaxed),
            kind,
            label,
            site_name,
            body,
            busy: AtomicBool::new(false),
            trial_index: Mutex::new(None),
            site_revision: self.site_revision,
            arrival: Mutex::new(None),
            rest: Mutex::new(RestRun::default()),
            reverts_relink: AtomicBool::new(false),
            device_run: self.device_run.take(),
        });
        *lock(&self.slot.state) = Slot::Open(Arc::clone(&job));
        self.committed = true;
        job
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut state = lock(&self.slot.state);
        if matches!(*state, Slot::Preparing(_)) {
            *state = Slot::Empty;
        }
    }
}

impl JobSlot {
    /// 새 작업을 준비하려고 자리를 잡는다. 다른 작업이 열려 있거나 준비 중이면 거절한다.
    pub fn reserve(self: &Arc<Self>, what: &str) -> Result<Reservation, String> {
        let mut state = lock(&self.state);
        match &*state {
            Slot::Empty => {
                *state = Slot::Preparing(what.to_string());
                Ok(Reservation {
                    slot: Arc::clone(self),
                    committed: false,
                    site_revision: None,
                    device_run: None,
                })
            }
            Slot::Preparing(other) => Err(format!(
                "다른 작업({other})을 준비하는 중입니다. 끝난 뒤 다시 시도하세요."
            )),
            Slot::Open(job) => Err(format!(
                "이미 열려 있는 작업이 있습니다: {}. 그 작업을 끝내고 닫은 뒤 새로 시작하세요.",
                job.label
            )),
        }
    }

    /// 장소 프로필 편집을 막아야 하는 이유(작업이 준비 중이거나 열려 있으면). 없으면 `Ok`.
    pub fn ensure_no_job_for_edit(&self) -> Result<(), String> {
        match &*lock(&self.state) {
            Slot::Empty => Ok(()),
            Slot::Preparing(what) => Err(format!(
                "탈리 작업({what})을 준비하는 중이라 장소 프로필을 바꿀 수 없습니다. 끝난 뒤 다시 하세요."
            )),
            Slot::Open(job) => Err(format!(
                "탈리 작업({})이 열려 있는 동안에는 장소 프로필을 바꿀 수 없습니다. 작업을 끝내고 닫은 뒤 하세요.",
                job.label
            )),
        }
    }

    /// 열려 있는 작업.
    pub fn current(&self) -> Option<Arc<Job>> {
        match &*lock(&self.state) {
            Slot::Open(job) => Some(Arc::clone(job)),
            _ => None,
        }
    }

    /// 열려 있는 작업을 꺼내면서 같은 자리 잠금 안에서 '보내는 중'을 잡는다. 꺼낸 뒤 '보내는 중'을 잡기 전에
    /// 작업이 닫혀, 닫힌 작업이 보내는 일이 없다([`JobSlot::close`]는 같은 잠금 안에서 보내는 중이면 닫지 않는다).
    pub fn begin_current(&self) -> Result<(Arc<Job>, OwnedBusy), String> {
        let state = lock(&self.state);
        let Slot::Open(job) = &*state else {
            return Err("열려 있는 작업이 없습니다. 처음부터 다시 시작하세요.".to_string());
        };
        job.busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| {
                "이미 탈리로 설정을 보내는 중입니다. 끝날 때까지 기다리세요.".to_string()
            })?;
        Ok((Arc::clone(job), OwnedBusy(Arc::clone(job))))
    }

    /// 열려 있는 작업. 없으면 사용자 문구의 오류.
    pub fn require(&self) -> Result<Arc<Job>, String> {
        self.current()
            .ok_or_else(|| "열려 있는 작업이 없습니다. 처음부터 다시 시작하세요.".to_string())
    }

    /// 작업을 닫아 자리를 비운다. 보내는 중이면 닫지 않는다.
    ///
    /// 닫아도 백업 파일은 남는다. 이미 보낸 탈리는 백업 목록에서 되돌릴 수 있다.
    pub fn close(&self) -> Result<(), String> {
        let mut state = lock(&self.state);
        if let Slot::Open(job) = &*state {
            if job.is_busy() {
                return Err(
                    "탈리로 설정을 보내는 중에는 닫을 수 없습니다. 끝날 때까지 기다리세요."
                        .to_string(),
                );
            }
        }
        if matches!(*state, Slot::Open(_)) {
            *state = Slot::Empty;
        }
        Ok(())
    }
}

/// 일괄 전송 실행 번호와 실행 번호별 멈춤 요청.
#[derive(Debug, Default)]
struct RestRun {
    current: Option<u64>,
    /// 멈춤을 요청받은 실행 번호들(아직 끝나지 않은 실행, 또는 곧 시작할 실행).
    stops: std::collections::BTreeSet<u64>,
    /// 끝난 실행 번호(최근 것만). 끝난 실행의 늦은 멈춤 요청은 기록하지 않는다.
    finished: std::collections::VecDeque<u64>,
}

/// 기억해 둘 끝난 실행·대기 멈춤 수(화면이 실행마다 새 번호를 쓰므로 몇 개면 충분하다).
const REST_MEMORY: usize = 16;

/// 일괄 전송 루프. 대기 중인 탈리를 순서대로 `send`로 한 대씩 보낸다(`send`가 보내기 직전 검사를 한다).
///
/// - 다음 탈리를 보내기 전마다 `stop()`을 본다(멈추면 남은 탈리는 대기로 둔다). `pace`가 있으면(시뮬레이터
///   화면 확인용) 탈리마다 그만큼 기다린 **뒤에** 멈춤을 본다.
/// - 한 대의 결과가 목적지 거부(`Failed { DestinationRejected }`)면 거기서 멈추고 그 이유를 돌려준다(목적지가
///   무효가 됐으니 남은 탈리도 같은 주소로 보내면 안 된다). 그 밖의 실패는 다음 탈리로 넘어간다.
pub async fn run_rest<F, Fut>(
    count: usize,
    pending: impl Fn(usize) -> bool,
    stop: impl Fn() -> bool,
    pace: Option<std::time::Duration>,
    mut send: F,
) -> Result<(), String>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<tallybridge_tally_config::TallyMoveState, String>>,
{
    for index in 0..count {
        if !pending(index) {
            continue;
        }
        if let Some(pace) = pace {
            tokio::time::sleep(pace).await;
        }
        if stop() {
            tracing::info!("일괄 이동을 중간에 멈췄습니다");
            break;
        }
        let state = send(index).await?;
        if let tallybridge_tally_config::MoveStatus::Failed {
            reason: tallybridge_tally_config::FailureReason::DestinationRejected { detail },
            ..
        } = &state.status
        {
            return Err(detail.clone());
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn state(
        status: tallybridge_tally_config::MoveStatus,
    ) -> tallybridge_tally_config::TallyMoveState {
        tallybridge_tally_config::TallyMoveState {
            index: 0,
            address: std::net::Ipv4Addr::new(192, 168, 0, 51),
            tally_no: Some(1),
            tally_name: None,
            new_ip: None,
            status,
        }
    }

    #[tokio::test]
    async fn r10_02_rest_stops_at_a_destination_rejection_and_leaves_the_rest_pending() {
        // 보내기 직전 고리가 실제로 거부하면(세션은 Ok 안에 Failed{DestinationRejected}를 돌려준다) 일괄 전송은
        // 거기서 멈추고 남은 탈리는 보내지 않는다.
        let sent = std::sync::Mutex::new(Vec::new());
        let outcome = run_rest(
            3,
            |_| true,
            || false,
            None,
            |index| {
                sent.lock().unwrap().push(index);
                async move {
                    Ok(state(if index == 0 {
                        tallybridge_tally_config::MoveStatus::Failed {
                            reason: tallybridge_tally_config::FailureReason::DestinationRejected {
                                detail: "중계 PC 주소가 바뀌었습니다".into(),
                            },
                            request_sent: false,
                        }
                    } else {
                        tallybridge_tally_config::MoveStatus::Pending
                    }))
                }
            },
        )
        .await;
        assert!(outcome.unwrap_err().contains("바뀌었습니다"));
        assert_eq!(
            *sent.lock().unwrap(),
            vec![0],
            "거부 뒤 남은 탈리는 보내지 않는다"
        );
    }

    #[test]
    fn r11_02_stop_end_resend_does_not_cancel_the_next_run() {
        // 멈춤 → 그 실행이 끝남 → 같은 멈춤 요청이 늦게 한 번 더 옴 → 다시 보내기: 새 실행은 멈추지 않는다.
        let (body, _dir) = empty_session("stop-split");
        let slot = Arc::new(JobSlot::default());
        let job = slot.reserve("이 PC로 연결").unwrap().commit(
            PlanKind::Relink,
            "시험".into(),
            None,
            body,
        );
        job.begin_rest(1);
        job.request_stop(1);
        assert!(job.stop_pending(1));
        job.finish_rest(1);
        job.request_stop(1);
        job.begin_rest(2);
        assert!(
            !job.stop_pending(2),
            "처리한(끝난 실행의) 멈춤이 다음 실행을 멈추면 안 된다"
        );
        assert_eq!(job.view().rest_run, Some(2));
        job.finish_rest(2);
        assert_eq!(job.view().rest_run, None);
    }

    #[tokio::test]
    async fn r12_01_a_stop_during_the_pace_prevents_the_next_send() {
        // 멈춤은 탈리마다 기다린 뒤에 본다: 기다리는 사이 누른 멈추기로 그 탈리를 보내지 않는다.
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let stop = stop.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            });
        }
        let sent = std::sync::Mutex::new(Vec::new());
        run_rest(
            2,
            |_| true,
            || stop.load(std::sync::atomic::Ordering::SeqCst),
            Some(std::time::Duration::from_millis(120)),
            |index| {
                sent.lock().unwrap().push(index);
                async move { Ok(state(tallybridge_tally_config::MoveStatus::Pending)) }
            },
        )
        .await
        .unwrap();
        assert!(sent.lock().unwrap().is_empty());
    }

    #[test]
    fn r12_02_a_late_stop_of_a_finished_run_does_not_clear_the_current_stop() {
        // 실행 2 진행 중 stop(2)를 받은 뒤, 끝난 실행 1의 늦은 중복 stop(1)이 와도 실행 2는 멈춘다.
        let (body, _dir) = empty_session("stop-late");
        let slot = Arc::new(JobSlot::default());
        let job = slot.reserve("이 PC로 연결").unwrap().commit(
            PlanKind::Relink,
            "시험".into(),
            None,
            body,
        );
        job.begin_rest(1);
        job.finish_rest(1);
        job.begin_rest(2);
        job.request_stop(2);
        job.request_stop(1);
        assert!(job.stop_pending(2), "현재 실행의 멈춤이 지워지면 안 된다");
        // 시작 전 선행 멈춤도 보존한다.
        job.finish_rest(2);
        job.request_stop(3);
        job.request_stop(1);
        job.begin_rest(3);
        assert!(job.stop_pending(3));
    }

    #[test]
    fn r10_03_a_stop_requested_before_the_loop_starts_is_kept() {
        // 화면이 '나머지 보내기'를 누른 직후(서버가 일괄 전송 루프를 시작하기 전) 받은 멈춤 요청은 지워지지 않는다.
        let (body, _dir) = empty_session("stop-gen");
        let slot = Arc::new(JobSlot::default());
        let job = slot.reserve("이 PC로 연결").unwrap().commit(
            PlanKind::Relink,
            "시험".into(),
            None,
            body,
        );
        job.request_stop(7);
        job.begin_rest(7);
        assert!(job.stop_pending(7), "이미 받은 멈춤 요청");
        job.finish_rest(7);
        job.begin_rest(8);
        assert!(
            !job.stop_pending(8),
            "끝난 실행의 멈춤 요청은 다음 실행에 남지 않는다"
        );
    }
    use crate::fsutil::testing::temp_dir;
    use tallybridge_tally_config::{
        Addressing, BackupPasswordPolicy, BackupStore, Mover, MoverOptions, SiteProfile, TallyHttp,
        ValidationOptions,
    };

    fn empty_session(tag: &str) -> (JobBody, std::path::PathBuf) {
        let dir = temp_dir(tag);
        let mover = Mover::new(
            TallyHttp::default(),
            BackupStore::new(dir.join("backups"), BackupPasswordPolicy::Omit),
            MoverOptions::default(),
        );
        let profile = SiteProfile {
            name: "렉케이스".into(),
            wifi_ssid: "RackCase-AP".into(),
            wifi_password: None,
            open_network: true,
            relay_ip: Ipv4Addr::new(192, 168, 50, 10),
            addressing: Addressing::Dhcp,
            address_check: None,
        };
        let plan = MovePlan::for_move(&profile, Vec::new(), &ValidationOptions::default());
        let entries = EntryView::from_plan_entries(&plan);
        (
            JobBody::Session {
                session: mover.start(plan),
                entries,
            },
            dir,
        )
    }

    #[test]
    fn only_one_job_at_a_time() {
        let slot = Arc::new(JobSlot::default());
        let first = slot.reserve("장소 이동").unwrap();
        // 준비 중에도 두 번째는 들어오지 못한다.
        let error = slot.reserve("되돌리기").err().unwrap();
        assert!(error.contains("장소 이동"), "{error}");
        assert!(slot.current().is_none());

        let (body, dir) = empty_session("jobs-one");
        let job = first.commit(
            PlanKind::Move,
            "렉케이스".into(),
            Some("렉케이스".into()),
            body,
        );
        assert_eq!(job.view().label, "렉케이스");
        let error = slot.reserve("되돌리기").err().unwrap();
        assert!(error.contains("이미 열려 있는 작업"), "{error}");

        slot.close().unwrap();
        assert!(slot.current().is_none());
        assert!(slot.reserve("되돌리기").is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dropped_reservation_frees_the_slot() {
        let slot = Arc::new(JobSlot::default());
        drop(slot.reserve("장소 이동").unwrap());
        assert!(slot.reserve("장소 이동").is_ok());
    }

    #[test]
    fn busy_job_cannot_be_closed_or_sent_twice() {
        let slot = Arc::new(JobSlot::default());
        let (body, dir) = empty_session("jobs-busy");
        let job = slot.reserve("장소 이동").unwrap().commit(
            PlanKind::Move,
            "렉케이스".into(),
            None,
            body,
        );
        let (_, guard) = slot.begin_current().unwrap();
        assert!(job.view().busy);
        assert!(slot.begin_current().is_err());
        assert!(slot.close().unwrap_err().contains("보내는 중"));
        assert!(slot.current().is_some());
        drop(guard);
        assert!(!job.view().busy);
        slot.close().unwrap();
        // 빈 자리를 닫아도 오류가 아니다.
        slot.close().unwrap();
        assert!(slot.require().is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn begin_current_and_close_never_interleave() {
        // 보내는 중을 잡은 작업은 닫히지 않고, 닫힌 뒤에는 보내는 중을 잡을 작업이 없다.
        let slot = Arc::new(JobSlot::default());
        assert!(slot.begin_current().is_err());
        let (body, dir) = empty_session("jobs-owned");
        slot.reserve("밝기·번호 바꾸기").unwrap().commit(
            PlanKind::DeviceEdit,
            "밝기".into(),
            None,
            body,
        );
        let (job, busy) = slot.begin_current().unwrap();
        assert!(job.is_busy());
        assert!(slot.begin_current().is_err(), "두 번 잡지 않는다");
        assert!(slot.close().is_err(), "보내는 중에는 닫지 않는다");
        drop(busy);
        slot.close().unwrap();
        assert!(slot.begin_current().is_err(), "닫힌 작업은 보내지 않는다");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn job_kind_guards() {
        let slot = Arc::new(JobSlot::default());
        let (body, dir) = empty_session("jobs-kind");
        let job = slot.reserve("장소 이동").unwrap().commit(
            PlanKind::Move,
            "렉케이스".into(),
            None,
            body,
        );
        assert!(job.session().is_ok());
        assert!(job.recovery().is_err());
        let view = job.view();
        assert_eq!(view.trial_index, None);
        assert!(!view.trial_confirmed);
        assert!(view.backup_id.is_some());
        assert!(view.recovery.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
