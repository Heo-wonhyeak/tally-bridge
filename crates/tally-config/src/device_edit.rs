//! 기기 설정 변경: 접속 중인 탈리의 **탈리 번호**(`tNo`)와 **LED 막대 밝기**(`neoPxBright`)만 바꾼다.
//!
//! 나머지 25칸(와이파이 이름·비밀번호·고정 IP·마스크·게이트웨이·중계 PC 주소·이름·LED 모드·보드 LED
//! 밝기(`ledBright`)·네오픽셀 개수·상태 LED 위치)은 설정 페이지에서 읽은 값을 그대로 다시 보낸다
//! (전체 필드 전송 규칙은 같다). 비밀번호는 탈리가 와이파이에 접속해 있을 때 설정 페이지에 보이는
//! 값을 쓴다. 보이지 않으면 보내지 않는다(빈 `pwd`는 열린 네트워크로 저장된다, 명세 §3.3).
//!
//! 원본 펌웨어는 설정을 저장하면 **언제나 재시작**한다. 다시 붙기까지 10~20초 동안 그 탈리는 꺼져
//! 있고 송출 표시도 나오지 않는다. 송출 중인 탈리를 막는 일은 이 크레이트 밖(앱)에서 한다
//! ([`crate::Mover::with_destination_guard`]가 보내기 직전마다 불린다).
//!
//! 장소 이동·이 PC로 연결·복구 계획은 여전히 번호와 LED 설정을 바꾸지 않는다. 번호·밝기를 바꾸는
//! 길은 이 계획([`crate::PlanKind::DeviceEdit`])과 그 백업의 되돌리기뿐이다.
//!
//! # 번호 중복
//!
//! 번호는 **바꾼 뒤**의 값으로 본다. 번호를 바꾸는 탈리의 새 번호를 다른 탈리가 쓰면 오류다
//! (`allow_duplicate_numbers`를 켜면 경고). "다른 탈리"는 같은 계획의 다른 대상(바꾼 뒤 번호)과
//! 호출자가 알려 준 대상 밖 접속 탈리([`DeviceEditOptions::other_tallies`])다. 3번 ↔ 4번 맞바꾸기는
//! 두 대를 한 계획에 넣으면 바꾼 뒤 번호가 겹치지 않으므로 통과한다(보내는 동안 잠깐 같은 번호가
//! 되는 것은 허용한다).
//!
//! 보내지 않을 대상(검증 거부, 읽기 실패)은 지금 번호에 그대로 남는다고 본다. 그래서 3→4, 4→5를
//! 함께 바꾸는데 4→5가 막히면 3→4도 막힌다. 읽지 못한 대상은 목록에 적힌 번호와 접속 목록에 보이는
//! 번호를 모두 쓰고 있다고 본다. 이 검사는 보내기 전 주소 확인까지 끝난 뒤에 한 번 한다.
//!
//! 보내는 동안에도 같다: 번호를 바꾸는 탈리 하나를 보내지 못하면(거부·실패) 세션은 번호를 바꾸는
//! 나머지 탈리를 보내지 않고 둔다([`crate::SessionError::RenumberHalted`]).

use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::backup::BackupRecord;
use crate::plan::{MoveTarget, PlanEntry, PlanKind, Readiness};
use crate::settings::{field, TallySettings};
use crate::validate::{
    effective_max_tally_no, judge_relay_as_address_only, validate_as_read, Rule, ValidationOptions,
    Violation,
};

/// 기기 설정 변경 계획과 그 백업의 이름표.
pub(crate) const LABEL: &str = "기기 설정 변경(번호·밝기)";

// ───────────────────────── 밝기 % ↔ 값 ─────────────────────────

/// 화면의 밝기 %(1~100)를 `neoPxBright` 값(1~255)으로 바꾼다.
///
/// 값 = round(% × 255 ÷ 100), 최소 1. 1% → 3, 25% → 64, 50% → 128, 75% → 191, 100% → 255.
/// 0%와 100% 초과는 받지 않는다(0이면 LED 막대가 전혀 켜지지 않는다).
///
/// %와 값 사이의 규칙은 이 함수와 [`brightness_to_percent`] 두 곳에만 둔다.
pub fn brightness_from_percent(percent: u8) -> Result<u8, Violation> {
    if !(1..=100).contains(&percent) {
        return Err(Violation::error(
            Rule::T3,
            Some(field::NEOPIXEL_BRIGHTNESS),
            format!(
                "LED 막대 밝기는 1~100% 사이로 정해야 합니다({percent}%는 받지 않습니다). 0%는 불이 전혀 켜지지 않아 받지 않습니다."
            ),
        ));
    }
    let value = (u16::from(percent) * 255 + 50) / 100;
    Ok(u8::try_from(value).unwrap_or(u8::MAX).max(1))
}

/// `neoPxBright` 값(0~255)을 화면의 밝기 %로 바꾼다.
///
/// % = round(값 × 100 ÷ 255). 0은 0%, 1 이상은 최소 1%, 255는 100%.
/// 1~100%는 [`brightness_from_percent`]를 거쳐 돌아와도 같은 %다.
pub fn brightness_to_percent(value: u8) -> u8 {
    if value == 0 {
        return 0;
    }
    let percent = (u16::from(value) * 100 + 127) / 255;
    u8::try_from(percent).unwrap_or(100).clamp(1, 100)
}

/// 미리보기에 보일 밝기 글자: `128 (50%)`.
pub(crate) fn brightness_text(value: u8) -> String {
    format!("{value} ({}%)", brightness_to_percent(value))
}

// ───────────────────────── 바꿀 값 ─────────────────────────

/// 탈리 한 대에 바꿀 기기 설정. `None`인 칸은 읽은 값 그대로 둔다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeviceEdit {
    /// 새 탈리 번호(1~40). 41은 펌웨어가 받아도 불이 켜지지 않는 번호라 거부한다.
    #[serde(default)]
    pub tally_no: Option<u16>,
    /// 새 LED 막대 밝기(`neoPxBright`, 1~255). 0은 거부한다. 화면의 %는
    /// [`brightness_from_percent`]로 바꿔 넣는다.
    #[serde(default)]
    pub neopixel_brightness: Option<u8>,
}

