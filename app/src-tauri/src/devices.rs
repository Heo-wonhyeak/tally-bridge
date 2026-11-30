//! 탈리 설정(LED 막대 밝기·탈리 번호): 읽은 값 보관, 송출 판정, 기기 설정 작업의 진행.
//!
//! - **읽기**: 화면이 열릴 때와 '다시 읽기'를 누를 때만 한 대씩 설정 페이지를 읽어 보관한다([`DeviceReads`]).
//!   송출 중인 탈리와 번호를 아직 모르는 탈리는 읽지 않는다(재시작은 없지만 송출 중에는 웹 요청을 보내지
//!   않는다는 엔진의 규칙과 같다).
//! - **보내기 직전 확인**: 기기 설정 작업(과 그 되돌리기)의 저장 요청은 tally-config가 그 탈리의 요청 잠금을
//!   얻은 뒤 첫 바이트를 쓰기 직전에 [`destination_guard`]를 부른다. **확실하지 않으면 보내지 않는다**
//!   ([`write_check`]): 열린 기기 설정 작업의 대상이 아니면, 그 주소로 지금 접속한 탈리가 없거나 그 번호를
//!   아직 모르면, 그 번호가 미리보기의 바꾸기 전·뒤 번호가 아니면(다른 탈리), 바꾸기 전·뒤·지금 번호 중 어느
//!   칸이든 송출이면, 바꿀 새 번호를 미리보기 때 없던 다른 탈리가 쓰고 있으면 거부한다(요청은 한 바이트도
//!   나가지 않는다). 이 작업은 중계 PC 주소를 바꾸지 않으므로 목적지(중계 PC 주소) 검사는 하지 않는다. 다른
//!   작업은 예전처럼 [`crate::finder::live_destination_guard`]로 간다.
//! - **진행**([`drive`]): 한 대를 보내고 → 그 탈리가 **그 주소로 다시 접속**하기를 기다리고(최대
//!   [`crate::finder::ARRIVAL_LIMIT`]) → 설정 페이지를 다시 읽어 값이 바뀌었는지 확인한 뒤 다음 탈리로 간다.
//!   한 대가 실패하거나 다시 접속하지 않으면 거기서 멈추고([`Halt`]) 사용자가 계속할지 정한다. 보내기 직전에
//!   송출 중이 된 탈리는 건너뛰고 계속한다. 번호를 바꾸는 탈리를 못 보내 남은 번호 변경이 막히면
//!   (`SessionError::RenumberHalted`) 그 탈리는 '멈춤'으로 남긴다(보낸 것으로 표시하지 않는다).
//! - 번호를 바꾼 탈리는 수락 직후 엔진에 새 번호를 알린다(`tally_number_changed`). 엔진이 그 주소를 모르면
//!   (목록에 없음) [`PendingNumbers`]에 남겨 두고, 진행이 끝나거나 멈춘 뒤에도 화면 갱신 펌프가 그 주소가
//!   목록에 보이는 대로 다시 알린다.
//! - 번호를 바꾸는 탈리는, 번호를 바꾸는 다른 탈리가 수락됐지만 새 번호가 아직 확인되지 않았으면(재접속 안 함,
//!   값을 못 읽음·다름) 보내지 않고 '멈춤'으로 둔다(맞바꾸기의 앞 탈리가 옛 번호에 남았을 수 있다).

use std::collections::HashMap;
use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tallybridge_engine::{EngineHandle, Snapshot};
use tallybridge_tally_config::{
    brightness_to_percent, is_device_edit_revert, AcceptEvidence, BackupRecord, DestinationGuard,
    FailureReason, MoveSession, MoveStatus, Mover, PlanEntry, PlanKind, SessionError,
    TallyMoveState, TallyPage, TallySettings,
};

use crate::commands::unix_ms_now;
use crate::finder::{same_tally_addresses, ArrivalWatch};
use crate::jobs::{lock, JobSlot};

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

// ───────────────────────── 송출 판정 ─────────────────────────

/// 보내기 직전 확인이 송출 중이라 거부할 때의 이유. 진행 화면은 이 문장으로 '건너뜀'을 가린다.
pub const ON_PROGRAM: &str =
    "보내기 직전에 이 탈리가 송출 중이 되어 보내지 않았습니다. 송출이 끝난 뒤 다시 보내세요.";

/// 탈리 번호 `number`의 칸이 실제 값으로 송출 중인지.
fn slot_on_program(snapshot: &Snapshot, number: u16) -> bool {
    number >= 1
        && snapshot
            .tally
            .get(usize::from(number) - 1)
            .is_some_and(|flags| flags & 1 != 0)
}

/// 그 탈리(같은 기기로 볼 주소 `addresses`)가 지금 송출 중일 수 있는지. 엔진이 그 주소에서 아는 번호와
/// `also`(방금 설정 페이지에서 읽은 번호 등) 가운데 **어느 칸이든** 실제 값으로 송출이면 참이다.
pub fn on_program(snapshot: &Snapshot, addresses: &[Ipv4Addr], also: &[u16]) -> bool {
    let known = snapshot
        .server
        .devices
        .iter()
        .filter(|device| addresses.contains(&device.ip))
        .filter_map(|device| device.tally_no.map(u16::from));
    known
        .chain(also.iter().copied())
        .any(|number| slot_on_program(snapshot, number))
}

/// 이 계획 항목의 탈리가 지금 가질 수 있는 번호(읽은 번호와 바꾼 뒤 번호).
fn entry_numbers(entry: &PlanEntry) -> Vec<u16> {
    entry
        .current()
        .map(|settings| settings.tally_no)
        .into_iter()
        .chain(entry.new_settings().map(|settings| settings.tally_no))
        .collect()
}

/// 그 주소들로 지금 이 PC에 접속해 있는 탈리 줄.
fn live_rows<'a>(
    snapshot: &'a Snapshot,
    addresses: &'a [Ipv4Addr],
) -> impl Iterator<Item = &'a tallybridge_engine::TallyDeviceStatus> + 'a {
    snapshot
        .server
        .devices
        .iter()
        .filter(move |device| device.active_sessions > 0 && addresses.contains(&device.ip))
}

/// 보내기 직전 확인의 거부 이유(진행 화면에 그대로 보인다).
pub const NOT_CONNECTED: &str = "이 탈리가 지금 이 PC에 접속해 있지 않아 같은 탈리인지 확인할 수 없어 보내지 않았습니다. 접속한 뒤 다시 보내세요.";
/// 번호를 아직 모를 때.
pub const NUMBER_PENDING: &str = "이 탈리의 번호를 확인하는 중이라 보내지 않았습니다(앞선 저장의 결과를 모르거나 다시 접속한 직후). 번호가 확인된 뒤 다시 보내세요.";

/// 결과를 모르는 번호 변경을 다시 보내려 할 때.
pub const RENUMBER_UNKNOWN: &str = "앞선 번호 변경의 결과를 몰라 다시 보내지 않습니다. 탈리 번호를 다시 읽은 뒤(탈리 목록에서 번호 확인) 작업을 닫고 새로 미리보기를 만드세요.";
/// 번호를 모르는 다른 탈리가 접속해 있을 때.
pub const OTHER_UNKNOWN: &str = "번호를 아직 모르는 다른 탈리가 접속해 있어 번호를 바꾸지 않았습니다(같은 번호가 두 대가 될 수 있습니다). 그 탈리의 번호가 확인된 뒤 다시 보내세요.";

/// 보내기 직전 확인에 쓰는 계획 전체의 모양.
pub struct PlanView<'a> {
    /// 계획 항목.
    pub entries: &'a [PlanEntry],
    /// 항목마다 같은 기기로 볼 주소(실제로는 그 주소 하나, 시뮬레이터는 같은 가짜 탈리의 주소들).
    pub aliases: Vec<Vec<Ipv4Addr>>,
    /// 요청이 탈리에 닿았을 수 있는 항목(수락됐거나 요청이 나간 뒤 실패).
    pub reached: std::collections::BTreeSet<usize>,
    /// 미리보기 때 접속해 있던 탈리(주소, 번호).
    pub preview_others: &'a [(Ipv4Addr, u16)],
}

