//! 화면이 부르는 명령. 모두 오류를 사용자에게 보여 줄 한국어 문장으로 돌려준다.
//!
//! 오래 걸리는 일(탈리 읽기·보내기, 주소 점검, 키체인, 파일 대화상자)은 async 명령이나 블로킹
//! 스레드에서 한다. 엔진 명령은 짧은 동기 함수라 그대로 부른다. 어느 명령이 실패해도 엔진은 멈추지 않는다.

use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;
use tallybridge_engine::Snapshot;
use tallybridge_tally_config::{
    BackupSummary, MoveTarget, PlanKind, RecoverySession, RevertOptions, WifiAuth, SETUP_AP_ADDRESS,
};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_clipboard_manager::ClipboardExt as _;
use tauri_plugin_dialog::DialogExt as _;
use tauri_plugin_opener::OpenerExt as _;

use crate::core::{AppInfo, Core, UiView};
use crate::finder::{self, ArrivalWatch, ScanReport, ARRIVAL_LIMIT};
use crate::jobs::{EntryView, JobBody, JobView, RecoveryJob};
use crate::probe::{self, CheckReport};
use crate::revert::{self, RevertTarget};
use crate::sites::{ImportResult, SiteInput, SiteView};
use crate::ui_settings::{CardFilter, DeviceChange, Theme};

type Shared<'a> = State<'a, Arc<Core>>;
type Reply<T> = Result<T, String>;

fn text<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

/// 블로킹 일(키체인, 파일)을 화면 스레드 밖에서 한다.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Reply<T> + Send + 'static) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| "작업이 비정상 종료했습니다. 다시 시도하세요.".to_string())?
}

fn parse_ip(label: &str, value: &str) -> Reply<Ipv4Addr> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("{label}가 IPv4 주소가 아닙니다: \"{}\"", value.trim()))
}

fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 시뮬레이터 모드에서 가짜 탈리로 돌려 두지 않은 주소로는 보내지 않는다.
fn guard_address(core: &Core, ip: Ipv4Addr) -> Reply<()> {
    if core.env.allows_tally_request(ip) {
        Ok(())
    } else {
        Err(format!(
            "시뮬레이터 모드에서는 가짜 탈리 주소로만 보냅니다. {ip} 은(는) 가짜 탈리 목록(TALLYBRIDGE_SIM_ROUTES)에 없습니다."
        ))
    }
}

/// 지금 이 PC에 접속한 탈리(주소, 번호).
fn connected_tallies(snapshot: &Snapshot) -> Vec<(Ipv4Addr, Option<u8>)> {
    snapshot
        .server
        .devices
        .iter()
        .filter(|device| device.active_sessions > 0)
        .map(|device| (device.ip, device.tally_no))
        .collect()
}

// ───────────────────────── 상태 ─────────────────────────

/// 화면이 처음 열릴 때 한 번에 받는 것.
#[derive(Debug, Clone, Serialize)]
pub struct Initial {
    /// 앱 정보.
    pub info: AppInfo,
    /// 엔진 상태.
    pub snapshot: Snapshot,
    /// 화면 설정.
    pub ui: UiView,
    /// 로그인 시 자동 실행이 켜져 있는지(알 수 없으면 `None`).
    pub autostart: Option<bool>,
    /// 열려 있는 작업.
    pub job: Option<JobView>,
}

#[tauri::command]
pub fn get_initial(app: AppHandle, core: Shared<'_>) -> Reply<Initial> {
    let snapshot = core.handle.snapshot();
    Ok(Initial {
        info: core.info(),
        ui: core.ui_view(&snapshot),
        snapshot,
        autostart: app.autolaunch().is_enabled().ok(),
        job: core.jobs.current().map(|job| job.view()),
    })
}

#[tauri::command]
pub fn get_snapshot(core: Shared<'_>) -> Reply<Snapshot> {
    Ok(core.handle.snapshot())
}

#[tauri::command]
pub fn get_ui(core: Shared<'_>) -> Reply<UiView> {
    Ok(core.ui_view(&core.handle.snapshot()))
}

// ───────────────────────── ATEM·엔진 ─────────────────────────

/// 화면이 보낸 엔진 상태 변경 명령(ATEM 연결·받기·끊기·보내기·받는 PC 끊기·송출 기준·매핑·받을 네트워크·신호
/// 세기 주기). 확인창을 거친 명령은 확인창이 가리킨 대상을 함께 싣고, 엔진이 명령 잠금 안에서 그 대상이 그대로일
/// 때만 실행한다(바뀌었으면 거절하고 화면이 다시 확인받는다).
#[tauri::command]
pub fn apply_control(
    core: Shared<'_>,
    control: tallybridge_engine::Control,
) -> Reply<tallybridge_engine::ControlOutcome> {
    core.handle.apply(control).map_err(text)
}

// ───────────────────────── 화면 설정 ─────────────────────────

