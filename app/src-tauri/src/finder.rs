//! 탈리 찾기와 이 PC로 연결.
//!
//! - **탈리 찾기**: 사용자가 누를 때만, 고른 이 PC 연결(인터페이스)의 네트워크에서 `GET /`(80번)로 탈리
//!   설정 페이지를 찾는다. /24보다 작은 네트워크만 자동 범위이고 더 크면 시작~끝 주소를 받는다.
//!   동시 연결 16개, 짧은 시간 제한, 엔진·장소 이동과 같은 탈리 요청 잠금([`tallybridge_tally_config::scan`]).
//!   시뮬레이터 모드에서는 실제 네트워크를 찾지 않고 가짜 탈리 주소(`TALLYBRIDGE_SIM_ROUTES`)만 본다.
//! - **이 PC로 연결**: 찾은 탈리의 ATEM switcher IP만 이 PC 주소로 바꾼다. 이 PC 주소는 이 PC에 있는
//!   주소여야 하고(여기서 확인), 탈리와 같은 네트워크여야 한다(계획 검사에서 확인).
//! - **도착 자동 확인**: 같은 장소라 이 PC가 직접 본다. 시험 1대를 보낸 순간의 엔진 접속 목록을 적어 두고,
//!   그 뒤에 **그 탈리의 주소**에서 **새로** 접속하면 도착으로 본다. 번호만 같은 다른 탈리는 근거가 되지
//!   않는다(같은 번호가 여러 대일 수 있다). 시뮬레이터에서는 가짜 탈리의 접속 주소가 설정상 주소와 달라,
//!   같은 가짜 탈리(같은 루프백 포트)로 돌려 둔 주소만 같은 기기로 본다([`same_tally_addresses`]).

use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use serde::Serialize;
use tallybridge_engine::{LocalAddr, Snapshot};
use tallybridge_tally_config::{
    auto_scan_range, manual_scan_range, parse_ipv4_strict, PlanKind, ScanOutcome, ScanResult,
    WifiState,
};

/// 도착을 기다리는 시간(탈리 재시작 + 와이파이 접속은 보통 15~25초).
pub const ARRIVAL_LIMIT: Duration = Duration::from_secs(90);

/// 찾은 주소 한 줄(화면용). 비밀번호는 없다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanRow {
    /// 주소.
    pub address: Ipv4Addr,
    /// `tally` · `old_firmware` · `unreadable` · `not_tally` · `no_response`.
    pub kind: &'static str,
    /// 탈리 번호.
    pub tally_no: Option<u16>,
    /// 탈리 이름.
    pub tally_name: Option<String>,
    /// 탈리가 지금 보고 있는 ATEM switcher IP(`aIP`).
    pub relay_ip: Option<Ipv4Addr>,
    /// 탈리가 보고한 ATEM 접속 상태 원문.
    pub atem_status: Option<String>,
    /// 와이파이 이름.
    pub wifi_ssid: Option<String>,
    /// 고정 IP인지.
    pub static_ip: Option<bool>,
    /// 신호 세기(dBm).
    pub signal_dbm: Option<i32>,
    /// 와이파이에 붙어 있다고 보고했는지.
    pub wifi_connected: Option<bool>,
    /// 지금 이 앱(중계 서버)에 그 주소로 접속해 있는지([`same_tally_addresses`]).
    pub connected_here: bool,
    /// ATEM switcher IP가 이 PC의 주소인지.
    pub points_here: bool,
    /// 이 PC의 주소이긴 하지만 탈리 접속을 받지 않는 주소(Tailscale 등)를 보고 있다. '이 PC로 연결'로 고칠 수 있다.
    pub points_other_local: bool,
    /// 같은 번호의 탈리가 결과에 2대 이상인지.
    pub duplicate: bool,
    /// 설명(탈리가 아니거나 읽지 못한 이유).
    pub detail: Option<String>,
}

/// 탈리 찾기 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanReport {
    /// 찾은 연결 이름.
    pub interface: String,
    /// 그 연결의 이 PC 주소.
    pub interface_ip: Ipv4Addr,
    /// 프리픽스 길이.
    pub prefix_len: u8,
    /// 찾은 범위(사람이 읽는 글).
    pub range: String,
    /// 요청을 보낸 주소 수.
    pub scanned: usize,
    /// 탈리(또는 탈리로 보이는 기기) 줄. 번호 순.
    pub rows: Vec<ScanRow>,
    /// 웹 응답은 있지만 탈리가 아닌 주소.
    pub other_devices: Vec<Ipv4Addr>,
    /// 응답이 없는 주소 수.
    pub silent: usize,
    /// 같은 번호가 2대 이상인 탈리 번호.
    pub duplicates: Vec<u16>,
    /// 시뮬레이터 모드 설명.
    pub sim_note: Option<String>,
    /// 끝난 시각(유닉스 ms).
    pub finished_unix_ms: u64,
}

/// 찾을 범위.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanPlan {
    /// 고른 연결.
    pub interface: LocalAddr,
    /// 요청을 보낼 주소.
    pub addresses: Vec<Ipv4Addr>,
    /// 사람이 읽는 범위.
    pub range: String,
    /// 시뮬레이터 모드 설명.
    pub sim_note: Option<String>,
}

fn parse(label: &str, text: &str) -> Result<Ipv4Addr, String> {
    parse_ipv4_strict(text.trim()).map_err(|violation| format!("{label}: {}", violation.message))
}