/// 기기 설정 작업에서 탈리 한 대(`index`)에 저장 요청을 쓰기 직전의 확인(순수 함수). 확실하지 않으면 거부한다.
///
/// - 결과를 모르는 번호 변경(앞선 요청이 나갔을 수 있음)은 다시 보내지 않는다.
/// - 그 주소로 지금 접속해 있고, 엔진이 아는 지금 번호가 **미리보기에서 읽은 번호**여야 한다(모르면·다르면 거부).
/// - 바꾸기 전·뒤 번호 칸 중 어느 쪽이든 송출이면 거부한다.
/// - 번호를 바꾸면, 새 번호를 지금 쓰는 다른 탈리가 있으면 거부한다. 다만 미리보기에서 승인한 경우는 둔다: 아직
///   보내지 않은 맞바꾸기 상대(그 번호에서 곧 떠난다), 같은 번호를 쓰기로 한 계획 대상, 미리보기 때 이미 그 번호였던
///   대상 밖 탈리('같은 번호로 두 대 쓰기'). 번호를 모르는 대상 밖 탈리가 있거나, 이미 보낸 상대가 번호를 모르면 멈춘다.
pub fn write_check(snapshot: &Snapshot, plan: &PlanView<'_>, index: usize) -> Result<(), String> {
    let Some(entry) = plan.entries.get(index) else {
        return Err("열린 밝기·번호 작업의 대상이 아니라 보내지 않았습니다.".to_string());
    };
    let (Some(current), Some(new)) = (entry.current(), entry.new_settings()) else {
        return Err("미리보기에서 읽은 설정이 없어 보내지 않았습니다.".to_string());
    };
    let renumber = new.tally_no != current.tally_no;
    if renumber && plan.reached.contains(&index) {
        return Err(RENUMBER_UNKNOWN.to_string());
    }
    let own = plan.aliases.get(index).cloned().unwrap_or_default();
    let rows: Vec<_> = live_rows(snapshot, &own).collect();
    if rows.is_empty() {
        return Err(NOT_CONNECTED.to_string());
    }
    let known: Vec<u16> = rows
        .iter()
        .filter_map(|device| device.tally_no.map(u16::from))
        .collect();
    if known.is_empty() {
        return Err(NUMBER_PENDING.to_string());
    }
    if let Some(other) = known.iter().find(|number| **number != current.tally_no) {
        return Err(format!(
            "이 주소에 지금 접속한 탈리는 {other}번입니다. 미리보기에서 읽은 번호는 {}번입니다. 다른 탈리일 수 있어 보내지 않았습니다. 작업을 닫고 새로 미리보기를 만드세요.",
            current.tally_no
        ));
    }
    if on_program(snapshot, &own, &[current.tally_no, new.tally_no]) {
        return Err(ON_PROGRAM.to_string());
    }
    if !renumber {
        return Ok(());
    }
    let target = new.tally_no;
    for device in snapshot
        .server
        .devices
        .iter()
        .filter(|device| device.active_sessions > 0 && !own.contains(&device.ip))
    {
        let member = plan
            .aliases
            .iter()
            .position(|aliases| aliases.contains(&device.ip));
        let numbers = |j: usize| {
            let entry = &plan.entries[j];
            (
                entry.current().map(|c| c.tally_no),
                entry.new_settings().map(|n| n.tally_no),
            )
        };
        match (device.tally_no.map(u16::from), member) {
            // 번호를 모르는 탈리는 계획 안팎을 가리지 않고 새 번호를 쓰고 있을 수 있다(맞바꾸기 상대가 막 다시
            // 접속한 경우 포함): 첫 전송부터 보내지 않는다.
            (None, _) => return Err(OTHER_UNKNOWN.to_string()),
            (Some(number), member) if number == target => {
                let approved = match member {
                    Some(j) => {
                        let (from, to) = numbers(j);
                        to == Some(target) || (from == Some(target) && !plan.reached.contains(&j))
                    }
                    None => plan.preview_others.contains(&(device.ip, target)),
                };
                if !approved {
                    return Err(format!(
                        "다른 탈리({})가 지금 {target}번입니다. 같은 번호가 두 대가 될 수 있어 보내지 않았습니다. 그 탈리의 번호를 확인하고 작업을 닫은 뒤 새로 미리보기를 만드세요.",
                        device.ip
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// 탈리에 설정을 쓰는 모든 작업의 보내기 직전 확인.
///
/// 계획 종류가 기기 설정(`DeviceEdit`)이거나, 되돌리기(`Revert`)인데 열린 작업이 밝기·번호 되돌리기이면
/// [`write_check`]를 한다. 장소 이동·이 PC로 연결·복구와 네트워크 되돌리기는 중계 PC 주소 검사
/// ([`crate::finder::live_destination_guard`])다.
///
/// 보내는 작업은 언제나 열려 있는 작업이다: 탈리에 보내는 모든 명령이 작업 자리 잠금 안에서 '보내는 중'을 잡고
/// ([`JobSlot::begin_current`]), 보내는 중인 작업은 닫히지 않는다. 그래서 여기서 보는 열린 작업이 보내는 작업이다.
/// 계획 종류가 기기 설정인데 열린 기기 설정 작업이 없거나 그 대상이 아니면 보내지 않는다.
pub fn destination_guard(
    handle: EngineHandle,
    jobs: Arc<JobSlot>,
    sim_routes: HashMap<Ipv4Addr, u16>,
) -> DestinationGuard {
    let relay_guard = crate::finder::live_destination_guard(handle.clone());
    Arc::new(move |kind, tally, relay_ip| {
        let job = jobs.current();
        let device_job = job.as_ref().filter(|job| job.device_run().is_some());
        let device_kind = match kind {
            PlanKind::DeviceEdit => true,
            PlanKind::Revert => device_job.is_some(),
            _ => false,
        };
        if !device_kind {
            return relay_guard(kind, tally, relay_ip);
        }
        let refuse = |why: &str| {
            tracing::warn!(%tally, why, "기기 설정: 보내기 직전 확인에서 보내지 않습니다");
            Err(why.to_string())
        };
        let Some((job, run)) = device_job.and_then(|job| Some((job, job.device_run()?))) else {
            return refuse("밝기·번호 작업이 닫혀 보내지 않았습니다.");
        };
        let Ok(session) = job.session() else {
            return refuse("밝기·번호 작업이 닫혀 보내지 않았습니다.");
        };
        let entries = session.plan().entries();
        let Some(index) = entries.iter().position(|entry| entry.address() == tally) else {
            return refuse("열린 밝기·번호 작업의 대상이 아니라 보내지 않았습니다.");
        };
        let plan = PlanView {
            entries,
            aliases: entries
                .iter()
                .map(|entry| same_tally_addresses(entry.address(), &sim_routes))
                .collect(),
            reached: run.reached(),
            preview_others: run.preview_others(),
        };
        match write_check(&handle.snapshot(), &plan, index) {
            Ok(()) => Ok(()),
            Err(why) => refuse(&why),
        }
    })
}

// ───────────────────────── 읽은 값 보관 ─────────────────────────

/// 마지막 읽기 시도의 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadOutcome {
    /// 읽었다.
    Ok,
    /// 송출 중이라 읽지 않았다(예전 값이 있으면 그대로 보인다).
    SkippedProgram,
    /// 번호를 아직 몰라 송출 중인지 알 수 없어 읽지 않았다.
    SkippedUnknown,
    /// 읽지 못했다.
    Failed,
}

/// 탈리 한 대에서 읽은 기기 설정(화면용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TallyRead {
    /// 탈리 주소(이 PC에 접속한 주소).
    pub ip: Ipv4Addr,
    /// 읽은 탈리 번호.
    pub tally_no: Option<u16>,
    /// 읽은 LED 막대 밝기 값(`neoPxBright`, 0~255).
    pub brightness: Option<u8>,
    /// 그 값의 %(tally-config의 `brightness_to_percent`).
    pub percent: Option<u8>,
    /// 값을 읽은 시각(유닉스 ms).
    pub read_unix_ms: Option<u64>,
    /// 마지막 읽기 시도의 결과.
    pub last: ReadOutcome,
    /// 읽지 못한 이유.
    pub error: Option<String>,
    /// LED 1(LED 막대가 따르는) 모드가 초록을 켜지 않는 모드(Program only, On Air)인지. 펌웨어는 막대 색을
    /// `tModeLED1`로 정한다.
    pub green_off: bool,
    /// 읽은 때 그 주소의 접속 횟수(같은 탈리인지 가리는 근거, 화면도 같은 규칙으로 대조한다).
    pub connect_count: Option<u32>,
    /// 마지막 읽기 시도(`last`, `error`) 때 그 주소의 접속 횟수(모르면 없음). 값이 없거나 다른 탈리의 값이어도,
    /// 시도 결과(실패·송출 중 건너뜀)는 같은 접속이면 그 탈리의 것으로 보인다.
    pub attempt_connect_count: Option<u32>,
}

/// LED 모드 값: Program only.
const MODE_PROGRAM_ONLY: u8 = 3;
/// LED 모드 값: On Air.
const MODE_ON_AIR: u8 = 4;

/// 읽은 값 보관소(주소별 마지막 값).
#[derive(Debug, Default)]
pub struct DeviceReads {
    rows: Mutex<HashMap<Ipv4Addr, TallyRead>>,
}

impl DeviceReads {
    /// 읽은 설정을 보관한다. `connect_count`는 읽은 때 그 주소의 접속 횟수다.
    pub fn store(&self, ip: Ipv4Addr, settings: &TallySettings, connect_count: Option<u32>) {
        lock(&self.rows).insert(
            ip,
            TallyRead {
                ip,
                tally_no: Some(settings.tally_no),
                brightness: Some(settings.neopixel_brightness),
                percent: Some(brightness_to_percent(settings.neopixel_brightness)),
                read_unix_ms: Some(unix_ms_now()),
                last: ReadOutcome::Ok,
                error: None,
                green_off: matches!(settings.mode_led1, MODE_PROGRAM_ONLY | MODE_ON_AIR),
                connect_count,
                attempt_connect_count: connect_count,
            },
        );
    }

    /// 읽지 않았거나 읽지 못한 시도를 적는다. 예전에 읽은 값은 지우지 않는다.
    pub fn note(
        &self,
        ip: Ipv4Addr,
        outcome: ReadOutcome,
        error: Option<String>,
        attempt_connect_count: Option<u32>,
    ) {
        let mut rows = lock(&self.rows);
        let row = rows.entry(ip).or_insert(TallyRead {
            ip,
            tally_no: None,
            brightness: None,
            percent: None,
            read_unix_ms: None,
            last: outcome,
            error: None,
            green_off: false,
            connect_count: None,
            attempt_connect_count,
        });
        row.last = outcome;
        row.error = error;
        row.attempt_connect_count = attempt_connect_count;
    }

    /// 지금 탈리 목록에 있는 주소의 값만 돌려준다(목록에서 빠진 주소의 값은 버린다).
    ///
    /// 값은 주소로 보관하므로, 그 주소의 탈리가 읽은 때의 탈리가 아닐 수 있으면 값을 보이지 않는다: 엔진이 아는
    /// 지금 번호가 읽은 번호와 다르거나, 번호를 모르는데 읽은 뒤 다시 접속했으면(다른 탈리가 그 주소로 왔을 수 있다).
    pub fn view(&self, snapshot: &Snapshot) -> Vec<TallyRead> {
        let mut rows = lock(&self.rows);
        rows.retain(|ip, _| {
            snapshot
                .server
                .devices
                .iter()
                .any(|device| device.ip == *ip)
        });
        let mut list: Vec<TallyRead> = rows
            .values()
            .map(|row| {
                let device = snapshot.server.devices.iter().find(|d| d.ip == row.ip);
                let other = device.is_some_and(|device| match device.tally_no {
                    Some(number) => row.tally_no.is_some_and(|read| read != u16::from(number)),
                    None => row
                        .connect_count
                        .is_some_and(|count| count != device.connect_count),
                });
                if !other {
                    return row.clone();
                }
                TallyRead {
                    tally_no: None,
                    brightness: None,
                    percent: None,
                    read_unix_ms: None,
                    green_off: false,
                    ..row.clone()
                }
            })
            .collect();
        list.sort_by_key(|row| u32::from(row.ip));
        list
    }
}

/// 접속한 탈리 한 대의 설정 페이지를 읽어 보관한다. 송출 중이거나 번호를 모르는 탈리는 읽지 않는다.
pub async fn read_one(
    handle: &EngineHandle,
    mover: &Mover,
    reads: &DeviceReads,
    sim_routes: &HashMap<Ipv4Addr, u16>,
    ip: Ipv4Addr,
) {
    let snapshot = handle.snapshot();
    let Some(device) = snapshot
        .server
        .devices
        .iter()
        .find(|device| device.ip == ip && device.active_sessions > 0)
    else {
        return;
    };
    let connect_count = Some(device.connect_count);
    if device.tally_no.is_none() {
        reads.note(ip, ReadOutcome::SkippedUnknown, None, connect_count);
        return;
    }
    // 읽기 바로 앞에서 본다(여러 대를 차례로 읽는 동안 송출이 바뀔 수 있다).
    if on_program(&snapshot, &same_tally_addresses(ip, sim_routes), &[]) {
        reads.note(ip, ReadOutcome::SkippedProgram, None, connect_count);
        return;
    }
    match mover.read_tally(ip).await {
        Ok(page) => reads.store(ip, &page.settings, connect_count),
        Err(reason) => {
            tracing::info!(%ip, %reason, "탈리 설정(밝기) 읽기 실패");
            reads.note(
                ip,
                ReadOutcome::Failed,
                Some(reason.to_string()),
                connect_count,
            );
        }
    }
}

// ───────────────────────── 미리보기·기록의 값 ─────────────────────────

/// 탈리 한 대의 기기 설정 값(번호와 LED 막대 밝기).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DeviceValues {
    /// 탈리 번호.
    pub tally_no: u16,
    /// LED 막대 밝기 값(0~255).
    pub brightness: u8,
    /// 그 값의 %.
    pub percent: u8,
}

impl From<&TallySettings> for DeviceValues {
    fn from(settings: &TallySettings) -> Self {
        DeviceValues {
            tally_no: settings.tally_no,
            brightness: settings.neopixel_brightness,
            percent: brightness_to_percent(settings.neopixel_brightness),
        }
    }
}

/// 바꾼 기록의 탈리 한 대.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EditEntryView {
    /// 요청을 보낸 주소.
    pub address: Ipv4Addr,
    /// 바꾸기 전 값.
    pub before: DeviceValues,
    /// 바꾼 뒤 값.
    pub after: DeviceValues,
    /// 이 탈리의 설정이 바뀌었을 수 있는지(요청이 나갔는지).
    pub applied: bool,
    /// `accepted`(탈리가 받았다고 답함) · `uncertain`(요청이 나갔지만 결과를 모름) · `not_sent`(보내지 않음).
    pub result: &'static str,
}

/// 바꾼 기록 한 줄(밝기·번호 백업 하나).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EditRecordView {
    /// 백업 ID.
    pub id: String,
    /// 만든 때(유닉스 ms).
    pub created_unix_ms: u64,
    /// 되돌린 기록인지(참이면 다시 되돌릴 수 없다).
    pub reverted: bool,
    /// 탈리별 값.
    pub entries: Vec<EditEntryView>,
    /// 설정이 바뀌었을 수 있는 탈리 수.
    pub possibly_applied: usize,
}

/// 백업이 밝기·번호 기록이면 화면용으로 바꾼다(장소 이동·이 PC로 연결 기록이면 `None`).
/// 되돌린 기록 판정은 tally-config의 [`is_device_edit_revert`]를 그대로 쓴다.
pub fn edit_record(record: &BackupRecord) -> Option<EditRecordView> {
    let reverted = is_device_edit_revert(record);
    if record.kind != PlanKind::DeviceEdit && !reverted {
        return None;
    }
    Some(EditRecordView {
        id: record.id.clone(),
        created_unix_ms: record.created_unix_ms,
        reverted,
        entries: record
            .entries
            .iter()
            .map(|entry| EditEntryView {
                address: entry.address,
                before: DeviceValues::from(&entry.original),
                after: DeviceValues::from(&entry.applied),
                applied: entry.result.may_have_applied(),
                // 탈리가 저장 응답(저장 문구·HTTP 200)을 준 것만 '저장 응답'이다. 다 보낸 뒤 응답 없이 끊긴 것은
                // 결과를 모른다.
                result: match &entry.result {
                    tallybridge_tally_config::BackupResult::Accepted {
                        evidence: AcceptEvidence::ConnectionLostAfterSend,
                    } => "uncertain",
                    tallybridge_tally_config::BackupResult::Accepted { .. } => "accepted",
                    other if other.may_have_applied() => "uncertain",
                    _ => "not_sent",
                },
            })
            .collect(),
        possibly_applied: record.possibly_applied().len(),
    })
}

// ───────────────────────── 진행 상태 ─────────────────────────

/// 탈리 한 대의 진행 단계(세션의 전송 상태에 더해, 앱이 본 다시 접속·값 확인).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// 아직 아무것도 하지 않았다(전송 상태를 그대로 본다).
    Idle,
    /// 보내는 중.
    Sending,
    /// 수락됨. 다시 접속하기를 기다리는 중.
    Rejoining { since: Instant },
    /// 다시 접속했고, 다시 읽은 값이 바꾼 값과 같다.
    Verified { rejoin_ms: u64 },
    /// 다시 접속했지만 송출 중이라 값은 다시 읽지 않았다.
    RejoinedUnread { rejoin_ms: u64 },
    /// 다시 접속했지만 값을 다시 읽지 못했다.
    Unverified { rejoin_ms: u64, detail: String },
    /// 다시 접속했지만 다시 읽은 값이 바꾼 값과 다르다.
    Mismatch { rejoin_ms: u64, detail: String },
    /// 기다리는 시간 안에 다시 접속하지 않았다(`stopped`: 사용자가 기다리기를 멈췄다).
    NoRejoin { waited_ms: u64, stopped: bool },
    /// 보내기 직전에 송출 중이라 보내지 않았다(`earlier_sent`: 앞선 시도의 요청은 나갔을 수 있다).
    SkippedProgram { earlier_sent: bool },
    /// 번호를 바꾸는 다른 탈리를 못 보냈거나(`unconfirmed` 거짓) 그 새 번호를 아직 확인하지 못해(참) 이 탈리의
    /// 번호 변경을 보내지 않았다.
    Halted {
        blocked_by: usize,
        unconfirmed: bool,
    },
}

/// 진행을 멈춘 까닭.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HaltKind {
    /// 보내지 못했다.
    Failed,
    /// 다시 접속하지 않았다.
    NoRejoin,
    /// 다시 접속했지만 값을 다시 읽지 못했다.
    Unverified,
    /// 다시 읽은 값이 바꾼 값과 다르다.
    Mismatch,
    /// 사용자가 멈췄다.
    Stopped,
}