/// 장비별 화면 설정(있어야 하는 탈리·카메라 이름·카드 거르기)은 장비 키별로 저장된다. 화면이 본 장비 키(`device`)가
/// 지금 장비 키와 같을 때만(엔진 명령 잠금 안에서 확인) 그 장비의 설정을 바꾼다.
fn device_change(core: &Core, device: &str, change: DeviceChange) -> Reply<UiView> {
    let snapshot = core.handle.snapshot();
    if snapshot.link.source.is_some() && matches!(change, DeviceChange::Alias { .. }) {
        return Err(
            "다른 TallyBridge에서 받는 중이라 카메라 이름은 보내는 PC(ATEM이 연결된 PC)에서 바꿉니다."
                .into(),
        );
    }
    let (key, product) = crate::core::device_of(&snapshot);
    let (Some(key), Some(product)) = (key, product) else {
        return Err(
            "연결된 ATEM이 없어 어느 장비의 설정인지 알 수 없습니다. ATEM에 연결한 뒤 바꾸세요."
                .into(),
        );
    };
    if key != device {
        return Err(text(tallybridge_engine::EngineError::StaleConfirm));
    }
    core.handle
        .with_device(device, || core.ui.change_device(&key, &product, change))
        .map_err(text)??;
    let view = core.ui_view(&core.handle.snapshot());
    // 받는 PC에 보낼 카메라 이름도 바로 바꾼다.
    core.handle
        .set_link_labels(view.device_key.as_deref(), &link_labels(&view));
    Ok(view)
}

/// 받는 PC에 함께 보낼 카메라 이름(지금 장비의 별칭).
pub fn link_labels(view: &UiView) -> BTreeMap<u8, String> {
    view.device.ui.aliases.clone()
}

#[tauri::command]
pub fn set_theme(core: Shared<'_>, theme: Theme) -> Reply<UiView> {
    core.ui.set_theme(theme)?;
    Ok(core.ui_view(&core.handle.snapshot()))
}

#[tauri::command]
pub fn set_expected(core: Shared<'_>, numbers: Vec<u8>, device: String) -> Reply<UiView> {
    device_change(&core, &device, DeviceChange::Expected(numbers))
}

#[tauri::command]
pub fn set_alias(core: Shared<'_>, slot: u8, name: String, device: String) -> Reply<UiView> {
    device_change(&core, &device, DeviceChange::Alias { slot, name })
}

#[tauri::command]
pub fn set_card_filter(core: Shared<'_>, filter: CardFilter, device: String) -> Reply<UiView> {
    device_change(&core, &device, DeviceChange::Filter(filter))
}

// ───────────────────────── PC 기능 ─────────────────────────

#[tauri::command]
pub fn copy_text(app: AppHandle, value: String) -> Reply<()> {
    app.clipboard()
        .write_text(value)
        .map_err(|e| format!("복사하지 못했습니다: {e}"))
}

#[tauri::command]
pub fn open_log_folder(app: AppHandle, core: Shared<'_>) -> Reply<()> {
    let dir = core.log_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("로그 폴더를 만들지 못했습니다({}): {e}", dir.display()))?;
    app.opener()
        .open_path(dir.display().to_string(), None::<&str>)
        .map_err(|e| format!("로그 폴더를 열지 못했습니다({}): {e}", dir.display()))
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Reply<bool> {
    let manager = app.autolaunch();
    let result = if enabled {
        manager.enable()
    } else {
        manager.disable()
    };
    result.map_err(|e| format!("자동 시작을 바꾸지 못했습니다: {e}"))?;
    manager
        .is_enabled()
        .map_err(|e| format!("자동 시작 상태를 읽지 못했습니다: {e}"))
}

// ───────────────────────── 장소 프로필 ─────────────────────────

#[tauri::command]
pub fn list_sites(core: Shared<'_>) -> Reply<Vec<SiteView>> {
    Ok(core.sites.list())
}

#[tauri::command]
pub async fn save_site(core: Shared<'_>, input: SiteInput) -> Reply<SiteView> {
    let sites = core.sites.clone();
    blocking(move || sites.save(input)).await
}

#[tauri::command]
pub async fn delete_site(core: Shared<'_>, id: String) -> Reply<()> {
    let sites = core.sites.clone();
    blocking(move || sites.delete(&id)).await
}

/// 프로필을 파일로 내보낸다. 사용자가 저장을 취소하면 `None`.
#[tauri::command]
pub async fn export_site(
    app: AppHandle,
    core: Shared<'_>,
    id: String,
    include_password: bool,
) -> Reply<Option<String>> {
    let sites = core.sites.clone();
    blocking(move || {
        let name = sites
            .list()
            .into_iter()
            .find(|site| site.id == id)
            .map(|site| site.name)
            .ok_or_else(|| "내보낼 프로필이 없습니다. 목록을 새로 고치세요.".to_string())?;
        let json = sites.export_json(&id, include_password)?;
        let Some(path) = app
            .dialog()
            .file()
            .set_title("장소 프로필 내보내기")
            .add_filter("TallyBridge 장소 프로필", &["json"])
            .set_file_name(format!("{name}.tallybridge-site.json"))
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = path
            .into_path()
            .map_err(|e| format!("저장할 위치를 알 수 없습니다: {e}"))?;
        // 쓰다 실패해도 같은 이름의 예전 파일을 반쯤 쓴 파일로 덮지 않는다.
        crate::fsutil::write_bytes_atomic(&path, json.as_bytes())
            .map_err(|e| format!("파일을 쓰지 못했습니다({}): {e}", path.display()))?;
        Ok(Some(path.display().to_string()))
    })
    .await
}