impl DeviceEdit {
    /// 읽은 설정에서 고른 칸만 바꾼 새 설정. 비밀번호를 포함해 나머지는 읽은 값 그대로다.
    pub(crate) fn apply_to(&self, current: &TallySettings) -> TallySettings {
        let mut new = current.clone();
        if let Some(tally_no) = self.tally_no {
            new.tally_no = tally_no;
        }
        if let Some(brightness) = self.neopixel_brightness {
            new.neopixel_brightness = brightness;
        }
        new
    }
}

/// 기기 설정을 바꿀 탈리 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DeviceEditTarget {
    /// 지금 탈리에 닿는 주소와 **바꾸기 전** 번호(IDENTITY 확인용).
    pub target: MoveTarget,
    /// 이 탈리에 바꿀 값.
    pub edit: DeviceEdit,
}

/// 지금 접속 중인 탈리 하나(번호 중복 검사용). 계획의 대상인 탈리도 빼지 않고 넣는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtherTally {
    /// 그 탈리의 주소. 계획의 대상과 같은 주소면, 그 대상을 **읽는 데 성공했을 때만** 읽은 번호를
    /// 우선하고 이 항목은 쓰지 않는다. 그 대상을 읽지 못했으면 이 번호도 그 대상이 쓰고 있는 번호로 본다.
    pub address: Ipv4Addr,
    /// 그 탈리의 번호.
    pub tally_no: u16,
}

/// 기기 설정 변경 계획의 옵션.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceEditOptions {
    /// 지금 접속 중인 탈리 **전부**(보통 엔진의 접속 목록 그대로). 계획의 대상을 미리 빼지 않는다.
    ///
    /// 대상과 주소가 같은 항목은 그 대상을 읽는 데 성공했으면 쓰지 않는다(방금 읽은 번호가 우선이다).
    /// 그 대상을 읽지 못했으면 그 항목의 번호를 그 대상이 쓰고 있는 번호로 본다. 대상을 빼고 넘기면
    /// 목록 번호가 없는 읽기 실패 대상이 쓰는 번호를 놓친다.
    pub other_tallies: Vec<OtherTally>,
    /// 바꾼 뒤 번호가 다른 탈리와 겹쳐도 오류 대신 경고로 본다. 같은 카메라에 탈리 두 대를 다는
    /// 것임을 사용자가 확인한 경우에만 켠다.
    pub allow_duplicate_numbers: bool,
}

/// 되돌리기에 쓰는 백업의 번호: 바꾸기 전과 바꾼 뒤.
///
/// 되돌릴 탈리는 바꾼 뒤 번호여야 한다. 요청이 나갔지만 저장되지 않은 탈리는 바꾸기 전 번호 그대로인데,
/// 그때는 되돌릴 칸도 모두 원래 값이라 아무것도 보내지 않는다. 바꾸기 전 번호인데 다른 칸이 원래 값과
/// 다르면 그 백업이 바꾼 탈리라고 볼 근거가 없으므로 보내지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Restore {
    pub(crate) original_no: u16,
    pub(crate) applied_no: u16,
}

/// 백업 항목 하나를 되돌리는 변경: 그때 **바꾼 칸만** 원래 값으로 돌린다.
pub(crate) fn restore_of(
    original: &TallySettings,
    applied: &TallySettings,
) -> (DeviceEdit, Restore) {
    let edit = DeviceEdit {
        tally_no: (original.tally_no != applied.tally_no).then_some(original.tally_no),
        neopixel_brightness: (original.neopixel_brightness != applied.neopixel_brightness)
            .then_some(original.neopixel_brightness),
    };
    let restore = Restore {
        original_no: original.tally_no,
        applied_no: applied.tally_no,
    };
    (edit, restore)
}

/// 기기 설정(번호·밝기)을 되돌린 세션이 남긴 백업인지.
///
/// 그 백업은 종류가 일반 되돌리기(`revert`)라, 그대로 되돌리면 네트워크 설정을 다시 쓰는 길로 간다.
/// 번호·밝기는 기기 설정 변경과 그 되돌리기에서만 바뀌므로, 되돌리기 기록에서 그 칸이 바뀐 항목이
/// 있으면 기기 설정을 되돌린 기록이다. 기기 설정 되돌리기의 백업에는 그 칸이 실제로 바뀌는 항목만
/// 들어간다(바뀔 것이 없는 항목은 계획에서 거부돼 백업에 들어가지 않는다).
///
/// 이름표로는 가리지 않는다. 이름표는 장소 프로필 이름을 그대로 담으므로, 프로필 이름이 우연히 같으면
/// 네트워크 기록을 잘못 막게 된다.
pub fn is_device_edit_revert(record: &BackupRecord) -> bool {
    record.kind == PlanKind::Revert
        && record.entries.iter().any(|entry| {
            entry.original.tally_no != entry.applied.tally_no
                || entry.original.neopixel_brightness != entry.applied.neopixel_brightness
        })
}

// ───────────────────────── 탈리 한 대의 검사 ─────────────────────────

const MISSING_PASSWORD: &str = "탈리 설정 페이지에서 와이파이 비밀번호를 읽지 못했습니다. 비밀번호 없이 보내면 열린 네트워크로 저장되므로 보내지 않습니다. 탈리가 와이파이에 접속해 있을 때 다시 읽거나, 브라우저로 탈리 설정 페이지를 열어 비밀번호 칸에 와이파이 비밀번호를 직접 넣고 번호·밝기를 바꿔 저장하세요.";

/// 고른 칸의 값을 글로 적는다(바꿀 것이 없다는 안내에 쓴다).
fn describe(edit: &DeviceEdit, settings: &TallySettings) -> String {
    let mut parts = Vec::new();
    if edit.tally_no.is_some() {
        parts.push(format!("탈리 번호 {}번", settings.tally_no));
    }
    if edit.neopixel_brightness.is_some() {
        parts.push(format!(
            "LED 막대 밝기 {}",
            brightness_text(settings.neopixel_brightness)
        ));
    }
    parts.join(", ")
}