/// 진행이 멈춘 자리(사용자가 계속할지 정한다).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Halt {
    /// 멈추게 한 탈리의 순번(사용자가 멈춘 경우 없을 수 있다).
    pub index: Option<usize>,
    /// 까닭.
    pub kind: HaltKind,
    /// 덧붙일 설명.
    pub detail: Option<String>,
}

/// 탈리 한 대의 진행 단계(화면용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RowView {
    /// 계획 안의 순번.
    pub index: usize,
    /// `idle` · `sending` · `rejoining` · `verified` · `rejoined_unread` · `unverified` · `mismatch` ·
    /// `no_rejoin` · `skipped_program` · `halted`.
    pub phase: &'static str,
    /// 다시 접속까지 걸린(또는 기다린) 시간.
    pub waited_ms: Option<u64>,
    /// 설명.
    pub detail: Option<String>,
    /// `halted`: 못 보낸 탈리의 순번.
    pub blocked_by: Option<usize>,
    /// `no_rejoin`: 사용자가 기다리기를 멈췄는지.
    pub stopped: bool,
    /// `skipped_program`: 앞선 시도의 요청이 나갔을 수 있는지(설정이 바뀌었을 수 있다).
    pub earlier_sent: bool,
    /// `halted`: 앞 탈리를 못 보낸 것이 아니라 그 새 번호를 아직 확인하지 못해 멈췄는지.
    pub unconfirmed: bool,
    /// 이 탈리에 마지막으로 보내기 시작한 뒤 지난 시간(재시작 중 판정용).
    pub sent_age_ms: Option<u64>,
    /// 마지막으로 보내기 시작한 시각(유닉스 ms). 보낸 시도마다 달라 화면이 재시작 표시를 시도별로 한 번만 만든다.
    pub sent_unix_ms: Option<u64>,
}

/// 기기 설정 작업의 진행(화면용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceRunView {
    /// 밝기·번호를 되돌리는 작업인지.
    pub revert: bool,
    /// 한 번이라도 보내기를 시작했는지.
    pub started: bool,
    /// 탈리별 단계.
    pub rows: Vec<RowView>,
    /// 멈춘 자리.
    pub halt: Option<Halt>,
    /// 다시 접속을 기다리는 시간 한도(ms).
    pub limit_ms: u64,
}

#[derive(Debug)]
struct RunInner {
    phases: Vec<Phase>,
    halt: Option<Halt>,
    started: bool,
    /// 순번 → 보낼 때의 접속 목록(다시 접속 판정의 기준).
    watches: HashMap<usize, ArrivalWatch>,
    /// 순번 → 마지막으로 보내기 시작한 때(경과 시간용, 유닉스 ms).
    sent_at: HashMap<usize, (Instant, u64)>,
    /// 요청이 탈리에 닿았을 수 있는 순번(수락됐거나 요청이 나간 뒤 실패).
    reached: std::collections::BTreeSet<usize>,
}

/// 기기 설정 작업 하나의 진행 기록.
#[derive(Debug)]
pub struct DeviceRun {
    revert: bool,
    limit: Duration,
    /// 미리보기 때 접속해 있던 탈리(주소, 번호). 보내기 직전 확인이 새로 생긴 번호 점유를 가린다.
    preview_others: Vec<(Ipv4Addr, u16)>,
    inner: Mutex<RunInner>,
}

impl DeviceRun {
    /// 탈리 `count`대의 새 기록. `revert`면 밝기·번호를 되돌리는 작업이다. `preview_others`는 미리보기 때
    /// 접속해 있던 탈리(주소, 번호)다.
    pub fn new(revert: bool, count: usize, preview_others: Vec<(Ipv4Addr, u16)>) -> DeviceRun {
        DeviceRun::with_limit(revert, count, preview_others, crate::finder::ARRIVAL_LIMIT)
    }

    /// 다시 접속을 기다리는 한도를 정해 만든다.
    pub fn with_limit(
        revert: bool,
        count: usize,
        preview_others: Vec<(Ipv4Addr, u16)>,
        limit: Duration,
    ) -> DeviceRun {
        DeviceRun {
            revert,
            limit,
            preview_others,
            inner: Mutex::new(RunInner {
                phases: vec![Phase::Idle; count],
                halt: None,
                started: false,
                watches: HashMap::new(),
                sent_at: HashMap::new(),
                reached: std::collections::BTreeSet::new(),
            }),
        }
    }

    /// 미리보기 때 접속해 있던 탈리(주소, 번호).
    pub fn preview_others(&self) -> &[(Ipv4Addr, u16)] {
        &self.preview_others
    }

    /// 요청이 탈리에 닿았을 수 있는 항목(수락됐거나 요청이 나간 뒤 실패).
    pub fn reached(&self) -> std::collections::BTreeSet<usize> {
        lock(&self.inner).reached.clone()
    }

    fn set(&self, index: usize, phase: Phase) {
        if let Some(slot) = lock(&self.inner).phases.get_mut(index) {
            *slot = phase;
        }
    }

    fn phase(&self, index: usize) -> Phase {
        lock(&self.inner)
            .phases
            .get(index)
            .cloned()
            .unwrap_or(Phase::Idle)
    }

    fn halt(&self, index: Option<usize>, kind: HaltKind, detail: Option<String>) {
        lock(&self.inner).halt = Some(Halt {
            index,
            kind,
            detail,
        });
    }