/// 파일에서 프로필을 가져온다. 사용자가 고르기를 취소하면 `None`.
#[tauri::command]
pub async fn import_site(app: AppHandle, core: Shared<'_>) -> Reply<Option<ImportResult>> {
    let sites = core.sites.clone();
    blocking(move || {
        let Some(path) = app
            .dialog()
            .file()
            .set_title("장소 프로필 가져오기")
            .add_filter("TallyBridge 장소 프로필", &["json"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let path = path
            .into_path()
            .map_err(|e| format!("고른 파일을 알 수 없습니다: {e}"))?;
        let meta = std::fs::metadata(&path)
            .map_err(|e| format!("파일을 읽지 못했습니다({}): {e}", path.display()))?;
        if meta.len() > 1024 * 1024 {
            return Err(
                "파일이 너무 큽니다. TallyBridge 장소 프로필 파일이 맞는지 확인하세요.".into(),
            );
        }
        let text = tallybridge_engine::config::read_settings_text(&path)
            .map_err(|e| format!("파일을 읽지 못했습니다({}): {e}", path.display()))?;
        sites.import_json(&text).map(Some)
    })
    .await
}

/// 주소 점검 결과와 갱신된 프로필.
#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    /// 점검 결과.
    pub report: CheckReport,
    /// 결과를 저장한 프로필.
    pub site: SiteView,
}

/// 이 장소의 탈리 주소를 다른 기기가 쓰는지 점검하고 결과를 프로필에 저장한다.
#[tauri::command]
pub async fn check_site_addresses(core: Shared<'_>, id: String) -> Reply<CheckResult> {
    let (name, addresses, network) = core.sites.addresses_of(&id)?;
    let snapshot = core.handle.snapshot();
    let report = probe::check_site(
        &core.probes,
        &name,
        network,
        &addresses,
        &connected_tallies(&snapshot),
        &snapshot.network.addrs,
        unix_ms_now(),
    )
    .await?;
    let site = core
        .sites
        .set_address_check(&id, &addresses, report.check.clone())?;
    Ok(CheckResult { report, site })
}

// ───────────────────────── 장소 이동·되돌리기·복구 ─────────────────────────

#[tauri::command]
pub fn get_job(core: Shared<'_>) -> Reply<Option<JobView>> {
    Ok(core.jobs.current().map(|job| job.view()))
}

/// 접속한 탈리 중 고른 것들의 설정을 읽어 이동 미리보기를 만든다.
#[tauri::command]
pub async fn start_move(
    core: Shared<'_>,
    site_id: String,
    addresses: Vec<String>,
) -> Reply<JobView> {
    if addresses.is_empty() {
        return Err("옮길 탈리를 하나 이상 고르세요.".into());
    }
    let reservation = core.jobs.reserve("장소 이동")?;
    let snapshot = core.handle.snapshot();
    let connected = connected_tallies(&snapshot);
    let mut targets = Vec::with_capacity(addresses.len());
    for address in &addresses {
        let ip = parse_ip("탈리 주소", address)?;
        let tally_no = connected
            .iter()
            .find(|(addr, _)| *addr == ip)
            .map(|(_, no)| *no)
            .ok_or_else(|| {
                format!("{ip} 탈리는 지금 접속해 있지 않습니다. 목록을 새로 고치세요.")
            })?;
        guard_address(&core, ip)?;
        targets.push(MoveTarget {
            address: ip,
            expected_tally_no: tally_no.map(u16::from),
        });
    }
    // 작업 자리를 잡은 뒤에 읽으므로, 이 작업이 끝날 때까지 프로필은 바뀌지 않는다.
    let sites = core.sites.clone();
    let id = site_id.clone();
    let snapshot = blocking(move || sites.snapshot(&id)).await?;
    let profile = snapshot.profile;
    // 미리보기에서도 보내기 직전과 같은 공통 검사를 한다(이 PC가 그 장소의 중계 PC면 9910이 열려 있고 그 주소로 받는지).
    finder::check_destination(&core.handle.snapshot(), profile.relay_ip)?;
    tracing::info!(site = %profile.name, revision = snapshot.revision, "장소 이동: 프로필 스냅샷");
    let reservation = reservation.with_site_revision(snapshot.revision);
    let plan = core.mover.prepare_move(&profile, &targets).await;
    let entries = EntryView::from_plan_entries(&plan);
    let session = core.mover.start(plan);
    let job = reservation.commit(
        PlanKind::Move,
        format!("'{}'(으)로 이동", profile.name),
        Some(profile.name.clone()),
        JobBody::Session { session, entries },
    );
    Ok(job.view())
}

/// 세션으로 탈리 한 대를 보내는 **유일한** 곳. 보내기 직전마다 그 항목의 새 중계 PC 주소를 공통 검사
/// ([`finder::check_destination`])로 다시 확인한다(미리보기 뒤 바인딩·주소·탈리 서버 상태가 바뀌었을 수 있다).
/// 이 PC로 연결·장소 이동·되돌리기의 시험·일괄(장치마다)·개별 다시 보내기가 모두 여기를 거친다.
async fn guarded_send(
    handle: &tallybridge_engine::EngineHandle,
    session: &tallybridge_tally_config::MoveSession,
    trial: bool,
    index: usize,
) -> Reply<tallybridge_tally_config::TallyMoveState> {
    let plan = session.plan();
    let destination = plan
        .entries()
        .get(index)
        .and_then(|entry| entry.new_settings())
        .map(|settings| settings.relay_ip);
    if let Some(relay) = destination {
        finder::check_destination_for(plan.kind(), &handle.snapshot(), relay)?;
    }
    // 결과 상태를 버리지 않고 돌려준다(보내기 직전 고리의 실제 거부는 Ok 안의 Failed{DestinationRejected}다).
    if trial {
        session.send_trial(index).await.map_err(text)
    } else {
        session.send_one(index).await.map_err(text)
    }
}

#[tauri::command]
pub async fn send_trial(core: Shared<'_>, index: usize) -> Reply<JobView> {
    let job = core.jobs.require()?;
    let _busy = job.begin()?;
    let session = job.session()?.clone();
    job.set_trial_index(index);
    if job.kind == PlanKind::Relink {
        // 보내기 직전의 접속 목록을 적어 둔다. 그 뒤에 새로 접속한 것만 도착으로 본다.
        let watch = ArrivalWatch::begin(&core.handle.snapshot());
        job.with_arrival(|slot| *slot = Some(watch));
    }
    guarded_send(&core.handle, &session, true, index).await?;
    Ok(job.view())
}

#[tauri::command]
pub fn confirm_trial(core: Shared<'_>) -> Reply<JobView> {
    let job = core.jobs.require()?;
    if job.kind == PlanKind::Relink {
        return Err(
            "이 PC로 연결은 탈리가 이 PC에 접속한 것을 확인하면 저절로 다음 단계로 넘어갑니다."
                .into(),
        );
    }
    job.session()?.confirm_trial().map_err(text)?;
    Ok(job.view())
}

/// 시험이 확인된 뒤 대기 중인 나머지 탈리를 순서대로 보낸다. 한 대씩 [`guarded_send`]로 보내 장치마다 보내기
/// 직전에 공통 검사를 거친다(검사가 실패하면 거기서 멈추고 남은 탈리는 대기로 둔다). 한 대의 전송이 실패해도
/// 다음 탈리로 넘어가고 실패한 탈리는 자동으로 다시 보내지 않는다(세션의 일괄 전송과 같은 규칙).
#[tauri::command]
pub async fn send_rest(core: Shared<'_>, run: u64) -> Reply<JobView> {
    let job = core.jobs.require()?;
    let _busy = job.begin()?;
    let session = job.session()?.clone();
    if !session.trial_confirmed() {
        return Err(text(
            tallybridge_tally_config::SessionError::TrialNotConfirmed,
        ));
    }
    // 멈춤은 화면이 만든 실행 번호(`run`)로 묶는다. 이 실행이 시작되기 전에 온 그 번호의 멈춤도 지키고, 끝난
    // 실행의 늦은 멈춤은 다음 실행(다른 번호)을 멈추지 않는다. 기록·확인·소비는 Job의 한 잠금 안에서 한다.
    job.begin_rest(run);
    let count = session.plan().entries().len();
    let outcome = crate::jobs::run_rest(
        count,
        |index| {
            session
                .states()
                .get(index)
                .is_some_and(|entry| entry.status == tallybridge_tally_config::MoveStatus::Pending)
        },
        || job.stop_pending(run),
        core.env.rest_delay(),
        |index| guarded_send(&core.handle, &session, false, index),
    )
    .await;
    job.finish_rest(run);
    outcome?;
    Ok(job.view())
}

/// 일괄 이동을 멈춘다(보내는 중인 탈리는 끝까지 처리하고 다음 탈리부터 멈춘다).
#[tauri::command]
pub fn stop_rest(core: Shared<'_>, run: u64) -> Reply<()> {
    let job = core.jobs.require()?;
    // 일괄 전송은 앱이 한 대씩 보내므로 그 실행 번호에 멈춤을 남긴다(멈춤 표시는 이것 하나다).
    job.request_stop(run);
    Ok(())
}

#[tauri::command]
pub async fn send_one(core: Shared<'_>, index: usize) -> Reply<JobView> {
    let job = core.jobs.require()?;
    let _busy = job.begin()?;
    let session = job.session()?.clone();
    guarded_send(&core.handle, &session, false, index).await?;
    Ok(job.view())
}

#[tauri::command]
pub fn close_job(core: Shared<'_>) -> Reply<()> {
    core.jobs.close()
}

#[tauri::command]
pub fn list_backups(core: Shared<'_>) -> Reply<Vec<BackupSummary>> {
    core.mover
        .backups()
        .list()
        .map_err(|e| format!("백업 목록을 읽지 못했습니다: {e}"))
}

/// 백업에서 되돌릴 탈리 목록(원래 와이파이, 비밀번호를 가져올 프로필, 지금 주소 또는 제안 주소).
#[tauri::command]
pub fn revert_targets(core: Shared<'_>, backup_id: String) -> Reply<Vec<RevertTarget>> {
    let record = core
        .mover
        .backups()
        .load(&backup_id)
        .map_err(|e| format!("백업을 읽지 못했습니다: {e}"))?;
    let snapshot = core.handle.snapshot();
    Ok(revert::targets(
        &record,
        &core.sites.list(),
        &connected_tallies(&snapshot),
    ))
}

/// 백업으로 되돌리기 미리보기를 만든다.
///
/// 탈리마다 **그 탈리의 원래 와이파이 이름**과 같은 장소 프로필의 비밀번호를 쓴다
/// ([`revert::entry_auth`], 모호하면 시작하지 않는다). DHCP로 옮긴 탈리는 화면에서 확인·입력한
/// 지금 주소(`addresses`: 백업 항목 번호 → 주소)로 간다.
#[tauri::command]
pub async fn start_revert(
    core: Shared<'_>,
    backup_id: String,
    addresses: Option<BTreeMap<usize, String>>,
) -> Reply<JobView> {
    let reservation = core.jobs.reserve("되돌리기")?;
    let record = core
        .mover
        .backups()
        .load(&backup_id)
        .map_err(|e| format!("백업을 읽지 못했습니다: {e}"))?;
    let applied = record.possibly_applied();
    let overrides = revert::address_overrides(&record, &applied, &addresses.unwrap_or_default())?;
    for index in &applied {
        if let Some(entry) = record.entries.get(*index) {
            match overrides.get(index) {
                Some(ip) => guard_address(&core, *ip)?,
                None if entry.applied.static_ip => guard_address(&core, entry.applied.tally_ip)?,
                None => {}
            }
        }
    }

    // 원래 와이파이 이름 → 그 이름의 장소 프로필들의 비밀번호. 와이파이 이름과 비밀번호를 같은
    // 시점(한 번의 스냅샷)에서 읽는다.
    // 이 PC로 연결을 되돌릴 때는 와이파이를 바꾼 적이 없어 지금 탈리에서 읽은 비밀번호를 쓴다
    // (tally-config가 aIP만 원래 값으로 돌린다). 프로필 비밀번호를 찾지 않는다.
    let ssids: Vec<String> = if record.kind == PlanKind::Relink {
        Vec::new()
    } else {
        applied
            .iter()
            .filter_map(|index| record.entries.get(*index))
            .map(|entry| entry.original.wifi_ssid.clone())
            .collect()
    };
    let sites = core.sites.clone();
    let snapshot = blocking(move || sites.auth_by_ssid(&ssids)).await?;
    let mut auth_of_ssid: HashMap<String, Vec<(String, WifiAuth)>> = HashMap::new();
    for (ssid, list) in snapshot {
        for (name, auth, revision) in list {
            tracing::info!(site = %name, revision, "되돌리기: 비밀번호를 가져올 프로필 스냅샷");
            auth_of_ssid
                .entry(ssid.clone())
                .or_default()
                .push((name, auth));
        }
    }
    let entry_auth = revert::entry_auth(&record, &applied, &auth_of_ssid)?;

    let options = RevertOptions {
        entry_auth,
        address_overrides: overrides,
        ..RevertOptions::default()
    };
    let plan = core
        .mover
        .prepare_revert(&record, &options)
        .await
        .map_err(text)?;
    let entries = EntryView::from_plan_entries(&plan);
    let session = core.mover.start(plan);
    let job = reservation.commit(
        PlanKind::Revert,
        format!("되돌리기: {}", record.label),
        None,
        JobBody::Session { session, entries },
    );
    if record.kind == PlanKind::Relink {
        job.mark_reverts_relink();
    }
    Ok(job.view())
}

/// 복구 모드를 연다(아직 아무것도 읽거나 보내지 않는다).
#[tauri::command]
pub async fn start_recovery(core: Shared<'_>, site_id: String) -> Reply<JobView> {
    guard_address(&core, SETUP_AP_ADDRESS)?;
    let reservation = core.jobs.reserve("복구 모드")?;
    let sites = core.sites.clone();
    let snapshot = blocking(move || sites.snapshot(&site_id)).await?;
    let profile = snapshot.profile;
    tracing::info!(site = %profile.name, revision = snapshot.revision, "복구 모드: 프로필 스냅샷");
    let reservation = reservation.with_site_revision(snapshot.revision);
    let name = profile.name.clone();
    let session = RecoverySession::new(core.mover.clone(), profile);
    let job = reservation.commit(
        PlanKind::Recovery,
        format!("복구 모드: '{name}'"),
        Some(name),
        JobBody::Recovery(RecoveryJob::new(session)),
    );
    Ok(job.view())
}

#[tauri::command]
pub async fn recovery_read(core: Shared<'_>, expected_tally_no: Option<u16>) -> Reply<JobView> {
    let job = core.jobs.require()?;
    let _busy = job.begin()?;
    let recovery = job.recovery()?;
    let plan = recovery.session.read_current(expected_tally_no).await;
    recovery.set_preview(plan);
    Ok(job.view())
}

#[tauri::command]
pub async fn recovery_send(core: Shared<'_>) -> Reply<JobView> {
    let job = core.jobs.require()?;
    let _busy = job.begin()?;
    let recovery = job.recovery()?;
    let plan = recovery
        .take_preview()
        .ok_or_else(|| "먼저 '탈리 설정 읽기'로 지금 켜 둔 탈리를 읽으세요.".to_string())?;
    let state = guarded_recovery_send(&core.handle, &recovery.session, plan).await?;
    recovery.set_result(&state);
    Ok(job.view())
}

/// 복구 모드로 탈리 한 대에 설정을 보내는 **유일한** 곳. 보내기 직전에 계획의 새 중계 PC 주소를 장소 이동과 같은
/// 공통 규칙([`finder::check_destination_for`])으로 확인한다(Tailscale·자동 할당·루프백이면 보내지 않는다).
async fn guarded_recovery_send(
    handle: &tallybridge_engine::EngineHandle,
    session: &tallybridge_tally_config::RecoverySession,
    plan: tallybridge_tally_config::MovePlan,
) -> Reply<tallybridge_tally_config::TallyMoveState> {
    let snapshot = handle.snapshot();
    for entry in plan.entries() {
        if let Some(settings) = entry.new_settings() {
            finder::check_destination_for(plan.kind(), &snapshot, settings.relay_ip)?;
        }
    }
    session.send(plan).await.map_err(text)
}

#[tauri::command]
pub fn recovery_forget(core: Shared<'_>, tally_no: u16) -> Reply<JobView> {
    let job = core.jobs.require()?;
    job.recovery()?.session.forget(tally_no);
    Ok(job.view())
}

// ───────────────────────── 탈리 찾기·이 PC로 연결 ─────────────────────────

/// 탈리 찾기 상태.
#[derive(Debug, Clone, Serialize)]
pub struct ScanState {
    /// 지금 찾는 중인지.
    pub running: bool,
    /// 끝난 주소 수.
    pub done: usize,
    /// 찾을 주소 수.
    pub total: usize,
    /// 지난 결과(이 앱 접속 여부는 지금 기준으로 고친다).
    pub report: Option<ScanReport>,
}

/// 찾는 중 표시. 버리면 풀린다.
struct ScanGuard<'a>(&'a Core);

