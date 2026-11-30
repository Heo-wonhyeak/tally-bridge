//! 앱 전체가 함께 쓰는 상태.
//!
//! 엔진은 [`tallybridge_engine::Engine`]이 만든 전용 런타임(별도 스레드)에서 돈다. 화면 명령은 엔진의
//! 짧은 동기 메서드만 부르므로 화면이 멈추거나 오류가 나도 중계는 계속된다.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use tallybridge_engine::logging::LogGuard;
use tallybridge_engine::probe::TallyLocks;
use tallybridge_engine::{Engine, EngineHandle, EngineOptions, Snapshot};
use tallybridge_tally_config::{
    BackupPasswordPolicy, BackupStore, HttpOptions, Mover, MoverOptions, TallyHttp,
    ValidationOptions,
};

use crate::env::RuntimeEnv;
use crate::finder::ScanReport;
use crate::jobs::JobSlot;
use crate::probe::Probes;
use crate::secrets::{MemoryStore, OsKeyring, SecretStore};
use crate::sites::SiteStore;
use crate::ui_settings::{DeviceUiView, UiSettings, UiSettingsStore};

/// 앱 상태.
pub struct Core {
    /// 실행 환경.
    pub env: RuntimeEnv,
    /// 돌아가는 엔진. 종료할 때 꺼내 `shutdown`(탈리 소등 → 설정 저장)을 부른다.
    engine: Mutex<Option<Engine>>,
    /// 엔진 조작 손잡이(엔진이 내려간 뒤에도 남아 있다. 명령은 그때 오류가 된다).
    pub handle: EngineHandle,
    /// 화면 설정.
    pub ui: UiSettingsStore,
    /// 장소 프로필.
    pub sites: SiteStore,
    /// 탈리 설정 작업 자리(한 번에 하나).
    pub jobs: Arc<JobSlot>,
    /// 탈리 설정 읽기·전송.
    pub mover: Mover,
    /// 주소 확인.
    pub probes: Probes,
    /// 탈리 웹 요청 잠금(엔진·주소 점검·장소 이동·탈리 찾기가 함께 쓴다).
    pub tally_locks: TallyLocks,
    /// 탈리 찾기: 지난 결과.
    pub scan: Mutex<Option<ScanReport>>,
    /// 탈리 찾기: 지금 찾는 중인지(한 번에 하나).
    pub scanning: AtomicBool,
    /// 탈리 찾기: 끝난 주소 수(진행 표시).
    pub scan_done: Arc<AtomicUsize>,
    /// 탈리 찾기: 찾을 주소 수.
    pub scan_total: AtomicUsize,
    /// 탈리 설정: 탈리에서 읽은 밝기·번호(주소별 마지막 값).
    pub device_reads: crate::devices::DeviceReads,
    /// 탈리 설정: 지금 읽는 중인지(한 번에 하나).
    pub reading_settings: AtomicBool,
    /// 탈리 설정: 엔진에 아직 알리지 못한 번호 변경(펌프가 다시 알린다).
    pub pending_numbers: crate::devices::PendingNumbers,
    /// 시작할 때 사용자에게 알릴 것.
    pub warnings: Vec<String>,
    /// 종료가 확정됐다.
    pub quitting: AtomicBool,
    /// 종료 확인창이 떠 있다.
    pub quit_dialog_open: AtomicBool,
    /// 로그 기록 손잡이.
    _log: Option<LogGuard>,
}

/// 화면에 보일 앱 정보.
#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    /// 앱 버전.
    pub version: String,
    /// `macos`·`windows`·`linux`.
    pub platform: &'static str,
    /// 설정·로그 폴더.
    pub data_dir: String,
    /// 로그 폴더.
    pub log_dir: String,
    /// 시뮬레이터 모드 설명(시뮬레이터가 아니면 `None`).
    pub sim_note: Option<String>,
    /// 시작할 때 생긴 경고.
    pub warnings: Vec<String>,
    /// 비밀번호를 어디에 저장하는지.
    pub secret_store: String,
}

/// 화면 설정과, 지금 연결된 장비에 적용되는 값.
#[derive(Debug, Clone, Serialize)]
pub struct UiView {
    /// 전체 설정.
    pub settings: UiSettings,
    /// 지금 장비의 키(제품명@IP). 장비를 모르면 `None`.
    pub device_key: Option<String>,
    /// 지금 장비의 제품명.
    pub product_name: Option<String>,
    /// 지금 장비에 적용되는 값.
    pub device: DeviceUiView,
}