    /// 새 실행을 시작한다: 멈춘 자리를 지우고, 앞 실행에서 '멈춤'이던 번호 변경을 다시 시도할 수 있게 한다.
    fn begin(&self) {
        let mut inner = lock(&self.inner);
        inner.started = true;
        inner.halt = None;
        for phase in &mut inner.phases {
            if matches!(phase, Phase::Halted { .. }) {
                *phase = Phase::Idle;
            }
        }
    }

    /// 화면용 상태.
    pub fn view(&self) -> DeviceRunView {
        let inner = lock(&self.inner);
        let rows = inner
            .phases
            .iter()
            .enumerate()
            .map(|(index, phase)| {
                let mut row = RowView {
                    index,
                    phase: "idle",
                    waited_ms: None,
                    detail: None,
                    blocked_by: None,
                    stopped: false,
                    earlier_sent: false,
                    unconfirmed: false,
                    sent_age_ms: inner
                        .sent_at
                        .get(&index)
                        .map(|(at, _)| millis(at.elapsed())),
                    sent_unix_ms: inner.sent_at.get(&index).map(|(_, unix)| *unix),
                };
                match phase {
                    Phase::Idle => {}
                    Phase::Sending => row.phase = "sending",
                    Phase::Rejoining { since } => {
                        row.phase = "rejoining";
                        row.waited_ms = Some(millis(since.elapsed()));
                    }
                    Phase::Verified { rejoin_ms } => {
                        row.phase = "verified";
                        row.waited_ms = Some(*rejoin_ms);
                    }
                    Phase::RejoinedUnread { rejoin_ms } => {
                        row.phase = "rejoined_unread";
                        row.waited_ms = Some(*rejoin_ms);
                    }
                    Phase::Unverified { rejoin_ms, detail } => {
                        row.phase = "unverified";
                        row.waited_ms = Some(*rejoin_ms);
                        row.detail = Some(detail.clone());
                    }
                    Phase::Mismatch { rejoin_ms, detail } => {
                        row.phase = "mismatch";
                        row.waited_ms = Some(*rejoin_ms);
                        row.detail = Some(detail.clone());
                    }
                    Phase::NoRejoin { waited_ms, stopped } => {
                        row.phase = "no_rejoin";
                        row.waited_ms = Some(*waited_ms);
                        row.stopped = *stopped;
                    }
                    Phase::SkippedProgram { earlier_sent } => {
                        row.phase = "skipped_program";
                        row.earlier_sent = *earlier_sent;
                    }
                    Phase::Halted {
                        blocked_by,
                        unconfirmed,
                    } => {
                        row.phase = "halted";
                        row.blocked_by = Some(*blocked_by);
                        row.unconfirmed = *unconfirmed;
                    }
                }
                row
            })
            .collect();
        DeviceRunView {
            revert: self.revert,
            started: inner.started,
            rows,
            halt: inner.halt.clone(),
            limit_ms: millis(self.limit),
        }
    }
}

// ───────────────────────── 진행 ─────────────────────────

/// 탈리 한 대를 보내려다 나온 오류.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// 보내기 전 검사에서 막혔다(요청은 나가지 않았다).
    Check(String),
    /// 세션이 받지 않았다(순서 오류, 번호 변경 멈춤 등).
    Session(SessionError),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::Check(message) => f.write_str(message),
            SendError::Session(error) => error.fmt(f),
        }
    }
}

impl From<SendError> for String {
    fn from(error: SendError) -> Self {
        error.to_string()
    }
}

/// 이번 실행이 먼저 할 일.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// 대기 중인 탈리를 순서대로 보낸다.
    Start,
    /// 실패한(또는 송출 중이라 건너뛴) 탈리 한 대를 다시 보내고, 되면 나머지를 이어서 보낸다.
    Retry(usize),
    /// 수락된 탈리 한 대의 다시 접속·값 확인을 다시 하고, 되면 나머지를 이어서 보낸다.
    Recheck(usize),
}

/// 진행에 쓰는 것들.
pub struct RunCtx<'a> {
    /// 엔진(접속 목록·송출 상태·번호 알림).
    pub handle: &'a EngineHandle,
    /// 설정 읽기(값 확인).
    pub mover: &'a Mover,
    /// 전송 세션.
    pub session: &'a MoveSession,
    /// 진행 기록.
    pub run: &'a DeviceRun,
    /// 읽은 값 보관소(다시 읽은 값을 넣는다).
    pub reads: &'a DeviceReads,
    /// 엔진에 아직 알리지 못한 번호 변경(진행이 끝난 뒤에도 펌프가 다시 알린다).
    pub pending_numbers: &'a PendingNumbers,
    /// 시뮬레이터 경로(같은 가짜 탈리로 볼 주소).
    pub sim_routes: &'a HashMap<Ipv4Addr, u16>,
    /// 탈리마다 보내기 전에 기다릴 시간(시뮬레이터 화면 확인용).
    pub pace: Option<Duration>,
    /// 접속 목록을 다시 보는 간격.
    pub poll: Duration,
    /// 값 다시 읽기를 다시 시도하는 간격.
    pub reread_gap: Duration,
}

/// 번호를 바꾸기 전에 접속한 탈리의 번호가 확인되기를 기다리는 최대 시간(엔진은 다시 접속 1.5초 뒤 번호를 읽는다).
const NUMBER_SETTLE: Duration = Duration::from_secs(15);

/// 값 다시 읽기를 시도하는 횟수(막 켜진 탈리의 웹 서버가 아직 답하지 않을 수 있다).
const REREAD_ATTEMPTS: u32 = 3;

impl RunCtx<'_> {
    fn entry(&self, index: usize) -> Option<&PlanEntry> {
        self.session.plan().entries().get(index)
    }

    fn status(&self, index: usize) -> Option<MoveStatus> {
        self.session
            .states()
            .into_iter()
            .find(|state| state.index == index)
            .map(|state| state.status)
    }

    /// 아직 보내지 않은 탈리인지(세션은 대기, 앱도 아무것도 하지 않음).
    fn pending(&self, index: usize) -> bool {
        self.status(index) == Some(MoveStatus::Pending) && self.run.phase(index) == Phase::Idle
    }

    /// 이 항목이 번호를 바꾸면 새 번호.
    fn new_number(&self, index: usize) -> Option<u8> {
        let entry = self.entry(index)?;
        let (current, new) = (entry.current()?, entry.new_settings()?);
        if current.tally_no == new.tally_no {
            return None;
        }
        u8::try_from(new.tally_no).ok()
    }

    /// 엔진의 탈리 목록에서 이 항목의 줄(주소). 시뮬레이터에서는 같은 가짜 탈리로 돌려 둔 주소를 함께 본다.
    fn engine_ip(&self, snapshot: &Snapshot, addresses: &[Ipv4Addr]) -> Option<Ipv4Addr> {
        snapshot
            .server
            .devices
            .iter()
            .find(|device| addresses.contains(&device.ip))
            .map(|device| device.ip)
    }

    /// 이 탈리의 번호를 바꾸면 안 되는 까닭이 되는, 번호를 바꾸는 다른 탈리의 순번: 수락됐지만(또는 결과를 모르는
    /// 채 실패) 새 번호가 아직 확인되지 않은 탈리. 확인은 다시 읽은 값이 맞거나(바뀜 확인) 엔진이 그 주소에서 새
    /// 번호를 읽은 것이다. 세션은 못 보낸(실패·거부) 탈리만 보므로, 수락 뒤 확인하지 못한 경우를 여기서 막는다.
    fn unconfirmed_renumber(&self, index: usize) -> Option<usize> {
        self.new_number(index)?;
        let snapshot = self.handle.snapshot();
        let states = self.session.states();
        let reached = lock(&self.run.inner).reached.clone();
        (0..self.session.plan().entries().len()).find(|other| {
            if *other == index {
                return false;
            }
            let Some(number) = self.new_number(*other) else {
                return false;
            };
            let sent = reached.contains(other)
                || states.iter().any(|state| {
                    state.index == *other
                        && match &state.status {
                            MoveStatus::Accepted { .. } => true,
                            MoveStatus::Failed { request_sent, .. } => *request_sent,
                            _ => false,
                        }
                });
            if !sent || matches!(self.run.phase(*other), Phase::Verified { .. }) {
                return false;
            }
            let addresses = self
                .entry(*other)
                .map(|entry| same_tally_addresses(entry.address(), self.sim_routes))
                .unwrap_or_default();
            let confirmed =
                live_rows(&snapshot, &addresses).any(|device| device.tally_no == Some(number));
            !confirmed
        })
    }

    /// 번호를 바꾼 탈리의 새 번호를 엔진에 알린다(알리지 못하면 [`PendingNumbers`]가 다시 알린다).
    fn announce(&self, index: usize) {
        let (Some(number), Some(entry)) = (self.new_number(index), self.entry(index)) else {
            return;
        };
        self.pending_numbers.add(
            same_tally_addresses(entry.address(), self.sim_routes),
            number,
        );
        self.pending_numbers.flush(self.handle);
    }
}

/// 엔진에 아직 알리지 못한 번호 변경(같은 기기로 볼 주소들, 새 번호). 엔진의 탈리 목록에 그 주소의 줄이 없으면
/// 엔진이 받지 않으므로(`UnknownTally`), 목록에 보일 때까지 남겨 두고 다시 알린다. 진행이 끝나거나 멈춘 뒤에도
/// 화면 갱신 펌프가 [`PendingNumbers::flush`]를 부른다.
#[derive(Debug, Default)]
pub struct PendingNumbers {
    rows: Mutex<Vec<(Vec<Ipv4Addr>, u8)>>,
}

impl PendingNumbers {
    /// 알릴 번호 변경을 넣는다(같은 탈리의 앞선 알림은 바꾼다).
    pub fn add(&self, addresses: Vec<Ipv4Addr>, number: u8) {
        let mut rows = lock(&self.rows);
        rows.retain(|(known, _)| !known.iter().any(|ip| addresses.contains(ip)));
        // 재접속해 알릴 때까지 보관한다(같은 탈리의 알림은 위에서 합쳐 쌓이지 않는다).
        rows.push((addresses, number));
    }

    /// 남은 알림이 있는지.
    pub fn is_empty(&self) -> bool {
        lock(&self.rows).is_empty()
    }

    /// 엔진 목록에 보이는 탈리의 남은 알림을 보낸다.
    pub fn flush(&self, handle: &EngineHandle) {
        if self.is_empty() {
            return;
        }
        let snapshot = handle.snapshot();
        lock(&self.rows).retain(|(addresses, number)| {
            let Some(ip) = snapshot
                .server
                .devices
                .iter()
                .find(|device| addresses.contains(&device.ip))
                .map(|device| device.ip)
            else {
                return true;
            };
            let delivered = handle.tally_number_changed(ip, Some(*number));
            if delivered {
                tracing::info!(%ip, number, "기기 설정: 바꾼 탈리 번호를 엔진에 알렸습니다");
            }
            !delivered
        });
    }
}