impl Drop for ScanGuard<'_> {
    fn drop(&mut self) {
        self.0.scanning.store(false, Ordering::SeqCst);
    }
}

fn begin_scan(core: &Core) -> Reply<ScanGuard<'_>> {
    core.scanning
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .map(|_| ScanGuard(core))
        .map_err(|_| "이미 탈리를 찾는 중입니다. 끝날 때까지 기다리세요.".to_string())
}

#[tauri::command]
pub fn get_scan(core: Shared<'_>) -> Reply<ScanState> {
    let snapshot = core.handle.snapshot();
    let mut report = core
        .scan
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(report) = report.as_mut() {
        finder::refresh_connected(report, &snapshot, &core.env.sim_routes);
    }
    Ok(ScanState {
        running: core.scanning.load(Ordering::SeqCst),
        done: core.scan_done.load(Ordering::Relaxed),
        total: core.scan_total.load(Ordering::Relaxed),
        report,
    })
}

/// 고른 연결의 네트워크에서 탈리를 찾는다(읽기만, 사용자가 눌렀을 때만).
#[tauri::command]
pub async fn scan_tallies(
    core: Shared<'_>,
    interface_ip: String,
    start: Option<String>,
    end: Option<String>,
) -> Reply<ScanReport> {
    let _scanning = begin_scan(&core)?;
    let snapshot = core.handle.snapshot();
    let plan = finder::plan_scan(
        &snapshot.network.addrs,
        &interface_ip,
        start.as_deref(),
        end.as_deref(),
        core.env.simulated(),
        &core.env.sim_routes,
    )?;
    core.scan_done.store(0, Ordering::Relaxed);
    core.scan_total
        .store(plan.addresses.len(), Ordering::Relaxed);
    tracing::info!(
        interface = %plan.interface.ip,
        range = %plan.range,
        count = plan.addresses.len(),
        "탈리 찾기 시작(GET / 만)"
    );
    let http = crate::core::scan_http(&core.env, core.tally_locks.clone());
    let results = tallybridge_tally_config::scan_addresses(
        &http,
        &plan.addresses,
        tallybridge_tally_config::DEFAULT_SCAN_CONCURRENCY,
        Some(Arc::clone(&core.scan_done)),
    )
    .await;
    let report = finder::build_report(
        &plan,
        &results,
        &core.handle.snapshot(),
        &core.env.sim_routes,
        unix_ms_now(),
    );
    tracing::info!(
        tallies = report.rows.len(),
        others = report.other_devices.len(),
        silent = report.silent,
        "탈리 찾기 끝"
    );
    *core
        .scan
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(report.clone());
    Ok(report)
}