/// 찾을 범위를 정한다.
///
/// `sim_routes`가 비어 있지 않으면(시뮬레이터 모드) 범위 안에서 가짜 탈리 주소만 남긴다. 이 PC의
/// 주소는 언제나 뺀다.
pub fn plan_scan(
    addrs: &[LocalAddr],
    interface_ip: &str,
    start: Option<&str>,
    end: Option<&str>,
    simulated: bool,
    sim_routes: &HashMap<Ipv4Addr, u16>,
) -> Result<ScanPlan, String> {
    let ip = parse("찾을 연결", interface_ip)?;
    let interface = addrs
        .iter()
        .find(|addr| addr.ip == ip)
        .cloned()
        .ok_or_else(|| {
            format!(
                "{ip} 은(는) 지금 이 PC의 주소가 아닙니다. 네트워크 연결을 확인하고 다시 고르세요."
            )
        })?;
    let (mut addresses, range) = match (
        start.map(str::trim).filter(|s| !s.is_empty()),
        end.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(start), Some(end)) => {
            let (start, end) = (parse("시작 주소", start)?, parse("끝 주소", end)?);
            (
                manual_scan_range(start, end, ip, interface.prefix_len)?,
                format!("{start} ~ {end}"),
            )
        }
        (None, None) => {
            let list = auto_scan_range(ip, interface.prefix_len)?;
            let range = match (list.first(), list.last()) {
                (Some(first), Some(last)) => format!("{first} ~ {last}"),
                _ => "없음".to_string(),
            };
            (list, range)
        }
        _ => return Err("시작 주소와 끝 주소를 둘 다 입력하거나 둘 다 비우세요.".into()),
    };
    addresses.retain(|candidate| addrs.iter().all(|addr| addr.ip != *candidate));
    let mut sim_note = None;
    if simulated {
        let before = addresses.len();
        addresses.retain(|candidate| sim_routes.contains_key(candidate));
        sim_note = Some(format!(
            "시뮬레이터 모드: 실제 네트워크는 찾지 않고, 범위 안 주소 {before}개 중 가짜 탈리 주소 {}개만 확인했습니다.",
            addresses.len()
        ));
    }
    Ok(ScanPlan {
        interface,
        addresses,
        range,
        sim_note,
    })
}

fn row_of(result: &ScanResult, snapshot: &Snapshot) -> ScanRow {
    let mut row = ScanRow {
        address: result.address,
        kind: "no_response",
        tally_no: None,
        tally_name: None,
        relay_ip: None,
        atem_status: None,
        wifi_ssid: None,
        static_ip: None,
        signal_dbm: None,
        wifi_connected: None,
        connected_here: false,
        points_here: false,
        points_other_local: false,
        duplicate: false,
        detail: None,
    };
    match &result.outcome {
        ScanOutcome::Tally { page } => {
            let settings = &page.settings;
            row.kind = "tally";
            row.tally_no = Some(settings.tally_no);
            row.tally_name = Some(settings.tally_name.clone());
            row.relay_ip = Some(settings.relay_ip);
            row.atem_status = page.status.atem_status.clone();
            row.wifi_ssid = Some(settings.wifi_ssid.clone());
            row.static_ip = Some(settings.static_ip);
            row.signal_dbm = page.status.signal_dbm;
            row.wifi_connected = page.status.wifi.map(|wifi| wifi == WifiState::Connected);
            row.points_here = points_here(snapshot, settings.relay_ip);
            row.points_other_local = points_other_local(snapshot, settings.relay_ip);
        }
        ScanOutcome::OldFirmware { family } => {
            row.kind = "old_firmware";
            row.detail = Some(format!(
                "탈리지만 펌웨어가 오래됐습니다({family}). 이 앱으로는 바꿀 수 없습니다. USB로 새 펌웨어를 설치하세요."
            ));
        }
        ScanOutcome::UnreadableTally { reason } => {
            row.kind = "unreadable";
            row.detail = Some(reason.clone());
        }
        ScanOutcome::NotTally { detail } => {
            row.kind = "not_tally";
            row.detail = Some(detail.clone());
        }
        ScanOutcome::NoResponse { reason } => {
            row.detail = Some(reason.clone());
        }
    }
    row
}

/// 그 탈리와 같은 기기로 볼 주소들. 실제 네트워크에서는 그 주소 하나뿐이다. 시뮬레이터 모드에서는
/// 같은 가짜 탈리(같은 루프백 포트)로 돌려 둔 주소를 더한다(가짜 탈리는 설정상 주소와 다른 이 PC의 주소에서
/// 접속하기 때문이다). 번호는 쓰지 않는다.
pub fn same_tally_addresses(
    address: Ipv4Addr,
    sim_routes: &HashMap<Ipv4Addr, u16>,
) -> Vec<Ipv4Addr> {
    let mut out = vec![address];
    if let Some(port) = sim_routes.get(&address) {
        let mut aliases: Vec<Ipv4Addr> = sim_routes
            .iter()
            .filter(|(ip, p)| *p == port && **ip != address)
            .map(|(ip, _)| *ip)
            .collect();
        aliases.sort();
        out.extend(aliases);
    }
    out
}

/// 그 주소들 중 하나로 지금 이 앱에 접속해 있으면 그 주소.
pub fn joined_address(snapshot: &Snapshot, addresses: &[Ipv4Addr]) -> Option<Ipv4Addr> {
    snapshot
        .server
        .devices
        .iter()
        .find(|device| device.active_sessions > 0 && addresses.contains(&device.ip))
        .map(|device| device.ip)
}

/// 이 앱 접속 여부를 정한다(주소로만).
fn mark_connected(rows: &mut [ScanRow], snapshot: &Snapshot, sim_routes: &HashMap<Ipv4Addr, u16>) {
    for row in rows.iter_mut() {
        row.connected_here =
            joined_address(snapshot, &same_tally_addresses(row.address, sim_routes)).is_some();
    }
}