/// 기기 설정 작업을 한 번 진행한다. `send(시험으로 보낼지, 순번)`은 보내기 직전 검사를 거쳐 한 대를 보내는
/// 함수다(앱의 `guarded_send`). 멈추면 [`DeviceRun`]에 멈춘 자리를 남기고 돌아온다.
pub async fn drive<S, Fut>(
    ctx: &RunCtx<'_>,
    step: Step,
    stop: &(dyn Fn() -> bool + Sync),
    mut send: S,
) where
    S: FnMut(bool, usize) -> Fut,
    Fut: Future<Output = Result<TallyMoveState, SendError>>,
{
    ctx.run.begin();
    // 다시 보내기·다시 확인도 첫 쓰기 전에 이 실행의 멈춤을 본다(멈춤이 실행보다 먼저 왔을 수 있다).
    if step != Step::Start && stop() {
        ctx.run.halt(None, HaltKind::Stopped, None);
        return;
    }
    let carry_on = match step {
        Step::Start => true,
        Step::Retry(index) => send_and_confirm(ctx, index, stop, &mut send).await,
        Step::Recheck(index) => recheck(ctx, index, stop).await,
    };
    if !carry_on {
        return;
    }
    for index in 0..ctx.session.plan().entries().len() {
        if !ctx.pending(index) {
            continue;
        }
        if let Some(pace) = ctx.pace {
            tokio::time::sleep(pace).await;
        }
        if stop() {
            tracing::info!("기기 설정 보내기를 중간에 멈췄습니다");
            ctx.run.halt(None, HaltKind::Stopped, None);
            return;
        }
        if !send_and_confirm(ctx, index, stop, &mut send).await {
            return;
        }
    }
}

/// 한 대를 보내고, 수락되면 다시 접속과 값을 확인한다. 다음 탈리로 넘어가도 되면 참.
async fn send_and_confirm<S, Fut>(
    ctx: &RunCtx<'_>,
    index: usize,
    stop: &(dyn Fn() -> bool + Sync),
    send: &mut S,
) -> bool
where
    S: FnMut(bool, usize) -> Fut,
    Fut: Future<Output = Result<TallyMoveState, SendError>>,
{
    if let Some(blocked_by) = ctx.unconfirmed_renumber(index) {
        // 앞 탈리가 새 번호로 바뀌었는지 모른다: 이어서 보내면 같은 번호가 두 대가 될 수 있다.
        ctx.run.set(
            index,
            Phase::Halted {
                blocked_by,
                unconfirmed: true,
            },
        );
        return true;
    }
    if ctx.new_number(index).is_some() {
        // 번호를 바꾸기 전에, 방금 다시 접속한 탈리(앞서 보낸 맞바꾸기 상대 등)의 번호를 엔진이 다시 읽을 때까지 잠깐
        // 기다린다. 그래도 모르는 번호가 있으면 보내기 직전 확인이 보내지 않는다(확실하지 않으면 보내지 않는다).
        let deadline = Instant::now() + NUMBER_SETTLE;
        while Instant::now() < deadline
            && ctx
                .handle
                .snapshot()
                .server
                .devices
                .iter()
                .any(|device| device.active_sessions > 0 && device.tally_no.is_none())
        {
            if stop() {
                ctx.run.halt(None, HaltKind::Stopped, None);
                return false;
            }
            tokio::time::sleep(ctx.poll).await;
        }
        // 마지막으로 잠든 사이에 '멈추기'가 왔을 수 있다: 보내기 전에 다시 본다.
        if stop() {
            ctx.run.halt(None, HaltKind::Stopped, None);
            return false;
        }
    }
    // 보내기 전의 접속 목록이 기준이다: 그 뒤에 그 주소에서 새로 접속해야 다시 접속으로 본다.
    let watch = ArrivalWatch::begin(&ctx.handle.snapshot());
    ctx.run.set(index, Phase::Sending);
    lock(&ctx.run.inner)
        .sent_at
        .insert(index, (Instant::now(), unix_ms_now()));
    // 세션은 첫 한 대를 '시험'으로 받는다. 기기 설정은 한 대마다 다시 접속을 확인한 뒤 다음으로 가므로,
    // 수락되면 바로 확인 처리한다(다시 접속하지 않으면 아래에서 멈춘다).
    let trial = !ctx.session.trial_confirmed();
    let state = match send(trial, index).await {
        Ok(state) => state,
        Err(SendError::Session(SessionError::RenumberHalted { blocked_by, .. })) => {
            // 보내지 않았다. 번호를 바꾸지 않는 나머지 탈리는 계속 보낸다.
            ctx.run.set(
                index,
                Phase::Halted {
                    blocked_by,
                    unconfirmed: false,
                },
            );
            return true;
        }
        Err(error) => {
            ctx.run.set(index, Phase::Idle);
            ctx.run
                .halt(Some(index), HaltKind::Failed, Some(error.to_string()));
            return false;
        }
    };
    if matches!(
        state.status,
        MoveStatus::Accepted { .. }
            | MoveStatus::Failed {
                request_sent: true,
                ..
            }
    ) {
        lock(&ctx.run.inner).reached.insert(index);
    }
    if matches!(
        state.status,
        MoveStatus::Failed {
            request_sent: true,
            ..
        }
    ) {
        // 번호 변경의 결과를 모른다: 엔진이 옛 번호를 믿지 않고 바로 다시 읽게 한다(새 번호도 송출 판정에 쓴다).
        ctx.announce(index);
    }
    match &state.status {
        MoveStatus::Accepted { .. } => {
            if trial {
                if let Err(error) = ctx.session.confirm_trial() {
                    tracing::warn!(%error, "기기 설정: 첫 탈리 확인 처리 실패");
                }
            }
            lock(&ctx.run.inner).watches.insert(index, watch);
            ctx.announce(index);
            await_rejoin(ctx, index, stop).await
        }
        MoveStatus::Failed {
            reason: FailureReason::DestinationRejected { detail },
            request_sent,
        } if detail == ON_PROGRAM => {
            // 송출 중이라 건너뛴다(실패로 멈추지 않는다). 번호를 바꾸는 탈리였으면 세션이 남은 번호 변경을 막는다.
            // 이번에는 보내지 않았지만 앞선 시도의 요청이 나갔을 수 있으면 결과를 모르는 것으로 남긴다.
            ctx.run.set(
                index,
                Phase::SkippedProgram {
                    earlier_sent: *request_sent,
                },
            );
            true
        }
        _ => {
            ctx.run.set(index, Phase::Idle);
            ctx.run.halt(Some(index), HaltKind::Failed, None);
            false
        }
    }
}

/// 수락된 탈리의 다시 접속·값 확인을 다시 한다(멈춘 뒤 사용자가 '다시 기다리기'·'다시 확인하기'를 눌렀다).
async fn recheck(ctx: &RunCtx<'_>, index: usize, stop: &(dyn Fn() -> bool + Sync)) -> bool {
    if !matches!(ctx.status(index), Some(MoveStatus::Accepted { .. })) {
        ctx.run.halt(
            Some(index),
            HaltKind::Failed,
            Some("이 탈리는 아직 설정이 수락되지 않아 다시 확인할 것이 없습니다.".to_string()),
        );
        return false;
    }
    match ctx.run.phase(index) {
        Phase::Unverified { rejoin_ms, .. }
        | Phase::Mismatch { rejoin_ms, .. }
        | Phase::RejoinedUnread { rejoin_ms } => verify(ctx, index, rejoin_ms).await,
        Phase::Verified { .. } => true,
        _ => {
            if let Some(watch) = lock(&ctx.run.inner).watches.get_mut(&index) {
                watch.restart_clock();
            }
            await_rejoin(ctx, index, stop).await
        }
    }
}

/// 수락된 탈리가 그 주소로 다시 접속하기를 기다린 뒤 값을 확인한다.
async fn await_rejoin(ctx: &RunCtx<'_>, index: usize, stop: &(dyn Fn() -> bool + Sync)) -> bool {
    let Some(entry) = ctx.entry(index) else {
        return true;
    };
    let addresses = same_tally_addresses(entry.address(), ctx.sim_routes);
    ctx.run.set(
        index,
        Phase::Rejoining {
            since: Instant::now(),
        },
    );
    let rejoin_ms = loop {
        let snapshot = ctx.handle.snapshot();
        ctx.pending_numbers.flush(ctx.handle);
        let (arrived, waited) = {
            let inner = lock(&ctx.run.inner);
            match inner.watches.get(&index) {
                Some(watch) => (watch.arrived(&snapshot, &addresses), watch.waited()),
                // 기준이 없으면(있을 수 없는 경우) 지금 접속해 있는지로 본다.
                None => (
                    crate::finder::joined_address(&snapshot, &addresses),
                    Duration::ZERO,
                ),
            }
        };
        if arrived.is_some() {
            break millis(waited);
        }
        if waited >= ctx.run.limit {
            ctx.run.set(
                index,
                Phase::NoRejoin {
                    waited_ms: millis(waited),
                    stopped: false,
                },
            );
            ctx.run.halt(Some(index), HaltKind::NoRejoin, None);
            return false;
        }
        if stop() {
            ctx.run.set(
                index,
                Phase::NoRejoin {
                    waited_ms: millis(waited),
                    stopped: true,
                },
            );
            ctx.run.halt(Some(index), HaltKind::Stopped, None);
            return false;
        }
        tokio::time::sleep(ctx.poll).await;
    };
    // 다시 접속한 뒤에는 엔진 목록에 그 주소가 있다: 아직 못 알린 새 번호를 알린다.
    ctx.pending_numbers.flush(ctx.handle);
    verify(ctx, index, rejoin_ms).await
}

/// 다시 접속한 탈리의 설정 페이지를 다시 읽어 바꾼 값이 들어갔는지 본다. 송출 중이면 읽지 않는다.
async fn verify(ctx: &RunCtx<'_>, index: usize, rejoin_ms: u64) -> bool {
    let Some(entry) = ctx.entry(index) else {
        return true;
    };
    let Some(wanted) = entry.new_settings() else {
        return true;
    };
    let addresses = same_tally_addresses(entry.address(), ctx.sim_routes);
    let numbers = entry_numbers(entry);
    let mut last_error = String::new();
    for attempt in 0..REREAD_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(ctx.reread_gap).await;
        }
        let snapshot = ctx.handle.snapshot();
        if on_program(&snapshot, &addresses, &numbers) {
            ctx.run.set(index, Phase::RejoinedUnread { rejoin_ms });
            return true;
        }
        match ctx.mover.read_tally(entry.address()).await {
            Ok(page) => {
                let ip = ctx
                    .engine_ip(&snapshot, &addresses)
                    .unwrap_or(entry.address());
                let connect_count = snapshot
                    .server
                    .devices
                    .iter()
                    .find(|device| device.ip == ip)
                    .map(|device| device.connect_count);
                ctx.reads.store(ip, &page.settings, connect_count);
                return match mismatch(wanted, &page) {
                    None => {
                        ctx.run.set(index, Phase::Verified { rejoin_ms });
                        true
                    }
                    Some(detail) => {
                        ctx.run.set(
                            index,
                            Phase::Mismatch {
                                rejoin_ms,
                                detail: detail.clone(),
                            },
                        );
                        ctx.run.halt(Some(index), HaltKind::Mismatch, Some(detail));
                        false
                    }
                };
            }
            Err(reason) => last_error = reason.to_string(),
        }
    }
    ctx.run.set(
        index,
        Phase::Unverified {
            rejoin_ms,
            detail: last_error.clone(),
        },
    );
    ctx.run
        .halt(Some(index), HaltKind::Unverified, Some(last_error));
    false
}