/// 주소 하나를 직접 찾아본다(결과에 더한다).
#[tauri::command]
pub async fn scan_address(core: Shared<'_>, address: String) -> Reply<ScanReport> {
    let ip = tallybridge_tally_config::parse_ipv4_strict(address.trim())
        .map_err(|violation| format!("탈리 주소: {}", violation.message))?;
    guard_address(&core, ip)?;
    let _scanning = begin_scan(&core)?;
    let http = crate::core::scan_http(&core.env, core.tally_locks.clone());
    let results = tallybridge_tally_config::scan_addresses(&http, &[ip], 1, None).await;
    let previous = core
        .scan
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let report = match results.first() {
        Some(result) => finder::merge_one(
            previous,
            result,
            &core.handle.snapshot(),
            &core.env.sim_routes,
            unix_ms_now(),
        ),
        None => return Err("찾아보지 못했습니다. 다시 시도하세요.".into()),
    };
    *core
        .scan
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(report.clone());
    Ok(report)
}

/// 찾은 탈리들의 ATEM switcher IP를 이 PC 주소로 바꾸는 미리보기를 만든다(읽기만).
#[tauri::command]
pub async fn start_relink(
    core: Shared<'_>,
    addresses: Vec<String>,
    relay_ip: String,
) -> Reply<JobView> {
    if addresses.is_empty() {
        return Err("이 PC로 연결할 탈리를 하나 이상 고르세요.".into());
    }
    let snapshot = core.handle.snapshot();
    let relay = finder::check_relay(&snapshot, &relay_ip)?;
    let found = core
        .scan
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .ok_or_else(|| "먼저 '탈리 찾기'로 탈리를 찾으세요.".to_string())?;
    let mut targets = Vec::with_capacity(addresses.len());
    for address in &addresses {
        let ip = parse_ip("탈리 주소", address)?;
        let row = found
            .rows
            .iter()
            .find(|row| row.address == ip && row.kind == "tally")
            .ok_or_else(|| {
                format!("{ip} 은(는) 탈리 찾기 결과에 없는 탈리입니다. 다시 찾아 주세요.")
            })?;
        guard_address(&core, ip)?;
        targets.push(MoveTarget {
            address: ip,
            expected_tally_no: row.tally_no,
        });
    }
    let reservation = core.jobs.reserve("이 PC로 연결")?;
    let plan = core.mover.prepare_relink(relay, &targets).await;
    let entries = EntryView::from_plan_entries(&plan);
    let session = core.mover.start(plan);
    let job = reservation.commit(
        PlanKind::Relink,
        format!("이 PC({relay})로 연결"),
        None,
        JobBody::Session { session, entries },
    );
    Ok(job.view())
}