/// 기기 설정 변경 계획의 검사. 전체 필드 검사에 더해 이 작업만의 규칙을 본다.
///
/// `restore`가 있으면 백업으로 되돌리는 중이다. 그 주소의 탈리가 백업의 탈리인지는 [`Restore`]로 본다.
/// 밝기를 0으로 바꾸는 쓰기는 되돌리기에서도 하지 않는다.
pub(crate) fn edit_violations(
    address: Ipv4Addr,
    current: &TallySettings,
    new: &TallySettings,
    edit: &DeviceEdit,
    restore: Option<&Restore>,
    options: &ValidationOptions,
) -> Vec<Violation> {
    let mut out = validate_as_read(new, options, MISSING_PASSWORD);
    // 중계 PC 주소는 바꾸지 않는다. 탈리가 이미 쓰는 주소가 다른 네트워크여도 막지 않는다.
    judge_relay_as_address_only(&mut out, new.relay_ip, options);

    // 새로 정한 번호가 범위를 벗어났으면 이 작업에 맞게 설명한다.
    if edit.tally_no.is_some() {
        let max = effective_max_tally_no(options);
        for violation in out
            .iter_mut()
            .filter(|violation| violation.rule == Rule::T1)
        {
            violation.message = if restore.is_some() {
                format!(
                    "백업에 적힌 원래 탈리 번호가 {} 이라 되돌릴 수 없습니다. 1~{max} 이어야 합니다.",
                    new.tally_no
                )
            } else {
                format!(
                    "새 탈리 번호 {} 은(는) 쓸 수 없습니다. 1~{max} 이어야 합니다(TallyBridge가 보내는 표시는 40번까지라 41번은 불이 켜지지 않습니다).",
                    new.tally_no
                )
            };
        }
    }

    let nothing_changes =
        new.tally_no == current.tally_no && new.neopixel_brightness == current.neopixel_brightness;

    if edit.neopixel_brightness == Some(0) {
        if restore.is_none() {
            out.push(Violation::error(
                Rule::T3,
                Some(field::NEOPIXEL_BRIGHTNESS),
                "LED 막대 밝기 0은 받지 않습니다(불이 전혀 켜지지 않습니다). 1~255(화면에서는 1~100%)로 정하세요.",
            ));
        } else if current.neopixel_brightness != 0 {
            // 이미 0인 밝기를 그대로 두는 것(번호만 되돌리기)은 막지 않는다.
            out.push(Violation::error(
                Rule::T3,
                Some(field::NEOPIXEL_BRIGHTNESS),
                "백업의 원래 LED 막대 밝기가 0입니다. 0은 불이 전혀 켜지지 않아 되돌리기로도 저장하지 않습니다. 번호만 돌리려면 기기 설정 변경으로 번호를 바꾸세요.",
            ));
        }
    }

    if let Some(restore) = restore {
        // 저장되지 않아 바꾸기 전 상태 그대로인 탈리: 아래에서 "되돌릴 것 없음"으로 끝난다.
        let never_applied = current.tally_no == restore.original_no && nothing_changes;
        if current.tally_no != restore.applied_no && !never_applied {
            let message = if current.tally_no == restore.original_no {
                format!(
                    "{address} 에 있는 탈리는 바꾸기 전 번호({}번)인데 LED 막대 밝기가 백업의 원래 값과 다릅니다. 이 백업이 바꾼 탈리가 아닐 수 있어 보내지 않습니다. 주소가 바뀌었는지 확인하세요.",
                    current.tally_no
                )
            } else {
                format!(
                    "{address} 에 있는 탈리는 {}번입니다. 백업에는 {}번으로 적혀 있습니다. 주소가 바뀌어 다른 탈리일 수 있으니 확인하세요.",
                    current.tally_no, restore.applied_no
                )
            };
            out.push(Violation::error(
                Rule::Identity,
                Some(field::TALLY_NO),
                message,
            ));
        }
    }

    if nothing_changes {
        let values = describe(edit, current);
        let message = match (restore.is_some(), values.is_empty()) {
            (false, true) => {
                "바꿀 값을 정하지 않았습니다. 탈리 번호나 LED 막대 밝기를 정하세요.".to_string()
            }
            (false, false) => {
                format!("이 탈리는 이미 {values}입니다. 바꿀 것이 없으니 대상에서 빼세요.")
            }
            (true, true) => "이 백업에는 되돌릴 번호·밝기 변경이 없습니다.".to_string(),
            (true, false) => {
                format!("이 탈리는 이미 원래 값({values})입니다. 되돌릴 것이 없습니다.")
            }
        };
        out.push(Violation::error(Rule::Target, None, message));
    }
    out
}

// ───────────────────────── 탈리 여러 대를 함께 보는 번호 검사 ─────────────────────────

/// 계획이 끝난 뒤 이 대상이 쓰고 있을 수 있는 번호들.
///
/// 보낼 항목은 새 번호, 보내지 않을 항목은 지금 번호다. 읽지 못한 대상은 어느 번호인지 모르므로 목록에
/// 적힌 번호와 접속 목록(`observed`)에 그 주소로 보이는 번호를 모두 쓰고 있다고 본다.
fn numbers_after(entry: &PlanEntry, observed: &[OtherTally]) -> Vec<u16> {
    match (&entry.current, &entry.new) {
        (Some(_), Some(new)) if entry.readiness == Readiness::Ready => vec![new.tally_no],
        (Some(current), _) => vec![current.tally_no],
        (None, _) => entry
            .expected_tally_no
            .into_iter()
            .chain(
                observed
                    .iter()
                    .filter(|other| other.address == entry.address)
                    .map(|other| other.tally_no),
            )
            .collect(),
    }
}

/// 이 항목이 번호를 바꾸면 새 번호. 미리보기의 번호 중복 검사와 전송 세션의 멈춤 판단이 함께 쓴다.
pub(crate) fn number_change(entry: &PlanEntry) -> Option<u16> {
    let (current, new) = (entry.current.as_ref()?, entry.new.as_ref()?);
    (new.tally_no != current.tally_no).then_some(new.tally_no)
}

/// 번호를 함께 쓰는 탈리를 글로 적는다.
fn holders(inside: usize, beyond: usize) -> String {
    match (inside, beyond) {
        (inside, 0) => format!("같은 계획의 다른 탈리 {inside}대"),
        (0, beyond) => format!("접속 중인 다른 탈리 {beyond}대"),
        (inside, beyond) => {
            format!("같은 계획의 다른 탈리 {inside}대와 접속 중인 다른 탈리 {beyond}대")
        }
    }
}

