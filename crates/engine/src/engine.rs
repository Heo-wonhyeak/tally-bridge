//! 엔진 본체와 UI용 공개 API.
//!
//! [`Engine::start`]가 전용 tokio 런타임(별도 스레드)을 만들고 그 안에서 ATEM 클라이언트,
//! 탈리 서버, 검색, 네트워크 감시를 돌린다. UI 스레드가 멈춰도 중계는 계속된다.
//! [`EngineHandle`]의 메서드는 모두 짧게 끝나는 동기 함수라 Tauri 명령에서 바로 부를 수 있다.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::runtime::Runtime;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{debug, error, info, warn};

use crate::addrwatch::{self, WatchCtx, WatchShared, MAX_WATCHED};
use crate::atem_client::{self, AtemShared, ClientCtx, TargetSpec};
use crate::config::{self, normalize_table, profile_key, Config};
use crate::defaults::{
    clamp_diag_count, clamp_diag_interval_ms, clamp_signal_poll_secs, Timings,
    DEFAULT_ADDRESS_WATCH_INTERVAL, DEFAULT_MODE, LINK_MIN_PEER_PROTO, LINK_PORT,
    LINK_PROTO_VERSION, MAX_TALLY_CLIENTS, SIGNAL_POLL_GAP, TALLY_PORT, TALLY_SLOTS,
    TALLY_WEB_PORT,
};
use crate::discovery::{self, DiscoveryShared};
use crate::link::{self, LinkIdentity, LinkShared, LinkSpec};
use crate::mixer::{identity_table, run_test_timer, MapTable, Mixer};
use crate::model::{
    AddressWatchStatus, AtemState, AtemStatus, AtemTarget, Command, CommandOutcome, DiagRefusal,
    DiagStarted, DiscoveryStatus, Event, IdentifyRefusal, IdentifyStarted, IdentifyStatus,
    LinkStatus, LinkTarget, MappingStatus, Mode, NetworkStatus, ProfileMatch, ProfileSummary,
    ServerStatus, Snapshot, TallyClientStatus, TallyDeviceStatus, TallyPick, TargetOrigin,
};
use crate::netwatch::{self, NetShared};
use crate::overlay::Slot;
use crate::signal::{self, SignalCtx, SignalShared};
use crate::tally_server::{self, BindSpec, ServerCtx, ServerShared};
use crate::util::{age_ms, lock, unix_ms_now, Clock};

/// 이벤트 채널 크기. 넘치면 느린 수신자는 `Lagged`를 받고 스냅샷을 다시 읽으면 된다.
const EVENT_CAPACITY: usize = 512;

/// 엔진 시작 옵션.
#[derive(Clone)]
pub struct EngineOptions {
    /// 설정을 둘 폴더. `None`이면 OS별 앱 데이터 폴더.
    pub data_dir: Option<PathBuf>,
    /// 설정을 파일로 읽고 쓸지(시험에서는 끈다).
    pub persist: bool,
    /// 탈리 서버 포트.
    pub tally_port: u16,
    /// 탈리 세션 최대 수.
    pub max_tally_clients: usize,
    /// 타이밍.
    pub timings: Timings,
    /// mDNS 검색을 돌릴지.
    pub discovery: bool,
    /// 로컬 IP 감시를 돌릴지.
    pub netwatch: bool,
    /// 탈리 번호를 읽을 웹 포트. `None`이면 읽지 않는다.
    pub tally_probe_port: Option<u16>,
    /// 같은 IP에서 새 Hello가 오면 그 IP의 옛 세션을 바로 버리고 새 세션으로 바꾼다(기본 켬).
    ///
    /// 탈리는 다시 접속할 때마다 포트를 바꾸므로, 켜 두면 옛 세션이 5초 동안 자리를 차지하지
    /// 않는다. 한 IP 뒤에 탈리가 여러 대 있는 환경(NAT, 한 PC에서 여러 대를 흉내 내는
    /// 시뮬레이터)에서는 서로를 밀어내므로 꺼야 한다.
    pub replace_same_ip_sessions: bool,
    /// 엔진 런타임의 작업 스레드 수.
    pub worker_threads: usize,
    /// 탈리 주소 감시의 한 바퀴 사이 간격.
    pub address_watch_interval: Duration,
    /// 탈리 주소 감시에 쓸 주소 확인 함수. `None`이면 실제 `ping`·`arp`를 쓴다
    /// ([`crate::netprobe::system_checker`]). 시뮬레이터·시험에서 바꿔 끼운다.
    pub address_checker: Option<crate::netprobe::AddressChecker>,
    /// 주소 감시에서 응답한 기기가 탈리인지 그 주소의 탈리 설정 페이지를 읽어 가릴지(기본 켬).
    /// 시뮬레이터처럼 가짜 확인 함수를 쓸 때는 꺼서 실제 주소로 연결을 시도하지 않게 한다.
    pub address_watch_page_check: bool,
    /// 탈리 웹 요청 잠금. 엔진의 번호·신호 읽기와 주소 감시가 쓴다. 탈리 장소 이동처럼 같은 탈리에
    /// 요청하는 곳이 따로 있으면 같은 목록을 넘겨, 같은 탈리로 두 요청이 동시에 나가지 않게 한다.
    pub tally_locks: crate::probe::TallyLocks,
    /// 두 대 연동 포트(보내는 쪽이 받는다, UDP). `None`이면 열지 않는다(보내는 쪽이 될 수 없다).
    pub link_port: Option<u16>,
    /// 연동 상대 화면에 보일 이 PC 이름. `None`이면 OS의 컴퓨터 이름.
    pub link_name: Option<String>,
    /// 연동 프로토콜 버전. 버전 불일치 시험에서만 바꾼다.
    pub link_proto_version: u16,
    /// 받아 주는 상대 연동 프로토콜 버전의 하한. 시험에서만 바꾼다.
    pub link_min_peer_proto: u16,
    /// 연동 상대에게 알릴 앱 버전. 버전 불일치 시험에서만 바꾼다.
    pub link_app_version: String,
    /// '이 PC에서 보내기'를 시작할 때 이 값으로 정한다(저장하지 않는다). `None`이면 설정 파일 값
    /// (기본 꺼짐). 시뮬레이터·시험에서 쓴다.
    pub link_send: Option<bool>,
    /// 받기 주소 제한. `Some`이면 이 함수가 허락한 주소에서만 받는다(시작할 때 저장된 출처를 되살릴
    /// 때도 같다). 시뮬레이터 모드에서 이 PC 밖으로 보내지 않게 할 때 쓴다.
    pub link_target_allowed: Option<LinkTargetGuard>,
    /// 시뮬레이터 전용: 받는 쪽 무응답 안내에서 "이 PC 네트워크가 아님"으로 볼 주소. 실제로는 이 PC
    /// 주소를 넣어 밖으로 나가지 않으면서 '다른 건물 랜 주소' 안내를 확인하는 데 쓴다.
    pub link_foreign_addrs: Vec<Ipv4Addr>,
    /// 시뮬레이터·시험 전용: mDNS 검색을 끈 채(`discovery: false`) 검색 후보 목록을 이 값으로 채운다. 아무 데도
    /// 접속하거나 묻지 않는다(자동 연결은 검색 태스크에서만 돌므로 켜지지 않는다). "이 PC에서 ATEM이 보인다"는
    /// 조합(B1: 받는 PC 쪽에만 ATEM)을 만들 때 쓴다.
    pub discovery_seed: Vec<crate::model::AtemCandidate>,
}

/// 받기 주소를 허락할지 정하는 함수.
pub type LinkTargetGuard = Arc<dyn Fn(Ipv4Addr) -> bool + Send + Sync>;

impl std::fmt::Debug for EngineOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineOptions")
            .field("data_dir", &self.data_dir)
            .field("persist", &self.persist)
            .field("tally_port", &self.tally_port)
            .field("max_tally_clients", &self.max_tally_clients)
            .field("timings", &self.timings)
            .field("discovery", &self.discovery)
            .field("netwatch", &self.netwatch)
            .field("tally_probe_port", &self.tally_probe_port)
            .field("replace_same_ip_sessions", &self.replace_same_ip_sessions)
            .field("worker_threads", &self.worker_threads)
            .field("address_watch_interval", &self.address_watch_interval)
            .field("address_checker", &self.address_checker.is_some())
            .field("address_watch_page_check", &self.address_watch_page_check)
            .field("tally_locks", &self.tally_locks)
            .field("link_port", &self.link_port)
            .field("link_name", &self.link_name)
            .field("link_proto_version", &self.link_proto_version)
            .field("link_min_peer_proto", &self.link_min_peer_proto)
            .field("link_app_version", &self.link_app_version)
            .field("link_send", &self.link_send)
            .field("link_target_allowed", &self.link_target_allowed.is_some())
            .field("link_foreign_addrs", &self.link_foreign_addrs)
            .field("discovery_seed", &self.discovery_seed)
            .finish()
    }
}

impl Default for EngineOptions {
    fn default() -> Self {
        EngineOptions {
            data_dir: None,
            persist: true,
            tally_port: TALLY_PORT,
            max_tally_clients: MAX_TALLY_CLIENTS,
            timings: Timings::default(),
            discovery: true,
            netwatch: true,
            tally_probe_port: Some(TALLY_WEB_PORT),
            replace_same_ip_sessions: true,
            worker_threads: 2,
            address_watch_interval: DEFAULT_ADDRESS_WATCH_INTERVAL,
            address_checker: None,
            address_watch_page_check: true,
            tally_locks: crate::probe::TallyLocks::new(),
            link_port: Some(LINK_PORT),
            link_name: None,
            link_proto_version: LINK_PROTO_VERSION,
            link_min_peer_proto: LINK_MIN_PEER_PROTO,
            link_app_version: env!("CARGO_PKG_VERSION").to_string(),
            link_send: None,
            link_target_allowed: None,
            link_foreign_addrs: Vec::new(),
            discovery_seed: Vec::new(),
        }
    }
}

/// 명령 실패 이유.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    /// 주소 형식이 틀렸다.
    #[error("ATEM 주소를 해석할 수 없습니다: \"{0}\" (예: 192.168.10.240)")]
    InvalidAddress(String),
    /// 매핑 값이 틀렸다.
    #[error("{0}")]
    InvalidMapping(String),
    /// 매핑을 적용할 장비를 모른다.
    #[error("연결된 ATEM이 없어 매핑을 적용할 장비를 알 수 없습니다.")]
    NoActiveDevice,
    /// 그런 프로필이 없다.
    #[error("저장된 프로필이 없습니다: {0}")]
    UnknownProfile(String),
    /// 엔진을 띄우지 못했다.
    #[error("엔진을 시작하지 못했습니다: {0}")]
    Start(String),
    /// 엔진이 내려가는 중이거나 이미 내려갔다.
    #[error("엔진이 종료 중이라 명령을 받을 수 없습니다.")]
    ShuttingDown,
    /// 보내는 PC 주소 형식이 틀렸다.
    #[error("{0}")]
    InvalidLinkAddress(String),
    /// 자기 자신(이 PC)의 주소를 넣었다.
    #[error("{0}은(는) 이 PC 자신의 주소입니다. 보내는 PC(ATEM이 연결된 PC)의 주소를 넣으세요.")]
    LinkSelfAddress(String),
    /// 넣은 주소가 검색된 ATEM이다.
    #[error("{ip}은(는) ATEM({name})입니다. ATEM이 이 PC와 같은 네트워크에 있으면 메인의 'IP 주소로 직접 연결'에 {ip}를 넣어 ATEM에 직접 연결하세요. ATEM이 다른 건물에 있으면 ATEM 옆 PC의 TallyBridge에서 보내고, 여기에는 그 PC의 주소(Tailscale 100.x)를 넣습니다.")]
    LinkLooksLikeAtem {
        /// ATEM 이름.
        name: String,
        /// 주소.
        ip: String,
    },
    /// 확인창을 연 뒤 출처·설정이 바뀌어 그 확인으로는 실행하지 않았다.
    #[error(
        "확인한 뒤 연결 상태가 바뀌어 실행하지 않았습니다. 바뀐 상태를 확인하고 다시 시도하세요."
    )]
    StaleConfirm,
    /// 이 PC가 그 PC에 보내고 있다(서로 받기).
    #[error("이 PC가 지금 {0}에 보내고 있어 그 PC에서 받을 수 없습니다(서로 받기). ATEM이 연결된 PC가 보내는 쪽, 탈리가 붙은 PC가 받는 쪽입니다.")]
    LinkLoop(String),
    /// 받는 중에는 매핑을 바꿀 수 없다.
    #[error("다른 TallyBridge에서 받는 중이라 번호 매핑을 바꿀 수 없습니다. 매핑은 보내는 PC(ATEM이 연결된 PC)에서 한 번만 적용합니다.")]
    MappingLocked,
    /// 그런 받는 PC가 없다.
    #[error("붙어 있는 받는 PC가 아닙니다: {0}")]
    UnknownLinkReceiver(String),
    /// 이 실행에서는 그 주소에서 받을 수 없다(시뮬레이터 모드는 이 PC 주소로만).
    #[error("시뮬레이터 모드에서는 이 PC의 주소로만 받습니다. {0} 은(는) 이 PC 주소가 아닙니다.")]
    LinkTargetNotAllowed(String),
    /// '불 켜 보기'를 시작하지 않았다.
    #[error("{0}")]
    Identify(IdentifyRefusal),
    /// '색 진단'을 시작하지 않았다.
    #[error("{0}")]
    Diag(DiagRefusal),
    /// 탈리 목록에 없는 주소다(접속한 적이 없거나 기록이 지워졌다). 번호 변경 알림을 받지 않았다.
    #[error("{0}은(는) 탈리 목록에 없는 주소라 번호 변경 알림을 받지 못했습니다. 탈리가 접속한 뒤 다시 알리세요.")]
    UnknownTally(Ipv4Addr),
}

/// 시험 신호를 보낼 탈리 번호를 정하지 못한 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickError {
    NotConnected,
    NumberUnknown,
    NumberOutOfRange,
}

/// 탈리 목록에서 시험 신호를 얹을 번호와, 접속해 있고 그 번호인 탈리 대수를 정한다.
///
/// - IP로 고르면 접속해 있는 그 탈리의 지금 아는 번호를 쓴다. 접속해 있지 않으면 거부, 번호를 아직 모르면 거부.
/// - 번호는 1~40만 받는다(41은 칸이 없다).
fn pick_slot_from(
    devices: &[crate::tally_server::DeviceRow],
    target: TallyPick,
) -> Result<(Slot, u32), PickError> {
    let connected = || devices.iter().filter(|device| device.active_sessions > 0);
    let tally_no = match target {
        TallyPick::Number(tally_no) => tally_no,
        TallyPick::Ip(ip) => connected()
            .find(|device| device.ip == ip)
            .ok_or(PickError::NotConnected)?
            .number
            .tally_no
            .ok_or(PickError::NumberUnknown)?,
    };
    let slot = Slot::new(tally_no).ok_or(PickError::NumberOutOfRange)?;
    Ok((slot, same_number_in(devices, tally_no)))
}

/// 시험 상태에 "지금 접속해 있고 그 번호인 탈리 대수"를 채운다(탈리 목록은 엔진이 안다). `count`는 번호를
/// 받아 그 대수를 돌려준다.
fn fill_same_number(
    identify: &mut IdentifyStatus,
    diag: &mut crate::model::DiagStatus,
    count: impl Fn(u8) -> u32,
) {
    if let Some(active) = identify.active.as_mut() {
        active.same_number = count(active.tally_no);
    }
    if let Some(sweep) = identify.sweep.as_mut() {
        for item in &mut sweep.items {
            item.same_number = count(item.tally_no);
        }
    }
    if let Some(running) = diag.running.as_mut() {
        running.same_number = count(running.tally_no);
    }
}

/// 탈리 목록에서 접속해 있고 번호가 `tally_no`인 탈리 대수.
fn same_number_in(devices: &[crate::tally_server::DeviceRow], tally_no: u8) -> u32 {
    devices
        .iter()
        .filter(|device| device.active_sessions > 0 && device.number.tally_no == Some(tally_no))
        .count() as u32
}

impl From<PickError> for IdentifyRefusal {
    fn from(error: PickError) -> IdentifyRefusal {
        match error {
            PickError::NotConnected => IdentifyRefusal::NotConnected,
            PickError::NumberUnknown => IdentifyRefusal::NumberUnknown,
            PickError::NumberOutOfRange => IdentifyRefusal::NumberOutOfRange,
        }
    }
}