/// 시험 1대의 도착 확인 결과.
#[derive(Debug, Clone, Serialize)]
pub struct ArrivalView {
    /// 작업.
    pub job: JobView,
    /// 시험 1대가 이번 확인에서 도착했으면 접속한 주소.
    pub arrived: Option<Ipv4Addr>,
    /// 기다린 시간(ms).
    pub waited_ms: u64,
    /// 기다리는 시간 한도(ms).
    pub limit_ms: u64,
    /// 한도를 넘겼는지.
    pub timed_out: bool,
    /// 수락된 탈리 중 지금 그 탈리의 주소로 이 PC에 접속해 있는 것의 순번(결과 단계 표시용).
    pub joined: Vec<usize>,
}

/// 이 PC로 연결: 시험으로 보낸 탈리가 **그 주소로** 이 PC에 새로 접속했는지 엔진 접속 목록으로 본다.
/// 접속했으면 시험 이동을 확인 처리한다(나머지를 보낼 수 있게 된다). 번호만 같은 다른 탈리는 도착이
/// 아니다. `restart`면 기다리는 시간을 처음부터 센다. 결과 단계에서도 불러 탈리별 접속을 본다.
#[tauri::command]
pub fn check_arrival(core: Shared<'_>, restart: bool) -> Reply<ArrivalView> {
    let job = core.jobs.require()?;
    if job.kind != PlanKind::Relink {
        return Err("이 PC로 연결 작업에서만 쓰는 기능입니다.".into());
    }
    let session = job.session()?.clone();
    let index = job
        .trial_index()
        .ok_or_else(|| "아직 시험으로 보낸 탈리가 없습니다.".to_string())?;
    let states = session.states();
    let state = states
        .iter()
        .find(|state| state.index == index)
        .cloned()
        .ok_or_else(|| "시험으로 보낸 탈리를 찾지 못했습니다.".to_string())?;
    if !matches!(
        state.status,
        tallybridge_tally_config::MoveStatus::Accepted { .. }
    ) {
        return Err("시험으로 보낸 탈리가 아직 수락되지 않았습니다.".into());
    }
    let snapshot = core.handle.snapshot();
    let routes = &core.env.sim_routes;
    let joined: Vec<usize> = states
        .iter()
        .filter(|s| {
            matches!(
                s.status,
                tallybridge_tally_config::MoveStatus::Accepted { .. }
            )
        })
        .filter(|s| {
            finder::joined_address(&snapshot, &finder::same_tally_addresses(s.address, routes))
                .is_some()
        })
        .map(|s| s.index)
        .collect();
    let limit_ms = u64::try_from(ARRIVAL_LIMIT.as_millis()).unwrap_or(u64::MAX);
    if session.trial_confirmed() {
        return Ok(ArrivalView {
            job: job.view(),
            arrived: None,
            waited_ms: 0,
            limit_ms,
            timed_out: false,
            joined,
        });
    }
    let addresses = finder::same_tally_addresses(state.address, routes);
    let (arrived, waited) = job.with_arrival(|slot| {
        let watch = slot.get_or_insert_with(|| ArrivalWatch::begin(&snapshot));
        if restart {
            watch.restart_clock();
        }
        (watch.arrived(&snapshot, &addresses), watch.waited())
    });
    if let Some(ip) = arrived {
        tracing::info!(%ip, tally_no = ?state.tally_no, "이 PC로 연결: 시험 1대가 이 PC에 접속했습니다");
        session.confirm_trial().map_err(text)?;
    }
    Ok(ArrivalView {
        job: job.view(),
        arrived,
        waited_ms: u64::try_from(waited.as_millis()).unwrap_or(u64::MAX),
        limit_ms,
        timed_out: arrived.is_none() && waited >= ARRIVAL_LIMIT,
        joined,
    })
}