/// 다시 읽은 값이 바꾼 값과 다르면 그 설명.
fn mismatch(wanted: &TallySettings, page: &TallyPage) -> Option<String> {
    let read = &page.settings;
    let mut parts = Vec::new();
    if read.tally_no != wanted.tally_no {
        parts.push(format!(
            "탈리 번호가 {}번입니다(바꾼 값 {}번)",
            read.tally_no, wanted.tally_no
        ));
    }
    if read.neopixel_brightness != wanted.neopixel_brightness {
        parts.push(format!(
            "밝기가 {}%입니다(바꾼 값 {}%)",
            brightness_to_percent(read.neopixel_brightness),
            brightness_to_percent(wanted.neopixel_brightness)
        ));
    }
    (!parts.is_empty()).then(|| format!("다시 읽은 {}.", parts.join(", ")))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tallybridge_engine::{Engine, EngineOptions};
    use tallybridge_tally_config::{
        AcceptEvidence, BackupEntry, BackupPasswordPolicy, BackupResult, BackupStore, DeviceEdit,
        DeviceEditOptions, FirmwareFamily, MovePlan, MoveTarget, MoverOptions, TallyHttp,
        TallyRead as PlanRead, TallyStatus, ValidationOptions,
    };

    use crate::fsutil::testing::temp_dir;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn settings(no: u16, brightness: u8) -> TallySettings {
        TallySettings {
            tally_name: format!("tally-{no:02}"),
            tally_no: no,
            mode_led1: 1,
            mode_led2: 2,
            led_brightness: 200,
            neopixel_amount: 8,
            neopixel_status: 1,
            neopixel_brightness: brightness,
            wifi_ssid: "VisionHall-AP".into(),
            wifi_password: Some(tallybridge_tally_config::Secret::new("vision-pass-1234")),
            static_ip: true,
            tally_ip: Ipv4Addr::new(192, 168, 0, 50 + u8::try_from(no).unwrap()),
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.0.1"),
            relay_ip: ip("192.168.0.10"),
        }
    }

    /// 아무 데도 붙지 않는 엔진(포트 0, 검색·감시·저장 끔).
    pub(crate) fn engine() -> Engine {
        Engine::start(EngineOptions {
            persist: false,
            tally_port: 0,
            discovery: false,
            netwatch: false,
            tally_probe_port: None,
            link_port: Some(0),
            ..EngineOptions::default()
        })
        .unwrap()
    }

    pub(crate) fn device(
        address: &str,
        no: Option<u8>,
        active: u32,
    ) -> tallybridge_engine::TallyDeviceStatus {
        tallybridge_engine::TallyDeviceStatus {
            ip: ip(address),
            tally_no: no,
            active_sessions: active,
            connect_count: 1,
            disconnect_count: 0,
            last_recv_age_ms: Some(10),
            last_recv_unix_ms: None,
            signal_dbm: None,
            signal_age_ms: None,
        }
    }

    #[test]
    fn program_is_judged_by_every_number_the_tally_may_have() {
        let engine = engine();
        let mut snapshot = engine.handle().snapshot();
        snapshot.server.devices = vec![
            device("192.168.0.53", Some(3), 1),
            device("192.168.0.54", None, 1),
        ];
        snapshot.tally = vec![0; 40];
        let three = [ip("192.168.0.53")];
        let unknown = [ip("192.168.0.54")];
        assert!(!on_program(&snapshot, &three, &[]));
        // 프리뷰는 막지 않는다.
        snapshot.tally[2] = 2;
        assert!(!on_program(&snapshot, &three, &[]));
        // 엔진이 아는 번호의 칸이 송출.
        snapshot.tally[2] = 1;
        assert!(on_program(&snapshot, &three, &[]));
        assert!(!on_program(&snapshot, &unknown, &[]));
        // 엔진이 번호를 다시 읽는 중이어도 미리보기에서 읽은 번호로 본다.
        assert!(on_program(&snapshot, &unknown, &[3]));
        // 송출과 프리뷰가 함께여도 송출이다.
        snapshot.tally[2] = 3;
        assert!(on_program(&snapshot, &three, &[]));
        // 0번·41번처럼 칸이 없는 번호는 송출이 아니다.
        assert!(!on_program(&snapshot, &unknown, &[0, 41, 256]));
    }

    #[test]
    fn only_number_and_brightness_backups_are_edit_records() {
        let entry = |original: TallySettings, applied: TallySettings, result| BackupEntry {
            address: original.tally_ip,
            original,
            applied,
            result,
        };
        let accepted = BackupResult::Accepted {
            evidence: AcceptEvidence::SavedMessage,
        };
        let record_of = |kind, entries| BackupRecord {
            format: "tallybridge.backup".into(),
            version: 1,
            id: "b1".into(),
            revision: 1,
            created_unix_ms: 1,
            kind,
            label: "기록".into(),
            entries,
        };
        let mut record = record_of(
            PlanKind::DeviceEdit,
            vec![
                entry(settings(3, 128), settings(3, 64), accepted.clone()),
                entry(settings(4, 128), settings(5, 128), BackupResult::NotSent),
            ],
        );
        let view = edit_record(&record).unwrap();
        assert!(!view.reverted);
        assert_eq!(view.possibly_applied, 1);
        assert_eq!(
            (
                view.entries[0].before.percent,
                view.entries[0].after.percent
            ),
            (50, 25)
        );
        assert!(view.entries[0].applied && !view.entries[1].applied);
        assert_eq!(
            (
                view.entries[1].before.tally_no,
                view.entries[1].after.tally_no
            ),
            (4, 5)
        );

        // 밝기·번호를 되돌린 기록은 되돌린 기록으로 보인다.
        record.kind = PlanKind::Revert;
        assert!(edit_record(&record).unwrap().reverted);
        // 네트워크만 바꾼 되돌리기·장소 이동·이 PC로 연결 기록은 여기 나오지 않는다.
        let mut moved = settings(3, 128);
        moved.wifi_ssid = "RackCase-AP".into();
        for kind in [PlanKind::Revert, PlanKind::Move, PlanKind::Relink] {
            let network = record_of(
                kind,
                vec![entry(settings(3, 128), moved.clone(), accepted.clone())],
            );
            assert!(edit_record(&network).is_none(), "{kind:?}");
        }
    }

    #[test]
    fn reads_keep_the_last_value_when_a_later_read_is_skipped() {
        let engine = engine();
        let mut snapshot = engine.handle().snapshot();
        snapshot.server.devices = vec![device("192.168.0.53", Some(3), 1)];
        let reads = DeviceReads::default();
        reads.store(ip("192.168.0.53"), &settings(3, 255), Some(1));
        reads.note(
            ip("192.168.0.53"),
            ReadOutcome::SkippedProgram,
            None,
            Some(1),
        );
        // 탈리 목록에 없는 주소의 값은 버린다.
        reads.store(ip("192.168.0.99"), &settings(9, 10), None);
        let view = reads.view(&snapshot);
        assert_eq!(view.len(), 1);
        assert_eq!(view[0].brightness, Some(255));
        assert_eq!(view[0].percent, Some(100));
        assert_eq!(view[0].last, ReadOutcome::SkippedProgram);
        // 한 번도 읽지 못한 탈리.
        snapshot
            .server
            .devices
            .push(device("192.168.0.54", None, 1));
        reads.note(
            ip("192.168.0.54"),
            ReadOutcome::Failed,
            Some("시간 초과".into()),
            Some(1),
        );
        let view = reads.view(&snapshot);
        assert_eq!(view[1].brightness, None);
        assert_eq!(view[1].error.as_deref(), Some("시간 초과"));
    }

    /// 통신 없이 만든 계획의 세션(탈리 3번·4번).
    struct Rig {
        engine: Engine,
        mover: Mover,
        session: MoveSession,
        reads: DeviceReads,
        pending: PendingNumbers,
        routes: HashMap<Ipv4Addr, u16>,
        dir: std::path::PathBuf,
    }

    fn rig(tag: &str, edits: Vec<(u16, DeviceEdit)>) -> Rig {
        let dir = temp_dir(tag);
        let mover = Mover::new(
            TallyHttp::default(),
            BackupStore::new(dir.join("backups"), BackupPasswordPolicy::Omit),
            MoverOptions::default(),
        );
        let reads = edits
            .into_iter()
            .map(|(no, edit)| {
                let current = settings(no, 128);
                (
                    PlanRead::new(
                        MoveTarget {
                            address: current.tally_ip,
                            expected_tally_no: Some(no),
                        },
                        Ok(TallyPage {
                            settings: current,
                            firmware: FirmwareFamily::V3_2OrNewer,
                            status: TallyStatus::default(),
                            extra_fields: Vec::new(),
                        }),
                    ),
                    edit,
                )
            })
            .collect();
        let plan = MovePlan::for_device_edit(
            reads,
            &DeviceEditOptions::default(),
            &ValidationOptions::default(),
        );
        let session = mover.start(plan);
        Rig {
            engine: engine(),
            mover,
            session,
            reads: DeviceReads::default(),
            pending: PendingNumbers::default(),
            routes: HashMap::new(),
            dir,
        }
    }

    impl Rig {
        fn ctx<'a>(&'a self, handle: &'a EngineHandle, run: &'a DeviceRun) -> RunCtx<'a> {
            RunCtx {
                handle,
                mover: &self.mover,
                session: &self.session,
                run,
                reads: &self.reads,
                pending_numbers: &self.pending,
                sim_routes: &self.routes,
                pace: None,
                poll: Duration::from_millis(5),
                reread_gap: Duration::from_millis(5),
            }
        }
    }

    fn state_of(index: usize, status: MoveStatus) -> TallyMoveState {
        TallyMoveState {
            index,
            address: Ipv4Addr::new(192, 168, 0, 53),
            tally_no: Some(3),
            tally_name: None,
            new_ip: None,
            status,
        }
    }

    fn dim(to: u8) -> DeviceEdit {
        DeviceEdit {
            tally_no: None,
            neopixel_brightness: Some(to),
        }
    }

    fn renumber(to: u16) -> DeviceEdit {
        DeviceEdit {
            tally_no: Some(to),
            neopixel_brightness: None,
        }
    }

    #[tokio::test]
    async fn a_failed_tally_stops_the_run_and_the_rest_stay_unsent() {
        let rig = rig("dev-fail", vec![(3, dim(64)), (4, dim(64))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 2, Vec::new(), Duration::from_millis(40));
        let sent = Mutex::new(Vec::new());
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| false,
            |trial, index| {
                sent.lock().unwrap().push((trial, index));
                async move {
                    Ok(state_of(
                        index,
                        MoveStatus::Failed {
                            reason: FailureReason::ConnectTimeout,
                            request_sent: false,
                        },
                    ))
                }
            },
        )
        .await;
        // 첫 탈리는 시험으로 보내고, 실패하면 둘째는 보내지 않는다.
        assert_eq!(*sent.lock().unwrap(), vec![(true, 0)]);
        let view = run.view();
        assert!(view.started);
        assert_eq!(view.halt.as_ref().unwrap().index, Some(0));
        assert_eq!(view.halt.as_ref().unwrap().kind, HaltKind::Failed);
        assert_eq!(view.rows[1].phase, "idle");
        let _ = std::fs::remove_dir_all(&rig.dir);
    }

    #[tokio::test]
    async fn a_tally_on_program_at_send_time_is_skipped_and_the_run_goes_on() {
        let rig = rig("dev-skip", vec![(3, dim(64)), (4, dim(64))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 2, Vec::new(), Duration::from_millis(40));
        let sent = AtomicUsize::new(0);
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| false,
            |_, index| {
                sent.fetch_add(1, Ordering::SeqCst);
                async move {
                    Ok(state_of(
                        index,
                        MoveStatus::Failed {
                            reason: FailureReason::DestinationRejected {
                                detail: ON_PROGRAM.to_string(),
                            },
                            request_sent: false,
                        },
                    ))
                }
            },
        )
        .await;
        assert_eq!(sent.load(Ordering::SeqCst), 2, "건너뛰고 다음 탈리로 간다");
        let view = run.view();
        assert!(view.halt.is_none());
        assert_eq!(view.rows[0].phase, "skipped_program");
        assert_eq!(view.rows[1].phase, "skipped_program");
        let _ = std::fs::remove_dir_all(&rig.dir);
    }

    #[tokio::test]
    async fn a_halted_renumber_is_never_shown_as_sent() {
        // 3 ↔ 4 맞바꾸기에서 세션이 둘째를 '번호 변경 멈춤'으로 받지 않는 경우.
        let rig = rig("dev-halt", vec![(3, renumber(4)), (4, renumber(3))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 2, Vec::new(), Duration::from_millis(40));
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| false,
            |_, index| async move {
                Err(SendError::Session(SessionError::RenumberHalted {
                    index,
                    blocked_by: 0,
                }))
            },
        )
        .await;
        let view = run.view();
        assert!(view.halt.is_none());
        for row in &view.rows {
            assert_eq!(row.phase, "halted");
            assert_eq!(row.blocked_by, Some(0));
        }
        // 다음 실행은 멈춤이던 탈리를 다시 시도한다(여전히 막히면 다시 멈춤).
        let attempts = AtomicUsize::new(0);
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| false,
            |_, index| {
                attempts.fetch_add(1, Ordering::SeqCst);
                async move {
                    Err(SendError::Session(SessionError::RenumberHalted {
                        index,
                        blocked_by: 0,
                    }))
                }
            },
        )
        .await;
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let _ = std::fs::remove_dir_all(&rig.dir);
    }

    #[tokio::test]
    async fn an_accepted_tally_that_does_not_rejoin_stops_the_run() {
        let rig = rig("dev-norejoin", vec![(3, dim(64)), (4, dim(64))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 2, Vec::new(), Duration::from_millis(40));
        let sent = AtomicUsize::new(0);
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| false,
            |_, index| {
                sent.fetch_add(1, Ordering::SeqCst);
                async move {
                    Ok(state_of(
                        index,
                        MoveStatus::Accepted {
                            evidence: AcceptEvidence::SavedMessage,
                        },
                    ))
                }
            },
        )
        .await;
        // 가짜 수락이라 세션 상태는 대기 그대로지만, 앱은 다시 접속을 기다리다 한도에서 멈춘다.
        assert_eq!(
            sent.load(Ordering::SeqCst),
            1,
            "다시 접속하지 않으면 다음을 보내지 않는다"
        );
        let view = run.view();
        assert_eq!(view.rows[0].phase, "no_rejoin");
        assert!(!view.rows[0].stopped);
        assert_eq!(view.halt.as_ref().unwrap().kind, HaltKind::NoRejoin);
        assert_eq!(view.rows[1].phase, "idle");
        let _ = std::fs::remove_dir_all(&rig.dir);
    }

    #[tokio::test]
    async fn stop_ends_the_wait_and_leaves_the_rest_pending() {
        let rig = rig("dev-stop", vec![(3, dim(64)), (4, dim(64))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 2, Vec::new(), Duration::from_secs(30));
        let stop = Arc::new(AtomicBool::new(false));
        {
            let stop = stop.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(40)).await;
                stop.store(true, Ordering::SeqCst);
            });
        }
        let started = Instant::now();
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| stop.load(Ordering::SeqCst),
            |_, index| async move {
                Ok(state_of(
                    index,
                    MoveStatus::Accepted {
                        evidence: AcceptEvidence::SavedMessage,
                    },
                ))
            },
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "멈추면 기다리기를 끝낸다"
        );
        let view = run.view();
        assert_eq!(view.rows[0].phase, "no_rejoin");
        assert!(view.rows[0].stopped);
        assert_eq!(view.halt.as_ref().unwrap().kind, HaltKind::Stopped);
        assert_eq!(view.rows[1].phase, "idle");

        // 보내기 전에 멈추면 한 대도 보내지 않는다.
        let run = DeviceRun::with_limit(false, 2, Vec::new(), Duration::from_secs(30));
        let sent = AtomicUsize::new(0);
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| true,
            |_, index| {
                sent.fetch_add(1, Ordering::SeqCst);
                async move { Ok(state_of(index, MoveStatus::Pending)) }
            },
        )
        .await;
        assert_eq!(sent.load(Ordering::SeqCst), 0);
        assert_eq!(run.view().halt.unwrap().kind, HaltKind::Stopped);
        let _ = std::fs::remove_dir_all(&rig.dir);
    }

    /// 통신 없이 만든 계획의 항목들(탈리 n번의 주소는 192.168.0.(50+n)).
    fn entries_of(edits: Vec<(u16, DeviceEdit)>) -> Vec<PlanEntry> {
        let reads = edits
            .into_iter()
            .map(|(no, edit)| {
                let current = settings(no, 128);
                (
                    PlanRead::new(
                        MoveTarget {
                            address: current.tally_ip,
                            expected_tally_no: Some(no),
                        },
                        Ok(TallyPage {
                            settings: current,
                            firmware: FirmwareFamily::V3_2OrNewer,
                            status: TallyStatus::default(),
                            extra_fields: Vec::new(),
                        }),
                    ),
                    edit,
                )
            })
            .collect();
        MovePlan::for_device_edit(
            reads,
            &DeviceEditOptions::default(),
            &ValidationOptions::default(),
        )
        .entries()
        .to_vec()
    }

    fn view<'a>(
        entries: &'a [PlanEntry],
        reached: &[usize],
        others: &'a [(Ipv4Addr, u16)],
    ) -> PlanView<'a> {
        PlanView {
            entries,
            aliases: entries.iter().map(|entry| vec![entry.address()]).collect(),
            reached: reached.iter().copied().collect(),
            preview_others: others,
        }
    }

    #[test]
    fn write_check_sends_only_when_it_is_sure() {
        let engine = engine();
        let mut snap = engine.handle().snapshot();
        snap.tally = vec![0; 40];
        let entries = entries_of(vec![(3, renumber(5))]);
        let check = |snap: &Snapshot, reached: &[usize], others: &[(Ipv4Addr, u16)]| {
            write_check(snap, &view(&entries, reached, others), 0)
        };
        // 접속해 있지 않으면 같은 탈리인지 모른다.
        snap.server.devices = vec![device("192.168.0.53", Some(3), 0)];
        assert_eq!(check(&snap, &[], &[]).unwrap_err(), NOT_CONNECTED);
        // 다시 접속해 번호를 모르면 보내지 않는다.
        snap.server.devices = vec![device("192.168.0.53", None, 1)];
        assert_eq!(check(&snap, &[], &[]).unwrap_err(), NUMBER_PENDING);
        // 한 번도 보내지 않은 탈리는 지금 번호가 미리보기에서 읽은 번호(3)일 때만 보낸다(R1-07): 새 번호(5)인 탈리가
        // 그 주소에 와도 다른 탈리로 본다.
        for other in [5, 7] {
            snap.server.devices = vec![device("192.168.0.53", Some(other), 1)];
            assert!(
                check(&snap, &[], &[])
                    .unwrap_err()
                    .contains(&format!("{other}번")),
                "{other}"
            );
        }
        snap.server.devices = vec![device("192.168.0.53", Some(3), 1)];
        assert_eq!(check(&snap, &[], &[]), Ok(()));
        // 결과를 모르는 번호 변경(앞선 요청이 나갔을 수 있음)은 번호가 보여도 다시 보내지 않는다(R1-01).
        assert_eq!(check(&snap, &[0], &[]).unwrap_err(), RENUMBER_UNKNOWN);
        // 새 번호(5번)의 칸이 송출이어도 보내지 않는다.
        snap.tally[4] = 1;
        assert_eq!(check(&snap, &[], &[]).unwrap_err(), ON_PROGRAM);
        snap.tally[4] = 0;
        // 다른 탈리가 새 번호(5번)를 쓴다.
        snap.server.devices.push(device("192.168.0.60", Some(5), 1));
        assert!(check(&snap, &[], &[]).unwrap_err().contains("192.168.0.60"));
        // 미리보기에서 승인한 같은 번호 두 대 쓰기(그때 이미 5번이던 탈리)는 막지 않는다.
        assert_eq!(check(&snap, &[], &[(ip("192.168.0.60"), 5)]), Ok(()));
        // 번호를 모르는 대상 밖 탈리가 있으면 번호를 바꾸지 않는다.
        snap.server.devices[1] = device("192.168.0.61", None, 1);
        assert_eq!(check(&snap, &[], &[]).unwrap_err(), OTHER_UNKNOWN);
        // 밝기만 바꾸는 탈리는 다른 탈리의 번호와 상관없다.
        let dim_entries = entries_of(vec![(3, dim(64))]);
        assert_eq!(write_check(&snap, &view(&dim_entries, &[], &[]), 0), Ok(()));
    }

    #[test]
    fn a_swap_second_send_stops_when_the_first_tally_is_back_on_the_old_number() {
        // 3 ↔ 4 맞바꾸기(3번 = .53, 4번 = .54).
        let engine = engine();
        let mut snap = engine.handle().snapshot();
        snap.tally = vec![0; 40];
        let entries = entries_of(vec![(3, renumber(4)), (4, renumber(3))]);
        // 첫 전송(.53: 3→4): 4번은 아직 보내지 않은 맞바꾸기 상대(.54)라 승인한 것이다.
        snap.server.devices = vec![
            device("192.168.0.53", Some(3), 1),
            device("192.168.0.54", Some(4), 1),
        ];
        assert_eq!(write_check(&snap, &view(&entries, &[], &[]), 0), Ok(()));
        // 아직 보내지 않은 상대(.54)의 번호를 모르면 첫 전송부터 보내지 않는다(R3-02).
        snap.server.devices[1] = device("192.168.0.54", None, 1);
        assert_eq!(
            write_check(&snap, &view(&entries, &[], &[]), 0).unwrap_err(),
            OTHER_UNKNOWN
        );
        snap.server.devices[1] = device("192.168.0.54", Some(4), 1);
        // 둘째 전송(.54: 4→3) 직전, 첫 탈리가 4번으로 확인됐으면 보낸다.
        snap.server.devices[0] = device("192.168.0.53", Some(4), 1);
        assert_eq!(write_check(&snap, &view(&entries, &[0], &[]), 1), Ok(()));
        // 첫 탈리가 다시 3번으로 보이면(번호가 그대로) 둘째를 보내지 않는다(R1-10).
        snap.server.devices[0] = device("192.168.0.53", Some(3), 1);
        assert!(write_check(&snap, &view(&entries, &[0], &[]), 1)
            .unwrap_err()
            .contains("192.168.0.53"));
        // 첫 탈리의 번호를 아직 모르면 멈춘다.
        snap.server.devices[0] = device("192.168.0.53", None, 1);
        assert_eq!(
            write_check(&snap, &view(&entries, &[0], &[]), 1).unwrap_err(),
            OTHER_UNKNOWN
        );
    }

    #[tokio::test]
    async fn a_stop_during_the_number_wait_is_honoured_before_sending() {
        // 번호 확인 대기의 마지막 잠 사이에 '멈추기'가 왔다: 대기가 끝난 뒤 보내기 전에 다시 본다(R3-01).
        let rig = rig("dev-stop-wait", vec![(3, renumber(5))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 1, Vec::new(), Duration::from_millis(30));
        let calls = AtomicUsize::new(0);
        // 첫 확인(다음 탈리로 가기 전)은 멈춤 없음, 그 뒤(대기가 끝난 뒤)는 멈춤.
        let stop = || calls.fetch_add(1, Ordering::SeqCst) >= 1;
        let sent = AtomicUsize::new(0);
        drive(&rig.ctx(&handle, &run), Step::Start, &stop, |_, index| {
            sent.fetch_add(1, Ordering::SeqCst);
            async move {
                Ok(state_of(
                    index,
                    MoveStatus::Accepted {
                        evidence: AcceptEvidence::SavedMessage,
                    },
                ))
            }
        })
        .await;
        assert_eq!(sent.load(Ordering::SeqCst), 0, "멈춘 뒤에는 보내지 않는다");
        assert!(calls.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn a_renumber_waits_until_the_previous_renumber_is_confirmed() {
        // 3 ↔ 4 맞바꾸기: 앞 탈리는 수락됐지만 다시 접속하지 않았다(새 번호 미확인).
        let rig = rig("dev-dep", vec![(3, renumber(4)), (4, renumber(3))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 2, Vec::new(), Duration::from_millis(30));
        let sent = Mutex::new(Vec::new());
        let accept = |index: usize| {
            sent.lock().unwrap().push(index);
            async move {
                Ok(state_of(
                    index,
                    MoveStatus::Accepted {
                        evidence: AcceptEvidence::SavedMessage,
                    },
                ))
            }
        };
        drive(&rig.ctx(&handle, &run), Step::Start, &|| false, |_, i| {
            accept(i)
        })
        .await;
        assert_eq!(run.view().halt.unwrap().kind, HaltKind::NoRejoin);
        // 사용자가 '이 탈리는 두고 나머지 계속'을 눌러도 둘째의 번호 변경은 보내지 않는다.
        drive(&rig.ctx(&handle, &run), Step::Start, &|| false, |_, i| {
            accept(i)
        })
        .await;
        assert_eq!(
            *sent.lock().unwrap(),
            vec![0],
            "의존하는 번호 변경을 보내지 않았다"
        );
        let row = &run.view().rows[1];
        assert_eq!(row.phase, "halted");
        assert!(row.unconfirmed);
        assert_eq!(row.blocked_by, Some(0));
        // 새 번호를 바꾼 탈리는 엔진이 목록에 그 주소를 보일 때까지 알림을 남겨 둔다.
        assert!(!rig.pending.is_empty());
        let _ = std::fs::remove_dir_all(&rig.dir);
    }

    #[tokio::test]
    async fn a_skip_after_an_earlier_request_is_not_shown_as_unchanged_and_retry_honours_stop() {
        let rig = rig("dev-earlier", vec![(3, dim(64))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 1, Vec::new(), Duration::from_millis(30));
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| false,
            |_, index| async move {
                Ok(state_of(
                    index,
                    MoveStatus::Failed {
                        reason: FailureReason::DestinationRejected {
                            detail: ON_PROGRAM.to_string(),
                        },
                        request_sent: true,
                    },
                ))
            },
        )
        .await;
        let row = &run.view().rows[0];
        assert_eq!(row.phase, "skipped_program");
        assert!(row.earlier_sent, "앞선 요청이 나갔을 수 있다");
        // 다시 보내기도 첫 쓰기 전에 이 실행의 멈춤을 본다.
        let sent = AtomicUsize::new(0);
        drive(
            &rig.ctx(&handle, &run),
            Step::Retry(0),
            &|| true,
            |_, index| {
                sent.fetch_add(1, Ordering::SeqCst);
                async move { Ok(state_of(index, MoveStatus::Pending)) }
            },
        )
        .await;
        assert_eq!(sent.load(Ordering::SeqCst), 0);
        assert_eq!(run.view().halt.unwrap().kind, HaltKind::Stopped);
        let _ = std::fs::remove_dir_all(&rig.dir);
    }

    #[test]
    fn a_read_is_not_shown_for_another_tally_at_the_same_address() {
        let engine = engine();
        let mut snapshot = engine.handle().snapshot();
        let reads = DeviceReads::default();
        let mut on_air = settings(3, 128);
        on_air.mode_led1 = 4;
        reads.store(ip("192.168.0.53"), &on_air, Some(1));
        snapshot.server.devices = vec![device("192.168.0.53", Some(3), 1)];
        let row = &reads.view(&snapshot)[0];
        assert_eq!(row.brightness, Some(128));
        assert!(row.green_off, "On Air 모드는 초록을 켜지 않는다");
        // 그 주소에 지금 7번 탈리가 있다: 3번에서 읽은 값을 보이지 않는다.
        snapshot.server.devices = vec![device("192.168.0.53", Some(7), 1)];
        assert_eq!(reads.view(&snapshot)[0].brightness, None);
        // 번호를 모르는데 읽은 뒤 다시 접속했다: 같은 탈리라는 근거가 없다.
        let mut rejoined = device("192.168.0.53", None, 1);
        rejoined.connect_count = 2;
        snapshot.server.devices = vec![rejoined];
        assert_eq!(reads.view(&snapshot)[0].brightness, None);
        // 번호를 모르지만 그대로 접속해 있으면 그 값이다.
        snapshot.server.devices = vec![device("192.168.0.53", None, 1)];
        assert_eq!(reads.view(&snapshot)[0].brightness, Some(128));
    }

    #[tokio::test]
    async fn an_unknown_renumber_result_is_handed_to_the_engine_and_never_resent() {
        let rig = rig("dev-unknown", vec![(3, renumber(5))]);
        let handle = rig.engine.handle();
        let run = DeviceRun::with_limit(false, 1, Vec::new(), Duration::from_millis(30));
        drive(
            &rig.ctx(&handle, &run),
            Step::Start,
            &|| false,
            |_, index| async move {
                Ok(state_of(
                    index,
                    MoveStatus::Failed {
                        reason: FailureReason::ResponseTimeout,
                        request_sent: true,
                    },
                ))
            },
        )
        .await;
        // 엔진에 새 번호를 알려(목록에 없으면 남겨 두고) 옛 번호를 믿지 않게 한다.
        assert!(!rig.pending.is_empty());
        // 보내기 직전 확인도 그 항목을 결과 모름으로 본다(다시 보내지 않음).
        assert!(run.reached().contains(&0));
    }

    #[test]
    fn pending_numbers_are_kept_until_delivered() {
        let pending = PendingNumbers::default();
        for last in 1..=100u8 {
            pending.add(vec![Ipv4Addr::new(10, 0, 0, last)], 3);
        }
        assert_eq!(
            lock(&pending.rows).len(),
            100,
            "전달 확인 없이 버리지 않는다"
        );
        // 같은 탈리의 알림은 합친다.
        pending.add(vec![Ipv4Addr::new(10, 0, 0, 1)], 4);
        assert_eq!(lock(&pending.rows).len(), 100);
    }

    #[test]
    fn a_save_that_only_lost_the_connection_is_shown_as_unknown() {
        let mut record = BackupRecord {
            format: "tallybridge.backup".into(),
            version: 1,
            id: "b1".into(),
            revision: 1,
            created_unix_ms: 1,
            kind: PlanKind::DeviceEdit,
            label: "기록".into(),
            entries: vec![BackupEntry {
                address: ip("192.168.0.53"),
                original: settings(3, 128),
                applied: settings(3, 64),
                result: BackupResult::Accepted {
                    evidence: AcceptEvidence::ConnectionLostAfterSend,
                },
            }],
        };
        assert_eq!(edit_record(&record).unwrap().entries[0].result, "uncertain");
        record.entries[0].result = BackupResult::Accepted {
            evidence: AcceptEvidence::SavedMessage,
        };
        assert_eq!(edit_record(&record).unwrap().entries[0].result, "accepted");
    }

    #[test]
    fn a_reread_that_differs_is_described_in_percent() {
        let page = |settings: TallySettings| TallyPage {
            settings,
            firmware: FirmwareFamily::V3_2OrNewer,
            status: TallyStatus::default(),
            extra_fields: Vec::new(),
        };
        assert_eq!(mismatch(&settings(4, 64), &page(settings(4, 64))), None);
        let text = mismatch(&settings(4, 64), &page(settings(3, 128))).unwrap();
        assert!(text.contains("3번") && text.contains("4번"), "{text}");
        assert!(text.contains("50%") && text.contains("25%"), "{text}");
    }
}