fn sort_and_mark(rows: &mut [ScanRow]) -> Vec<u16> {
    rows.sort_by_key(|row| (row.tally_no.unwrap_or(u16::MAX), u32::from(row.address)));
    let mut count: BTreeMap<u16, usize> = BTreeMap::new();
    for number in rows.iter().filter_map(|row| row.tally_no) {
        *count.entry(number).or_default() += 1;
    }
    let duplicates: Vec<u16> = count
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(number, _)| number)
        .collect();
    for row in rows.iter_mut() {
        row.duplicate = row.tally_no.is_some_and(|no| duplicates.contains(&no));
    }
    duplicates
}

/// 찾은 결과를 화면용으로 묶는다.
pub fn build_report(
    plan: &ScanPlan,
    results: &[ScanResult],
    snapshot: &Snapshot,
    sim_routes: &HashMap<Ipv4Addr, u16>,
    finished_unix_ms: u64,
) -> ScanReport {
    let mut rows = Vec::new();
    let mut other_devices = Vec::new();
    let mut silent = 0;
    for result in results {
        let row = row_of(result, snapshot);
        match row.kind {
            "not_tally" => other_devices.push(row.address),
            "no_response" => silent += 1,
            _ => rows.push(row),
        }
    }
    let duplicates = sort_and_mark(&mut rows);
    mark_connected(&mut rows, snapshot, sim_routes);
    ScanReport {
        interface: plan.interface.name.clone(),
        interface_ip: plan.interface.ip,
        prefix_len: plan.interface.prefix_len,
        range: plan.range.clone(),
        scanned: results.len(),
        rows,
        other_devices,
        silent,
        duplicates,
        sim_note: plan.sim_note.clone(),
        finished_unix_ms,
    }
}

/// 주소 하나를 직접 찾아본 결과를 지난 결과에 더한다(같은 주소면 바꾼다). 지난 결과가 없으면
/// 그 주소 하나짜리 결과를 만든다.
pub fn merge_one(
    previous: Option<ScanReport>,
    result: &ScanResult,
    snapshot: &Snapshot,
    sim_routes: &HashMap<Ipv4Addr, u16>,
    finished_unix_ms: u64,
) -> ScanReport {
    let mut report = previous.unwrap_or_else(|| ScanReport {
        interface: "직접 입력".into(),
        interface_ip: Ipv4Addr::UNSPECIFIED,
        prefix_len: 0,
        range: String::new(),
        scanned: 0,
        rows: Vec::new(),
        other_devices: Vec::new(),
        silent: 0,
        duplicates: Vec::new(),
        sim_note: None,
        finished_unix_ms,
    });
    report.rows.retain(|row| row.address != result.address);
    report.other_devices.retain(|ip| *ip != result.address);
    let row = row_of(result, snapshot);
    match row.kind {
        "not_tally" => report.other_devices.push(row.address),
        "no_response" => report.silent += 1,
        _ => report.rows.push(row),
    }
    report.scanned += 1;
    report.duplicates = sort_and_mark(&mut report.rows);
    mark_connected(&mut report.rows, snapshot, sim_routes);
    report.finished_unix_ms = finished_unix_ms;
    report
}

/// 접속 목록을 다시 보고 "이 앱 접속 여부"를 고친다.
pub fn refresh_connected(
    report: &mut ScanReport,
    snapshot: &Snapshot,
    sim_routes: &HashMap<Ipv4Addr, u16>,
) {
    for row in &mut report.rows {
        row.points_here = row.relay_ip.is_some_and(|ip| points_here(snapshot, ip));
        row.points_other_local = row
            .relay_ip
            .is_some_and(|ip| points_other_local(snapshot, ip));
    }
    mark_connected(&mut report.rows, snapshot, sim_routes);
}

/// 이 PC 주소 `ip`가 탈리 접속을 받을 수 있는 주소인지(탈리 서버가 묶인 주소이고 Tailscale·자동 할당·루프백이
/// 아님). 탈리 서버가 지금 열려 있는지는 따로 본다([`check_destination`]).
fn receivable_here(snapshot: &Snapshot, ip: Ipv4Addr) -> Option<&LocalAddr> {
    let addr = snapshot.network.addrs.iter().find(|addr| addr.ip == ip)?;
    let bind = snapshot.server.bind_ip;
    let usable = !tallybridge_engine::link::is_tailscale(ip)
        && !addr.link_local
        && !ip.is_loopback()
        && (bind.is_unspecified() || bind == ip);
    usable.then_some(addr)
}

/// 탈리가 이미 이 PC를 제대로 보고 있는지: 이 PC의 **탈리 접속을 받는 랜 주소**를 보고 있을 때만 참이다. 이 PC의
/// 다른 주소(Tailscale, 받지 않게 설정한 주소 등)를 보는 탈리는 거짓이라 '이 PC로 연결'로 고칠 수 있다.
pub fn points_here(snapshot: &Snapshot, relay_ip: Ipv4Addr) -> bool {
    receivable_here(snapshot, relay_ip).is_some()
}

/// 탈리가 이 PC의 주소이긴 하지만 탈리 접속을 받지 않는 주소를 보고 있는지(화면에 따로 알린다).
pub fn points_other_local(snapshot: &Snapshot, relay_ip: Ipv4Addr) -> bool {
    snapshot
        .network
        .addrs
        .iter()
        .any(|addr| addr.ip == relay_ip)
        && !points_here(snapshot, relay_ip)
}

/// tally-config가 그 탈리의 잠금을 얻은 뒤 저장 요청(POST) 시도마다 바로 앞에서 부르는 목적지 확인.
/// 2초마다 갱신되는 주소 목록 사본에 기대지 않고, 그 순간의 OS 주소 목록과 탈리 서버의 현재 수신 상태·바인딩을
/// 다시 읽어 [`check_destination_for`]로 판정한다.
pub fn live_destination_guard(
    handle: tallybridge_engine::EngineHandle,
) -> tallybridge_tally_config::DestinationGuard {
    std::sync::Arc::new(move |kind, _tally, relay_ip| {
        let mut snapshot = handle.snapshot();
        match tallybridge_engine::list_ipv4() {
            Some(addrs) => snapshot.network.addrs = addrs,
            None => {
                return Err(
                    "이 PC의 네트워크 주소를 지금 읽지 못해 보내지 않았습니다. 잠시 뒤 다시 시도하세요."
                        .to_string(),
                )
            }
        }
        check_destination_for(kind, &snapshot, relay_ip)
    })
}