// ───────────────────────── 도움말 ─────────────────────────

/// 첫 실행 안내('처음 시작하기' 권유)를 다시 띄우지 않는다.
#[tauri::command]
pub fn dismiss_onboarding(core: Shared<'_>) -> Reply<UiView> {
    core.ui.dismiss_onboarding()?;
    Ok(core.ui_view(&core.handle.snapshot()))
}

// ───────────────────────── 화면 자동 확인(개발용) ─────────────────────────

/// 화면 자동 확인·캡처를 할지. `qa` 기능으로 빌드하고 `TALLYBRIDGE_QA_OUT`을 줬을 때만 켜진다.
#[tauri::command]
pub fn qa_enabled(core: Shared<'_>) -> Reply<bool> {
    Ok(cfg!(feature = "qa") && core.env.qa_out.is_some())
}

/// 화면 자동 확인에서 돌릴 흐름 이름(`TALLYBRIDGE_QA_FLOW`, 없으면 기본 흐름).
#[tauri::command]
pub fn qa_flow(core: Shared<'_>) -> Reply<Option<String>> {
    Ok(core.env.qa_flow.clone())
}

/// 캡처 한 장을 저장한다(`qa` 기능으로 빌드했을 때만).
#[tauri::command]
pub fn qa_save(core: Shared<'_>, name: String, data_url: String) -> Reply<String> {
    crate::qa::save(&core, &name, &data_url)
}

/// 화면 자동 확인 기록 한 줄을 남긴다(`qa` 기능으로 빌드했을 때만).
#[tauri::command]
pub fn qa_log(core: Shared<'_>, line: String) -> Reply<()> {
    crate::qa::log(&core, &line)
}