/// 탈리 설정 읽기·저장에 쓸 HTTP 클라이언트. 엔진과 같은 탈리 요청 잠금을 쓴다. 시뮬레이터
/// 모드면 가짜 탈리 주소를 이 PC의 포트로 돌린다.
pub fn tally_http(env: &RuntimeEnv, locks: TallyLocks) -> TallyHttp {
    TallyHttp::with_routes_and_locks(HttpOptions::default(), env.sim_routes.clone(), locks)
}

/// 탈리 찾기에 쓸 HTTP 클라이언트. 시간 제한이 짧고 다시 시도하지 않는다. 잠금과 시뮬레이터 경로는
/// [`tally_http`]와 같다.
pub fn scan_http(env: &RuntimeEnv, locks: TallyLocks) -> TallyHttp {
    TallyHttp::with_routes_and_locks(
        tallybridge_tally_config::scan_http_options(),
        env.sim_routes.clone(),
        locks,
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Core {
    /// 엔진과 저장소를 띄운다. 실패하면 사용자에게 보일 이유를 돌려준다.
    pub fn start(env: RuntimeEnv) -> Result<Core, String> {
        let mut warnings = env.warnings.clone();
        let log = match tallybridge_engine::logging::init_file_logging(&env.data_dir) {
            Ok(guard) => Some(guard),
            Err(message) => {
                // 로그를 못 써도 중계는 해야 한다.
                warnings.push(message);
                None
            }
        };
        // 탈리 웹 요청 잠금 하나를 엔진·주소 점검·장소 이동이 함께 쓴다.
        let tally_locks = TallyLocks::new();
        let probes = Probes::new(&env, tally_locks.clone());
        // 시뮬레이터 모드에서는 이 PC 밖으로 아무것도 보내지 않는다: mDNS 검색을 끄고, 주소 감시는
        // 가짜 답을 쓰며 그 뒤에 탈리 페이지를 확인하러 실제 주소로 연결하지 않는다.
        let simulated = env.simulated();
        let engine = Engine::start(EngineOptions {
            data_dir: Some(env.data_dir.clone()),
            tally_probe_port: Some(env.sim_probe_port.unwrap_or(80)),
            tally_port: env.sim_tally_port.unwrap_or(tallybridge_engine::TALLY_PORT),
            address_checker: probes.engine_checker(),
            address_watch_page_check: !simulated,
            discovery: !simulated,
            tally_locks: tally_locks.clone(),
            link_port: Some(env.sim_link_port.unwrap_or(tallybridge_engine::LINK_PORT)),
            link_name: Some(env.pc_name.clone().unwrap_or_else(pc_name)),
            // 시뮬레이터 모드에서는 다른 TallyBridge에서 받기도 이 PC 주소로만 한다(저장된 바깥 출처를
            // 되살릴 때도 같다).
            link_target_allowed: simulated.then(local_only_guard),
            link_foreign_addrs: if simulated {
                env.sim_foreign_addrs.clone()
            } else {
                Vec::new()
            },
            ..EngineOptions::default()
        })
        .map_err(|e| e.to_string())?;
        if let Some(warning) = engine.startup_warning() {
            warnings.push(warning.to_string());
        }
        let handle = engine.handle();

        let (ui, ui_warning) = UiSettingsStore::load(&env.data_dir);
        warnings.extend(ui_warning);
        // 시뮬레이터 모드에서는 실제 키체인에 시험용 비밀번호를 남기지 않는다.
        let secrets: Arc<dyn SecretStore> = if env.simulated() {
            Arc::new(MemoryStore::default())
        } else {
            Arc::new(OsKeyring)
        };
        let (sites, sites_warning) = SiteStore::load(&env.data_dir, secrets);
        // 탈리 작업(이동·복구·되돌리기)이 준비 중이거나 열려 있으면 장소 프로필 편집을 막는다.
        let jobs = Arc::new(JobSlot::default());
        {
            let jobs = Arc::clone(&jobs);
            sites.set_edit_gate(Arc::new(move || jobs.ensure_no_job_for_edit()));
        }
        warnings.extend(sites_warning);

        let http = tally_http(&env, tally_locks.clone());
        let backups = BackupStore::new(
            env.data_dir.join("tally-config").join("backups"),
            BackupPasswordPolicy::Omit,
        );
        let options = MoverOptions {
            validation: ValidationOptions {
                warn_unchecked_addresses: true,
                ..ValidationOptions::default()
            },
            ..MoverOptions::default()
        };
        // 보내기 직전(탈리 잠금을 얻은 뒤 POST 시도마다) 지금의 OS 주소·탈리 서버 바인딩으로 목적지를 다시 확인한다.
        // 기기 설정(밝기·번호) 작업은 중계 PC 주소를 바꾸지 않으므로, 대신 그 탈리가 지금 송출 중인지 본다.
        let mover = Mover::new(http, backups, options)
            .with_address_prober(probes.tally_prober())
            .with_destination_guard(crate::devices::destination_guard(
                handle.clone(),
                Arc::clone(&jobs),
                env.sim_routes.clone(),
            ));

        Ok(Core {
            env,
            engine: Mutex::new(Some(engine)),
            handle,
            ui,
            sites,
            jobs,
            mover,
            probes,
            tally_locks,
            scan: Mutex::new(None),
            scanning: AtomicBool::new(false),
            scan_done: Arc::new(AtomicUsize::new(0)),
            scan_total: AtomicUsize::new(0),
            device_reads: crate::devices::DeviceReads::default(),
            reading_settings: AtomicBool::new(false),
            pending_numbers: crate::devices::PendingNumbers::default(),
            warnings,
            quitting: AtomicBool::new(false),
            quit_dialog_open: AtomicBool::new(false),
            _log: log,
        })
    }

    /// 엔진을 꺼낸다(종료할 때 한 번).
    pub fn take_engine(&self) -> Option<Engine> {
        lock(&self.engine).take()
    }

    /// 로그 폴더.
    pub fn log_dir(&self) -> PathBuf {
        self.env.data_dir.join("logs")
    }

    /// 앱 정보.
    pub fn info(&self) -> AppInfo {
        AppInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            platform: if cfg!(target_os = "macos") {
                "macos"
            } else if cfg!(target_os = "windows") {
                "windows"
            } else {
                "linux"
            },
            data_dir: self.env.data_dir.display().to_string(),
            log_dir: self.log_dir().display().to_string(),
            sim_note: self.env.sim_note(),
            warnings: self.warnings.clone(),
            secret_store: if self.env.simulated() {
                "메모리(시뮬레이터 모드 — 끄면 사라짐)".to_string()
            } else if cfg!(target_os = "macos") {
                "맥 키체인".to_string()
            } else if cfg!(target_os = "windows") {
                "윈도우 자격 증명 관리자".to_string()
            } else {
                "자격증명 저장소".to_string()
            },
        }
    }

    /// 지금 장비에 맞춘 화면 설정.
    ///
    /// 다른 TallyBridge에서 받는 중이면 보내는 PC가 알려 준 장비 키(제품명@IP)로 고른다(있어야 하는
    /// 탈리·카드 표시는 이 PC 것이고, 카메라 이름은 화면이 보내는 PC의 값을 쓴다).
    pub fn ui_view(&self, snapshot: &Snapshot) -> UiView {
        let settings = self.ui.get();
        let (device_key, product_name) = device_of(snapshot);
        let device = settings.resolve(device_key.as_deref(), product_name.as_deref());
        UiView {
            settings,
            device_key,
            product_name,
            device,
        }
    }
}

/// 화면 설정을 고를 장비(키, 제품명). 받는 중이면 보내는 PC의 장비.
pub fn device_of(snapshot: &Snapshot) -> (Option<String>, Option<String>) {
    match &snapshot.link.source {
        Some(source) => (source.profile_key.clone(), source.product_name.clone()),
        None => (
            snapshot.mapping.profile_key.clone(),
            snapshot.atem.product_name.clone(),
        ),
    }
}

/// 이 PC 주소(루프백 포함)만 허락하는 받기 주소 제한(시뮬레이터 모드).
fn local_only_guard() -> tallybridge_engine::LinkTargetGuard {
    std::sync::Arc::new(|ip: std::net::Ipv4Addr| {
        ip.is_loopback()
            || tallybridge_engine::list_ipv4()
                .unwrap_or_default()
                .iter()
                .any(|addr| addr.ip == ip)
    })
}

/// 두 대 연결 상대 화면에 보일 이 PC 이름. 맥은 공유 설정의 컴퓨터 이름, 그 밖에는 엔진 기본값.
fn pc_name() -> String {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output();
        if let Ok(output) = output {
            let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if output.status.success() && !name.is_empty() {
                return name;
            }
        }
    }
    tallybridge_engine::link::default_pc_name()
}