/// 계획 종류에 맞는 목적지 검사(보내기 직전마다 부른다).
///
/// - 이 PC로 연결(`Relink`): 그 주소가 **지금도** 이 PC의 주소여야 하고 [`check_destination`]을 통과해야 한다
///   (미리보기 뒤 DHCP 갱신 등으로 주소가 사라졌으면 보내지 않는다).
/// - 장소 이동·되돌리기·복구: 다른 장소의 중계 PC일 수 있으므로 [`check_destination`]의 일반 규칙.
pub fn check_destination_for(
    kind: PlanKind,
    snapshot: &Snapshot,
    relay_ip: Ipv4Addr,
) -> Result<(), String> {
    if kind == PlanKind::Relink
        && !snapshot
            .network
            .addrs
            .iter()
            .any(|addr| addr.ip == relay_ip)
    {
        return Err(format!(
            "미리보기 때 고른 이 PC 주소({relay_ip})가 지금 이 PC에 없습니다(주소가 바뀌었을 수 있습니다). '탈리 찾기'에서 다시 시작하세요."
        ));
    }
    check_destination(snapshot, relay_ip)
}

/// 탈리 설정에 넣을 중계 PC 주소를 **보내기 직전마다** 확인하는 공통 검사(이 PC로 연결·장소 이동·되돌리기의
/// 시험·일괄·개별 다시 보내기 모두). 화면의 `tallyReceivableAddrs`와 같은 조건이다.
///
/// - 이 PC의 주소면: 탈리 서버(UDP 9910)가 지금 열려 있고(Listening), 그 주소에 묶여 있고(모든 네트워크면
///   전부), Tailscale·자동 할당·루프백이 아니어야 한다.
/// - 다른 PC의 주소(다른 장소의 중계 PC)면: 이 PC에서 그 PC의 수신 상태는 알 수 없으므로 막지 않되, 탈리가
///   닿을 수 없는 Tailscale·자동 할당·루프백 주소는 막는다.
pub fn check_destination(snapshot: &Snapshot, relay_ip: Ipv4Addr) -> Result<(), String> {
    let unreachable = tallybridge_engine::link::is_tailscale(relay_ip)
        || relay_ip.is_loopback()
        || relay_ip.octets()[..2] == [169, 254];
    let local = snapshot
        .network
        .addrs
        .iter()
        .find(|addr| addr.ip == relay_ip);
    if unreachable || local.is_some_and(|addr| addr.link_local) {
        return Err(format!(
            "{relay_ip} 은(는) 탈리가 붙는 랜 주소가 아닙니다(Tailscale·자동 할당·루프백). 탈리와 같은 공유기에 연결된 중계 PC의 랜 주소여야 합니다."
        ));
    }
    if local.is_none() {
        return Ok(());
    }
    // 바인딩을 바꾸는 중이면 지금 보이는 소켓 상태는 곧 버려질 옛 값이다. 전환이 끝날 때까지 보내지 않는다.
    if snapshot.server.bind_pending {
        let requested = snapshot.server.requested_bind_ip;
        let target = if requested.is_unspecified() {
            "모든 네트워크".to_string()
        } else {
            requested.to_string()
        };
        return Err(format!(
            "탈리 접속을 받을 네트워크를 {target}(으)로 바꾸는 중입니다. 바뀐 뒤 그 주소가 맞는지 확인하고 다시 시도하세요."
        ));
    }
    match &snapshot.server.socket {
        tallybridge_engine::ServerState::Listening => {}
        tallybridge_engine::ServerState::BindFailed { message, .. } => {
            return Err(format!(
                "이 PC의 탈리 접속 포트(UDP {})를 열지 못해 지금은 탈리가 이 PC에 붙을 수 없습니다({message}). '네트워크' 화면에서 먼저 해결하세요.",
                snapshot.server.port
            ))
        }
        tallybridge_engine::ServerState::Starting => {
            return Err(format!(
                "이 PC의 탈리 접속 포트(UDP {})를 여는 중입니다. 잠시 뒤 다시 시도하세요.",
                snapshot.server.port
            ))
        }
    }
    let bind = snapshot.server.bind_ip;
    if !bind.is_unspecified() && bind != relay_ip {
        return Err(format!(
            "이 PC는 탈리 접속을 {bind} 로만 받게 설정돼 있어 {relay_ip} 로 오는 탈리를 받지 못합니다. '네트워크' 화면의 '탈리 접속을 받을 네트워크'에서 '모든 네트워크 (권장)' 또는 {relay_ip} 를 고르세요."
        ));
    }
    Ok(())
}

/// 이 PC로 연결에 쓸 주소가 이 PC의 주소이고 [`check_destination`]을 통과하는지 확인한다.
pub fn check_relay(snapshot: &Snapshot, relay_ip: &str) -> Result<Ipv4Addr, String> {
    let ip = parse("이 PC 주소", relay_ip)?;
    if !snapshot.network.addrs.iter().any(|addr| addr.ip == ip) {
        return Err(format!(
            "{ip} 은(는) 지금 이 PC의 주소가 아닙니다. 탈리와 같은 네트워크에 연결된 이 PC 주소를 고르세요."
        ));
    }
    check_destination(snapshot, ip)?;
    Ok(ip)
}