/// 앱 창 핸들이 필요한 명령을 위해 메인 창을 앞으로 가져온다.
#[tauri::command]
pub fn show_window(app: AppHandle) -> Reply<()> {
    if let Some(window) = app.get_webview_window(crate::shell::MAIN_WINDOW) {
        let _ = window.show();
        let _ = window.set_focus();
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    /// 대상 확인이 필요 없는 화면 명령과 그 이유. 여기 없는 명령은 엔진 상태 변경(`apply_control`, 확인창이 가리킨
    /// 대상을 함께 실음)이거나 장비별 화면 설정(`device`를 받음)이어야 한다.
    const EXCEPTIONS: &[(&str, &str)] = &[
        ("get_initial", "읽기"),
        ("get_snapshot", "읽기"),
        ("get_ui", "읽기"),
        ("set_theme", "이 PC 화면 밝기(엔진·장비 상태와 무관)"),
        ("copy_text", "클립보드"),
        ("open_log_folder", "폴더 열기"),
        ("set_autostart", "이 PC 자동 시작(OS 설정)"),
        ("list_sites", "읽기"),
        (
            "save_site",
            "장소 프로필(개정 번호로 저장, 작업 중에는 막힘)",
        ),
        ("delete_site", "장소 프로필(id로 지정, 작업 중에는 막힘)"),
        ("export_site", "파일로 내보내기(읽기)"),
        ("import_site", "파일에서 가져오기(새 프로필)"),
        ("check_site_addresses", "주소 점검(읽기, 탈리에 쓰지 않음)"),
        ("get_job", "읽기"),
        (
            "start_move",
            "작업 시작: 미리보기·확인 단계를 거치고 탈리마다 보내기 직전 목적지 검사",
        ),
        (
            "start_revert",
            "작업 시작: 미리보기·확인 단계를 거치고 탈리마다 보내기 직전 목적지 검사",
        ),
        (
            "start_recovery",
            "작업 시작: 미리보기·확인 단계를 거치고 보내기 직전 목적지 검사",
        ),
        (
            "start_relink",
            "작업 시작: 미리보기·확인 단계를 거치고 탈리마다 보내기 직전 목적지 검사",
        ),
        (
            "send_trial",
            "열린 작업의 계획(작업 슬롯·busy) + 보내기 직전 목적지 검사",
        ),
        ("confirm_trial", "열린 작업의 단계"),
        (
            "send_rest",
            "열린 작업의 계획 + 실행 번호 + 보내기 직전 목적지 검사",
        ),
        ("stop_rest", "실행 번호로 지정"),
        ("send_one", "열린 작업의 계획 + 보내기 직전 목적지 검사"),
        ("close_job", "작업 슬롯"),
        ("list_backups", "읽기"),
        ("revert_targets", "읽기"),
        ("recovery_read", "열린 복구 작업(읽기)"),
        (
            "recovery_send",
            "열린 복구 작업의 미리보기 + 보내기 직전 목적지 검사",
        ),
        ("recovery_forget", "열린 복구 작업의 화면 기록"),
        ("get_scan", "읽기"),
        ("scan_tallies", "탈리 찾기(읽기만)"),
        ("scan_address", "주소 확인(읽기만)"),
        ("check_arrival", "열린 작업의 도착 확인(읽기)"),
        ("dismiss_onboarding", "첫 실행 안내 닫기(화면 설정)"),
        ("qa_enabled", "개발용"),
        ("qa_flow", "개발용"),
        ("qa_save", "개발용"),
        ("qa_log", "개발용"),
        ("show_window", "창 표시"),
    ];

    /// 장비별 화면 설정 명령(화면이 본 장비 키 `device`가 지금 장비일 때만 바꾼다).
    const DEVICE_COMMANDS: &[&str] = &["set_expected", "set_alias", "set_card_filter"];

    #[test]
    fn r19_every_state_changing_command_is_checked_against_its_target() {
        // 이 파일의 화면 명령(#[tauri::command])을 기계적으로 모아 분류한다.
        let whole = include_str!("commands.rs").replace("\r\n", "\n");
        let source = &whole[..whole.find("#[cfg(test)]").unwrap()];
        let mut names = Vec::new();
        for chunk in source.split("#[tauri::command]").skip(1) {
            let head = chunk.trim_start();
            let name_start = head.find("fn ").unwrap() + 3;
            let name: String = head[name_start..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let signature = &head[..head.find('{').unwrap()];
            if name == "apply_control" {
                // 엔진 상태 변경은 이 하나로(확인창 대상은 Control 안에 실린다).
                assert!(signature.contains("tallybridge_engine::Control"));
            } else if DEVICE_COMMANDS.contains(&name.as_str()) {
                assert!(
                    signature.contains("device: String"),
                    "{name}: 화면이 본 장비 키를 받지 않는다"
                );
            } else {
                assert!(
                    EXCEPTIONS.iter().any(|(exception, _)| *exception == name),
                    "{name}: 분류되지 않은 화면 명령. 엔진 상태 변경이면 apply_control로, 예외면 이유와 함께 EXCEPTIONS에"
                );
            }
            names.push(name);
        }
        // 엔진 상태를 바꾸던 개별 명령이 남아 있지 않다(모두 apply_control로).
        for old in [
            "connect_atem",
            "connect_link",
            "disconnect_atem",
            "set_link_send",
            "kick_link_receiver",
            "set_mode",
            "set_mapping_entry",
            "reset_mapping",
            "set_bind_interface",
            "set_signal_poll",
        ] {
            assert!(!names.iter().any(|name| name == old), "{old}가 남아 있다");
        }
        for (exception, _) in EXCEPTIONS {
            assert!(
                names.iter().any(|name| name == exception),
                "없는 명령: {exception}"
            );
        }
    }
}