/// 바꾼 뒤 번호의 중복 검사(모듈 설명의 "번호 중복"). 계획을 만들고 보내기 전 주소 확인까지 끝난 뒤에
/// 한 번 부른다(그 확인으로 거부된 대상도 지금 번호에 남는다).
///
/// 번호를 바꾸는 항목의 새 번호를 다른 탈리가 쓰면 오류(옵션을 켜면 경고)를 붙인다. 번호를 바꾸지
/// 않는 항목은 그 번호를 다른 탈리(대상 안팎)와 함께 쓰면 경고만 붙인다.
pub(crate) fn check_numbers(entries: &mut [PlanEntry], options: &DeviceEditOptions) {
    let targets: BTreeSet<Ipv4Addr> = entries.iter().map(|entry| entry.address).collect();
    // 대상과 같은 주소의 접속 목록 항목은 대상 쪽에서 본다(읽었으면 읽은 번호, 못 읽었으면 그 번호도 포함).
    let outside: Vec<u16> = options
        .other_tallies
        .iter()
        .filter(|other| !targets.contains(&other.address))
        .map(|other| other.tally_no)
        .collect();
    // 같은 계획의 다른 대상 중 `number`를 쓰고 있을 수 있는 대상 수.
    let inside_count = |after: &[Vec<u16>], index: usize, number: u16| {
        after
            .iter()
            .enumerate()
            .filter(|(other, numbers)| *other != index && numbers.contains(&number))
            .count()
    };
    let beyond_count = |number: u16| outside.iter().filter(|held| **held == number).count();

    // 오류가 붙은 항목은 보내지 않으므로 지금 번호에 남는다. 그 때문에 다른 항목의 새 번호가 새로
    // 겹칠 수 있어, 더 막히는 항목이 없을 때까지 다시 본다(다시 돌 때마다 보낼 항목이 하나 이상 준다).
    //
    // 다른 이유로 이미 막힌 항목은 처음 한 번만 본다(그 항목의 다른 문제를 고쳤을 때 번호도 겹치는지
    // 미리 알려 준다). 다시 볼 때는 보낼 항목만 본다: 막힌 항목 때문에 막힌 항목의 번호를 이유로 그
    // 막힌 항목을 다시 탓하지 않는다.
    let mut flagged = vec![false; entries.len()];
    let mut first_pass = true;
    loop {
        let after: Vec<Vec<u16>> = entries
            .iter()
            .map(|entry| numbers_after(entry, &options.other_tallies))
            .collect();
        let mut blocked_more = false;
        for index in 0..entries.len() {
            let sendable = entries[index].readiness == Readiness::Ready;
            if flagged[index] || !(first_pass || sendable) {
                continue;
            }
            let Some(to) = number_change(&entries[index]) else {
                continue;
            };
            let (inside, beyond) = (inside_count(&after, index, to), beyond_count(to));
            if inside + beyond == 0 {
                continue;
            }
            flagged[index] = true;
            let message = format!(
                "바꾼 뒤 탈리 번호 {to}번을 {}가 씁니다. 번호가 같은 탈리는 같은 불을 켭니다.",
                holders(inside, beyond)
            );
            entries[index].add_violation(if options.allow_duplicate_numbers {
                Violation::warning(
                    Rule::T2,
                    Some(field::TALLY_NO),
                    format!("{message} 같은 카메라에 탈리를 여러 대 다는 것으로 보고 진행합니다."),
                )
            } else {
                Violation::error(
                    Rule::T2,
                    Some(field::TALLY_NO),
                    format!("{message} 같은 카메라에 탈리를 여러 대 다는 것이 아니면 다른 번호를 고르세요."),
                )
            });
            blocked_more |= sendable && !options.allow_duplicate_numbers;
        }
        if !blocked_more {
            break;
        }
        first_pass = false;
    }

    // 위에서 걸리지 않은 항목(번호를 바꾸지 않는 항목 등): 바꾼 뒤에도 그 번호를 다른 탈리와 함께 쓰면
    // 경고한다. 대상 밖 접속 탈리와 이미 같은 번호인 경우도 알린다(밝기 변경은 막지 않는다).
    let after: Vec<Vec<u16>> = entries
        .iter()
        .map(|entry| numbers_after(entry, &options.other_tallies))
        .collect();
    for index in 0..entries.len() {
        if flagged[index] || entries[index].current.is_none() {
            continue;
        }
        let Some(&number) = after[index].first() else {
            continue;
        };
        let (inside, beyond) = (inside_count(&after, index, number), beyond_count(number));
        if inside + beyond == 0 {
            continue;
        }
        entries[index].add_violation(Violation::warning(
            Rule::T2,
            Some(field::TALLY_NO),
            format!(
                "바꾼 뒤에도 탈리 번호 {number}번을 {}와 함께 씁니다. 번호가 같은 탈리는 같은 불을 켭니다.",
                holders(inside, beyond)
            ),
        ));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::error::FailureReason;
    use crate::html::{FirmwareFamily, TallyPage, TallyStatus};
    use crate::plan::{MovePlan, PlanKind, Readiness, TallyRead};
    use crate::settings::sample_settings;
    use crate::validate::{has_errors, Severity};

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn opts() -> ValidationOptions {
        ValidationOptions::default()
    }

    /// 비전홀에 있는 `number`번 탈리(192.168.0.50+번호, 밝기 120).
    fn tally(number: u16) -> TallySettings {
        let mut settings = sample_settings();
        settings.tally_no = number;
        settings.tally_name = format!("tally-{number:02}");
        settings.tally_ip = Ipv4Addr::from(u32::from(ip("192.168.0.50")) + u32::from(number));
        settings
    }

    fn read_of(settings: TallySettings, expected: Option<u16>) -> TallyRead {
        TallyRead::new(
            MoveTarget {
                address: settings.tally_ip,
                expected_tally_no: expected,
            },
            Ok(TallyPage {
                settings,
                firmware: FirmwareFamily::V3_2OrNewer,
                status: TallyStatus::default(),
                extra_fields: Vec::new(),
            }),
        )
    }

    fn read(number: u16) -> TallyRead {
        read_of(tally(number), Some(number))
    }

    fn renumber(to: u16) -> DeviceEdit {
        DeviceEdit {
            tally_no: Some(to),
            neopixel_brightness: None,
        }
    }

    fn dim(to: u8) -> DeviceEdit {
        DeviceEdit {
            tally_no: None,
            neopixel_brightness: Some(to),
        }
    }

    fn plan(reads: Vec<(TallyRead, DeviceEdit)>) -> MovePlan {
        MovePlan::for_device_edit(reads, &DeviceEditOptions::default(), &opts())
    }

    fn plan_with(reads: Vec<(TallyRead, DeviceEdit)>, options: &DeviceEditOptions) -> MovePlan {
        MovePlan::for_device_edit(reads, options, &opts())
    }

    fn errors(plan: &MovePlan, index: usize) -> Vec<Rule> {
        plan.entries()[index]
            .violations()
            .iter()
            .filter(|violation| violation.is_error())
            .map(|violation| violation.rule)
            .collect()
    }

    fn warnings(plan: &MovePlan, index: usize) -> Vec<Rule> {
        plan.entries()[index]
            .violations()
            .iter()
            .filter(|violation| violation.severity == Severity::Warning)
            .map(|violation| violation.rule)
            .collect()
    }

    fn changed(plan: &MovePlan, index: usize) -> Vec<&'static str> {
        plan.entries()[index]
            .changes()
            .iter()
            .map(|change| change.field)
            .collect()
    }

    // ── 밝기 % ↔ 값 ──

    #[test]
    fn percent_becomes_a_rounded_value_with_a_floor_of_one() {
        for (percent, value) in [(1, 3), (2, 5), (25, 64), (50, 128), (75, 191), (100, 255)] {
            assert_eq!(
                brightness_from_percent(percent).unwrap(),
                value,
                "{percent}%"
            );
        }
        for bad in [0, 101, 255] {
            let violation = brightness_from_percent(bad).unwrap_err();
            assert!(violation.is_error());
            assert_eq!(violation.rule, Rule::T3);
            assert_eq!(violation.field, Some(field::NEOPIXEL_BRIGHTNESS));
        }
        // 1~100%에서 0이 나오는 일은 없다.
        assert!((1..=100).all(|percent| brightness_from_percent(percent).unwrap() >= 1));
    }

    #[test]
    fn value_becomes_a_percent_and_round_trips() {
        for (value, percent) in [
            (0, 0),
            (1, 1),
            (2, 1),
            (40, 16),
            (64, 25),
            (128, 50),
            (254, 100),
            (255, 100),
        ] {
            assert_eq!(brightness_to_percent(value), percent, "{value}");
        }
        for percent in 1..=100u8 {
            let value = brightness_from_percent(percent).unwrap();
            assert_eq!(brightness_to_percent(value), percent);
        }
        // 값이 커지면 %가 줄지 않는다.
        assert!((0..255u8)
            .all(|value| brightness_to_percent(value) <= brightness_to_percent(value + 1)));
        assert_eq!(brightness_text(128), "128 (50%)");
    }

    // ── 탈리 한 대 ──

    #[test]
    fn only_the_chosen_fields_change() {
        let current = sample_settings();
        let both = DeviceEdit {
            tally_no: Some(7),
            neopixel_brightness: Some(64),
        };
        let mut expected = current.clone();
        expected.tally_no = 7;
        expected.neopixel_brightness = 64;
        // 비밀번호·보드 LED 밝기를 포함해 나머지는 모두 같다.
        assert_eq!(both.apply_to(&current), expected);
        assert_eq!(both.apply_to(&current).led_brightness, 200);
        assert_eq!(DeviceEdit::default().apply_to(&current), current);

        let plan = plan(vec![
            (read(3), dim(64)),
            (read(4), renumber(9)),
            (read(5), both),
        ]);
        assert_eq!(plan.kind(), PlanKind::DeviceEdit);
        assert_eq!(plan.ready_count(), 3);
        assert_eq!(changed(&plan, 0), vec!["neoPxBright"]);
        assert_eq!(changed(&plan, 1), vec!["tNo"]);
        assert_eq!(changed(&plan, 2), vec!["tNo", "neoPxBright"]);
        let brightness = &plan.entries()[0].changes()[0];
        assert_eq!(brightness.label, "LED 막대 밝기");
        assert_eq!(
            (brightness.before.as_str(), brightness.after.as_str()),
            ("120 (47%)", "64 (25%)")
        );
        let number = &plan.entries()[1].changes()[0];
        assert_eq!((number.before.as_str(), number.after.as_str()), ("4", "9"));
        for entry in plan.entries() {
            assert!(entry.violations().is_empty(), "{:?}", entry.violations());
        }
    }

    #[test]
    fn brightness_zero_and_numbers_outside_1_to_40_are_rejected() {
        let plan = plan(vec![
            (read(1), dim(0)),
            (read(2), renumber(0)),
            (read(3), renumber(41)),
            (read(4), renumber(40)),
            (read(5), dim(1)),
            (read(6), dim(255)),
        ]);
        assert_eq!(errors(&plan, 0), vec![Rule::T3]);
        assert_eq!(errors(&plan, 1), vec![Rule::T1]);
        assert_eq!(errors(&plan, 2), vec![Rule::T1]);
        let message = &plan.entries()[2].violations()[0].message;
        assert!(message.contains("새 탈리 번호 41"), "{message}");
        assert!(!message.contains("브라우저"), "{message}");
        for index in 3..6 {
            assert_eq!(plan.entries()[index].readiness(), Readiness::Ready);
        }
        // 옵션으로 범위를 넓혀도 41번은 안 된다.
        let wide = ValidationOptions {
            max_tally_no: 100,
            ..opts()
        };
        let plan = MovePlan::for_device_edit(
            vec![(read(3), renumber(41))],
            &DeviceEditOptions::default(),
            &wide,
        );
        assert_eq!(errors(&plan, 0), vec![Rule::T1]);
    }

    #[test]
    fn an_out_of_range_number_can_be_fixed_but_is_not_echoed() {
        // 새 칩처럼 번호가 256인 탈리: 번호를 고치는 변경은 되고, 밝기만 바꾸는 변경은 256을 다시
        // 저장하게 되므로 막힌다.
        let fresh = || {
            let mut settings = tally(9);
            settings.tally_no = 256;
            read_of(settings, None)
        };
        let plan = plan(vec![(fresh(), renumber(5))]);
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        let plan = self::plan(vec![(fresh(), dim(64))]);
        assert_eq!(errors(&plan, 0), vec![Rule::T1]);
        assert!(plan.entries()[0].violations()[0]
            .message
            .contains("브라우저"));
    }

    #[test]
    fn identity_is_checked_against_the_number_before_the_change() {
        // 화면이 3번으로 알던 주소에 5번 탈리가 있다.
        let plan = plan(vec![(read_of(tally(5), Some(3)), renumber(4))]);
        assert_eq!(errors(&plan, 0), vec![Rule::Identity]);
        // 목록 번호는 바꾸기 전 번호다: 3번 탈리를 4번으로 바꾸는 것은 통과한다.
        let plan = self::plan(vec![(read(3), renumber(4))]);
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        assert_eq!(plan.entries()[0].expected_tally_no(), Some(3));
        assert_eq!(plan.entries()[0].new_settings().unwrap().tally_no, 4);
    }

    #[test]
    fn nothing_to_change_is_rejected() {
        let same = DeviceEdit {
            tally_no: Some(3),
            neopixel_brightness: Some(120),
        };
        let plan = plan(vec![
            (read(1), DeviceEdit::default()),
            (read(2), dim(120)),
            (read(3), same),
            (read(4), renumber(4)),
        ]);
        assert_eq!(plan.ready_count(), 0);
        for index in 0..4 {
            assert_eq!(errors(&plan, index), vec![Rule::Target], "{index}");
            assert!(plan.entries()[index].changes().is_empty());
        }
        assert!(plan.entries()[0].violations()[0]
            .message
            .contains("정하지 않았습니다"));
        assert!(plan.entries()[1].violations()[0]
            .message
            .contains("120 (47%)"));
        // 한 칸이라도 달라지면 된다.
        let half = DeviceEdit {
            tally_no: Some(3),
            neopixel_brightness: Some(121),
        };
        let plan = self::plan(vec![(read(3), half)]);
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        assert_eq!(changed(&plan, 0), vec!["neoPxBright"]);
    }

    #[test]
    fn unreadable_password_is_rejected_with_a_device_edit_message() {
        let mut settings = tally(3);
        settings.wifi_password = None;
        let plan = plan(vec![(read_of(settings, Some(3)), dim(64))]);
        assert_eq!(errors(&plan, 0), vec![Rule::W1]);
        let message = &plan.entries()[0].violations()[0].message;
        assert!(message.contains("읽지 못했습니다"), "{message}");
        assert!(message.contains("번호·밝기"), "{message}");
    }

    #[test]
    fn echoed_values_are_still_validated_but_the_untouched_relay_subnet_is_not() {
        // 탈리가 이미 쓰는 중계 PC 주소가 다른 네트워크(게이트웨이 경유)거나 게이트웨이와 같아도
        // 밝기 변경을 막지 않는다. 이 계획은 그 주소를 바꾸지 않는다.
        for relay in ["10.0.0.10", "192.168.0.1"] {
            let mut settings = tally(3);
            settings.relay_ip = ip(relay);
            let plan = plan(vec![(read_of(settings, Some(3)), dim(64))]);
            assert_eq!(plan.entries()[0].readiness(), Readiness::Ready, "{relay}");
        }
        // 장비에 줄 수 없는 주소, 깨진 마스크, 범위 밖 LED 모드는 그대로 다시 저장하지 않는다.
        let mut bad_relay = tally(3);
        bad_relay.relay_ip = ip("127.0.0.1");
        let mut bad_mask = tally(4);
        bad_mask.subnet_mask = ip("255.0.255.0");
        let mut bad_mode = tally(5);
        bad_mode.mode_led1 = 255;
        let plan = plan(vec![
            (read_of(bad_relay, Some(3)), dim(64)),
            (read_of(bad_mask, Some(4)), dim(64)),
            (read_of(bad_mode, Some(5)), dim(64)),
        ]);
        assert_eq!(errors(&plan, 0), vec![Rule::N5]);
        assert_eq!(errors(&plan, 1), vec![Rule::N3]);
        assert_eq!(errors(&plan, 2), vec![Rule::T3]);
    }

    #[test]
    fn read_failure_stays_a_read_failure() {
        let failed = TallyRead::new(
            MoveTarget {
                address: ip("192.168.0.52"),
                expected_tally_no: Some(2),
            },
            Err(FailureReason::ConnectTimeout),
        );
        let plan = plan(vec![(read(1), dim(64)), (failed, dim(64))]);
        assert_eq!(plan.ready_count(), 1);
        assert_eq!(plan.entries()[1].readiness(), Readiness::ReadFailed);
        assert!(plan.entries()[1].new_settings().is_none());
    }

    // ── 번호 중복 ──

    #[test]
    fn swapping_two_numbers_in_one_plan_passes() {
        let plan = plan(vec![(read(3), renumber(4)), (read(4), renumber(3))]);
        assert_eq!(plan.ready_count(), 2);
        for entry in plan.entries() {
            assert!(entry.violations().is_empty(), "{:?}", entry.violations());
        }
        // 세 대 돌리기도 같다.
        let plan = self::plan(vec![
            (read(1), renumber(2)),
            (read(2), renumber(3)),
            (read(3), renumber(1)),
        ]);
        assert_eq!(plan.ready_count(), 3);
    }

    #[test]
    fn a_new_number_held_by_another_target_is_an_error() {
        // 3번을 4번으로 바꾸는데 4번은 밝기만 바꾼다(번호는 4번 그대로).
        let plan = plan(vec![(read(3), renumber(4)), (read(4), dim(64))]);
        assert_eq!(errors(&plan, 0), vec![Rule::T2]);
        assert!(plan.entries()[0].violations()[0]
            .message
            .contains("같은 계획의 다른 탈리 1대"));
        // 번호를 바꾸지 않는 탈리는 막히지 않는다.
        assert_eq!(plan.entries()[1].readiness(), Readiness::Ready);
        assert!(plan.entries()[1].violations().is_empty());

        // 두 대를 같은 번호로 바꾸면 둘 다 오류.
        let plan = self::plan(vec![(read(3), renumber(9)), (read(4), renumber(9))]);
        assert_eq!(plan.ready_count(), 0);
        assert_eq!(errors(&plan, 0), vec![Rule::T2]);
        assert_eq!(errors(&plan, 1), vec![Rule::T2]);
    }

    #[test]
    fn a_new_number_held_by_a_connected_tally_outside_the_plan_is_an_error_by_default() {
        let others = DeviceEditOptions {
            other_tallies: vec![
                OtherTally {
                    address: ip("192.168.0.54"),
                    tally_no: 4,
                },
                // 읽은 대상과 같은 주소의 항목은 쓰지 않는다(방금 읽은 번호가 우선이다).
                OtherTally {
                    address: ip("192.168.0.53"),
                    tally_no: 3,
                },
            ],
            allow_duplicate_numbers: false,
        };
        let plan = plan_with(vec![(read(3), renumber(4))], &others);
        assert_eq!(errors(&plan, 0), vec![Rule::T2]);
        assert!(plan.entries()[0].violations()[0]
            .message
            .contains("접속 중인 다른 탈리 1대"));
        // 겹치지 않는 번호는 통과한다.
        let plan = plan_with(vec![(read(3), renumber(5))], &others);
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        // 밝기만 바꾸는 탈리는 대상 밖 탈리와 번호가 이미 같아도 막지 않는다.
        let plan = plan_with(vec![(read_of(tally(4), Some(4)), dim(64))], &others);
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);

        // 같은 카메라에 두 대를 다는 것임을 확인했으면 경고로 낮춘다.
        let allowed = DeviceEditOptions {
            allow_duplicate_numbers: true,
            ..others
        };
        let plan = plan_with(vec![(read(3), renumber(4))], &allowed);
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        assert_eq!(warnings(&plan, 0), vec![Rule::T2]);
    }

    #[test]
    fn swap_passes_when_the_whole_connected_list_is_passed_as_others() {
        // 앱이 접속 목록 전체(대상 포함)를 넘겨도 맞바꾸기가 막히지 않는다.
        let others = DeviceEditOptions {
            other_tallies: vec![
                OtherTally {
                    address: ip("192.168.0.53"),
                    tally_no: 3,
                },
                OtherTally {
                    address: ip("192.168.0.54"),
                    tally_no: 4,
                },
                OtherTally {
                    address: ip("192.168.0.55"),
                    tally_no: 5,
                },
            ],
            allow_duplicate_numbers: false,
        };
        let plan = plan_with(
            vec![(read(3), renumber(4)), (read(4), renumber(3))],
            &others,
        );
        assert_eq!(plan.ready_count(), 2);
    }

    #[test]
    fn a_target_that_will_not_be_sent_keeps_its_number() {
        // 3 ↔ 4 맞바꾸기인데 4번 탈리의 비밀번호를 읽지 못해 보내지 않는다. 3번만 4번으로 바꾸면
        // 4번이 두 대가 되므로 3번도 보내지 않는다.
        let mut no_password = tally(4);
        no_password.wifi_password = None;
        let plan = plan(vec![
            (read(3), renumber(4)),
            (read_of(no_password, Some(4)), renumber(3)),
        ]);
        assert_eq!(plan.ready_count(), 0);
        assert_eq!(errors(&plan, 0), vec![Rule::T2]);
        assert_eq!(errors(&plan, 1), vec![Rule::W1]);

        // 읽지 못한 대상은 목록에 적힌 번호에 그대로 있다고 본다.
        let unreadable = TallyRead::new(
            MoveTarget {
                address: ip("192.168.0.54"),
                expected_tally_no: Some(4),
            },
            Err(FailureReason::ConnectTimeout),
        );
        let plan = self::plan(vec![(read(3), renumber(4)), (unreadable, renumber(3))]);
        assert_eq!(errors(&plan, 0), vec![Rule::T2]);
        assert_eq!(plan.entries()[1].readiness(), Readiness::ReadFailed);
    }

    #[test]
    fn a_blocked_renumber_blocks_the_one_moving_into_its_number() {
        // 3→4, 4→5인데 5번은 대상 밖 탈리가 쓴다. 4→5가 막히면 4번은 4번에 남으므로 3→4도 막힌다.
        let others = DeviceEditOptions {
            other_tallies: vec![OtherTally {
                address: ip("192.168.0.55"),
                tally_no: 5,
            }],
            allow_duplicate_numbers: false,
        };
        // 항목 순서와 무관하다.
        for reads in [
            vec![(read(3), renumber(4)), (read(4), renumber(5))],
            vec![(read(4), renumber(5)), (read(3), renumber(4))],
        ] {
            let plan = plan_with(reads, &others);
            assert_eq!(plan.ready_count(), 0);
            assert_eq!(errors(&plan, 0), vec![Rule::T2]);
            assert_eq!(errors(&plan, 1), vec![Rule::T2]);
        }
        // 허용하면 둘 다 간다(4→5만 경고).
        let allowed = DeviceEditOptions {
            allow_duplicate_numbers: true,
            ..others
        };
        let plan = plan_with(
            vec![(read(3), renumber(4)), (read(4), renumber(5))],
            &allowed,
        );
        assert_eq!(plan.ready_count(), 2);
        assert!(warnings(&plan, 0).is_empty());
        assert_eq!(warnings(&plan, 1), vec![Rule::T2]);
    }

    #[test]
    fn numbers_already_shared_inside_the_plan_only_warn_when_not_renumbering() {
        // 같은 카메라에 단 3번 탈리 두 대의 밝기만 바꾼다.
        let mut twin = tally(3);
        twin.tally_ip = ip("192.168.0.60");
        let plan = plan(vec![
            (read(3), dim(64)),
            (read_of(twin.clone(), Some(3)), dim(64)),
        ]);
        assert_eq!(plan.ready_count(), 2);
        assert_eq!(warnings(&plan, 0), vec![Rule::T2]);
        assert_eq!(warnings(&plan, 1), vec![Rule::T2]);
        // 한 대를 다른 번호로 떼어 내면 바꾼 뒤에는 겹치지 않으므로 경고도 없다.
        let plan = self::plan(vec![
            (read(3), dim(64)),
            (read_of(twin, Some(3)), renumber(7)),
        ]);
        assert_eq!(plan.ready_count(), 2);
        assert!(plan
            .entries()
            .iter()
            .all(|entry| entry.violations().is_empty()));
    }

    // ── 되돌리기 ──

    #[test]
    fn restore_puts_back_only_what_the_edit_changed() {
        let original = tally(3);
        let mut applied = original.clone();
        applied.neopixel_brightness = 64;
        let (edit, restore) = restore_of(&original, &applied);
        assert_eq!(edit, dim(120));
        assert_eq!(
            restore,
            Restore {
                original_no: 3,
                applied_no: 3
            }
        );
        applied.tally_no = 4;
        let (edit, restore) = restore_of(&original, &applied);
        assert_eq!(
            edit,
            DeviceEdit {
                tally_no: Some(3),
                neopixel_brightness: Some(120)
            }
        );
        assert_eq!(
            restore,
            Restore {
                original_no: 3,
                applied_no: 4
            }
        );
    }

    /// 3번·밝기 90을 4번·200으로 바꾼 백업을 되돌릴 때의 검사.
    fn restore_check(current: &TallySettings) -> Vec<Violation> {
        let mut original = tally(3);
        original.neopixel_brightness = 90;
        let mut applied = original.clone();
        applied.tally_no = 4;
        applied.neopixel_brightness = 200;
        let (edit, restore) = restore_of(&original, &applied);
        edit_violations(
            current.tally_ip,
            current,
            &edit.apply_to(current),
            &edit,
            Some(&restore),
            &opts(),
        )
    }

    fn error_rules(violations: &[Violation]) -> Vec<Rule> {
        violations
            .iter()
            .filter(|violation| violation.is_error())
            .map(|violation| violation.rule)
            .collect()
    }

    #[test]
    fn restore_writes_only_to_the_tally_at_the_number_after_the_change() {
        let state = |number: u16, brightness: u8| {
            let mut settings = tally(3);
            settings.tally_no = number;
            settings.neopixel_brightness = brightness;
            settings
        };
        // 바꾼 뒤 상태(4번, 200): 되돌린다.
        assert!(restore_check(&state(4, 200)).is_empty());
        // 바꾼 뒤 번호인데 밝기만 그 뒤에 달라졌다: 같은 탈리로 보고 되돌린다.
        assert!(restore_check(&state(4, 150)).is_empty());
        // 저장되지 않아 원래 상태 그대로(3번, 90): 다른 탈리로 보지 않고 "되돌릴 것 없음"으로 끝낸다.
        let violations = restore_check(&state(3, 90));
        assert_eq!(error_rules(&violations), vec![Rule::Target]);
        assert!(violations[0].message.contains("되돌릴 것이 없습니다"));
        // 바꾸기 전 번호(3번)인데 밝기가 원래 값과 다르다: 그 주소에 온 다른 3번 탈리일 수 있다.
        // 밝기를 90으로 쓰지 않는다.
        let violations = restore_check(&state(3, 150));
        assert_eq!(error_rules(&violations), vec![Rule::Identity]);
        assert!(violations[0].message.contains("바꾸기 전 번호(3번)"));
        // 둘 다 아닌 번호.
        let violations = restore_check(&state(9, 200));
        assert_eq!(error_rules(&violations), vec![Rule::Identity]);
        assert!(violations[0].message.contains("백업에는 4번"));
    }

    #[test]
    fn restore_never_writes_a_brightness_of_zero() {
        // 원래 밝기가 0이던 3번 탈리를 4번·128로 바꾼 백업.
        let mut original = tally(3);
        original.neopixel_brightness = 0;
        let mut applied = original.clone();
        applied.tally_no = 4;
        applied.neopixel_brightness = 128;
        let (edit, restore) = restore_of(&original, &applied);
        let check = |current: &TallySettings| {
            edit_violations(
                current.tally_ip,
                current,
                &edit.apply_to(current),
                &edit,
                Some(&restore),
                &opts(),
            )
        };
        // 128 → 0으로 바꾸는 쓰기는 되돌리기에서도 오류다.
        let violations = check(&applied);
        assert_eq!(error_rules(&violations), vec![Rule::T3]);
        assert!(violations[0]
            .message
            .contains("되돌리기로도 저장하지 않습니다"));
        // 지금 밝기가 이미 0이면(그 뒤 누가 0으로 돌려놓음) 번호만 되돌리는 것은 된다.
        let mut already_dark = applied.clone();
        already_dark.neopixel_brightness = 0;
        let violations = check(&already_dark);
        assert!(!has_errors(&violations), "{violations:?}");

        // 밝기만 바꾼 백업(0 → 128)도 같다.
        let mut applied = original.clone();
        applied.neopixel_brightness = 128;
        let (edit, restore) = restore_of(&original, &applied);
        let violations = edit_violations(
            applied.tally_ip,
            &applied,
            &edit.apply_to(&applied),
            &edit,
            Some(&restore),
            &opts(),
        );
        assert_eq!(error_rules(&violations), vec![Rule::T3]);
    }

    // ── 읽지 못한 대상, 대상 밖 탈리 ──

    #[test]
    fn an_unread_target_holds_both_its_listed_and_its_observed_number() {
        let unread = |expected: Option<u16>| {
            TallyRead::new(
                MoveTarget {
                    address: ip("192.168.0.54"),
                    expected_tally_no: expected,
                },
                Err(FailureReason::ConnectTimeout),
            )
        };
        let observed = |tally_no: u16| DeviceEditOptions {
            other_tallies: vec![OtherTally {
                address: ip("192.168.0.54"),
                tally_no,
            }],
            allow_duplicate_numbers: false,
        };
        // 목록 번호가 없어도 접속 목록이 그 주소를 4번이라고 알려 주면 4번으로 바꾸지 않는다.
        let plan = plan_with(
            vec![(read(3), renumber(4)), (unread(None), dim(64))],
            &observed(4),
        );
        assert_eq!(errors(&plan, 0), vec![Rule::T2]);
        // 목록 번호(2번)와 접속 목록 번호(4번)가 다르면 둘 다 쓰고 있다고 본다.
        for to in [2, 4] {
            let plan = plan_with(
                vec![(read(3), renumber(to)), (unread(Some(2)), dim(64))],
                &observed(4),
            );
            assert_eq!(errors(&plan, 0), vec![Rule::T2], "{to}");
        }
        // 어느 쪽도 아닌 번호는 된다.
        let plan = plan_with(
            vec![(read(3), renumber(7)), (unread(Some(2)), dim(64))],
            &observed(4),
        );
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        // 아무것도 모르면 막을 근거가 없다.
        let plan = self::plan(vec![(read(3), renumber(4)), (unread(None), dim(64))]);
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
    }

    #[test]
    fn a_number_already_shared_with_a_tally_outside_the_plan_is_warned_not_blocked() {
        // 밝기만 바꾸는 3번 탈리. 대상 밖에 접속 중인 3번 탈리가 또 있다.
        let others = DeviceEditOptions {
            other_tallies: vec![OtherTally {
                address: ip("192.168.0.99"),
                tally_no: 3,
            }],
            allow_duplicate_numbers: false,
        };
        let plan = plan_with(vec![(read(3), dim(64))], &others);
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        assert_eq!(warnings(&plan, 0), vec![Rule::T2]);
        assert!(plan.entries()[0].violations()[0]
            .message
            .contains("접속 중인 다른 탈리 1대"));
        // 겹치지 않으면 경고도 없다.
        let plan = plan_with(vec![(read(5), dim(64))], &others);
        assert!(plan.entries()[0].violations().is_empty());
    }
}