/// 시험 1대의 도착을 기다리는 기록.
#[derive(Debug, Clone)]
pub struct ArrivalWatch {
    /// 보낸 순간 접속 목록: 주소 → (접속 횟수, 접속 중인지).
    baseline: HashMap<Ipv4Addr, (u32, bool)>,
    /// 기다리기 시작한 때.
    started: Instant,
}

impl ArrivalWatch {
    /// 지금 접속 목록을 적어 두고 기다리기 시작한다.
    pub fn begin(snapshot: &Snapshot) -> ArrivalWatch {
        ArrivalWatch {
            baseline: snapshot
                .server
                .devices
                .iter()
                .map(|device| {
                    (
                        device.ip,
                        (device.connect_count, device.active_sessions > 0),
                    )
                })
                .collect(),
            started: Instant::now(),
        }
    }

    /// 다시 기다린다(접속 목록 기준은 그대로, 시간만 처음부터).
    pub fn restart_clock(&mut self) {
        self.started = Instant::now();
    }

    /// 기다린 시간.
    pub fn waited(&self) -> Duration {
        self.started.elapsed()
    }

    /// 그 탈리(같은 기기로 볼 주소 `addresses`, [`same_tally_addresses`])가 보낸 뒤 새로 접속했으면 그 주소.
    /// 번호만 같은 다른 주소의 접속은 도착이 아니다.
    ///
    /// 보낼 때 이미 접속해 있던 탈리는 접속 횟수가 늘어야(재시작 뒤 다시 접속) 도착으로 본다.
    pub fn arrived(&self, snapshot: &Snapshot, addresses: &[Ipv4Addr]) -> Option<Ipv4Addr> {
        snapshot
            .server
            .devices
            .iter()
            .filter(|device| device.active_sessions > 0)
            .filter(|device| addresses.contains(&device.ip))
            .find(|device| match self.baseline.get(&device.ip) {
                None => true,
                Some((count, active)) => !active || device.connect_count > *count,
            })
            .map(|device| device.ip)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tallybridge_engine::TallyDeviceStatus;
    use tallybridge_tally_config::{parse_settings_page, FailureReason};

    const PAGE: &str =
        include_str!("../../../crates/tally-config/tests/fixtures/settings_page_v3_2plus.html");

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn addr(name: &str, ip_text: &str, prefix: u8) -> LocalAddr {
        LocalAddr {
            name: name.into(),
            ip: ip(ip_text),
            prefix_len: prefix,
            link_local: false,
        }
    }

    /// 엔진을 잠깐 띄워 빈 스냅샷을 얻는다(포트 0, 검색·감시·저장 끔).
    fn snapshot() -> Snapshot {
        let engine = tallybridge_engine::Engine::start(tallybridge_engine::EngineOptions {
            persist: false,
            tally_port: 0,
            discovery: false,
            netwatch: false,
            tally_probe_port: None,
            link_port: Some(0),
            ..tallybridge_engine::EngineOptions::default()
        })
        .unwrap();
        let mut snap = engine.handle().snapshot();
        engine.shutdown();
        snap.network.addrs = vec![addr("en0", "192.168.0.20", 24)];
        snap.server.devices.clear();
        snap
    }

    fn device(ip_text: &str, no: Option<u8>, active: u32, connects: u32) -> TallyDeviceStatus {
        TallyDeviceStatus {
            ip: ip(ip_text),
            tally_no: no,
            active_sessions: active,
            connect_count: connects,
            disconnect_count: 0,
            last_recv_age_ms: None,
            last_recv_unix_ms: None,
            signal_dbm: None,
            signal_age_ms: None,
        }
    }

    #[test]
    fn scan_plan_uses_the_interface_network_and_skips_this_pc() {
        let addrs = vec![addr("en0", "192.168.0.20", 24), addr("en1", "10.1.0.9", 16)];
        let plan = plan_scan(&addrs, "192.168.0.20", None, None, false, &HashMap::new()).unwrap();
        assert_eq!(plan.addresses.len(), 253);
        assert!(!plan.addresses.contains(&ip("192.168.0.20")));
        assert!(plan.sim_note.is_none());
        // /16은 자동으로 찾지 않는다.
        assert!(
            plan_scan(&addrs, "10.1.0.9", None, None, false, &HashMap::new())
                .unwrap_err()
                .contains("시작 주소")
        );
        let plan = plan_scan(
            &addrs,
            "10.1.0.9",
            Some("10.1.0.1"),
            Some("10.1.0.30"),
            false,
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(plan.addresses.len(), 29);
        assert!(plan_scan(
            &addrs,
            "10.1.0.9",
            Some("10.1.0.1"),
            None,
            false,
            &HashMap::new()
        )
        .is_err());
        assert!(plan_scan(&addrs, "172.16.0.1", None, None, false, &HashMap::new()).is_err());
    }

    #[test]
    fn simulator_scans_only_fake_routes() {
        let addrs = vec![addr("en0", "192.168.0.20", 24)];
        let routes = HashMap::from([
            (ip("192.168.0.53"), 18101),
            (ip("192.168.0.20"), 18100),
            (ip("192.168.50.53"), 18101),
        ]);
        let plan = plan_scan(&addrs, "192.168.0.20", None, None, true, &routes).unwrap();
        // 범위 밖(192.168.50.x)과 이 PC 주소는 빠지고 가짜 탈리 하나만 남는다.
        assert_eq!(plan.addresses, vec![ip("192.168.0.53")]);
        assert!(plan.sim_note.unwrap().contains("가짜 탈리 주소 1개"));
    }

    #[test]
    fn report_lists_tallies_with_duplicates_and_counts_the_rest() {
        let page = parse_settings_page(PAGE).unwrap();
        let mut second = page.clone();
        second.settings.tally_name = "other".into();
        let results = vec![
            ScanResult {
                address: ip("192.168.0.60"),
                outcome: ScanOutcome::Tally { page: second },
            },
            ScanResult {
                address: ip("192.168.0.51"),
                outcome: ScanOutcome::Tally { page: page.clone() },
            },
            ScanResult {
                address: ip("192.168.0.1"),
                outcome: ScanOutcome::NotTally { detail: "x".into() },
            },
            ScanResult {
                address: ip("192.168.0.2"),
                outcome: ScanOutcome::NoResponse {
                    reason: FailureReason::ConnectTimeout.to_string(),
                },
            },
        ];
        let mut snap = snapshot();
        snap.server.devices = vec![device("192.168.0.51", Some(1), 1, 1)];
        let plan = ScanPlan {
            interface: addr("en0", "192.168.0.20", 24),
            addresses: results.iter().map(|r| r.address).collect(),
            range: "192.168.0.1 ~ 192.168.0.254".into(),
            sim_note: None,
        };
        let report = build_report(&plan, &results, &snap, &HashMap::new(), 1);
        assert_eq!(report.scanned, 4);
        assert_eq!(report.rows.len(), 2);
        assert_eq!(report.other_devices, vec![ip("192.168.0.1")]);
        assert_eq!(report.silent, 1);
        let no = page.settings.tally_no;
        assert_eq!(report.duplicates, vec![no]);
        assert!(report.rows.iter().all(|row| row.duplicate));
        // 주소 순으로 정렬, 51은 이 앱에 접속해 있다.
        assert_eq!(report.rows[0].address, ip("192.168.0.51"));
        assert!(report.rows[0].connected_here);
        assert!(!report.rows[1].connected_here);
        assert_eq!(report.rows[0].relay_ip, Some(page.settings.relay_ip));
        // 비밀번호는 화면용 결과에 없다.
        let json = serde_json::to_string(&report).unwrap();
        if let Some(password) = &page.settings.wifi_password {
            assert!(!json.contains(password.expose()));
        }

        let merged = merge_one(
            Some(report),
            &ScanResult {
                address: ip("192.168.0.60"),
                outcome: ScanOutcome::NoResponse { reason: "x".into() },
            },
            &snap,
            &HashMap::new(),
            2,
        );
        assert_eq!(merged.rows.len(), 1);
        assert!(merged.duplicates.is_empty());
    }

    #[test]
    fn connected_only_by_the_tally_address_or_its_fake_route() {
        let page = parse_settings_page(PAGE).unwrap();
        let no = page.settings.tally_no;
        let mut here = page.clone();
        here.settings.relay_ip = ip("192.168.0.20");
        let mut snap = snapshot();
        // 같은 번호의 탈리가 다른 주소(10.0.0.7)에서 접속해 있다.
        snap.server.devices = vec![device("10.0.0.7", Some(u8::try_from(no).unwrap()), 1, 1)];
        let plan = ScanPlan {
            interface: addr("en0", "192.168.0.20", 24),
            addresses: vec![],
            range: String::new(),
            sim_note: None,
        };
        let one = vec![ScanResult {
            address: ip("192.168.0.51"),
            outcome: ScanOutcome::Tally { page: here },
        }];
        // 실제 네트워크: 번호가 같아도 주소가 다르면 접속이 아니다.
        assert!(!build_report(&plan, &one, &snap, &HashMap::new(), 1).rows[0].connected_here);
        // 시뮬레이터: 같은 가짜 탈리(같은 루프백 포트)로 돌려 둔 주소면 같은 기기다.
        let routes = HashMap::from([(ip("192.168.0.51"), 18101), (ip("10.0.0.7"), 18101)]);
        assert!(build_report(&plan, &one, &snap, &routes, 1).rows[0].connected_here);
        // 다른 가짜 탈리로 돌려 둔 주소면 아니다.
        let routes = HashMap::from([(ip("192.168.0.51"), 18101), (ip("10.0.0.7"), 18102)]);
        assert!(!build_report(&plan, &one, &snap, &routes, 1).rows[0].connected_here);
        // 주소가 같으면 접속이다.
        snap.server.devices = vec![device("192.168.0.51", None, 1, 1)];
        assert!(build_report(&plan, &one, &snap, &HashMap::new(), 1).rows[0].connected_here);
    }

    #[test]
    fn same_tally_addresses_uses_only_fake_routes() {
        assert_eq!(
            same_tally_addresses(ip("192.168.0.53"), &HashMap::new()),
            vec![ip("192.168.0.53")]
        );
        let routes = HashMap::from([
            (ip("192.168.0.53"), 18101),
            (ip("192.168.0.10"), 18101),
            (ip("192.168.0.54"), 18102),
        ]);
        assert_eq!(
            same_tally_addresses(ip("192.168.0.53"), &routes),
            vec![ip("192.168.0.53"), ip("192.168.0.10")]
        );
    }

    /// 탈리 서버가 열려 있는(Listening) 스냅샷에 주소 목록과 묶인 주소를 넣는다.
    fn listening(addrs: Vec<LocalAddr>, bind: Ipv4Addr) -> Snapshot {
        let mut snap = snapshot();
        snap.network.addrs = addrs;
        snap.server.bind_ip = bind;
        snap.server.socket = tallybridge_engine::ServerState::Listening;
        snap
    }

    #[test]
    fn relay_must_be_an_address_of_this_pc() {
        let snap = listening(vec![addr("en0", "192.168.0.20", 24)], Ipv4Addr::UNSPECIFIED);
        assert_eq!(
            check_relay(&snap, "192.168.0.20").unwrap(),
            ip("192.168.0.20")
        );
        assert!(check_relay(&snap, "192.168.0.21")
            .unwrap_err()
            .contains("이 PC의 주소가 아닙니다"));
        assert!(check_relay(&snap, "192.168.0.256").is_err());
    }

    #[test]
    fn r5_02_relay_must_be_an_address_the_tally_server_receives_on() {
        let addrs = vec![
            addr("en0", "192.168.0.20", 24),
            addr("utun4", "100.64.1.2", 32),
        ];
        // 탈리 접속을 Tailscale 주소로만 받게 묶어 두었으면 랜 주소를 탈리에 넣어도 받지 못한다.
        assert!(check_relay(&listening(addrs.clone(), ip("100.64.1.2")), "192.168.0.20").is_err());
        // Tailscale 주소는 탈리에 넣을 값이 아니다(모든 네트워크로 받아도).
        let any = listening(addrs.clone(), Ipv4Addr::UNSPECIFIED);
        assert!(check_relay(&any, "100.64.1.2").is_err());
        assert_eq!(
            check_relay(&any, "192.168.0.20").unwrap(),
            ip("192.168.0.20")
        );
        assert_eq!(
            check_relay(&listening(addrs, ip("192.168.0.20")), "192.168.0.20").unwrap(),
            ip("192.168.0.20")
        );
    }

    #[test]
    fn r6_01_relay_needs_a_listening_tally_server() {
        // UDP 9910을 다른 프로그램이 쓰고 있어 탈리 서버가 열리지 않았다(시도한 주소는 0.0.0.0 그대로).
        let mut snap = listening(vec![addr("en0", "192.168.0.20", 24)], Ipv4Addr::UNSPECIFIED);
        snap.server.socket = tallybridge_engine::ServerState::BindFailed {
            kind: tallybridge_engine::BindErrorKind::AddrInUse,
            message: "UDP 9910 사용 중".into(),
        };
        assert!(
            check_relay(&snap, "192.168.0.20").is_err(),
            "탈리 서버가 열려 있지 않으면 이 PC로 연결하면 안 된다"
        );
        assert!(check_destination(&snap, ip("192.168.0.20")).is_err());
        // 다른 장소의 중계 PC 주소는 이 PC의 9910과 상관없다(장소 이동). 탈리가 닿지 못하는 주소만 막는다.
        assert!(check_destination(&snap, ip("192.168.50.10")).is_ok());
        assert!(check_destination(&snap, ip("100.70.0.9")).is_err());
    }

    #[test]
    fn r7_01_relink_destination_must_still_be_a_receivable_address_of_this_pc() {
        // 미리보기 때 고른 이 PC의 랜 주소가 DHCP 갱신 등으로 사라졌다. 이 PC로 연결은 그 주소로 보내면 안 된다.
        let snap = listening(vec![addr("en0", "192.168.0.21", 24)], Ipv4Addr::UNSPECIFIED);
        assert!(check_destination_for(PlanKind::Relink, &snap, ip("192.168.0.20")).is_err());
        assert!(check_destination_for(PlanKind::Relink, &snap, ip("192.168.0.21")).is_ok());
        // 장소 이동·복구는 다른 장소의 중계 PC일 수 있어 같은 주소를 막지 않는다(일반 규칙).
        assert!(check_destination_for(PlanKind::Move, &snap, ip("192.168.0.20")).is_ok());
        // 복구도 장소 이동과 같이 탈리가 닿을 수 없는 주소(Tailscale 등)는 막는다.
        assert!(check_destination_for(PlanKind::Recovery, &snap, ip("100.64.3.4")).is_err());
    }

    #[test]
    fn r8_02_live_guard_reads_the_current_os_addresses() {
        // 보내기 직전 고리는 2초 사본이 아니라 지금의 OS 주소 목록으로 판정한다. 이 PC에 없는 주소(문서용 예시 대역)는
        // 이 PC로 연결 목적지가 될 수 없고, Tailscale 주소는 어떤 이동에서도 막는다.
        let engine = tallybridge_engine::Engine::start(tallybridge_engine::EngineOptions {
            persist: false,
            tally_port: 0,
            discovery: false,
            netwatch: false,
            tally_probe_port: None,
            link_port: None,
            ..tallybridge_engine::EngineOptions::default()
        })
        .unwrap();
        let guard = live_destination_guard(engine.handle());
        assert!(
            guard(PlanKind::Relink, ip("192.168.0.53"), ip("192.0.2.77"))
                .unwrap_err()
                .contains("지금 이 PC에 없습니다")
        );
        assert!(guard(PlanKind::Move, ip("192.168.0.53"), ip("100.64.9.9")).is_err());
        assert!(guard(PlanKind::Move, ip("192.168.0.53"), ip("192.0.2.77")).is_ok());
        engine.shutdown();
    }

    #[test]
    fn r11_01_a_requested_bind_change_blocks_the_old_destination_immediately() {
        // 바인딩 변경을 요청한(성공을 돌려준) 바로 그 순간부터, 탈리 서버가 새 소켓을 게시하기 전이라도 옛 목적지로는
        // 보내지 않는다(요청한 바인딩 ≠ 적용된 바인딩이면 전환 중으로 거부).
        let Some(lan) = tallybridge_engine::list_ipv4().and_then(|addrs| {
            addrs
                .into_iter()
                .find(|a| {
                    !a.ip.is_loopback()
                        && !a.link_local
                        && !tallybridge_engine::link::is_tailscale(a.ip)
                })
                .map(|a| a.ip)
        }) else {
            eprintln!("이 PC에 랜 주소가 없어 건너뜀");
            return;
        };
        let engine = tallybridge_engine::Engine::start(tallybridge_engine::EngineOptions {
            persist: false,
            tally_port: 0,
            discovery: false,
            netwatch: false,
            tally_probe_port: None,
            link_port: None,
            ..tallybridge_engine::EngineOptions::default()
        })
        .unwrap();
        let handle = engine.handle();
        let started = std::time::Instant::now();
        while handle.snapshot().server.socket != tallybridge_engine::ServerState::Listening
            && started.elapsed() < std::time::Duration::from_secs(3)
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let guard = live_destination_guard(handle.clone());
        assert!(
            guard(PlanKind::Relink, ip("192.168.0.53"), lan).is_ok(),
            "전체 바인딩이면 랜 주소로 보낼 수 있다"
        );
        // 루프백으로만 받게 바꾼다. 바로 다음 판정은 (적용 전이든 후든) 랜 주소를 거부해야 한다.
        handle.set_bind_interface(Ipv4Addr::LOCALHOST);
        assert!(
            guard(PlanKind::Relink, ip("192.168.0.53"), lan).is_err(),
            "바인딩 변경을 요청한 뒤에는 옛 목적지로 보내지 않는다"
        );
        engine.shutdown();
    }

    #[test]
    fn r6_03_a_tally_pointing_at_a_tailscale_address_of_this_pc_is_not_pointing_here() {
        // 탈리가 이 PC의 Tailscale 주소를 보고 있다: 이 PC 주소이긴 하지만 탈리는 거기로 붙을 수 없다.
        let mut snap = snapshot();
        snap.network.addrs = vec![
            addr("en0", "192.168.0.20", 24),
            addr("utun4", "100.64.1.2", 32),
        ];
        assert!(points_here(&snap, ip("192.168.0.20")));
        assert!(
            !points_here(&snap, ip("100.64.1.2")),
            "받지 않는 이 PC 주소를 보는 탈리는 고칠 수 있어야 한다"
        );
    }

    #[test]
    fn r7_every_tally_writer_is_called_only_inside_the_guards() {
        // tally-config에서 탈리에 쓰는 공개 함수(pub async fn send…)를 소스에서 기계적으로 모은다.
        let library = [
            include_str!("../../../crates/tally-config/src/mover.rs").replace("\r\n", "\n"),
            include_str!("../../../crates/tally-config/src/recovery.rs").replace("\r\n", "\n"),
        ];
        let mut writers: Vec<String> = Vec::new();
        for source in library {
            for line in source.lines() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("pub async fn send") {
                    let name = format!("send{}", &rest[..rest.find('(').unwrap()]);
                    writers.push(name);
                }
            }
        }
        writers.sort();
        writers.dedup();
        assert_eq!(
            writers,
            vec!["send", "send_one", "send_rest", "send_trial"],
            "tally-config의 탈리 전송 함수 목록이 바뀌었다. 새 함수도 보내기 직전 검사를 거치게 하라"
        );
        // 앱에서 그 함수들을 부르는 곳은 모두 보내기 직전 검사 함수(guarded_send, guarded_recovery_send) 안에만 있어야 한다.
        let commands = include_str!("commands.rs").replace("\r\n", "\n");
        let guard_spans: Vec<(usize, usize)> =
            ["async fn guarded_send(", "async fn guarded_recovery_send("]
                .iter()
                .filter_map(|head| {
                    let start = commands.find(head)?;
                    Some((start, start + commands[start..].find("\n}\n")?))
                })
                .collect();
        for name in &writers {
            let call = format!(".{name}(");
            for (at, _) in commands.match_indices(&call) {
                assert!(
                    guard_spans
                        .iter()
                        .any(|(start, end)| (*start..*end).contains(&at)),
                    "commands.rs {at}번째 글자의 {call} 호출이 보내기 직전 검사 밖에 있다"
                );
            }
        }
    }

    #[test]
    fn arrival_needs_a_new_connection_from_that_tally_address() {
        let target = [ip("192.168.0.53")];
        let mut snap = snapshot();
        // 보낼 때: 3번(.53)은 접속 안 함, 5번은 이미 접속(1회).
        snap.server.devices = vec![
            device("192.168.0.55", Some(5), 1, 1),
            device("192.168.0.53", Some(3), 0, 2),
        ];
        let watch = ArrivalWatch::begin(&snap);
        assert_eq!(watch.arrived(&snap, &target), None);
        // 다른 탈리가 다시 붙어도 도착이 아니다.
        snap.server.devices[0].connect_count = 2;
        assert_eq!(watch.arrived(&snap, &target), None);
        // 같은 번호(3번)의 다른 탈리가 다른 주소에서 새로 접속해도 도착이 아니다(R1).
        snap.server
            .devices
            .push(device("192.168.0.60", Some(3), 1, 1));
        assert_eq!(watch.arrived(&snap, &target), None);
        // 그 탈리의 주소에서 접속하면 도착.
        snap.server.devices[1] = device("192.168.0.53", Some(3), 1, 3);
        assert_eq!(watch.arrived(&snap, &target), Some(ip("192.168.0.53")));

        // 시뮬레이터: 같은 가짜 탈리로 돌려 둔 다른 주소(이 PC 주소)에서 접속하면 도착.
        let routes = HashMap::from([(ip("192.168.0.53"), 18101), (ip("10.0.0.7"), 18101)]);
        let aliases = same_tally_addresses(ip("192.168.0.53"), &routes);
        let mut snap = snapshot();
        let watch = ArrivalWatch::begin(&snap);
        snap.server.devices = vec![device("10.0.0.7", Some(3), 1, 1)];
        assert_eq!(watch.arrived(&snap, &aliases), Some(ip("10.0.0.7")));
        assert_eq!(watch.arrived(&snap, &target), None);

        // 이미 접속해 있던 탈리는 접속 횟수가 늘어야 한다.
        let target = [ip("192.168.0.55")];
        let mut snap = snapshot();
        snap.server.devices = vec![device("192.168.0.55", Some(5), 1, 1)];
        let watch = ArrivalWatch::begin(&snap);
        assert_eq!(watch.arrived(&snap, &target), None);
        snap.server.devices[0].connect_count = 2;
        assert_eq!(watch.arrived(&snap, &target), Some(ip("192.168.0.55")));
    }
}
