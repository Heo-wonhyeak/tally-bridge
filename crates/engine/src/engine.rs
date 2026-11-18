//! 엔진 본체와 UI용 공개 API.
//!
//! [`Engine::start`]가 전용 tokio 런타임(별도 스레드)을 만들고 그 안에서 ATEM 클라이언트,
//! 탈리 서버, 검색, 네트워크 감시를 돌린다. UI 스레드가 멈춰도 중계는 계속된다.
//! [`EngineHandle`]의 메서드는 모두 짧게 끝나는 동기 함수라 Tauri 명령에서 바로 부를 수 있다.

use std::net::Ipv4Addr;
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
    clamp_signal_poll_secs, Timings, DEFAULT_ADDRESS_WATCH_INTERVAL, DEFAULT_MODE,
    MAX_TALLY_CLIENTS, SIGNAL_POLL_GAP, TALLY_PORT, TALLY_SLOTS, TALLY_WEB_PORT,
};
use crate::discovery::{self, DiscoveryShared};
use crate::mixer::{identity_table, MapTable, Mixer};
use crate::model::{
    AddressWatchStatus, AtemState, AtemStatus, AtemTarget, Command, DiscoveryStatus, Event,
    MappingStatus, Mode, NetworkStatus, ProfileMatch, ProfileSummary, ServerStatus, Snapshot,
    TallyClientStatus, TallyDeviceStatus, TargetOrigin,
};
use crate::netwatch::{self, NetShared};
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
}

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

    /// 접속 대상을 바꾼다. `command_lock`을 쥔 채 부른다.
    fn set_target(&self, target: Option<AtemTarget>, origin: Option<TargetOrigin>) {
        if target.is_some() && self.is_shutting_down() {
            // 종료 중에는 다시 붙지 않는다(끈 탈리가 다시 켜진 채 남지 않게).
            return;
        }
        *lock(&self.active) = None;
        // 대상이 바뀌는 순간 예전 장비의 상태로 불이 켜져 있지 않게 먼저 끈다.
        self.mixer.reset_upstream();
        self.target_tx.send_modify(|spec| {
            spec.target = target;
            spec.origin = origin;
            spec.generation = spec.generation.wrapping_add(1);
        });
    }

    /// ATEM 제품명을 알았다. 저장된 매핑이 있으면 송출 시작 전에 적용한다.
    fn identified(&self, product_name: &str, target: AtemTarget) {
        // 매핑 변경 명령과 섞이면 방금 저장한 표 대신 예전 표가 적용될 수 있어 같이 직렬화한다.
        let _command = lock(&self.command_lock);
        if self.target_tx.borrow().target != Some(target) {
            return;
        }
        let key = profile_key(product_name, target.ip);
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
        {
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
    pub fn connect_target(&self, target: AtemTarget) -> Result<(), EngineError> {
        let _command = lock(&self.inner.command_lock);
        if self.inner.is_shutting_down() {
            return Err(EngineError::ShuttingDown);
        }
        self.inner.auto_suppressed.store(false, Ordering::Relaxed);
        lock(&self.inner.config).atem_target = Some(target);
        self.inner
            .set_target(Some(target), Some(TargetOrigin::Manual));
        self.inner.request_save();
        Ok(())
    }

    /// ATEM 연결을 끊는다. 탈리는 모두 꺼지고, 다시 연결하기 전까지 자동 연결도 하지 않는다.
    pub fn disconnect(&self) {
        let _command = lock(&self.inner.command_lock);
        self.inner.auto_suppressed.store(true, Ordering::Relaxed);
        lock(&self.inner.config).atem_target = None;
        self.inner.set_target(None, None);
        self.inner.request_save();
    }

    /// 송출 기준 모드를 바꾼다. 바로 반영되고 설정에 기억한다.
    pub fn set_mode(&self, mode: Mode) {
        let _command = lock(&self.inner.command_lock);
        lock(&self.inner.config).mode = Some(mode);
        self.inner.mixer.set_mode(mode);
        self.inner.emit(Event::ModeChanged { mode });
        self.inner.request_save();
    }

    /// 매핑 표 전체(40칸)를 바꾼다. `profile_key`가 없으면 지금 연결된 장비에 적용한다.
    pub fn set_mapping(&self, table: &[u16], profile_key: Option<&str>) -> Result<(), EngineError> {
        let table = normalize_table(table).map_err(EngineError::InvalidMapping)?;
        let _command = lock(&self.inner.command_lock);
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
        let seconds = clamp_signal_poll_secs(seconds);
        let _command = lock(&self.inner.command_lock);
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

    /// 직렬화된 명령을 실행한다(Tauri 명령 하나로 받을 때 쓴다).
    pub fn execute(&self, command: Command) -> Result<(), EngineError> {
        match command {
            Command::Connect { address } => self.connect(&address).map(|_| ()),
            Command::Disconnect => {
                self.disconnect();
                Ok(())
            }
            Command::SetMode { mode } => {
                self.set_mode(mode);
                Ok(())
            }
            Command::SetMapping { table, profile_key } => {
                self.set_mapping(&table, profile_key.as_deref())
            }
            Command::SetMappingEntry { slot, input } => self.set_mapping_entry(slot, input),
            Command::ResetMapping => self.reset_mapping(),
            Command::DeleteProfile { key } => self.delete_profile(&key),
            Command::SetBindInterface { ip } => {
                self.set_bind_interface(ip);
                Ok(())
            }
            Command::SetAutoConnect { enabled } => {
                self.set_auto_connect(enabled);
                Ok(())
            }
            Command::SetSignalPoll { seconds } => {
                self.set_signal_poll(seconds);
                Ok(())
            }
            Command::SetAddressWatch { addresses } => {
                self.set_address_watch(&addresses);
                Ok(())
            }
        }
    }

    /// 지금 탈리에게 보내는 플래그 40개.
    pub fn tally(&self) -> Vec<u8> {
        self.inner.mixer.frame().to_vec()
    }

    /// 전체 상태 스냅샷.
    pub fn snapshot(&self) -> Snapshot {
        let inner = &self.inner;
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
            ServerStatus {
                socket: s.socket,
                bind_ip: s.bind_ip,
                port: s.port,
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
                        tally_no: d.tally_no,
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

        Snapshot {
            engine_version: env!("CARGO_PKG_VERSION").to_string(),
            now_unix_ms: unix_ms_now(),
            mode: inner.mixer.mode(),
            default_mode: DEFAULT_MODE,
            atem,
            server,
            tally: inner.mixer.frame().to_vec(),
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
        let (config, startup_warning) = match &data_dir {
            Some(dir) => config::load(dir),
            None => (Config::default(), None),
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
            discovery: Arc::new(DiscoveryShared::new(discovery_note)),
            net: Arc::new(NetShared::default()),
            signal: Arc::new(SignalShared::default()),
            address_watch: Arc::new(WatchShared::default()),
            signal_tx,
            address_watch_tx,
            address_watch_interval: options.address_watch_interval,
            target_tx,
            bind_tx,
            events: events.clone(),
            save_tx,
            auto_suppressed: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            command_lock: Mutex::new(()),
            save_lock: Mutex::new(()),
            max_clients: options.max_tally_clients,
            settle: options.timings.discovery_settle,
        });

        let on_identified: atem_client::IdentifiedFn = {
            let inner = inner.clone();
            Arc::new(move |name: &str, target: AtemTarget| inner.identified(name, target))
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
        runtime.spawn(addrwatch::run(WatchCtx {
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
            mixer,
            events: events.clone(),
            timings: options.timings.clone(),
            on_identified,
        };
        spawn_supervised(&runtime, "atem-client", move || {
            atem_client::run(client_ctx.clone(), target_rx.clone())
        });
        let server_ctx = ServerCtx {
            shared: inner.server.clone(),
            frame_rx,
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
            inner.set_target(None, None);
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
        if let Some(runtime) = self.runtime.take() {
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
    fn dropping_engine_also_blocks_new_connections() {
        let engine = Engine::start(options()).unwrap();
        let handle = engine.handle();
        drop(engine);
        assert_eq!(handle.connect("192.0.2.10"), Err(EngineError::ShuttingDown));
    }
}