impl From<PickError> for DiagRefusal {
    fn from(error: PickError) -> DiagRefusal {
        match error {
            PickError::NotConnected => DiagRefusal::NotConnected,
            PickError::NumberUnknown => DiagRefusal::NumberUnknown,
            PickError::NumberOutOfRange => DiagRefusal::NumberOutOfRange,
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveDevice {
    key: String,
    product_name: String,
    ip: Ipv4Addr,
    profile_match: ProfileMatch,
    matched_key: Option<String>,
}

struct Inner {
    clock: Clock,
    data_dir: Option<PathBuf>,
    config: Mutex<Config>,
    active: Mutex<Option<ActiveDevice>>,
    mixer: Arc<Mixer>,
    atem: Arc<AtemShared>,
    server: Arc<ServerShared>,
    discovery: Arc<DiscoveryShared>,
    net: Arc<NetShared>,
    signal: Arc<SignalShared>,
    address_watch: Arc<WatchShared>,
    signal_tx: watch::Sender<u32>,
    address_watch_tx: watch::Sender<Arc<Vec<Ipv4Addr>>>,
    address_watch_interval: Duration,
    target_tx: watch::Sender<TargetSpec>,
    bind_tx: watch::Sender<BindSpec>,
    /// 두 대 연동 상태(보내는 쪽 받는 PC 목록, 받는 쪽 출처).
    link: Arc<LinkShared>,
    /// 받는 쪽 지시(다른 TallyBridge 주소).
    link_tx: watch::Sender<LinkSpec>,
    /// 이 PC의 연동 식별 정보.
    link_identity: LinkIdentity,
    /// 연동 포트를 여는지(보내는 쪽이 될 수 있는지).
    link_enabled: bool,
    /// '이 PC에서 보내기'가 켜져 있는지.
    link_send: AtomicBool,
    /// 받기 주소 제한.
    link_guard: Option<LinkTargetGuard>,
    /// 받기 시작 직전의 연결(처음부터 거절되면 되돌린다). (받는 쪽 세대, 예전 연결)
    /// 마지막으로 실제 연결됐던 출처와 그 이름(ATEM 장비 확인 또는 링크 첫 상태). 새 출처가 거절되면 화면이
    /// '이전 출처로 다시 연결' 버튼에 보인다(사용자가 눌러야 연결한다. 저절로 되돌리지 않는다). 저장하지 않는다.
    last_connected: Mutex<Option<(crate::model::SourceRef, String)>>,
    events: broadcast::Sender<Event>,
    save_tx: mpsc::UnboundedSender<()>,
    /// 사용자가 끊기를 누른 뒤에는 다시 연결을 누를 때까지 자동 연결하지 않는다.
    auto_suppressed: AtomicBool,
    /// 종료가 시작됐다. 켜진 뒤에는 새 접속(수동·자동)을 받지 않는다.
    shutting_down: AtomicBool,
    /// 상태를 바꾸는 명령과 장비 식별을 한 번에 하나씩만 처리하게 하는 잠금.
    ///
    /// 손잡이는 복제해 여러 스레드에서 쓸 수 있으므로, "읽고 → 고치고 → 적용"이 다른 명령과
    /// 섞이지 않게 한다. 이 잠금을 쥔 채로는 짧은 메모리 작업만 하고 I/O는 하지 않는다.
    command_lock: Mutex<()>,
    /// 설정 파일 쓰기를 한 번에 하나씩만 하게 하는 잠금(백그라운드 저장과 종료 저장 공통).
    save_lock: Mutex<()>,
    /// 기존 설정 파일을 읽지 못해(옆으로 치우지도 못해) 이번 실행에서는 저장하지 않는다(원본 보호).
    save_blocked: bool,
    max_clients: usize,
    settle: Duration,
}

impl Inner {
    fn request_save(&self) {
        let _ = self.save_tx.send(());
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    /// 다른 TallyBridge에서 받는 중인지(받기를 정해 둔 상태, 연결 여부와 무관).
    /// 지금 장비 키(장비별 화면 설정을 저장하는 키): 받는 중이면 보내는 PC가 알린 장비, 아니면 이 PC가 확인한 장비.
    fn device_key(&self) -> Option<String> {
        if self.receiving() {
            return lock(&self.link.inner)
                .source
                .as_ref()
                .and_then(|row| row.data.as_ref())
                .and_then(|data| data.profile_key.clone());
        }
        lock(&self.active).as_ref().map(|active| active.key.clone())
    }

    /// 지금 출처(엔진의 대상 기준). 확인창이 연 때의 출처와 비교한다.
    fn current_source(&self) -> crate::model::SourceRef {
        use crate::model::SourceRef;
        if let Some(target) = self.link_tx.borrow().target {
            return SourceRef::Link {
                ip: target.ip,
                port: target.port,
            };
        }
        match self.target_tx.borrow().target {
            Some(target) => SourceRef::Atem {
                ip: target.ip,
                port: target.port,
            },
            None => SourceRef::None,
        }
    }

    fn receiving(&self) -> bool {
        self.link_tx.borrow().target.is_some()
    }

    /// 받는 쪽 출처를 바꾼다(`None` = 받지 않음). `command_lock`을 쥔 채 부른다. 새 세대를 돌려준다.
    ///
    /// - `stopped`: 멈춘 채로 둔다(사용자가 다시 받기를 누를 때까지 붙지 않는다).
    /// - `retry_token`: 사용자가 누른 '받기 시작'·'다시 받기'의 1회용 번호(0 = 사용자 요청 아님).
    fn set_link(
        &self,
        target: Option<LinkTarget>,
        stopped: Option<crate::model::LinkProblemCode>,
        retry_token: u64,
    ) -> u64 {
        if target.is_some() && self.is_shutting_down() {
            return self.link_tx.borrow().generation;
        }
        if target.is_none() && !self.receiving() {
            return self.link_tx.borrow().generation;
        }
        let generation = self.link_tx.borrow().generation.wrapping_add(1);
        // 출처가 바뀌는 순간 예전 출처의 불이 남지 않게 먼저 끄고, 믹서가 새 세대의 플래그만 받게 한다
        // (예전 출처의 늦은 패킷은 믹서가 같은 잠금 안에서 버린다).
        self.mixer.set_from_link(target.is_some(), generation);
        self.link_tx.send_modify(|spec| {
            spec.target = target;
            spec.stopped = target.and(stopped);
            spec.retry_token = if target.is_some() { retry_token } else { 0 };
            spec.generation = generation;
        });
        self.emit(Event::LinkChanged);
        generation
    }

    /// 받는 쪽이 알린 일을 처리한다.
    fn link_event(&self, event: link::client::ClientEvent) {
        use link::client::ClientEvent;
        let _command = lock(&self.command_lock);
        let current = self.link_tx.borrow().generation;
        match event {
            ClientEvent::Connected { generation } => {
                if generation == current {
                    // 이 출처에서 받기 시작했다. '이전 출처로 다시 연결'에 보일 마지막으로 연결됐던 출처다.
                    if let Some(target) = self.link_tx.borrow().target {
                        let label = lock(&self.link.inner)
                            .source
                            .as_ref()
                            .and_then(|row| row.peer.as_ref().map(|peer| peer.name.clone()))
                            .unwrap_or_else(|| format!("TallyBridge {}", target.ip));
                        *lock(&self.last_connected) = Some((
                            crate::model::SourceRef::Link {
                                ip: target.ip,
                                port: target.port,
                            },
                            label,
                        ));
                    }
                }
            }
            ClientEvent::Stopped {
                generation,
                problem,
            } => {
                if generation != current || !self.receiving() {
                    return;
                }
                // 보내는 쪽이 끊었다. 재시작 뒤에도 사용자가 다시 받기를 누를 때까지 붙지 않는다.
                lock(&self.config).link_stopped = Some(problem.code);
                self.request_save();
            }
        }
    }

    /// 이 주소가 이 PC가 아는 ATEM이면 그 이름(검색 후보, 예전에 연결한 장비).
    fn known_atem(&self, ip: Ipv4Addr) -> Option<String> {
        if let Some(candidate) = lock(&self.discovery.inner)
            .candidates
            .iter()
            .find(|c| c.ip == ip)
        {
            return Some(candidate.name.clone());
        }
        let config = lock(&self.config);
        config
            .seen_atems
            .iter()
            .find(|seen| seen.ip == ip)
            .map(|seen| seen.product_name.clone())
            .or_else(|| {
                config
                    .profiles
                    .values()
                    .find(|p| p.ip == ip)
                    .map(|p| p.product_name.clone())
            })
    }

    /// 보내는 쪽이 받는 PC에게 알릴 이 PC의 상태.
    #[cfg(test)]
    fn sender_meta(&self) -> link::server::SenderMeta {
        self.sender_state().0
    }

    /// 보내는 쪽이 받는 PC에게 보낼 상태와 탈리 출력 플래그. 출력·입력별 상태·모드·매핑은 믹서에서 한
    /// 잠금으로 함께 읽는다(서로 다른 시점의 값이 한 상태 패킷에 섞이지 않게).
    fn sender_state(&self) -> (link::server::SenderMeta, crate::mixer::Frame) {
        let (atem_state, has_target, product_name, input_count) = {
            let atem = lock(&self.atem.inner);
            (
                atem.state,
                atem.target.is_some(),
                atem.product_name.clone(),
                atem.input_count,
            )
        };
        let view = self.mixer.link_view(input_count);
        let profile_key = lock(&self.active).as_ref().map(|a| a.key.clone());
        let table = if profile_key.is_some() {
            view.table
        } else {
            identity_table()
        };
        // 탈리 수는 살아 있는 세션 수로 센다(실기에서는 IP 하나 = 탈리 한 대와 같다).
        let sender_tallies: u32 = lock(&self.server.inner)
            .devices
            .iter()
            .map(|d| d.active_sessions)
            .sum();
        let sees_atem = !lock(&self.discovery.inner).candidates.is_empty();
        let (aliases, names_pending, name, source_node) = {
            let link = lock(&self.link.inner);
            // 카메라 이름이 다른 장비(장비 키)의 것이면 보내지 않고 "확인 중"으로 알린다(장비를 막 바꾼 직후).
            let pending = link
                .labels_key
                .as_ref()
                .is_some_and(|key| Some(key) != profile_key.as_ref());
            (
                if pending {
                    Vec::new()
                } else {
                    link.labels
                        .iter()
                        .map(|(slot, name)| (*slot, name.clone()))
                        .collect()
                },
                pending,
                link.name.clone(),
                link.source
                    .as_ref()
                    .and_then(|s| s.peer.as_ref())
                    .map_or(0, |p| p.node),
            )
        };
        let meta = link::server::SenderMeta {
            atem_connected: atem_state == AtemState::Connected,
            has_atem_target: has_target,
            atem_state: Some(atem_state),
            mode: view.mode,
            input_count,
            sender_tallies,
            table,
            product_name,
            profile_key,
            aliases,
            names_pending,
            receiving: self.receiving().then_some(source_node),
            sees_atem,
            name,
            send_enabled: self.link_send.load(Ordering::Relaxed),
            inputs: view.inputs,
        };
        (meta, view.frame)
    }

    /// 받는 쪽이 보내는 쪽에 알릴 이 PC의 탈리 접속 정보.
    fn link_report(&self) -> link::wire::Report {
        let (count, mut numbers, unknown) = {
            let server = lock(&self.server.inner);
            let active: Vec<&crate::tally_server::DeviceRow> = server
                .devices
                .iter()
                .filter(|d| d.active_sessions > 0)
                .collect();
            (
                active.iter().map(|d| d.active_sessions).sum::<u32>(),
                active
                    .iter()
                    .filter_map(|d| d.number.tally_no)
                    .collect::<Vec<u8>>(),
                active
                    .iter()
                    .filter(|d| d.number.tally_no.is_none())
                    .map(|d| d.active_sessions)
                    .sum::<u32>(),
            )
        };
        numbers.sort_unstable();
        numbers.dedup();
        link::wire::Report {
            tally_count: count,
            sees_atem: !lock(&self.discovery.inner).candidates.is_empty(),
            numbers,
            unknown,
        }
    }

    /// 접속 대상을 바꾼다. `command_lock`을 쥔 채 부른다.
    fn set_target(&self, target: Option<AtemTarget>, origin: Option<TargetOrigin>) {
        if target.is_some() && self.is_shutting_down() {
            // 종료 중에는 다시 붙지 않는다(끈 탈리가 다시 켜진 채 남지 않게).
            return;
        }
        if target.is_some() {
            // 한 번에 한 출처만: ATEM에 붙으면 받기는 그만둔다.
            self.set_link(None, None, 0);
        }
        *lock(&self.active) = None;
        // 대상이 바뀌는 순간 예전 장비의 상태로 불이 켜져 있지 않게 먼저 끈다. 대상이 생기면 믹서가 같은 잠금
        // 안에서 '색 진단'을 먼저 끝낸다(이 함수가 돌아온 뒤 게시되는 프레임에 진단 색이 없다).
        self.mixer.set_atem_target(target.is_some());
        self.target_tx.send_modify(|spec| {
            spec.target = target;
            spec.origin = origin;
            spec.generation = spec.generation.wrapping_add(1);
        });
    }

    /// ATEM에서 초기 동기화를 마쳐 송출을 시작했다(연결됨). 이때만 '이전 출처로 다시 연결'에 보일 마지막으로
    /// 연결됐던 출처를 이 ATEM으로 바꾼다(제품명만 보내고 동기화하지 못한 ATEM이 정상 출처를 덮지 않게).
    fn atem_connected(&self, target: AtemTarget) {
        let _command = lock(&self.command_lock);
        if self.target_tx.borrow().target != Some(target) {
            return;
        }
        // 이 ATEM을 식별할 때 기록한 제품명(없으면 클라이언트가 아는 이름).
        let name = lock(&self.active)
            .as_ref()
            .filter(|device| device.ip == target.ip)
            .map(|device| device.product_name.clone())
            .or_else(|| lock(&self.atem.inner).product_name.clone())
            .unwrap_or_else(|| "ATEM".to_string());
        *lock(&self.last_connected) = Some((
            crate::model::SourceRef::Atem {
                ip: target.ip,
                port: target.port,
            },
            format!("{} ({})", name.trim(), target.ip),
        ));
    }

    /// ATEM 제품명을 알았다. 저장된 매핑이 있으면 송출 시작 전에 적용한다.
    fn identified(&self, product_name: &str, target: AtemTarget) {
        // 매핑 변경 명령과 섞이면 방금 저장한 표 대신 예전 표가 적용될 수 있어 같이 직렬화한다.
        let _command = lock(&self.command_lock);
        if self.target_tx.borrow().target != Some(target) {
            return;
        }
        // 복구용 이전 출처는 여기(제품명만 안 때)가 아니라 초기 동기화를 마친 뒤(atem_connected)에 갱신한다.
        let key = profile_key(product_name, target.ip);
        if lock(&self.config).remember_atem(target.ip, product_name) {
            self.request_save();
        }
        let resolution = lock(&self.config).resolve_profile(product_name, target.ip);
        let table = resolution.table;
        self.mixer.set_table(table);
        *lock(&self.active) = Some(ActiveDevice {
            key: key.clone(),
            product_name: product_name.to_string(),
            ip: target.ip,
            profile_match: resolution.matched,
            matched_key: resolution.source_key.clone(),
        });
        match resolution.matched {
            ProfileMatch::Exact => info!(%key, "ATEM 장비 확인, 저장된 매핑 적용"),
            ProfileMatch::ProductName => warn!(
                %key,
                from = resolution.source_key.as_deref().unwrap_or("-"),
                "ATEM의 IP가 저장된 프로필과 달라, 제품명이 같은 프로필의 매핑을 적용함"
            ),
            ProfileMatch::Ambiguous => warn!(
                %key,
                "제품명이 같은 프로필이 여러 개라 매핑을 고르지 않음(항등 매핑으로 시작)"
            ),
            ProfileMatch::None => info!(%key, "ATEM 장비 확인, 저장된 매핑 없음(항등 매핑)"),
        }
        self.emit(Event::AtemIdentified {
            product_name: product_name.to_string(),
            profile_key: key.clone(),
            profile_match: resolution.matched,
            matched_profile_key: resolution.source_key,
        });
        self.emit(Event::MappingChanged {
            profile_key: Some(key),
            table: table.to_vec(),
        });
    }

    /// 프로필이 바뀐 뒤, 연결된 장비에 쓸 매핑을 다시 고른다.
    ///
    /// 송출 중인 표가 바뀌었으면 (장비 키, 새 표)를 돌려준다.
    fn reapply_active(&self) -> Option<(String, MapTable)> {
        let mut active = lock(&self.active);
        let device = active.as_mut()?;
        let resolution = lock(&self.config).resolve_profile(&device.product_name, device.ip);
        device.profile_match = resolution.matched;
        device.matched_key = resolution.source_key;
        if self.mixer.table() == resolution.table {
            return None;
        }
        self.mixer.set_table(resolution.table);
        Some((device.key.clone(), resolution.table))
    }

    /// 검색 후보가 하나뿐이면 자동으로 연결한다.
    fn auto_connect_tick(&self) {
        let _command = lock(&self.command_lock);
        if self.is_shutting_down()
            || self.auto_suppressed.load(Ordering::Relaxed)
            || !lock(&self.config).auto_connect
            || self.receiving()
        {
            // 다른 TallyBridge에서 받는 동안에는 ATEM에 저절로 붙지 않는다(한 번에 한 출처).
            return;
        }
        let candidate = {
            let discovery = lock(&self.discovery.inner);
            if discovery.candidates.len() != 1 || discovery.changed_at.elapsed() < self.settle {
                return;
            }
            AtemTarget {
                ip: discovery.candidates[0].ip,
                port: discovery.candidates[0].port,
            }
        };
        let spec = *self.target_tx.borrow();
        match (spec.target, spec.origin) {
            (None, _) => {
                info!(?candidate, "검색된 ATEM이 하나라 자동 연결");
                self.set_target(Some(candidate), Some(TargetOrigin::Auto));
            }
            (Some(current), Some(TargetOrigin::Auto)) if current != candidate => {
                // 자동으로 고른 대상이 응답하지 않고 다른 후보 하나만 보이면 그쪽으로 옮긴다.
                let state = lock(&self.atem.inner).state;
                if !matches!(state, AtemState::Connected | AtemState::Syncing) {
                    info!(?candidate, "자동 연결 대상이 바뀜");
                    self.set_target(Some(candidate), Some(TargetOrigin::Auto));
                }
            }
            _ => {}
        }
    }

    fn local_addrs_changed(&self, added: &[Ipv4Addr], removed: &[Ipv4Addr]) {
        // 특정 IP에 바인드해 뒀는데 그 주소가 사라지거나 돌아오면 소켓을 다시 연다.
        let bind_ip = self.bind_tx.borrow().ip;
        if !bind_ip.is_unspecified() && (added.contains(&bind_ip) || removed.contains(&bind_ip)) {
            self.bind_tx
                .send_modify(|spec| spec.generation = spec.generation.wrapping_add(1));
        }
    }

    /// 설정을 파일에 쓴다. 백그라운드 저장과 종료 저장이 모두 이 함수 하나를 거친다.
    ///
    /// `save_lock`으로 한 번에 하나만 쓰고, 쓸 내용은 잠금을 얻은 뒤에 복사한다. 그래서 나중에
    /// 쓰는 쪽이 항상 같거나 더 새로운 설정을 쓰고, 먼저 떠 둔 옛 내용이 뒤늦게 덮어쓰는 일이
    /// 없다. 디스크 I/O라 블로킹 스레드에서 부른다.
    fn save_blocking(&self) -> std::io::Result<()> {
        let Some(dir) = self.data_dir.as_ref() else {
            return Ok(());
        };
        if self.save_blocked {
            // 읽지 못한 원본을 기본값으로 덮어쓰지 않는다(시작 경고로 알렸다).
            debug!("설정 저장 잠금 중이라 저장하지 않음");
            return Ok(());
        }
        let _saving = lock(&self.save_lock);
        let config = lock(&self.config).clone();
        config::save_atomic(dir, &config)
    }
}

async fn saver(inner: Arc<Inner>, mut rx: mpsc::UnboundedReceiver<()>) {
    while rx.recv().await.is_some() {
        while rx.try_recv().is_ok() {}
        let worker = inner.clone();
        let result = tokio::task::spawn_blocking(move || worker.save_blocking()).await;
        let message = match result {
            Ok(Ok(())) => {
                debug!("설정 저장됨");
                continue;
            }
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        };
        warn!(%message, "설정 저장 실패");
        inner.emit(Event::ConfigSaveFailed { message });
    }
}

/// 엔진 조작 손잡이. 복제해서 여러 곳에서 써도 된다.
#[derive(Clone)]
pub struct EngineHandle {
    inner: Arc<Inner>,
}

impl EngineHandle {
    /// 이벤트 스트림을 구독한다.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// "IP" 또는 "IP:포트"의 ATEM에 연결한다(수동 입력, 후보 선택 공통). 설정에 기억한다.
    pub fn connect(&self, address: &str) -> Result<AtemTarget, EngineError> {
        let target = AtemTarget::parse(address)
            .ok_or_else(|| EngineError::InvalidAddress(address.trim().to_string()))?;
        self.connect_target(target)?;
        Ok(target)
    }

    /// 주소가 정해진 ATEM에 연결한다. 엔진이 종료 중이면 받지 않는다.
    /// 화면이 보낸 상태 변경 명령을 적용한다. 확인창을 거치는 명령은 확인창이 가리킨 대상(지금 출처·장비·받을
    /// 네트워크·역할)을 함께 보내고, 명령 잠금 안에서 그 대상이 그대로일 때만 실행한다. 바뀌었으면
    /// [`EngineError::StaleConfirm`]으로 거절하고 화면은 바뀐 상태로 다시 확인받는다.
    pub fn apply(
        &self,
        control: crate::model::Control,
    ) -> Result<crate::model::ControlOutcome, EngineError> {
        use crate::model::{Control, ControlOutcome};
        // 잠금 밖에서 해도 되는 형식 검사.
        let link_target = match &control {
            Control::ConnectLink { address, .. } => Some(self.link_target_of(address)?),
            _ => None,
        };
        let atem_target = match &control {
            Control::ConnectAtem { address, .. } => Some(
                AtemTarget::parse(address)
                    .ok_or_else(|| EngineError::InvalidAddress(address.trim().to_string()))?,
            ),
            _ => None,
        };
        let _command = lock(&self.inner.command_lock);
        if self.inner.is_shutting_down() {
            return Err(EngineError::ShuttingDown);
        }
        let same_source = |from| {
            if self.inner.current_source() == from {
                Ok(())
            } else {
                Err(EngineError::StaleConfirm)
            }
        };
        let same_device = |device: &str| {
            if lock(&self.inner.active)
                .as_ref()
                .is_some_and(|active| active.key == device)
            {
                Ok(())
            } else {
                Err(EngineError::StaleConfirm)
            }
        };
        match control {
            Control::ConnectAtem { from, .. } => {
                same_source(from)?;
                let target = atem_target.ok_or(EngineError::StaleConfirm)?;
                self.connect_target_locked(target);
                Ok(ControlOutcome::Atem { target })
            }
            Control::ConnectLink { from, .. } => {
                same_source(from)?;
                let target = link_target.ok_or(EngineError::StaleConfirm)?;
                let outcome = self.connect_link_locked(target)?;
                Ok(ControlOutcome::Link { outcome })
            }
            Control::Disconnect { from } => {
                same_source(from)?;
                self.disconnect_locked();
                Ok(ControlOutcome::Done)
            }
            Control::SetLinkSend { enabled } => {
                self.set_link_send_locked(enabled);
                Ok(ControlOutcome::Done)
            }
            Control::KickReceiver { ip, port, install } => {
                // 연동 서버가 없는 구성이면 처리할 태스크가 없다: 맡기지 않고 바로 알린다.
                if !self.inner.link_enabled {
                    return Err(EngineError::UnknownLinkReceiver(format!("{ip}:{port}")));
                }
                let install = u64::from_str_radix(install.trim(), 16)
                    .map_err(|_| EngineError::UnknownLinkReceiver(format!("{ip}:{port}")))?;
                // 세션을 가진 서버가 처리 시점에 그 PC인지 확인하고 결과를 남긴다(화면은 결과가 올 때까지 처리 중).
                let request = self
                    .inner
                    .link
                    .request_kick(SocketAddrV4::new(ip, port), install);
                Ok(ControlOutcome::KickRequested { request })
            }
            Control::SetMode { mode, receiving } => {
                if self.inner.receiving() != receiving {
                    return Err(EngineError::StaleConfirm);
                }
                self.set_mode_locked(mode);
                Ok(ControlOutcome::Done)
            }
            Control::SetMappingEntry {
                slot,
                input,
                device,
            } => {
                same_device(&device)?;
                self.set_mapping_entry_locked(slot, input)?;
                Ok(ControlOutcome::Done)
            }
            Control::ResetMapping { device } => {
                if self.inner.receiving() {
                    return Err(EngineError::MappingLocked);
                }
                // 확인창이 본 장비가 지금 장비일 때만(그 사이 다른 장비가 활성화됐으면 그 장비의 매핑을 바꾸지 않는다).
                same_device(&device)?;
                self.set_mapping_locked(identity_table(), None)?;
                Ok(ControlOutcome::Done)
            }
            Control::SetBind { ip, from } => {
                if self.inner.bind_tx.borrow().ip != from {
                    return Err(EngineError::StaleConfirm);
                }
                self.set_bind_interface_locked(ip);
                Ok(ControlOutcome::Done)
            }
            Control::SetSignalPoll { seconds } => Ok(ControlOutcome::SignalPoll {
                seconds: self.set_signal_poll_locked(seconds),
            }),
        }
    }

    /// 지금 활성 장비 키가 `device`일 때만 `work`를 명령 잠금 안에서 실행한다(장비별 화면 설정처럼 엔진 밖 상태를
    /// 바꾸는 명령용). `work`는 엔진의 다른 명령(명령 잠금을 잡는 함수)을 부르면 안 된다.
    pub fn with_device<R>(&self, device: &str, work: impl FnOnce() -> R) -> Result<R, EngineError> {
        let _command = lock(&self.inner.command_lock);
        if self.inner.device_key().as_deref() != Some(device) {
            return Err(EngineError::StaleConfirm);
        }
        Ok(work())
    }

    pub fn connect_target(&self, target: AtemTarget) -> Result<(), EngineError> {
        let _command = lock(&self.inner.command_lock);
        if self.inner.is_shutting_down() {
            return Err(EngineError::ShuttingDown);
        }
        self.connect_target_locked(target);
        Ok(())
    }

    /// `command_lock`을 쥔 채 부른다.
    fn connect_target_locked(&self, target: AtemTarget) {
        self.inner.auto_suppressed.store(false, Ordering::Relaxed);
        {
            let mut config = lock(&self.inner.config);
            config.atem_target = Some(target);
            config.link_source = None;
            config.link_stopped = None;
        }
        self.inner
            .set_target(Some(target), Some(TargetOrigin::Manual));
        self.inner.request_save();
    }

    /// ATEM 연결(또는 다른 TallyBridge에서 받기)을 끊는다. 탈리는 모두 꺼지고, 다시 연결하기
    /// 전까지 자동 연결도 하지 않는다.
    pub fn disconnect(&self) {
        let _command = lock(&self.inner.command_lock);
        self.disconnect_locked();
    }

    /// `command_lock`을 쥔 채 부른다.
    fn disconnect_locked(&self) {
        self.inner.auto_suppressed.store(true, Ordering::Relaxed);
        {
            let mut config = lock(&self.inner.config);
            config.atem_target = None;
            config.link_source = None;
            config.link_stopped = None;
        }
        self.inner.set_link(None, None, 0);
        self.inner.set_target(None, None);
        self.inner.request_save();
    }

    /// 다른 TallyBridge(보내는 쪽)에서 받는다. `address`는 "IP" 또는 "IP:포트"(기본 9911).
    ///
    /// ATEM 연결은 끊는다(한 번에 한 출처). 받는 동안 이 PC는 받은 탈리 플래그를 매핑 없이 그대로
    /// 자기 탈리에게 보낸다. 다음 실행 때도 다시 받는다.
    ///
    /// 바로 거절하는 경우: 형식이 틀림, 9910, 이 PC 자신의 연동 주소, 이 PC가 지금 그 PC에 보내는
    /// 중(서로 받기), 검색된 ATEM의 주소.
    pub fn connect_link(&self, address: &str) -> Result<LinkTarget, EngineError> {
        self.connect_link_detailed(address)
            .map(|outcome| outcome.target)
    }

    /// [`Self::connect_link`]과 같고, 같은 출처를 이미 받는 중(또는 확인 중)이라 그대로 두었는지도 돌려준다. 이 판정은
    /// 명령 잠금 안에서 한다(화면 사본으로 판정하면 직전의 다른 선택을 놓친다).
    pub fn connect_link_detailed(
        &self,
        address: &str,
    ) -> Result<crate::model::LinkConnectOutcome, EngineError> {
        let target = self.link_target_of(address)?;
        let _command = lock(&self.inner.command_lock);
        if self.inner.is_shutting_down() {
            return Err(EngineError::ShuttingDown);
        }
        self.connect_link_locked(target)
    }

    /// 받기 주소를 해석한다(잠금 밖에서 해도 되는 형식 검사).
    fn link_target_of(&self, address: &str) -> Result<LinkTarget, EngineError> {
        // 'IP:9910'은 계속 거부한다. 그 주소가 이 PC가 아는 ATEM이면 ATEM 직접 연결로 안내한다.
        if let Ok(addr) = address.trim().parse::<SocketAddrV4>() {
            if addr.port() == atem_proto::ATEM_PORT {
                if let Some(name) = self.inner.known_atem(*addr.ip()) {
                    return Err(EngineError::LinkLooksLikeAtem {
                        name,
                        ip: addr.ip().to_string(),
                    });
                }
            }
        }
        LinkTarget::parse(address).map_err(EngineError::InvalidLinkAddress)
    }

    /// 받기를 시작한다. `command_lock`을 쥔 채 부른다.
    fn connect_link_locked(
        &self,
        target: LinkTarget,
    ) -> Result<crate::model::LinkConnectOutcome, EngineError> {
        let inner = &self.inner;
        if inner
            .link_guard
            .as_ref()
            .is_some_and(|allowed| !allowed(target.ip))
        {
            return Err(EngineError::LinkTargetNotAllowed(target.ip.to_string()));
        }
        if inner.link_enabled {
            let own_port = lock(&inner.link.inner).port;
            let local = target.ip.is_loopback()
                || lock(&inner.net.inner)
                    .addrs
                    .iter()
                    .any(|a| a.ip == target.ip);
            if local && target.port == own_port {
                return Err(EngineError::LinkSelfAddress(target.ip.to_string()));
            }
        }
        let sending_to_it = lock(&inner.link.inner)
            .receivers
            .iter()
            .any(|r| *r.addr.ip() == target.ip && r.ident.link_port == target.port);
        if sending_to_it {
            return Err(EngineError::LinkLoop(target.ip.to_string()));
        }
        if let Some(candidate) = lock(&inner.discovery.inner)
            .candidates
            .iter()
            .find(|c| c.ip == target.ip)
        {
            return Err(EngineError::LinkLooksLikeAtem {
                name: candidate.name.clone(),
                ip: target.ip.to_string(),
            });
        }
        // 지금 정상으로 받는 중(또는 확인 중)인 같은 출처를 다시 제출하면 아무것도 바꾸지 않는다: 새 세션을 열면
        // 출력이 지워져 방송 중 탈리가 꺼진다. 멈춤·거절·끊김·무응답 상태에서 누른 다시 받기만 새 세션을 연다.
        {
            let spec = *inner.link_tx.borrow();
            let active = lock(&inner.link.inner)
                .source
                .as_ref()
                .filter(|row| {
                    row.target == target
                        && matches!(
                            row.state,
                            crate::model::LinkState::Connected
                                | crate::model::LinkState::Connecting
                                | crate::model::LinkState::Handshaking
                        )
                })
                .map(|row| row.state);
            if spec.target == Some(target)
                && spec.stopped.is_none()
                && inner.target_tx.borrow().target.is_none()
                && active.is_some()
            {
                return Ok(crate::model::LinkConnectOutcome {
                    target,
                    kept: true,
                    state: active,
                });
            }
        }
        {
            let mut config = lock(&inner.config);
            config.atem_target = None;
            config.link_source = Some(target);
            config.link_stopped = None;
        }
        inner.auto_suppressed.store(false, Ordering::Relaxed);
        inner.set_target(None, None);
        // 누를 때마다 새 1회용 번호(보내는 쪽이 같은 번호로는 끊은 기록을 두 번 풀지 않는다).
        inner.set_link(Some(target), None, link::random_node());
        inner.request_save();
        Ok(crate::model::LinkConnectOutcome {
            target,
            kept: false,
            state: None,
        })
    }

    /// '이 PC에서 보내기'(보내는 쪽 역할)를 켜거나 끈다. 끄면 붙어 있던 받는 PC는 모두 끊긴다.
    /// 설정에 기억한다.
    pub fn set_link_send(&self, enabled: bool) {
        let _command = lock(&self.inner.command_lock);
        self.set_link_send_locked(enabled);
    }

    /// `command_lock`을 쥔 채 부른다.
    fn set_link_send_locked(&self, enabled: bool) {
        self.inner.link_send.store(enabled, Ordering::Relaxed);
        lock(&self.inner.config).link_send = enabled;
        if enabled {
            // "보내기 꺼짐" 거절 기록은 지우지 않는다: 그 PC가 이전 연결로 되돌아갔으면 다시 요청하지 않으므로,
            // 그 PC가 붙거나(붙으면 그 PC 기록을 지운다) 기록이 만료될 때까지 수동 복구 안내를 보여 준다.
        } else {
            // 일부러 보내기를 껐다. 응답 없이 사라진 받는 PC 기록도 더 이상 문제가 아니다(화면은 단독 운용으로 돌아간다).
            lock(&self.inner.link.inner).departed.clear();
        }
        self.inner.link.wake.notify_one();
        self.inner.emit(Event::LinkChanged);
        self.inner.request_save();
    }

    /// 보내는 쪽: 붙어 있는 받는 PC 하나를 끊는다. 끊긴 PC는 사용자가 다시 받기를 누를 때까지
    /// 붙지 않는다(10초 안에 다시 오면 거절). 지금 목록에서 찾은 그 PC의 설치 번호를 함께 맡겨, 서버가 처리할 때
    /// 그 주소를 다른 PC가 쓰고 있으면 끊지 않는다(앱 경로와 같은 조건). 요청 번호를 돌려준다(결과는
    /// `link.kicks`에 같은 번호로 나온다).
    pub fn kick_link_receiver(&self, ip: Ipv4Addr, port: u16) -> Result<u64, EngineError> {
        let addr = SocketAddrV4::new(ip, port);
        // 연동 서버가 없는 구성이면 처리할 태스크가 없다(맡기지 않는다).
        if !self.inner.link_enabled {
            return Err(EngineError::UnknownLinkReceiver(addr.to_string()));
        }
        let install = lock(&self.inner.link.inner)
            .receivers
            .iter()
            .find(|r| r.addr == addr)
            .map(|r| r.ident.install)
            .ok_or_else(|| EngineError::UnknownLinkReceiver(addr.to_string()))?;
        Ok(self.inner.link.request_kick(addr, install))
    }

    /// 보내는 쪽: 받는 PC에 함께 보낼 카메라 이름(탈리 번호 → 이름). 저장하지 않는다(화면 설정이
    /// 원본이고 화면 쪽이 주기적으로 다시 넘긴다).
    ///
    /// `device_key`는 이 이름이 어느 장비(장비 키 "제품명@IP")의 것인지다. 지금 장비와 다르면 보내지 않고
    /// 받는 쪽에 "확인 중"으로 알린다. `None`은 장비를 따지지 않는다(시험·명령줄 도구용).
    pub fn set_link_labels(&self, device_key: Option<&str>, labels: &BTreeMap<u8, String>) {
        let clean: BTreeMap<u8, String> = labels
            .iter()
            .filter(|(slot, _)| (1..=TALLY_SLOTS as u8).contains(*slot))
            .map(|(slot, name)| (*slot, name.trim().chars().take(32).collect::<String>()))
            .filter(|(_, name)| !name.is_empty())
            .collect();
        let changed = {
            let mut link = lock(&self.inner.link.inner);
            let key = device_key.map(str::to_string);
            let changed = link.labels != clean || link.labels_key != key;
            link.labels = clean;
            link.labels_key = key;
            changed
        };
        if changed {
            self.inner.link.wake.notify_one();
        }
    }

    /// 연동 상대 화면에 보일 이 PC 이름을 정한다(빈 값이면 컴퓨터 이름). 저장하지 않는다.
    pub fn set_link_name(&self, name: &str) {
        let name: String = name.trim().chars().take(40).collect();
        let name = if name.is_empty() {
            link::default_pc_name()
        } else {
            name
        };
        lock(&self.inner.link.inner).name = name;
        self.inner.link.wake.notify_one();
    }

    /// 송출 기준 모드를 바꾼다. 바로 반영되고 설정에 기억한다.
    pub fn set_mode(&self, mode: Mode) {
        let _command = lock(&self.inner.command_lock);
        self.set_mode_locked(mode);
    }

    /// `command_lock`을 쥔 채 부른다.
    fn set_mode_locked(&self, mode: Mode) {
        lock(&self.inner.config).mode = Some(mode);
        self.inner.mixer.set_mode(mode);
        self.inner.emit(Event::ModeChanged { mode });
        self.inner.request_save();
    }

    /// 매핑 표 전체(40칸)를 바꾼다. `profile_key`가 없으면 지금 연결된 장비에 적용한다.
    pub fn set_mapping(&self, table: &[u16], profile_key: Option<&str>) -> Result<(), EngineError> {
        let table = normalize_table(table).map_err(EngineError::InvalidMapping)?;
        let _command = lock(&self.inner.command_lock);
        if self.inner.receiving() {
            // 매핑은 보내는 쪽에서 한 번만 적용한다(두 번 적용 금지).
            return Err(EngineError::MappingLocked);
        }
        self.set_mapping_locked(table, profile_key)
    }

    /// 매핑 표를 저장하고 적용한다. `command_lock`을 쥔 채 부른다.
    fn set_mapping_locked(
        &self,
        table: MapTable,
        profile_key: Option<&str>,
    ) -> Result<(), EngineError> {
        let active = lock(&self.inner.active).clone();
        let (product_name, ip) = match profile_key {
            Some(key) if active.as_ref().is_none_or(|a| a.key != key) => {
                // 지금 연결되지 않은 장비의 프로필을 고친다.
                let config = lock(&self.inner.config);
                let profile = config
                    .profiles
                    .get(key)
                    .ok_or_else(|| EngineError::UnknownProfile(key.to_string()))?;
                (profile.product_name.clone(), profile.ip)
            }
            _ => {
                let active = active.as_ref().ok_or(EngineError::NoActiveDevice)?;
                (active.product_name.clone(), active.ip)
            }
        };
        let key = lock(&self.inner.config).upsert_profile(&product_name, ip, &table);
        // 고친 프로필이 지금 장비가 쓰는 것이면(정확 일치든 제품명 일치든) 바로 반영된다.
        let applied = self.inner.reapply_active();
        self.inner.emit(Event::MappingChanged {
            profile_key: Some(key.clone()),
            table: table.to_vec(),
        });
        if let Some((active_key, active_table)) = applied {
            if active_key != key {
                self.inner.emit(Event::MappingChanged {
                    profile_key: Some(active_key),
                    table: active_table.to_vec(),
                });
            }
        }
        self.inner.request_save();
        Ok(())
    }

    /// 지금 연결된 장비의 매핑 한 칸을 바꾼다. `slot`은 탈리 번호(1..40), `input`은 ATEM 입력
    /// 번호(0 = 꺼짐).
    pub fn set_mapping_entry(&self, slot: u8, input: u16) -> Result<(), EngineError> {
        let index = usize::from(slot);
        if !(1..=TALLY_SLOTS).contains(&index) {
            return Err(EngineError::InvalidMapping(format!(
                "탈리 번호는 1~{TALLY_SLOTS}이어야 합니다(받은 값 {slot})."
            )));
        }
        // 표를 읽고 한 칸을 고쳐 적용하는 동안 다른 매핑 명령이 끼어들지 못하게 한다.
        // 그러지 않으면 서로 다른 칸을 동시에 고칠 때 한쪽 변경이 사라진다.
        let _command = lock(&self.inner.command_lock);
        self.set_mapping_entry_locked(slot, input)
    }

    /// `command_lock`을 쥔 채 부른다.
    fn set_mapping_entry_locked(&self, slot: u8, input: u16) -> Result<(), EngineError> {
        let index = usize::from(slot);
        if !(1..=TALLY_SLOTS).contains(&index) {
            return Err(EngineError::InvalidMapping(format!(
                "탈리 번호는 1~{TALLY_SLOTS}이어야 합니다(받은 값 {slot})."
            )));
        }
        if self.inner.receiving() {
            return Err(EngineError::MappingLocked);
        }
        if lock(&self.inner.active).is_none() {
            return Err(EngineError::NoActiveDevice);
        }
        let mut table = self.inner.mixer.table();
        table[index - 1] = input;
        self.set_mapping_locked(table, None)
    }

    /// 지금 연결된 장비의 매핑을 항등으로 되돌린다.
    pub fn reset_mapping(&self) -> Result<(), EngineError> {
        self.set_mapping(&identity_table(), None)
    }

    /// 저장된 프로필을 지운다. 지금 장비가 쓰던 프로필이면 매핑을 다시 고른다(보통 항등).
    pub fn delete_profile(&self, key: &str) -> Result<(), EngineError> {
        let _command = lock(&self.inner.command_lock);
        if lock(&self.inner.config).profiles.remove(key).is_none() {
            return Err(EngineError::UnknownProfile(key.to_string()));
        }
        if let Some((active_key, table)) = self.inner.reapply_active() {
            self.inner.emit(Event::MappingChanged {
                profile_key: Some(active_key),
                table: table.to_vec(),
            });
        }
        self.inner.request_save();
        Ok(())
    }

    /// 탈리 서버가 바인드할 IP를 고른다(0.0.0.0 = 전체). 소켓을 다시 열기 때문에 탈리가 잠깐
    /// 끊겼다가 스스로 다시 붙는다.
    pub fn set_bind_interface(&self, ip: Ipv4Addr) {
        let _command = lock(&self.inner.command_lock);
        self.set_bind_interface_locked(ip);
    }

    /// `command_lock`을 쥔 채 부른다.
    fn set_bind_interface_locked(&self, ip: Ipv4Addr) {
        lock(&self.inner.config).bind_ip = (!ip.is_unspecified()).then_some(ip);
        self.inner.bind_tx.send_if_modified(|spec| {
            if spec.ip == ip {
                false
            } else {
                spec.ip = ip;
                spec.generation = spec.generation.wrapping_add(1);
                true
            }
        });
        self.inner.request_save();
    }

    /// 검색 후보가 하나일 때 자동 연결할지 정한다.
    pub fn set_auto_connect(&self, enabled: bool) {
        let _command = lock(&self.inner.command_lock);
        lock(&self.inner.config).auto_connect = enabled;
        if enabled {
            self.inner.auto_suppressed.store(false, Ordering::Relaxed);
        }
        self.inner.request_save();
    }

    /// 탈리 신호 세기를 읽는 주기(초)를 정한다. 0이면 끈다. 실제로 적용한 값을 돌려준다
    /// (10초보다 짧으면 10초, 1시간보다 길면 1시간). 설정에 기억한다.
    pub fn set_signal_poll(&self, seconds: u32) -> u32 {
        let _command = lock(&self.inner.command_lock);
        self.set_signal_poll_locked(seconds)
    }

    /// `command_lock`을 쥔 채 부른다.
    fn set_signal_poll_locked(&self, seconds: u32) -> u32 {
        let seconds = clamp_signal_poll_secs(seconds);
        lock(&self.inner.config).signal_poll_secs = Some(seconds);
        self.inner.signal_tx.send_if_modified(|current| {
            let changed = *current != seconds;
            *current = seconds;
            changed
        });
        self.inner.request_save();
        seconds
    }

    /// 감시할 탈리 주소 목록을 정한다. 빈 목록이면 감시를 끈다. 설정 파일에는 저장하지 않는다
    /// (화면 쪽이 장소 프로필에서 다시 만들어 준다). 중복은 빼고 [`MAX_WATCHED`]개까지만 받는다.
    pub fn set_address_watch(&self, addresses: &[Ipv4Addr]) {
        let mut unique: Vec<Ipv4Addr> = Vec::with_capacity(addresses.len().min(MAX_WATCHED));
        for address in addresses {
            if unique.len() >= MAX_WATCHED {
                break;
            }
            if !unique.contains(address) {
                unique.push(*address);
            }
        }
        self.inner.address_watch_tx.send_if_modified(|current| {
            if **current == unique {
                false
            } else {
                *current = Arc::new(unique);
                true
            }
        });
    }

    /// 시험을 시작하지 못한 이유를 돌려준다. 엔진이 내려가는 중이라 거절된 것이면 그렇게 알린다.
    fn refused(&self, error: EngineError) -> EngineError {
        if self.inner.is_shutting_down() {
            EngineError::ShuttingDown
        } else {
            error
        }
    }

    /// '불 켜 보기': 탈리 번호 하나의 칸에 초록(프리뷰)을 0.4초 켬/0.4초 끔으로 5번 깜빡이고 스스로 끝난다.
    ///
    /// - 이 PC의 탈리로 가는 프레임에만 얹는다. 스냅샷의 `tally`, 이벤트, 두 대 연결로 보내는 값은 그대로 실제
    ///   값이다. 받는 PC에서도 그 PC의 탈리에만 동작하고 보내는 PC로는 아무것도 보내지 않는다.
    /// - 더하는 것은 프리뷰 비트뿐이다(송출 비트를 만드는 길이 없다).
    /// - 그 번호가 지금 실제 송출·프리뷰면 거부한다. 깜빡이는 도중 그렇게 되면 그 순간 끝난다.
    /// - 한 번에 하나: 다른 번호를 깜빡이던 중이면 그것은 그만둔다. 번호가 같은 탈리는 모두 깜빡인다
    ///   (응답의 `same_number`).
    pub fn identify_start(&self, target: TallyPick) -> Result<IdentifyStarted, EngineError> {
        let _command = lock(&self.inner.command_lock);
        if self.inner.is_shutting_down() {
            return Err(EngineError::ShuttingDown);
        }
        // 탈리 목록 잠금을 쥔 채 번호를 찾고 시작한다. 탈리 서버는 번호를 버리면 목록을 먼저 게시하고 그다음에
        // 믹서에 알리므로, 옛 번호로 시작한 깜빡임이 그 알림 뒤에 남는 일이 없다(잠금 순서: 명령 → 탈리 목록 → 믹서).
        let server = lock(&self.inner.server.inner);
        let (slot, same_number) = pick_slot_from(&server.devices, target)
            .map_err(|error| EngineError::Identify(error.into()))?;
        self.inner
            .mixer
            .identify_start(slot)
            .map_err(|refusal| self.refused(EngineError::Identify(refusal)))?;
        drop(server);
        Ok(IdentifyStarted {
            tally_no: slot.number(),
            same_number,
        })
    }

    /// '차례로 모두 켜 보기': 번호 순서로 하나씩 깜빡인다. `numbers`가 없으면 접속 중인 탈리의 아는 번호(1~40)
    /// 전부다. 차례가 왔을 때 실제 송출·프리뷰인 번호는 건너뛴다. 진행은 스냅샷 `identify.sweep`에 나온다.
    pub fn identify_all_start(
        &self,
        numbers: Option<&[u8]>,
    ) -> Result<IdentifyStatus, EngineError> {
        let _command = lock(&self.inner.command_lock);
        if self.inner.is_shutting_down() {
            return Err(EngineError::ShuttingDown);
        }
        let server = lock(&self.inner.server.inner);
        let slots: Vec<Slot> = match numbers {
            Some(numbers) => numbers
                .iter()
                .map(|tally_no| {
                    Slot::new(*tally_no)
                        .ok_or(EngineError::Identify(IdentifyRefusal::NumberOutOfRange))
                })
                .collect::<Result<_, _>>()?,
            None => server
                .devices
                .iter()
                .filter(|device| device.active_sessions > 0)
                .filter_map(|device| device.number.tally_no.and_then(Slot::new))
                .collect(),
        };
        // 돌려주는 상태는 믹서가 시작을 게시한 잠금 안에서 복사한 것이다(잠금을 푼 뒤 다시 읽으면 그 사이의 게시가
        // 섞인다). 같은 번호 대수는 아직 쥐고 있는 탈리 목록에서 채운다.
        let (mut identify, mut diag) = self
            .inner
            .mixer
            .identify_sweep_start(slots, self.inner.clock)
            .map_err(|refusal| self.refused(EngineError::Identify(refusal)))?;
        fill_same_number(&mut identify, &mut diag, |tally_no| {
            same_number_in(&server.devices, tally_no)
        });
        drop(server);
        Ok(identify)
    }

    /// '불 켜 보기'(차례로 모두 포함)를 멈춘다. 멈춘 것이 있었으면 참.
    pub fn identify_stop(&self) -> bool {
        let _command = lock(&self.inner.command_lock);
        self.inner.mixer.identify_stop()
    }

    /// '색 진단': 탈리 번호 하나의 칸에 초록 → 빨강 → 꺼짐을 `interval_ms`(기본 1000, 200~10000) 간격으로
    /// `count`번(기본 300, 1~10000) 게시한다. 다른 칸은 꺼짐 그대로다.
    ///
    /// ATEM 접속 대상이 정해져 있지 않고 다른 TallyBridge에서 받지도 않을 때만 시작한다(이때 실제 프레임은 모두
    /// 꺼져 있다). ATEM 대상을 정하거나 받기를 시작하는 명령은 같은 잠금 안에서 진단을 먼저 끝낸다.
    pub fn diag_start(
        &self,
        target: TallyPick,
        interval_ms: Option<u32>,
        count: Option<u32>,
    ) -> Result<DiagStarted, EngineError> {
        let _command = lock(&self.inner.command_lock);
        if self.inner.is_shutting_down() {
            return Err(EngineError::ShuttingDown);
        }
        if self.inner.target_tx.borrow().target.is_some() || self.inner.receiving() {
            return Err(EngineError::Diag(DiagRefusal::SourceConnected));
        }
        let server = lock(&self.inner.server.inner);
        let (slot, same_number) = pick_slot_from(&server.devices, target)
            .map_err(|error| EngineError::Diag(error.into()))?;
        let interval_ms = clamp_diag_interval_ms(interval_ms);
        let count = clamp_diag_count(count);
        // 믹서도 자기 잠금 안에서 출처가 없는지 다시 본다.
        self.inner
            .mixer
            .diag_start(slot, Duration::from_millis(u64::from(interval_ms)), count)
            .map_err(|refusal| self.refused(EngineError::Diag(refusal)))?;
        drop(server);
        Ok(DiagStarted {
            tally_no: slot.number(),
            same_number,
            interval_ms,
            count,
        })
    }

    /// '색 진단'을 멈춘다. 멈춘 것이 있었으면 참.
    pub fn diag_stop(&self) -> bool {
        let _command = lock(&self.inner.command_lock);
        self.inner.mixer.diag_stop()
    }

    /// 이 탈리의 번호를 바꿨다고 알린다. `new_number`는 바꾼 새 번호다(모르면 `None`). 알림을 받았으면 참.
    ///
    /// **이 함수가 돌아온 때** 그 탈리의 번호는 이미 '모름'이다: 탈리 목록 잠금 안에서 번호를 버리고, 그 번호를
    /// 깜빡이던 '불 켜 보기'를 끝내고, 이벤트를 낸다(다른 칸으로 옮기지 않는다). 그래서 이 뒤에 그 탈리(IP)로
    /// 시작하는 불 켜 보기·색 진단은 옛 번호를 쓰지 못한다(다시 읽을 때까지 거부). 다시 읽기는 탈리 서버가 바로
    /// 내보낸다. 다만 알던 번호와 `new_number` 가운데 어느 칸이든 실제 값으로 송출 중이면 송출이 끝난 뒤에 읽는다.
    ///
    /// **탈리 목록에 그 주소의 줄이 없으면 받지 않고 거짓을 돌려준다**(접속한 적이 없거나, 기록 한도로 밀려났거나,
    /// 탈리 서버가 방금 다시 떴다). 이때 `new_number`는 어디에도 남지 않는다. 그 탈리가 접속하면 번호를 한 번도
    /// 모른 탈리로서 접속 뒤 한 번 읽는다. 새 번호를 송출 판정에 쓰게 하려면 그 탈리가 목록에 보인 뒤(접속 이벤트
    /// 뒤) 다시 알린다.
    pub fn tally_number_changed(&self, ip: Ipv4Addr, new_number: Option<u8>) -> bool {
        {
            let mut server = lock(&self.inner.server.inner);
            if server.device(ip).is_none() {
                return false;
            }
            if let Some(tally_no) =
                server.forget_number(ip, Instant::now(), Duration::ZERO, new_number)
            {
                // 목록 잠금을 쥔 채 끝내고 알린다(잠금 순서: 탈리 목록 → 믹서). 번호를 버린 것과 그 번호의 깜빡임
                // 종료 사이에 다른 시작이 끼어들지 못하고, 번호 이벤트는 상태가 바뀐 순서대로 나간다(탈리 서버도
                // 번호 이벤트를 이 잠금 안에서 낸다).
                self.inner.mixer.tally_number_changed(tally_no);
                self.inner.emit(Event::TallyNumberForgotten { ip });
            }
        }
        self.inner.server.nudge();
        true
    }

    /// 직렬화된 명령을 실행한다(Tauri 명령 하나로 받을 때 쓴다). 결과 값은 버린다.
    pub fn execute(&self, command: Command) -> Result<(), EngineError> {
        self.execute_detailed(command).map(|_| ())
    }

    /// [`Self::execute`]와 같은 일을 하고 명령의 결과를 돌려준다. '불 켜 보기'·'색 진단' 시작 명령은 메서드가
    /// 계산한 시작 결과(시작한 순간의 번호, 같은 번호 대수, 적용한 간격·횟수)를 그대로 싣는다. 스냅샷의 값은
    /// 조회한 때의 값이라 이것을 대신하지 못한다.
    pub fn execute_detailed(&self, command: Command) -> Result<CommandOutcome, EngineError> {
        match command {
            Command::Connect { address } => self.connect(&address).map(|_| CommandOutcome::Done),
            Command::Disconnect => {
                self.disconnect();
                Ok(CommandOutcome::Done)
            }
            Command::SetMode { mode } => {
                self.set_mode(mode);
                Ok(CommandOutcome::Done)
            }
            Command::SetMapping { table, profile_key } => self
                .set_mapping(&table, profile_key.as_deref())
                .map(|()| CommandOutcome::Done),
            Command::SetMappingEntry { slot, input } => self
                .set_mapping_entry(slot, input)
                .map(|()| CommandOutcome::Done),
            Command::ResetMapping => self.reset_mapping().map(|()| CommandOutcome::Done),
            Command::DeleteProfile { key } => {
                self.delete_profile(&key).map(|()| CommandOutcome::Done)
            }
            Command::SetBindInterface { ip } => {
                self.set_bind_interface(ip);
                Ok(CommandOutcome::Done)
            }
            Command::SetAutoConnect { enabled } => {
                self.set_auto_connect(enabled);
                Ok(CommandOutcome::Done)
            }
            Command::SetSignalPoll { seconds } => {
                self.set_signal_poll(seconds);
                Ok(CommandOutcome::Done)
            }
            Command::SetAddressWatch { addresses } => {
                self.set_address_watch(&addresses);
                Ok(CommandOutcome::Done)
            }
            Command::ConnectLink { address } => {
                self.connect_link(&address).map(|_| CommandOutcome::Done)
            }
            Command::KickLinkReceiver { ip, port } => self
                .kick_link_receiver(ip, port)
                .map(|_| CommandOutcome::Done),
            Command::SetLinkLabels { labels, device_key } => {
                self.set_link_labels(device_key.as_deref(), &labels);
                Ok(CommandOutcome::Done)
            }
            Command::SetLinkName { name } => {
                self.set_link_name(&name);
                Ok(CommandOutcome::Done)
            }
            Command::SetLinkSend { enabled } => {
                self.set_link_send(enabled);
                Ok(CommandOutcome::Done)
            }
            Command::IdentifyStart { target } => self
                .identify_start(target)
                .map(CommandOutcome::IdentifyStarted),
            Command::IdentifyAllStart { numbers } => self
                .identify_all_start(numbers.as_deref())
                .map(CommandOutcome::IdentifyAllStarted),
            Command::IdentifyStop => Ok(CommandOutcome::Stopped {
                was_running: self.identify_stop(),
            }),
            Command::DiagStart {
                target,
                interval_ms,
                count,
            } => self
                .diag_start(target, interval_ms, count)
                .map(CommandOutcome::DiagStarted),
            Command::DiagStop => Ok(CommandOutcome::Stopped {
                was_running: self.diag_stop(),
            }),
            Command::TallyNumberChanged { ip, new_number } => {
                if self.tally_number_changed(ip, new_number) {
                    Ok(CommandOutcome::Done)
                } else {
                    // 받지 못한 알림을 성공으로 돌려주지 않는다(알려 준 새 번호가 어디에도 남지 않는다).
                    Err(EngineError::UnknownTally(ip))
                }
            }
        }
    }

    /// 지금의 탈리 플래그 40개(실제 값. '불 켜 보기'·'색 진단'의 시험 신호는 들어 있지 않다).
    pub fn tally(&self) -> Vec<u8> {
        self.inner.mixer.frame().to_vec()
    }

    /// 전체 상태 스냅샷.
    pub fn snapshot(&self) -> Snapshot {
        let inner = &self.inner;
        // 제어에 쓰는 값(출처·역할·활성 장비·매핑·받기 출처 줄)을 명령과 같은 잠금 안에서 함께 읽는다. 명령이 그
        // 사이에 끼어들어 서로 다른 시점의 값(예: 장비 A의 매핑과 장비 B의 대상)이 한 스냅샷에 섞이지 않게 한다.
        let _command = lock(&inner.command_lock);
        let now = Instant::now();
        let clock = inner.clock;

        let upstream = inner.mixer.upstream();
        let atem = {
            let a = lock(&inner.atem.inner).clone();
            AtemStatus {
                state: a.state,
                target: a.target,
                origin: a.origin,
                product_name: a.product_name,
                model_code: a.model_code,
                protocol_version: a.protocol_version,
                me_count: a.me_count,
                source_count: a.source_count,
                input_count: a.input_count,
                rtt_ms: a.rtt.map(|d| d.as_secs_f64() * 1000.0),
                last_recv_age_ms: a.last_recv.map(|at| age_ms(now, at)),
                last_recv_unix_ms: a.last_recv.map(|at| clock.unix_ms(at)),
                connected_since_unix_ms: a.connected_since.map(|at| clock.unix_ms(at)),
                reconnect_count: a.reconnect_count,
                program: upstream.program,
                preview: upstream.preview,
                tlin: upstream.tlin,
                last_error: a.last_error,
            }
        };

        let signals = lock(&inner.signal.inner).clone();
        let server = {
            let s = lock(&inner.server.inner).clone();
            // 게시된 상태를 먼저 읽고 요청을 나중에 읽는다: 그 사이 무엇이 바뀌어도 '전환 중'으로 보일 뿐
            // 끝난 전환을 옛 값으로 보이지 않는다.
            let requested = *inner.bind_tx.borrow();
            ServerStatus {
                socket: s.socket,
                bind_ip: s.bind_ip,
                port: s.port,
                requested_bind_ip: requested.ip,
                bind_pending: requested.generation != s.generation,
                max_clients: inner.max_clients,
                clients: s
                    .clients
                    .iter()
                    .map(|c| TallyClientStatus {
                        ip: *c.addr.ip(),
                        port: c.addr.port(),
                        initialized: c.initialized,
                        last_recv_age_ms: age_ms(now, c.last_recv),
                        connected_unix_ms: clock.unix_ms(c.connected_at),
                        resend_count: c.resends,
                    })
                    .collect(),
                devices: s
                    .devices
                    .iter()
                    .map(|d| TallyDeviceStatus {
                        ip: d.ip,
                        tally_no: d.number.tally_no,
                        active_sessions: d.active_sessions,
                        connect_count: d.connects,
                        disconnect_count: d.disconnects,
                        last_recv_age_ms: d.last_recv.map(|at| age_ms(now, at)),
                        last_recv_unix_ms: d.last_recv.map(|at| clock.unix_ms(at)),
                        // 접속이 끊긴 탈리의 옛 신호 세기는 보여 주지 않는다.
                        signal_dbm: signals
                            .get(&d.ip)
                            .filter(|_| d.active_sessions > 0)
                            .map(|reading| reading.dbm),
                        signal_age_ms: signals
                            .get(&d.ip)
                            .filter(|_| d.active_sessions > 0)
                            .map(|reading| age_ms(now, reading.at)),
                    })
                    .collect(),
                rejected_count: s.rejected,
                invalid_packets: s.invalid,
            }
        };

        let active = lock(&inner.active).clone();
        let table: MapTable = if active.is_some() {
            inner.mixer.table()
        } else {
            identity_table()
        };
        let mapping = MappingStatus {
            profile_match: active
                .as_ref()
                .map_or(ProfileMatch::None, |a| a.profile_match),
            matched_profile_key: active.as_ref().and_then(|a| a.matched_key.clone()),
            profile_key: active.map(|a| a.key),
            table: table.to_vec(),
            identity: table == identity_table(),
        };

        let (profiles, auto_connect) = {
            let config = lock(&inner.config);
            let profiles = config
                .profiles
                .iter()
                .map(|(key, p)| ProfileSummary {
                    key: key.clone(),
                    product_name: p.product_name.clone(),
                    ip: p.ip,
                    table: p.mapping.clone(),
                    updated_unix_ms: p.updated_unix_ms,
                })
                .collect();
            (profiles, config.auto_connect)
        };

        let discovery = {
            let d = lock(&inner.discovery.inner);
            DiscoveryStatus {
                available: d.available,
                note: d.note.clone(),
                needs_selection: atem.target.is_none() && d.candidates.len() > 1,
                candidates: d.candidates.clone(),
                auto_connect,
            }
        };

        let network = {
            let n = lock(&inner.net.inner);
            NetworkStatus {
                bind_ip_missing: !server.bind_ip.is_unspecified()
                    && !n.addrs.is_empty()
                    && !n.addrs.iter().any(|a| a.ip == server.bind_ip),
                addrs: n.addrs.clone(),
                changed_since_start: n.changed_since_start,
            }
        };
        // 실제 40칸과 시험 진행 상태는 믹서의 한 잠금 안에서 함께 읽는다(서로 다른 시점의 값이 섞이지 않게).
        let (real, mut identify, mut diag) = inner.mixer.view(clock);
        fill_same_number(&mut identify, &mut diag, |tally_no| {
            server
                .devices
                .iter()
                .filter(|device| device.active_sessions > 0 && device.tally_no == Some(tally_no))
                .count() as u32
        });

        Snapshot {
            engine_version: env!("CARGO_PKG_VERSION").to_string(),
            now_unix_ms: unix_ms_now(),
            mode: inner.mixer.mode(),
            default_mode: DEFAULT_MODE,
            atem,
            server,
            tally: real.to_vec(),
            mapping,
            profiles,
            discovery,
            network,
            data_dir: inner.data_dir.as_ref().map(|d| d.display().to_string()),
            signal_poll_secs: *inner.signal_tx.borrow(),
            address_watch: {
                let (watching, last_run, unchecked) = {
                    let w = lock(&inner.address_watch.inner);
                    (
                        w.watching,
                        w.last_run,
                        (w.unchecked.clone(), w.unchecked_reason.clone()),
                    )
                };
                AddressWatchStatus {
                    watching: watching.max(inner.address_watch_tx.borrow().len()),
                    interval_secs: u32::try_from(inner.address_watch_interval.as_secs())
                        .unwrap_or(u32::MAX),
                    last_checked_unix_ms: last_run.map(|at| clock.unix_ms(at)),
                    conflicts: addrwatch::views(&inner.address_watch),
                    unchecked: unchecked.0,
                    unchecked_reason: unchecked.1,
                }
            },
            link: {
                let identity = &inner.link_identity;
                let l = lock(&inner.link.inner);
                LinkStatus {
                    send_enabled: inner.link_send.load(Ordering::Relaxed),
                    socket: l.socket.clone(),
                    port: l.port,
                    name: l.name.clone(),
                    node_id: identity.node_hex(),
                    app_version: identity.app_version.clone(),
                    proto_version: identity.proto,
                    min_peer_proto: identity.min_proto,
                    receivers: link::receiver_views(
                        &l.receivers,
                        &identity.app_version,
                        clock,
                        now,
                    ),
                    refusals: link::refusal_views(&l.refusals, clock),
                    departed: link::departed_views(&l.departed, clock),
                    previous: {
                        // 마지막으로 연결됐던 출처가 지금 출처와 다를 때만(새 출처가 거절되면 다시 연결 버튼).
                        let current = inner.current_source();
                        lock(&inner.last_connected)
                            .clone()
                            .filter(|(source, _)| *source != current)
                            .map(|(source, label)| crate::model::PreviousSource { source, label })
                    },
                    kicks: link::kick_views(&l.kicks, clock),
                    source: l
                        .source
                        .as_ref()
                        .map(|row| link::source_view(row, clock, now)),
                }
            },
            identify,
            diag,
        }
    }
}

/// 중계에 꼭 필요한 태스크를 띄우고, 예상 못한 panic으로 죽으면 다시 띄운다.
///
/// 루프 안에서 panic이 나지 않게 짜 두었지만, 만약 나더라도 중계가 영영 멈추지 않게 하는
/// 마지막 안전장치다. 다시 뜬 탈리 서버는 세션을 잊으므로 탈리는 5초 안에 스스로 다시 붙는다.
fn spawn_supervised<F, Fut>(runtime: &Runtime, name: &'static str, make: F)
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    runtime.spawn(async move {
        loop {
            match tokio::spawn(make()).await {
                Ok(()) => return,
                Err(e) if e.is_panic() => {
                    error!(task = name, "엔진 태스크가 비정상 종료해 다시 시작함");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(_) => return,
            }
        }
    });
}

/// 돌아가는 엔진. 버리면 엔진이 내려간다.
pub struct Engine {
    handle: EngineHandle,
    runtime: Option<Runtime>,
    startup_warning: Option<String>,
}

impl Engine {
    /// 엔진을 띄운다. 9910 바인드 실패나 ATEM 미발견은 여기서 오류가 아니고 스냅샷에 나타난다.
    pub fn start(options: EngineOptions) -> Result<Engine, EngineError> {
        let data_dir = if options.persist {
            options.data_dir.clone().or_else(config::default_data_dir)
        } else {
            None
        };
        let (mut config, startup_warning, save_blocked) = match &data_dir {
            Some(dir) => {
                let loaded = config::load_checked(dir);
                (loaded.config, loaded.warning, loaded.save_blocked)
            }
            None => (Config::default(), None, false),
        };
        if let Some(warning) = &startup_warning {
            warn!(%warning, "설정 읽기 경고");
        }

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(options.worker_threads.max(1))
            .thread_name("tallybridge-engine")
            .enable_all()
            .build()
            .map_err(|e| EngineError::Start(e.to_string()))?;

        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let (mixer, frame_rx) = Mixer::new(config.effective_mode(), events.clone());
        let bind_spec = BindSpec {
            ip: config.effective_bind_ip(),
            port: options.tally_port,
            generation: 0,
        };
        let target_spec = TargetSpec {
            target: config.atem_target,
            origin: config.atem_target.map(|_| TargetOrigin::Manual),
            generation: 0,
        };
        // 한 번에 한 출처만. 둘 다 저장돼 있으면(손으로 고친 파일 등) ATEM을 따른다.
        // 시뮬레이터 모드처럼 받기 주소가 제한돼 있으면, 저장된 출처도 같은 제한을 지킬 때만 되살린다.
        // 저장값도 사용자가 넣은 값과 같은 주소·포트 검증(LinkTarget::validate)을 거친다. 9910(ATEM·탈리
        // 포트)이나 한 PC 주소가 아닌 값은 되살리지 않는다.
        let restored_source = config
            .link_source
            .filter(|_| config.atem_target.is_none())
            .filter(|source| match source.validate() {
                Ok(()) => true,
                Err(message) => {
                    warn!(?source, %message, "저장된 받기 출처를 쓸 수 없어 되살리지 않음");
                    false
                }
            })
            .filter(|source| {
                let allowed = options
                    .link_target_allowed
                    .as_ref()
                    .is_none_or(|allowed| allowed(source.ip));
                if !allowed {
                    warn!(ip = %source.ip, "저장된 받기 출처가 이 실행에서 허락되지 않아 되살리지 않음");
                }
                allowed
            });
        let link_spec = LinkSpec {
            target: restored_source,
            generation: 0,
            stopped: restored_source.and(config.link_stopped),
            retry_token: 0,
        };
        let link_send_enabled = options.link_send.unwrap_or(config.link_send);
        if link_spec.target.is_some() {
            mixer.set_from_link(true, 0);
        }
        if target_spec.target.is_some() {
            // 저장된 ATEM 대상으로 시작한다: 믹서도 처음부터 '출처 있음'으로 안다(색 진단 시작 조건).
            mixer.set_atem_target(true);
        }
        // 설치 식별 번호: 처음 실행 때 만들어 저장한다(같은 PC의 재시작을 상대가 알아본다).
        let new_install = config.install_id.is_none();
        let install_id = *config.install_id.get_or_insert_with(link::random_node);
        let link_kicked = config.link_kicked.clone();
        let (link_tx, link_rx) = watch::channel(link_spec);
        let link_identity = LinkIdentity {
            node: link::random_node(),
            install: install_id,
            proto: options.link_proto_version,
            min_proto: options.link_min_peer_proto,
            app_version: options.link_app_version.clone(),
        };
        let link_name = options
            .link_name
            .clone()
            .map(|n| n.trim().chars().take(40).collect::<String>())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(link::default_pc_name);
        let (target_tx, target_rx) = watch::channel(target_spec);
        let (bind_tx, bind_rx) = watch::channel(bind_spec);
        let (save_tx, save_rx) = mpsc::unbounded_channel();
        let (signal_tx, signal_rx) = watch::channel(config.effective_signal_poll_secs());
        let (address_watch_tx, address_watch_rx) = watch::channel(Arc::new(Vec::new()));

        let discovery_note = (!options.discovery).then(|| "검색을 꺼 둠".to_string());
        let inner = Arc::new(Inner {
            clock: Clock::new(),
            data_dir,
            config: Mutex::new(config),
            active: Mutex::new(None),
            mixer: mixer.clone(),
            atem: Arc::new(AtemShared::new()),
            server: Arc::new(ServerShared::new(bind_spec)),
            discovery: Arc::new({
                let shared = DiscoveryShared::new(discovery_note);
                if !options.discovery && !options.discovery_seed.is_empty() {
                    lock(&shared.inner).candidates = options.discovery_seed.clone();
                }
                shared
            }),
            net: Arc::new(NetShared::default()),
            signal: Arc::new(SignalShared::default()),
            address_watch: Arc::new(WatchShared::default()),
            signal_tx,
            address_watch_tx,
            address_watch_interval: options.address_watch_interval,
            target_tx,
            bind_tx,
            link: Arc::new(LinkShared::new(link_name, options.link_port.unwrap_or(0))),
            link_tx,
            link_identity: link_identity.clone(),
            link_enabled: options.link_port.is_some(),
            link_send: AtomicBool::new(link_send_enabled),
            link_guard: options.link_target_allowed.clone(),
            last_connected: Mutex::new(None),
            events: events.clone(),
            save_tx,
            auto_suppressed: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            command_lock: Mutex::new(()),
            save_lock: Mutex::new(()),
            save_blocked,
            max_clients: options.max_tally_clients,
            settle: options.timings.discovery_settle,
        });

        if new_install {
            // 처음 만든 설치 식별 번호를 바로 저장해 둔다.
            inner.request_save();
        }
        let on_identified: atem_client::IdentifiedFn = {
            let inner = inner.clone();
            Arc::new(move |name: &str, target: AtemTarget| inner.identified(name, target))
        };
        let on_connected: atem_client::ConnectedFn = {
            let inner = inner.clone();
            Arc::new(move |target: AtemTarget| inner.atem_connected(target))
        };
        // 신호 세기 읽기와 주소 감시는 중계와 무관한 보조 태스크다. 죽어도 중계에는 영향이 없다.
        if let Some(port) = options.tally_probe_port {
            runtime.spawn(signal::run(SignalCtx {
                shared: inner.signal.clone(),
                server: inner.server.clone(),
                mixer: mixer.clone(),
                interval_rx: signal_rx,
                port,
                first_delay: Duration::from_secs(5),
                gap: SIGNAL_POLL_GAP,
                timeout: Duration::from_secs(3),
                locks: options.tally_locks.clone(),
            }));
        }
        let link_peers: addrwatch::SkipFn = {
            let link = inner.link.clone();
            Arc::new(move || link.peer_ips())
        };
        runtime.spawn(addrwatch::run(WatchCtx {
            skip: link_peers,
            shared: inner.address_watch.clone(),
            server: inner.server.clone(),
            net: inner.net.clone(),
            list_rx: address_watch_rx,
            events: events.clone(),
            interval: options.address_watch_interval,
            first_delay: Duration::from_secs(5),
            probe_port: options
                .tally_probe_port
                .filter(|_| options.address_watch_page_check),
            checker: options
                .address_checker
                .clone()
                .unwrap_or_else(crate::netprobe::system_checker),
            locks: options.tally_locks.clone(),
        }));
        let client_ctx = ClientCtx {
            shared: inner.atem.clone(),
            mixer: mixer.clone(),
            events: events.clone(),
            timings: options.timings.clone(),
            on_identified,
            on_connected,
        };
        spawn_supervised(&runtime, "atem-client", move || {
            atem_client::run(client_ctx.clone(), target_rx.clone())
        });
        if let Some(port) = options.link_port {
            let state: Arc<
                dyn Fn() -> (link::server::SenderMeta, crate::mixer::Frame) + Send + Sync,
            > = {
                let inner = inner.clone();
                Arc::new(move || inner.sender_state())
            };
            let link_server = link::server::ServerCtx {
                shared: inner.link.clone(),
                identity: link_identity.clone(),
                port,
                // 실제 값이 바뀔 때만 깨운다. 시험 신호('불 켜 보기'·'색 진단')는 받는 PC로 가지 않는다.
                frame_rx: mixer.subscribe_real(),
                events: events.clone(),
                timings: options.timings.clone(),
                state,
                kicked: link_kicked,
                on_kicked: {
                    let weak = Arc::downgrade(&inner);
                    Arc::new(move |kicked| {
                        if let Some(inner) = weak.upgrade() {
                            lock(&inner.config).link_kicked = kicked;
                            inner.request_save();
                        }
                    })
                },
            };
            spawn_supervised(&runtime, "link-server", move || {
                link::server::run(link_server.clone())
            });
        }
        let link_client = link::client::ClientCtx {
            shared: inner.link.clone(),
            identity: link_identity,
            mixer: mixer.clone(),
            events: events.clone(),
            timings: options.timings.clone(),
            net: inner.net.clone(),
            known_atem: {
                let inner = inner.clone();
                Arc::new(move |ip| inner.known_atem(ip))
            },
            foreign: Arc::new(options.link_foreign_addrs.clone()),
            on_event: {
                // 받는 쪽 태스크가 엔진을 붙잡아 두지 않게 약한 참조로 넘긴다.
                let weak = Arc::downgrade(&inner);
                Arc::new(move |event| {
                    if let Some(inner) = weak.upgrade() {
                        inner.link_event(event);
                    }
                })
            },
            report: {
                let inner = inner.clone();
                Arc::new(move || inner.link_report())
            },
            own: {
                let inner = inner.clone();
                Arc::new(move || {
                    let link = lock(&inner.link.inner);
                    let port = if link.socket == crate::model::ServerState::Listening {
                        link.port
                    } else {
                        0
                    };
                    (port, link.name.clone())
                })
            },
        };
        spawn_supervised(&runtime, "link-client", move || {
            link::client::run(link_client.clone(), link_rx.clone())
        });
        // 시험 신호의 진행(깜빡임, 진단 단계)은 믹서 타이머가 시각에 따라 프레임을 다시 게시해서 움직인다.
        // 죽으면 켬 구간의 프레임이 남을 수 있으므로 다시 띄운다.
        {
            let mixer = mixer.clone();
            spawn_supervised(&runtime, "tally-test-timer", move || {
                run_test_timer(mixer.clone())
            });
        }
        let server_ctx = ServerCtx {
            shared: inner.server.clone(),
            frame_rx,
            mixer: mixer.clone(),
            bind_rx,
            events: events.clone(),
            timings: options.timings.clone(),
            max_clients: options.max_tally_clients,
            probe_port: options.tally_probe_port,
            locks: options.tally_locks.clone(),
            replace_same_ip: options.replace_same_ip_sessions,
        };
        spawn_supervised(&runtime, "tally-server", move || {
            tally_server::run(server_ctx.clone())
        });
        if options.discovery {
            let tick = {
                let inner = inner.clone();
                move || inner.auto_connect_tick()
            };
            runtime.spawn(discovery::run(
                inner.discovery.clone(),
                events.clone(),
                tick,
            ));
        }
        if options.netwatch {
            let on_change = {
                let inner = inner.clone();
                move |_: &[crate::model::LocalAddr], added: &[Ipv4Addr], removed: &[Ipv4Addr]| {
                    inner.local_addrs_changed(added, removed)
                }
            };
            runtime.spawn(netwatch::run(
                inner.net.clone(),
                events,
                options.timings.netwatch_interval,
                on_change,
            ));
        }
        if inner.data_dir.is_some() {
            runtime.spawn(saver(inner.clone(), save_rx));
        }

        info!(version = env!("CARGO_PKG_VERSION"), "TallyBridge 엔진 시작");
        Ok(Engine {
            handle: EngineHandle { inner },
            runtime: Some(runtime),
            startup_warning,
        })
    }

    /// 조작 손잡이.
    pub fn handle(&self) -> EngineHandle {
        self.handle.clone()
    }

    /// 설정 파일을 읽다가 생긴 경고(깨진 파일을 치웠을 때 등).
    pub fn startup_warning(&self) -> Option<&str> {
        self.startup_warning.as_deref()
    }

    /// 탈리를 모두 끄고 엔진을 내린다. 끄는 패킷이 나갈 시간을 주느라 잠깐(약 0.2초) 막힌다.
    ///
    /// 순서: ① 종료 표시(이때부터 수동·자동 접속을 받지 않는다) → ② ATEM 접속 해제와 탈리 소등
    /// → ③ 소등 패킷이 나갈 시간 대기 → ④ 진행 중인 설정 저장이 끝나기를 기다린 뒤 마지막 저장
    /// → ⑤ 런타임 종료.
    pub fn shutdown(mut self) {
        let inner = self.handle.inner.clone();
        {
            // 자동 연결이나 다른 명령이 ①과 ② 사이에 끼어들지 못하게 한 번에 처리한다.
            let _command = lock(&inner.command_lock);
            inner.shutting_down.store(true, Ordering::SeqCst);
            // 시험 신호를 끝내고 실제 값을 게시한다(아래에서 출처를 끊으면 그 실제 값도 모두 꺼짐이 된다).
            inner.mixer.close_tests();
            inner.set_target(None, None);
            inner.set_link(None, None, 0);
        }
        std::thread::sleep(Duration::from_millis(200));
        if let Err(e) = inner.save_blocking() {
            warn!(%e, "종료 시 설정 저장 실패");
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
        info!("TallyBridge 엔진 종료");
    }
}

impl std::ops::Deref for Engine {
    type Target = EngineHandle;

    fn deref(&self) -> &EngineHandle {
        &self.handle
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.handle
            .inner
            .shutting_down
            .store(true, Ordering::SeqCst);
        // 시험 신호('불 켜 보기'·'색 진단')를 끝내고 마지막 게시를 실제 값으로 한다. 끝낸 시험이 있었으면 그
        // 프레임을 탈리 서버가 내보낼 틈을 잠깐 준다(도착은 보장하지 못한다. 정상 종료는 `shutdown`을 쓴다).
        let ended = self.handle.inner.mixer.close_tests();
        if let Some(runtime) = self.runtime.take() {
            if ended {
                std::thread::sleep(Duration::from_millis(50));
            }
            // 비동기 문맥에서 버려져도 panic하지 않게 기다리지 않고 내린다.
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::model::AtemCandidate;

    fn options() -> EngineOptions {
        let mut options = EngineOptions {
            persist: false,
            tally_port: 0,
            discovery: false,
            netwatch: false,
            tally_probe_port: None,
            link_port: Some(0),
            ..EngineOptions::default()
        };
        options.timings.discovery_settle = Duration::ZERO;
        options
    }

    /// 검색 후보 하나를 넣어 둔다(mDNS 없이 자동 연결 조건을 만든다).
    fn add_candidate(inner: &Inner, ip: Ipv4Addr) -> AtemTarget {
        let mut discovery = lock(&inner.discovery.inner);
        discovery.candidates = vec![AtemCandidate {
            name: "ATEM Mini Pro".to_string(),
            ip,
            port: 9910,
            services: vec!["_switcher_ctrl._udp".to_string()],
            host: None,
        }];
        AtemTarget { ip, port: 9910 }
    }

    #[test]
    fn auto_connect_picks_single_candidate() {
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        let candidate = add_candidate(&inner, Ipv4Addr::new(192, 0, 2, 10));
        inner.auto_connect_tick();
        let spec = *inner.target_tx.borrow();
        assert_eq!(spec.target, Some(candidate));
        assert_eq!(spec.origin, Some(TargetOrigin::Auto));
    }

    #[test]
    fn shutdown_blocks_auto_connect_and_new_connections() {
        let engine = Engine::start(options()).unwrap();
        let handle = engine.handle();
        let inner = handle.inner.clone();
        let candidate = add_candidate(&inner, Ipv4Addr::new(192, 0, 2, 10));
        inner.auto_connect_tick();
        assert_eq!(inner.target_tx.borrow().target, Some(candidate));

        // 종료 대기(소등 패킷이 나가는 동안)에 검색 tick이 계속 돌아도 다시 붙지 않아야 한다.
        let ticking = {
            let inner = inner.clone();
            std::thread::spawn(move || {
                let started = Instant::now();
                let mut reconnected = false;
                while started.elapsed() < Duration::from_millis(400) {
                    inner.auto_connect_tick();
                    if inner.is_shutting_down() {
                        reconnected |= inner.target_tx.borrow().target.is_some();
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                reconnected
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        engine.shutdown();
        assert!(!ticking.join().unwrap(), "종료 중 자동 연결이 다시 붙었다");

        assert!(inner.is_shutting_down());
        assert_eq!(inner.target_tx.borrow().target, None);
        inner.auto_connect_tick();
        assert_eq!(inner.target_tx.borrow().target, None);
        assert_eq!(handle.connect("192.0.2.10"), Err(EngineError::ShuttingDown));
        assert_eq!(inner.target_tx.borrow().target, None);
        assert!(handle.tally().iter().all(|flag| *flag == 0));
    }

    #[test]
    fn r12_05_atem_address_with_port_9910_points_to_the_direct_atem_connection() {
        // 9910은 계속 거부한다. 그 주소가 이 PC가 아는 ATEM이면 메인의 'IP 주소로 직접 연결'로, 모르는 주소면
        // ATEM이면 직접 연결·보내는 PC면 그 PC의 연동 주소를 넣으라고 구분해 안내한다.
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        lock(&inner.config).remember_atem(
            Ipv4Addr::new(192, 0, 2, 40),
            "ATEM Television Studio HD8 ISO",
        );
        match engine.connect_link("192.0.2.40:9910") {
            Err(EngineError::LinkLooksLikeAtem { name, ip }) => {
                assert_eq!(name, "ATEM Television Studio HD8 ISO");
                assert_eq!(ip, "192.0.2.40");
            }
            other => unreachable!("{other:?}"),
        }
        let text = engine
            .connect_link("192.0.2.40:9910")
            .unwrap_err()
            .to_string();
        assert!(text.contains("IP 주소로 직접 연결"), "{text}");
        let unknown = engine
            .connect_link("192.0.2.41:9910")
            .unwrap_err()
            .to_string();
        assert!(
            unknown.contains("IP 주소로 직접 연결") && unknown.contains("PC 두 대 연결"),
            "{unknown}"
        );
        assert!(!inner.receiving());
        engine.shutdown();
    }

    #[test]
    fn link_refuses_a_discovered_atem_and_blocks_auto_connect() {
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        let atem = add_candidate(&inner, Ipv4Addr::new(192, 0, 2, 10));
        // 검색된 ATEM의 주소를 "다른 TallyBridge에서 받기"에 넣으면 바로 안내한다.
        match engine.connect_link("192.0.2.10") {
            Err(EngineError::LinkLooksLikeAtem { name, ip }) => {
                assert_eq!(name, "ATEM Mini Pro");
                assert_eq!(ip, "192.0.2.10");
            }
            other => unreachable!("{other:?}"),
        }
        assert!(!inner.receiving());
        // 받는 PC가 보내는 쪽에 "이 PC 네트워크에 ATEM이 보인다"(방향 반대 단서)를 알린다.
        assert!(inner.link_report().sees_atem);
        assert!(inner.sender_meta().sees_atem);

        // 받는 중에는 후보가 하나여도 ATEM에 저절로 붙지 않는다(한 번에 한 출처).
        engine.connect_link("198.51.100.7").unwrap();
        assert!(inner.receiving());
        inner.auto_connect_tick();
        assert_eq!(inner.target_tx.borrow().target, None);
        assert_eq!(
            engine.set_mapping_entry(1, 2),
            Err(EngineError::MappingLocked)
        );
        // ATEM에 직접 붙으면 받기는 끝난다.
        engine.connect_target(atem).unwrap();
        assert!(!inner.receiving());
        assert_eq!(lock(&inner.config).link_source, None);
    }

    #[test]
    fn link_source_is_saved_and_exclusive_with_atem() {
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        engine.connect("192.0.2.20").unwrap();
        let target = engine.connect_link("100.100.1.2").unwrap();
        {
            let config = lock(&inner.config);
            assert_eq!(config.link_source, Some(target));
            assert_eq!(config.atem_target, None);
        }
        assert_eq!(inner.target_tx.borrow().target, None);
        engine.disconnect();
        let config = lock(&inner.config);
        assert_eq!(config.link_source, None);
        assert_eq!(config.atem_target, None);
    }

    #[test]
    fn stop_by_sender_and_target_guard_survive_restart() {
        use crate::model::{LinkProblem, LinkProblemCode};
        let dir = std::env::temp_dir().join(format!(
            "tallybridge-link-restart-{}-{}",
            std::process::id(),
            unix_ms_now()
        ));
        let persistent = || EngineOptions {
            persist: true,
            data_dir: Some(dir.clone()),
            ..options()
        };
        {
            let engine = Engine::start(persistent()).unwrap();
            let inner = engine.handle.inner.clone();
            engine.connect_link("198.51.100.9").unwrap();
            let generation = inner.link_tx.borrow().generation;
            inner.link_event(link::client::ClientEvent::Connected { generation });
            inner.link_event(link::client::ClientEvent::Stopped {
                generation,
                problem: LinkProblem::new(LinkProblemCode::Kicked),
            });
            engine.shutdown();
        }
        {
            // 보내는 쪽이 끊은 출처는 재시작해도 멈춘 채로 시작한다(다시 받기를 눌러야 붙는다).
            let engine = Engine::start(persistent()).unwrap();
            let spec = *engine.handle.inner.link_tx.borrow();
            assert!(spec.target.is_some());
            assert_eq!(spec.stopped, Some(LinkProblemCode::Kicked));
            // 다시 받기를 누르면 멈춤이 풀린다.
            engine.connect_link("198.51.100.9").unwrap();
            assert_eq!(engine.handle.inner.link_tx.borrow().stopped, None);
            assert_eq!(lock(&engine.handle.inner.config).link_stopped, None);
            engine.shutdown();
        }
        {
            // 시뮬레이터처럼 받기 주소를 이 PC로 제한하면 저장된 바깥 주소는 되살리지 않고, 새로 넣어도 거절한다.
            let guarded = EngineOptions {
                link_target_allowed: Some(Arc::new(|ip: Ipv4Addr| ip.is_loopback())),
                ..persistent()
            };
            let engine = Engine::start(guarded).unwrap();
            assert_eq!(engine.handle.inner.link_tx.borrow().target, None);
            assert!(matches!(
                engine.connect_link("198.51.100.9"),
                Err(EngineError::LinkTargetNotAllowed(_))
            ));
            assert!(engine.connect_link("127.0.0.1:39999").is_ok());
            engine.shutdown();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "tallybridge-{tag}-{}-{}",
            std::process::id(),
            unix_ms_now()
        ))
    }

    #[test]
    fn saved_source_on_the_atem_port_is_not_restored() {
        // 수동 입력과 같은 검증: 손으로 고친 설정 파일에 9910(ATEM·탈리 포트)이 들어 있어도 되살리지 않는다.
        let dir = temp_dir("link-9910");
        std::fs::create_dir_all(&dir).unwrap();
        for (port, restored) in [(atem_proto::ATEM_PORT, false), (0, false), (9911, true)] {
            let config = Config {
                link_source: Some(LinkTarget {
                    ip: Ipv4Addr::new(192, 0, 2, 44),
                    port,
                }),
                ..Config::default()
            };
            config::save_atomic(&dir, &config).unwrap();
            let engine = Engine::start(EngineOptions {
                persist: true,
                data_dir: Some(dir.clone()),
                ..options()
            })
            .unwrap();
            assert_eq!(
                engine.handle.inner.link_tx.borrow().target.is_some(),
                restored,
                "포트 {port}"
            );
            assert_eq!(engine.handle.inner.link_tx.borrow().retry_token, 0);
            engine.shutdown();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r15_01_the_engine_decides_a_kept_source_and_a_corrected_choice_reaches_it() {
        // 같은 출처 중복 판정은 엔진(명령 잠금 안)이 하고 결과를 돌려준다. A를 받는 중 B → A로 바로잡으면 A가 그대로 간다.
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        let first = engine.connect_link_detailed("198.51.100.70").unwrap();
        assert!(!first.kept);
        let a = inner.link_tx.borrow().generation;
        inner.link_event(link::client::ClientEvent::Connected { generation: a });
        let started = Instant::now();
        while lock(&inner.link.inner).source.is_none() && started.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(row) = lock(&inner.link.inner).source.as_mut() {
            row.state = crate::model::LinkState::Connected;
        }
        let again = engine.connect_link_detailed("198.51.100.70").unwrap();
        assert!(again.kept, "받는 중인 같은 출처는 그대로");
        assert_eq!(again.state, Some(crate::model::LinkState::Connected));
        let b = engine.connect_link_detailed("198.51.100.71").unwrap();
        assert!(!b.kept);
        let back = engine.connect_link_detailed("198.51.100.70").unwrap();
        assert!(!back.kept, "B로 바꾼 뒤 A로 바로잡으면 새로 A를 요청한다");
        assert_eq!(
            inner.link_tx.borrow().target.unwrap().ip,
            Ipv4Addr::new(198, 51, 100, 70)
        );
        engine.shutdown();
    }

    #[test]
    fn r19_a_refused_new_source_is_not_reverted_and_the_previous_one_is_offered() {
        use crate::model::SourceRef;
        // 저절로 되돌리지 않는다: 새 출처가 거절돼도 그 출처에 머물고, 마지막으로 연결됐던 출처를 '이전 출처로 다시
        // 연결'에 보인다(사용자가 눌러야 연결).
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        let atem = engine.connect("192.0.2.150").unwrap();
        inner.identified("ATEM Television Studio HD8 ISO", atem);
        inner.atem_connected(atem);
        engine.connect_link("198.51.100.151").unwrap();
        assert_eq!(inner.target_tx.borrow().target, None);
        assert_eq!(
            inner.link_tx.borrow().target.unwrap().ip,
            Ipv4Addr::new(198, 51, 100, 151)
        );
        let previous = engine.snapshot().link.previous.unwrap();
        assert_eq!(
            previous.source,
            SourceRef::Atem {
                ip: atem.ip,
                port: atem.port
            }
        );
        assert!(previous.label.contains("192.0.2.150"));
        // 저장된 출처는 마지막 사용자 선택 하나뿐이다.
        {
            let config = lock(&inner.config);
            assert_eq!(
                config.link_source.unwrap().ip,
                Ipv4Addr::new(198, 51, 100, 151)
            );
            assert_eq!(config.atem_target, None);
        }
        engine.shutdown();
    }

    #[test]
    fn b7_own_lan_address_with_the_link_port_is_refused() {
        // B7: 루프백만이 아니라 이 PC의 랜 주소(주소 감시가 아는 주소)와 연동 포트를 넣어도 거부한다. 거부는 받기를
        // 시작하기 전이라 아무 데도 보내지 않는다.
        let engine = Engine::start(options()).unwrap();
        let handle = engine.handle();
        let port = (0..300)
            .find_map(|_| {
                let link = lock(&handle.inner.link.inner);
                if link.socket == crate::model::ServerState::Listening && link.port != 0 {
                    Some(link.port)
                } else {
                    drop(link);
                    std::thread::sleep(Duration::from_millis(10));
                    None
                }
            })
            .unwrap_or(0);
        assert_ne!(port, 0, "연동 포트가 열린다");
        lock(&handle.inner.net.inner).addrs = vec![crate::model::LocalAddr {
            name: "en0".into(),
            ip: Ipv4Addr::new(192, 0, 2, 10),
            prefix_len: 24,
            link_local: false,
        }];
        assert_eq!(
            handle
                .connect_link(&format!("192.0.2.10:{port}"))
                .map(|_| ()),
            Err(EngineError::LinkSelfAddress("192.0.2.10".into()))
        );
        assert!(
            engine.snapshot().link.source.is_none(),
            "받기를 시작하지 않는다"
        );
        engine.shutdown();
    }

    #[test]
    fn r20_03_kick_without_a_link_server_fails_at_once() {
        // 연동 서버를 띄우지 않은 구성: 끊기를 큐에 넣으면 처리할 태스크가 없어 화면이 영영 '끊는 중'으로 남는다.
        // 맡기지 않고 바로 오류를 돌려준다(앱 경로와 공개 경로 모두).
        let engine = Engine::start(EngineOptions {
            link_port: None,
            ..options()
        })
        .unwrap();
        let handle = engine.handle();
        assert!(matches!(
            handle.apply(crate::model::Control::KickReceiver {
                ip: Ipv4Addr::LOCALHOST,
                port: 9911,
                install: "0000000000000007".into(),
            }),
            Err(EngineError::UnknownLinkReceiver(_))
        ));
        assert!(matches!(
            handle.kick_link_receiver(Ipv4Addr::LOCALHOST, 9911),
            Err(EngineError::UnknownLinkReceiver(_))
        ));
        assert!(lock(&handle.inner.link.cmds).is_empty(), "큐에 넣지 않는다");
        engine.shutdown();
    }

    #[test]
    fn r19_confirmed_commands_run_only_if_the_target_is_unchanged() {
        use crate::model::{Control, ControlOutcome, Mode, SourceRef};
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        let a = engine.connect("192.0.2.160").unwrap();
        inner.identified("ATEM Television Studio HD8 ISO", a);
        let at_a = SourceRef::Atem {
            ip: a.ip,
            port: a.port,
        };
        // 출처 바꾸기: 확인창이 본 출처가 지금과 다르면 거절, 같으면 바꾼다.
        assert!(matches!(
            engine.apply(Control::ConnectLink {
                address: "198.51.100.161".into(),
                from: SourceRef::None
            }),
            Err(EngineError::StaleConfirm)
        ));
        assert_eq!(inner.target_tx.borrow().target, Some(a), "ATEM은 그대로");
        assert!(matches!(
            engine.apply(Control::ConnectLink {
                address: "198.51.100.161".into(),
                from: at_a
            }),
            Ok(ControlOutcome::Link { .. })
        ));
        // 끊기: 확인창을 연 뒤 출처가 바뀌었으면 끊지 않는다.
        assert!(matches!(
            engine.apply(Control::Disconnect { from: at_a }),
            Err(EngineError::StaleConfirm)
        ));
        assert!(inner.receiving());
        // 송출 기준: 확인창이 본 역할(직접 운용)과 지금(받는 중)이 다르면 실행하지 않는다.
        let mode = inner.mixer.mode();
        assert!(matches!(
            engine.apply(Control::SetMode {
                mode: Mode::Me1,
                receiving: false
            }),
            Err(EngineError::StaleConfirm)
        ));
        assert_eq!(inner.mixer.mode(), mode);
        // 매핑 1:1: 확인창이 본 장비 A가 아니라 다른 장비 B가 활성이면 B의 매핑을 바꾸지 않는다.
        let link = SourceRef::Link {
            ip: Ipv4Addr::new(198, 51, 100, 161),
            port: crate::defaults::LINK_PORT,
        };
        let b = match engine
            .apply(Control::ConnectAtem {
                address: "192.0.2.161".into(),
                from: link,
            })
            .unwrap()
        {
            ControlOutcome::Atem { target } => target,
            other => unreachable!("{other:?}"),
        };
        inner.identified("ATEM Television Studio HD8 ISO", b);
        engine.set_mapping_entry(1, 2).unwrap();
        let before = inner.mixer.table();
        let key_a = profile_key("ATEM Television Studio HD8 ISO", a.ip);
        assert!(matches!(
            engine.apply(Control::ResetMapping { device: key_a }),
            Err(EngineError::StaleConfirm)
        ));
        assert_eq!(inner.mixer.table(), before);
        let key_b = profile_key("ATEM Television Studio HD8 ISO", b.ip);
        engine
            .apply(Control::ResetMapping { device: key_b })
            .unwrap();
        assert_eq!(inner.mixer.table()[0], 1);
        // 받을 네트워크: 확인창이 본 지금 값과 다르면 거절.
        assert!(matches!(
            engine.apply(Control::SetBind {
                ip: Ipv4Addr::LOCALHOST,
                from: Ipv4Addr::new(10, 0, 0, 1)
            }),
            Err(EngineError::StaleConfirm)
        ));
        engine.shutdown();
    }

    #[test]
    fn r14_01_resubmitting_the_connected_source_keeps_the_session_and_lights() {
        // 정상으로 받는 중(방송 중)에 같은 출처 주소를 다시 제출해도 새 세션을 만들지 않고 켜진 불을 끄지 않는다.
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        engine.connect_link("198.51.100.50").unwrap();
        let a = inner.link_tx.borrow().generation;
        inner.link_event(link::client::ClientEvent::Connected { generation: a });
        // 받는 쪽 작업이 출처 줄을 만들 때까지 기다린 뒤 '받는 중'으로 둔다.
        let started = Instant::now();
        while lock(&inner.link.inner).source.is_none() && started.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(row) = lock(&inner.link.inner).source.as_mut() {
            row.state = crate::model::LinkState::Connected;
        }
        let mut frame = [0u8; TALLY_SLOTS];
        frame[0] = 1;
        frame[1] = 2;
        inner.mixer.set_link_frame(a, Some(frame));
        assert_eq!(inner.mixer.frame()[..2], [1, 2]);
        engine.connect_link("198.51.100.50").unwrap();
        engine.connect_link("198.51.100.50:9911").unwrap();
        assert_eq!(
            inner.link_tx.borrow().generation,
            a,
            "새 세션을 만들지 않는다"
        );
        assert_eq!(inner.mixer.frame()[..2], [1, 2], "방송 중 불을 끄지 않는다");
        // 멈춘(보내는 쪽이 끊은) 상태에서 누르는 다시 받기는 새 세션이다.
        if let Some(row) = lock(&inner.link.inner).source.as_mut() {
            row.state = crate::model::LinkState::Stopped;
        }
        engine.connect_link("198.51.100.50").unwrap();
        assert_ne!(inner.link_tx.borrow().generation, a);
        engine.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn r4_02_unreadable_settings_are_never_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("link-unreadable");
        std::fs::create_dir_all(&dir).unwrap();
        let config = Config {
            atem_target: Some(AtemTarget {
                ip: Ipv4Addr::new(192, 168, 10, 240),
                port: atem_proto::ATEM_PORT,
            }),
            ..Config::default()
        };
        config::save_atomic(&dir, &config).unwrap();
        let path = dir.join("settings.json");
        let original = std::fs::read(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            // 관리자 권한 등으로 읽기 권한을 막을 수 없는 환경.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let engine = Engine::start(EngineOptions {
            persist: true,
            data_dir: Some(dir.clone()),
            ..options()
        })
        .unwrap();
        let warning = engine.startup_warning().unwrap_or_default().to_string();
        engine.set_link_send(true);
        std::thread::sleep(Duration::from_millis(300));
        engine.shutdown();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let after = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(after, original, "읽지 못한 설정 파일을 덮어쓰면 안 된다");
        assert!(warning.contains("저장하지 않습니다"), "{warning}");
    }

    #[test]
    fn r4_05_names_of_another_device_are_not_sent() {
        // 보내는 PC가 장비를 바꾼 직후, 앱이 넘긴 이름이 아직 예전 장비의 것이면 보내지 않고 "확인 중"으로 알린다.
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        let names: BTreeMap<u8, String> = [(1u8, "설교단".to_string())].into_iter().collect();
        engine.set_link_labels(Some("ATEM Mini@192.0.2.1"), &names);
        let meta = inner.sender_meta();
        assert!(meta.names_pending, "지금 장비(없음)와 다른 장비의 이름");
        assert!(meta.aliases.is_empty());
        engine.set_link_labels(None, &names);
        let meta = inner.sender_meta();
        assert!(!meta.names_pending);
        assert_eq!(meta.aliases, vec![(1, "설교단".to_string())]);
    }

    #[test]
    fn install_id_is_made_once_and_kept() {
        let dir = temp_dir("link-install");
        let persistent = || EngineOptions {
            persist: true,
            data_dir: Some(dir.clone()),
            ..options()
        };
        let first = {
            let engine = Engine::start(persistent()).unwrap();
            let id = engine.handle.inner.link_identity.install;
            engine.shutdown();
            id
        };
        let engine = Engine::start(persistent()).unwrap();
        assert_eq!(engine.handle.inner.link_identity.install, first);
        assert_ne!(
            engine.handle.inner.link_identity.node, first,
            "실행 번호는 따로 정한다"
        );
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sending_is_off_by_default_and_saved() {
        let engine = Engine::start(options()).unwrap();
        engine.handle.inner.link.record_refusal(link::RefusalRow {
            ip: Ipv4Addr::LOCALHOST,
            name: Some("비전홀".into()),
            code: crate::model::LinkProblemCode::SendDisabled,
            peer_version: None,
            at: Instant::now(),
            count: 1,
            peer_proto: None,
            install: Some(7),
        });
        assert!(!engine.snapshot().link.send_enabled);
        assert_eq!(engine.snapshot().link.refusals.len(), 1);
        assert!(!engine.handle.inner.sender_meta().send_enabled);
        engine.set_link_send(true);
        assert!(engine.snapshot().link.send_enabled);
        assert_eq!(
            engine.snapshot().link.refusals.len(),
            1,
            "켜도 '꺼짐' 거절 기록은 그 PC가 붙거나 만료될 때까지 남긴다(R14-03)"
        );
        engine.handle.inner.link.forget_refusals(8);
        assert_eq!(
            engine.snapshot().link.refusals.len(),
            1,
            "다른 PC가 붙어도 남는다"
        );
        engine.handle.inner.link.forget_refusals(7);
        assert!(
            engine.snapshot().link.refusals.is_empty(),
            "그 PC(설치 번호)가 붙으면 지운다"
        );
        assert!(lock(&engine.handle.inner.config).link_send);
        // 받는 PC가 응답 없이 사라진 기록은 보내기를 끄면 지운다(일부러 멈춘 것).
        engine.handle.inner.link.record_departed(link::DepartedRow {
            ip: Ipv4Addr::LOCALHOST,
            name: "비전홀".into(),
            install: 9,
            at: Instant::now(),
        });
        assert_eq!(engine.snapshot().link.departed.len(), 1);
        engine.set_link_send(false);
        assert!(engine.snapshot().link.departed.is_empty());
    }

    fn device(last: u8, tally_no: Option<u8>, sessions: u32) -> crate::tally_server::DeviceRow {
        let ip = Ipv4Addr::new(192, 168, 10, last);
        crate::tally_server::DeviceRow {
            number: tally_no
                .map(crate::tally_server::NumberState::known)
                .unwrap_or_default(),
            active_sessions: sessions,
            connects: 1,
            ..crate::tally_server::DeviceRow::new(ip)
        }
    }

    #[test]
    fn test_target_is_a_tally_number_between_1_and_40() {
        let devices = vec![
            device(11, Some(3), 1),
            device(12, Some(3), 1),
            device(13, None, 1),
            device(14, Some(41), 1),
            device(15, Some(5), 0),
            device(16, Some(3), 0),
        ];
        let ip = |last| TallyPick::Ip(Ipv4Addr::new(192, 168, 10, last));
        let number = |result: Result<(Slot, u32), PickError>| {
            result.map(|(slot, same)| (slot.number(), same))
        };
        // 앱이 고른 탈리(IP)의 지금 아는 번호. 같은 번호인 접속 탈리 대수도 함께 준다(끊긴 탈리는 세지 않는다).
        assert_eq!(number(pick_slot_from(&devices, ip(11))), Ok((3, 2)));
        // 번호를 아직 모르는 탈리, 범위 밖 번호(41), 접속해 있지 않은 탈리는 거부한다.
        assert_eq!(
            number(pick_slot_from(&devices, ip(13))),
            Err(PickError::NumberUnknown)
        );
        assert_eq!(
            number(pick_slot_from(&devices, ip(14))),
            Err(PickError::NumberOutOfRange)
        );
        assert_eq!(
            number(pick_slot_from(&devices, ip(15))),
            Err(PickError::NotConnected)
        );
        assert_eq!(
            number(pick_slot_from(&devices, ip(99))),
            Err(PickError::NotConnected)
        );
        // 번호를 직접 받는 경우.
        assert_eq!(
            number(pick_slot_from(&devices, TallyPick::Number(3))),
            Ok((3, 2))
        );
        assert_eq!(
            number(pick_slot_from(&devices, TallyPick::Number(40))),
            Ok((40, 0))
        );
        for out_of_range in [0u8, 41, 42, 255] {
            assert_eq!(
                number(pick_slot_from(&devices, TallyPick::Number(out_of_range))),
                Err(PickError::NumberOutOfRange),
                "{out_of_range}"
            );
        }
    }

    /// 탈리 서버가 포트를 열지 못하게 해 둔 엔진(탈리 목록을 시험이 직접 채워도 서버가 덮어쓰지 않는다).
    /// 포트를 쥔 소켓을 함께 돌려준다. 엔진은 기본 설정에서 전체 주소(0.0.0.0)에 바인드하므로 같은 전체
    /// 주소로 쥔다(윈도우는 127.0.0.1과 0.0.0.0의 같은 포트 바인드가 함께 있는 것을 허용한다).
    fn engine_with_idle_tally_server() -> (Engine, std::net::UdpSocket) {
        let held = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let mut options = options();
        options.tally_port = held.local_addr().unwrap().port();
        options.timings.bind_retry = Duration::from_secs(600);
        let engine = Engine::start(options).unwrap();
        let started = Instant::now();
        while !matches!(
            engine.snapshot().server.socket,
            crate::model::ServerState::BindFailed { .. }
        ) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "바인드 실패 상태가 돼야 한다"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        (engine, held)
    }

    #[test]
    fn r1_02_after_the_number_change_notice_the_old_number_cannot_be_picked() {
        // 번호 변경 알림이 돌아온 때부터, 그 탈리(IP)로 시작하는 시험은 옛 번호를 쓰지 못한다. 출처가 없는 PC에서
        // 알림 직후 색 진단을 시작해 옛 번호의 다른 탈리에 빨강이 나가는 일이 없다.
        let (engine, _held) = engine_with_idle_tally_server();
        let inner = engine.handle.inner.clone();
        let a = Ipv4Addr::new(192, 168, 10, 11);
        let b = Ipv4Addr::new(192, 168, 10, 12);
        lock(&inner.server.inner).devices = vec![device(11, Some(3), 1), device(12, Some(3), 1)];
        let mut events = engine.subscribe();

        // A를 깜빡이다가 A의 번호를 바꿨다고 알린다.
        let started = engine.identify_start(TallyPick::Ip(a)).unwrap();
        assert_eq!((started.tally_no, started.same_number), (3, 2));
        assert_eq!(engine.snapshot().identify.active.unwrap().same_number, 2);
        assert!(
            engine.tally_number_changed(a, Some(7)),
            "목록에 있는 탈리의 알림은 받는다"
        );
        let snapshot = engine.snapshot();
        assert_eq!(snapshot.identify.active, None, "그 번호의 깜빡임은 끝난다");
        assert_eq!(
            snapshot.identify.last.unwrap().reason,
            crate::model::IdentifyEndReason::NumberChanged
        );
        let row = snapshot.server.devices.iter().find(|d| d.ip == a).unwrap();
        assert_eq!(row.tally_no, None, "돌아온 때 이미 모름");
        // 이벤트를 본 쪽이 읽는 목록도 이미 새 상태다(위 스냅샷). 이벤트는 났다.
        let mut forgotten = false;
        while let Ok(event) = events.try_recv() {
            forgotten |= event == Event::TallyNumberForgotten { ip: a };
        }
        assert!(forgotten);

        // 알림 직후 A로 시작하는 시험은 옛 번호(3)를 쓰지 못한다.
        assert_eq!(
            engine.diag_start(TallyPick::Ip(a), None, None),
            Err(EngineError::Diag(DiagRefusal::NumberUnknown))
        );
        assert_eq!(
            engine.identify_start(TallyPick::Ip(a)),
            Err(EngineError::Identify(IdentifyRefusal::NumberUnknown))
        );
        assert_eq!(engine.snapshot().diag.running, None);
        assert!(inner.mixer.sent_frame().iter().all(|flags| *flags == 0));

        // 번호가 그대로인 B는 영향을 받지 않는다: A의 알림 뒤에 B로 시작한 깜빡임은 계속된다(R1-05).
        let started = engine.identify_start(TallyPick::Ip(b)).unwrap();
        assert_eq!((started.tally_no, started.same_number), (3, 1));
        assert!(engine.tally_number_changed(a, None));
        assert_eq!(
            engine
                .snapshot()
                .identify
                .active
                .map(|active| active.tally_no),
            Some(3),
            "이미 번호를 버린 A의 알림이 B의 깜빡임을 끝내지 않는다"
        );
        // R2-01: 목록에 없는 주소의 알림은 받지 않았다고 돌려준다(알려 준 새 번호를 조용히 버리고 성공하지 않는다).
        let unknown = Ipv4Addr::new(192, 168, 10, 99);
        assert!(!engine.tally_number_changed(unknown, Some(1)));
        assert_eq!(
            engine.execute(Command::TallyNumberChanged {
                ip: unknown,
                new_number: Some(1)
            }),
            Err(EngineError::UnknownTally(unknown))
        );
        assert_eq!(
            engine.execute_detailed(Command::TallyNumberChanged {
                ip: b,
                new_number: None
            }),
            Ok(CommandOutcome::Done),
            "목록에 있는 탈리는 받는다"
        );
        assert_eq!(
            engine.snapshot().identify.active,
            None,
            "B의 번호를 버렸으니 3번 깜빡임도 끝난다"
        );
        lock(&inner.server.inner).devices = vec![device(11, Some(3), 1), device(12, Some(3), 1)];

        // R1-10: 결과를 돌려주는 명령 진입점은 시작한 순간의 결과를 그대로 싣는다.
        assert_eq!(
            engine.execute_detailed(Command::IdentifyStart {
                target: TallyPick::Ip(b)
            }),
            Ok(CommandOutcome::IdentifyStarted(IdentifyStarted {
                tally_no: 3,
                same_number: 2
            }))
        );
        assert_eq!(
            engine.execute_detailed(Command::IdentifyStop),
            Ok(CommandOutcome::Stopped { was_running: true })
        );
        assert_eq!(
            engine.execute_detailed(Command::IdentifyStop),
            Ok(CommandOutcome::Stopped { was_running: false })
        );
        assert_eq!(
            engine.execute_detailed(Command::DiagStart {
                target: TallyPick::Ip(b),
                interval_ms: Some(50),
                count: None
            }),
            Ok(CommandOutcome::DiagStarted(DiagStarted {
                tally_no: 3,
                same_number: 2,
                interval_ms: 200,
                count: 300
            }))
        );
        assert_eq!(
            engine.execute_detailed(Command::DiagStop),
            Ok(CommandOutcome::Stopped { was_running: true })
        );
        lock(&inner.server.inner).devices = vec![device(11, None, 1), device(12, Some(3), 1)];

        // 색 진단의 스냅샷에도 같은 번호 대수가 실린다.
        engine
            .diag_start(TallyPick::Ip(b), Some(200), None)
            .unwrap();
        assert_eq!(engine.snapshot().diag.running.unwrap().same_number, 1);
        engine.shutdown();
    }

    #[test]
    fn every_way_of_choosing_a_source_ends_the_colour_diag_first() {
        let engine = Engine::start(options()).unwrap();
        let inner = engine.handle.inner.clone();
        let running = || engine.snapshot().diag.running.is_some();
        let last = || engine.snapshot().diag.last.map(|ended| ended.reason);
        let start = || engine.diag_start(TallyPick::Number(4), Some(200), None);
        use crate::model::DiagEndReason;

        // 수동 ATEM 연결.
        start().unwrap();
        assert!(running());
        engine.connect("192.0.2.10").unwrap();
        assert!(!running(), "명령이 돌아왔을 때 이미 끝나 있다");
        assert_eq!(last(), Some(DiagEndReason::SourceConnected));
        assert!(inner.mixer.sent_frame().iter().all(|flags| *flags == 0));
        assert_eq!(
            start(),
            Err(EngineError::Diag(DiagRefusal::SourceConnected)),
            "ATEM 접속 대상이 있으면(접속 시도 중이어도) 시작하지 않는다"
        );
        engine.disconnect();

        // 검색 후보 하나로 자동 연결.
        start().unwrap();
        inner.auto_suppressed.store(false, Ordering::Relaxed);
        add_candidate(&inner, Ipv4Addr::new(192, 0, 2, 11));
        inner.auto_connect_tick();
        assert!(inner.target_tx.borrow().target.is_some());
        assert!(!running());
        assert_eq!(last(), Some(DiagEndReason::SourceConnected));
        engine.disconnect();
        lock(&inner.discovery.inner).candidates.clear();

        // 다른 TallyBridge에서 받기.
        start().unwrap();
        engine.connect_link("198.51.100.77").unwrap();
        assert!(!running());
        assert_eq!(last(), Some(DiagEndReason::SourceConnected));
        assert!(inner.mixer.sent_frame().iter().all(|flags| *flags == 0));
        assert_eq!(
            start(),
            Err(EngineError::Diag(DiagRefusal::SourceConnected))
        );
        engine.disconnect();

        // 확인창을 거치는 명령(apply)도 같은 길이다.
        start().unwrap();
        engine
            .apply(crate::model::Control::ConnectAtem {
                address: "192.0.2.12".into(),
                from: crate::model::SourceRef::None,
            })
            .unwrap();
        assert!(!running());
        engine.disconnect();

        // 출처가 없으면 다시 할 수 있다.
        start().unwrap();
        assert!(running());
        engine.shutdown();
    }

    #[test]
    fn dropping_engine_also_blocks_new_connections() {
        let engine = Engine::start(options()).unwrap();
        let handle = engine.handle();
        drop(engine);
        assert_eq!(handle.connect("192.0.2.10"), Err(EngineError::ShuttingDown));
    }
}