/// R4 회귀 시험: 엔진의 탈리 페이지 읽기와 장소 이동의 설정 읽기가 같은 탈리로 동시에 나가지 않는지.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tally_lock_tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const PAGE: &str =
        include_str!("../../../crates/tally-config/tests/fixtures/settings_page_v3_2plus.html");

    /// 가짜 탈리 웹 서버. 연결을 동시에 몇 개 받았는지(최대) 센다. ESP8266처럼 응답이 느리다.
    async fn fake_tally() -> (u16, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let served = Arc::new(AtomicUsize::new(0));
        let (a, p, s) = (active.clone(), peak.clone(), served.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (active, peak, served) = (a.clone(), p.clone(), s.clone());
                tokio::spawn(async move {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                        PAGE.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                    served.fetch_add(1, Ordering::SeqCst);
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (port, peak, served)
    }

    fn env(port: u16) -> RuntimeEnv {
        RuntimeEnv {
            data_dir: std::env::temp_dir(),
            start_hidden: false,
            sim_routes: HashMap::from([(Ipv4Addr::LOCALHOST, port)]),
            sim_probe_port: Some(port),
            sim_in_use: HashMap::new(),
            sim_tally_port: None,
            sim_link_port: None,
            sim_foreign_addrs: Vec::new(),
            sim_rest_delay: None,
            pc_name: None,
            qa_out: None,
            qa_flow: None,
            warnings: Vec::new(),
        }
    }

    /// 엔진 쪽 읽기(`engine_locks`)와 장소 이동 쪽 읽기(`mover_locks`)를 같은 탈리로 동시에 여러 번
    /// 보내고, 가짜 탈리가 받은 동시 연결의 최댓값을 돌려준다.
    async fn peak_with(engine_locks: TallyLocks, mover_locks: TallyLocks) -> usize {
        let (port, peak, served) = fake_tally().await;
        let env = env(port);
        let mover = Mover::new(
            tally_http(&env, mover_locks),
            BackupStore::new(
                std::env::temp_dir().join("tallybridge-lock-test"),
                BackupPasswordPolicy::Omit,
            ),
            MoverOptions::default(),
        );
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let locks = engine_locks.clone();
            tasks.push(tokio::spawn(async move {
                // 엔진의 신호 세기·번호 읽기와 같은 함수다.
                let page = tallybridge_engine::probe::probe_tally(
                    &locks,
                    Ipv4Addr::LOCALHOST,
                    port,
                    Duration::from_secs(3),
                )
                .await;
                assert!(page.is_some_and(|page| page.tally_no.is_some()));
            }));
            let mover = mover.clone();
            tasks.push(tokio::spawn(async move {
                // 장소 이동·복구의 "현재 설정 읽기"와 같은 경로다.
                mover.read_tally(Ipv4Addr::LOCALHOST).await.unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(served.load(Ordering::SeqCst), 8);
        peak.load(Ordering::SeqCst)
    }

    #[tokio::test]
    async fn engine_reads_and_move_requests_never_overlap_on_one_tally() {
        let locks = TallyLocks::new();
        let peak = peak_with(locks.clone(), locks).await;
        assert_eq!(peak, 1, "같은 탈리로 요청이 동시에 {peak}개 나갔다");
    }

    /// 되돌림 확인: 잠금을 따로 쓰면(고치기 전처럼) 가짜 탈리가 동시 연결을 잡아낸다. 즉 위 시험은
    /// 잠금을 함께 쓰지 않으면 실패한다.
    #[tokio::test]
    async fn separate_locks_would_overlap_so_the_detector_works() {
        let peak = peak_with(TallyLocks::new(), TallyLocks::new()).await;
        assert!(peak >= 2, "동시 연결을 감지하지 못했다(최대 {peak})");
    }

    /// 앱이 만드는 탈리 HTTP 클라이언트와 주소 확인이 넘겨받은 잠금을 그대로 쓰는지.
    #[test]
    fn app_parts_share_the_given_locks() {
        let locks = TallyLocks::new();
        let env = env(1);
        assert!(tally_http(&env, locks.clone()).locks().same_as(&locks));
        assert!(scan_http(&env, locks.clone()).locks().same_as(&locks));
        assert!(Probes::new(&env, locks.clone()).locks().same_as(&locks));
        assert!(!tally_http(&env, TallyLocks::new()).locks().same_as(&locks));
    }
}
