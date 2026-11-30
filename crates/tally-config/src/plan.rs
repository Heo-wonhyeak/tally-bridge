//! 이동 계획: 탈리별 새 설정 계산, 변경 전/후 미리보기, 전송 전 검증.
//!
//! 계획의 내용은 밖에서 바꿀 수 없다(읽기 전용 접근자만 있다). 그래서 "검증을 통과한 항목만
//! 전송된다"가 계획을 만든 뒤에도 유지된다.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::addrcheck::stored_check_violations;
use crate::device_edit::{self, DeviceEdit, DeviceEditOptions, Restore};
use crate::error::FailureReason;
use crate::html::{TallyPage, TallyStatus};
use crate::profile::SiteProfile;
use crate::settings::{field, DesiredNetwork, TallySettings};
use crate::validate::{
    has_errors, validate_device_fields, validate_settings, Rule, ValidationOptions, Violation,
};

/// 계획의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanKind {
    /// 장소 이동.
    Move,
    /// 백업으로 되돌리기.
    Revert,
    /// 설정 AP(192.168.4.1)를 통한 복구.
    Recovery,
    /// 이 PC로 연결: 같은 와이파이에 있는 탈리의 ATEM switcher IP(`aIP`)만 이 PC 주소로 바꾼다.
    Relink,
    /// 기기 설정 변경: 접속 중인 탈리의 탈리 번호(`tNo`)와 LED 막대 밝기(`neoPxBright`)만 바꾼다
    /// ([`crate::device_edit`]).
    DeviceEdit,
}

impl PlanKind {
    pub(crate) fn slug(self) -> &'static str {
        match self {
            PlanKind::Move => "move",
            PlanKind::Revert => "revert",
            PlanKind::Recovery => "recovery",
            PlanKind::Relink => "relink",
            PlanKind::DeviceEdit => "device-edit",
        }
    }
}

/// 옮길 탈리 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MoveTarget {
    /// 지금 탈리에 닿는 주소.
    pub address: Ipv4Addr,
    /// 그 주소에 있어야 하는 탈리 번호. 읽은 번호와 다르면 전송하지 않는다
    /// (주소가 바뀌어 다른 탈리가 그 자리에 있을 수 있다). `None`이면 확인하지 않는다.
    pub expected_tally_no: Option<u16>,
}

/// 탈리 하나의 설정을 읽은 결과.
#[derive(Debug, Clone)]
pub struct TallyRead {
    pub(crate) target: MoveTarget,
    pub(crate) result: Result<TallyPage, FailureReason>,
    pub(crate) read_at: Instant,
}

impl TallyRead {
    /// 읽은 결과를 묶는다. 읽은 시각은 지금으로 적는다.
    pub fn new(target: MoveTarget, result: Result<TallyPage, FailureReason>) -> TallyRead {
        TallyRead {
            target,
            result,
            read_at: Instant::now(),
        }
    }
}

/// 계획 항목의 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    /// 검증을 통과했다. 전송할 수 있다.
    Ready,
    /// 검증에서 거부됐다. 전송하지 않는다.
    Rejected,
    /// 현재 설정을 읽지 못했다. 전송하지 않는다.
    ReadFailed,
}

/// 바뀌는 값 하나(미리보기용). 비밀번호는 값 대신 설명만 담는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldChange {
    /// 폼 필드(대표 이름).
    pub field: &'static str,
    /// 화면에 보일 이름.
    pub label: &'static str,
    /// 바뀌기 전.
    pub before: String,
    /// 바뀐 뒤.
    pub after: String,
}

/// 계획의 탈리 한 대.
#[derive(Debug, Clone, Serialize)]
pub struct PlanEntry {
    pub(crate) address: Ipv4Addr,
    pub(crate) expected_tally_no: Option<u16>,
    pub(crate) current: Option<TallySettings>,
    pub(crate) device_status: Option<TallyStatus>,
    pub(crate) extra_fields: Vec<String>,
    pub(crate) new: Option<TallySettings>,
    pub(crate) changes: Vec<FieldChange>,
    pub(crate) violations: Vec<Violation>,
    pub(crate) read_error: Option<FailureReason>,
    pub(crate) readiness: Readiness,
    #[serde(skip)]
    pub(crate) read_at: Instant,
}

impl PlanEntry {
    /// 요청을 보낼 주소.
    pub fn address(&self) -> Ipv4Addr {
        self.address
    }

    /// 목록에 적힌 예상 번호.
    pub fn expected_tally_no(&self) -> Option<u16> {
        self.expected_tally_no
    }

    /// 읽은 현재 설정.
    pub fn current(&self) -> Option<&TallySettings> {
        self.current.as_ref()
    }

    /// 탈리가 보고한 상태.
    pub fn device_status(&self) -> Option<&TallyStatus> {
        self.device_status.as_ref()
    }

    /// 이 크레이트가 모르는 입력칸 이름.
    pub fn extra_fields(&self) -> &[String] {
        &self.extra_fields
    }

    /// 보낼 새 설정.
    pub fn new_settings(&self) -> Option<&TallySettings> {
        self.new.as_ref()
    }

    /// 새 고정 IP(DHCP면 `None`).
    pub fn new_ip(&self) -> Option<Ipv4Addr> {
        self.new
            .as_ref()
            .filter(|new| new.static_ip)
            .map(|new| new.tally_ip)
    }

    /// 바뀌는 값 목록.
    pub fn changes(&self) -> &[FieldChange] {
        &self.changes
    }

    /// 검증 위반(오류와 경고).
    pub fn violations(&self) -> &[Violation] {
        &self.violations
    }

    /// 읽기 실패 사유.
    pub fn read_error(&self) -> Option<&FailureReason> {
        self.read_error.as_ref()
    }

    /// 전송할 수 있는지.
    pub fn readiness(&self) -> Readiness {
        self.readiness
    }

    /// 나중에 알게 된 위반을 더한다(보내기 전 주소 확인). 오류가 있으면 보낼 수 없게 바꾼다.
    /// 위반을 없애거나 보낼 수 있게 되돌리는 길은 없다.
    pub(crate) fn add_violation(&mut self, violation: Violation) {
        if self.violations.contains(&violation) {
            return;
        }
        let blocks = violation.is_error();
        self.violations.push(violation);
        if blocks && self.readiness == Readiness::Ready {
            self.readiness = Readiness::Rejected;
        }
    }
}

/// 이동 계획(미리보기). [`crate::mover::Mover::start`]로 전송 세션을 만든다.
///
/// 복제할 수 없다. 계획 하나는 세션 하나로만 바뀐다(같은 계획으로 세션을 둘 만들어 같은 탈리에
/// 두 번 보내는 일을 막는다).
#[derive(Debug, Serialize)]
pub struct MovePlan {
    pub(crate) kind: PlanKind,
    pub(crate) label: String,
    pub(crate) entries: Vec<PlanEntry>,
}

pub(crate) enum DesiredSource<'a> {
    /// 읽은 탈리 번호로 프로필에서 계산한다.
    Profile(&'a SiteProfile),
    /// 정해진 값(되돌리기).
    Fixed(DesiredNetwork),
    /// 읽은 설정에서 중계 PC 주소(`aIP`)만 바꾼다([`crate::relink`]). 와이파이·주소·비밀번호는
    /// 읽은 값 그대로다.
    Relink {
        /// 새 중계 PC 주소.
        relay_ip: Ipv4Addr,
        /// 새 주소가 탈리와 같은 네트워크인지 검사할지(되돌리기에서는 원래 값으로 돌리므로 끈다).
        check_subnet: bool,
    },
    /// 읽은 설정에서 탈리 번호·LED 막대 밝기만 바꾼다([`crate::device_edit`]). 나머지는 읽은 값
    /// 그대로다.
    DeviceEdit {
        /// 바꿀 값.
        edit: DeviceEdit,
        /// 백업으로 되돌리는 중이면 그 백업의 번호(이때는 목록 번호 대신 이것으로 같은 탈리인지 본다).
        restore: Option<Restore>,
    },
}

pub(crate) struct PlanInput<'a> {
    pub(crate) read: TallyRead,
    pub(crate) desired: DesiredSource<'a>,
}

impl MovePlan {
    /// 읽어 둔 설정과 목표 프로필로 이동 계획을 만든다(통신 없음).
    ///
    /// 보통은 [`crate::mover::Mover::prepare_move`]가 탈리를 읽은 뒤 이것을 부른다.
    pub fn for_move(
        profile: &SiteProfile,
        reads: Vec<TallyRead>,
        options: &ValidationOptions,
    ) -> MovePlan {
        let inputs = reads
            .into_iter()
            .map(|read| PlanInput {
                read,
                desired: DesiredSource::Profile(profile),
            })
            .collect();
        build(PlanKind::Move, profile.name.clone(), inputs, options, &[])
    }

    /// 읽어 둔 설정과 탈리별 바꿀 값으로 기기 설정 변경 계획을 만든다(통신 없음).
    ///
    /// 보통은 [`crate::mover::Mover::prepare_device_edit`]가 탈리를 읽은 뒤 이것을 부른다.
    pub fn for_device_edit(
        reads: Vec<(TallyRead, DeviceEdit)>,
        edit_options: &DeviceEditOptions,
        options: &ValidationOptions,
    ) -> MovePlan {
        let mut plan = MovePlan::device_edit_before_numbers(reads, options);
        device_edit::check_numbers(&mut plan.entries, edit_options);
        plan
    }

    /// 기기 설정 변경 계획에서 번호 중복 검사만 뺀 것. 번호 검사([`device_edit::check_numbers`])는
    /// 보내기 전 주소 확인까지 끝난 뒤에 해야 하므로 실행부가 따로 부른다.
    pub(crate) fn device_edit_before_numbers(
        reads: Vec<(TallyRead, DeviceEdit)>,
        options: &ValidationOptions,
    ) -> MovePlan {
        let inputs = reads
            .into_iter()
            .map(|(read, edit)| PlanInput {
                read,
                desired: DesiredSource::DeviceEdit {
                    edit,
                    restore: None,
                },
            })
            .collect();
        build(
            PlanKind::DeviceEdit,
            device_edit::LABEL.to_string(),
            inputs,
            options,
            &[],
        )
    }

    /// 계획의 종류.
    pub fn kind(&self) -> PlanKind {
        self.kind
    }

    /// 작업 설명(목표 프로필 이름 등).
    pub fn label(&self) -> &str {
        &self.label
    }

    /// 탈리별 항목.
    pub fn entries(&self) -> &[PlanEntry] {
        &self.entries
    }

    /// 전송할 수 있는 항목 수.
    pub fn ready_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.readiness == Readiness::Ready)
            .count()
    }
}

/// 계획을 만든다. `reserved`는 이미 다른 탈리에 배정해 쓸 수 없는 주소다.
///
/// 번호를 바꿀 수 있는 계획(기기 설정 변경과 그 되돌리기)의 번호 중복은 여기서 보지 않는다. 만든 뒤
/// [`device_edit::check_numbers`]가 바꾼 뒤 번호로 본다.
pub(crate) fn build(
    kind: PlanKind,
    label: String,
    inputs: Vec<PlanInput<'_>>,
    options: &ValidationOptions,
    reserved: &[Ipv4Addr],
) -> MovePlan {
    let renumbering = inputs
        .iter()
        .any(|input| matches!(input.desired, DesiredSource::DeviceEdit { .. }));
    let mut entries: Vec<PlanEntry> = inputs
        .into_iter()
        .map(|input| build_entry(kind, input, options))
        .collect();

    cross_check(&mut entries, reserved, renumbering);

    for entry in &mut entries {
        entry.readiness = if entry.read_error.is_some() || entry.current.is_none() {
            Readiness::ReadFailed
        } else if entry.new.is_none() || has_errors(&entry.violations) {
            Readiness::Rejected
        } else {
            Readiness::Ready
        };
    }
    MovePlan {
        kind,
        label,
        entries,
    }
}

fn build_entry(kind: PlanKind, input: PlanInput<'_>, options: &ValidationOptions) -> PlanEntry {
    let PlanInput { read, desired } = input;
    let TallyRead {
        target,
        result,
        read_at,
    } = read;
    let mut entry = PlanEntry {
        address: target.address,
        expected_tally_no: target.expected_tally_no,
        current: None,
        device_status: None,
        extra_fields: Vec::new(),
        new: None,
        changes: Vec::new(),
        violations: Vec::new(),
        read_error: None,
        readiness: Readiness::ReadFailed,
        read_at,
    };
    let page = match result {
        Ok(page) => page,
        Err(reason) => {
            entry.read_error = Some(reason);
            return entry;
        }
    };
    let current = page.settings;

    // 기기 설정 되돌리기는 백업의 두 번호(바꾸기 전·바꾼 뒤)로 같은 탈리인지 따로 본다.
    let restoring = matches!(
        desired,
        DesiredSource::DeviceEdit {
            restore: Some(_),
            ..
        }
    );
    if let Some(expected) = target.expected_tally_no.filter(|_| !restoring) {
        if current.tally_no != expected {
            entry.violations.push(Violation::error(
                Rule::Identity,
                Some(field::TALLY_NO),
                format!(
                    "{} 에 있는 탈리는 {}번입니다. 목록에는 {expected}번으로 적혀 있습니다. 주소가 바뀌었을 수 있으니 목록을 다시 확인하세요.",
                    target.address, current.tally_no
                ),
            ));
        }
    }

    // 읽은 설정을 그대로 두고 정해진 칸만 바꾸는 계획(이 PC로 연결, 기기 설정 변경).
    let in_place = match &desired {
        DesiredSource::Relink {
            relay_ip,
            check_subnet,
        } => {
            let new = crate::relink::relink_settings(&current, *relay_ip);
            let violations = crate::relink::relink_violations(
                &current,
                &new,
                &page.status,
                *check_subnet,
                options,
            );
            Some((new, violations))
        }
        DesiredSource::DeviceEdit { edit, restore } => {
            let new = edit.apply_to(&current);
            let violations = device_edit::edit_violations(
                target.address,
                &current,
                &new,
                edit,
                restore.as_ref(),
                options,
            );
            Some((new, violations))
        }
        DesiredSource::Profile(_) | DesiredSource::Fixed(_) => None,
    };
    if let Some((new, violations)) = in_place {
        entry.violations.extend(violations);
        entry.changes = diff(&current, &new);
        entry.new = Some(new);
        entry.device_status = Some(page.status);
        entry.extra_fields = page.extra_fields;
        entry.current = Some(current);
        return entry;
    }

    // 장소 프로필로 만드는 계획이면 그 프로필의 주소 점검 결과도 본다.
    let (desired, stored_check) = match desired {
        DesiredSource::Profile(profile) => (
            profile.desired_for(current.tally_no),
            Some((
                profile.valid_address_check(),
                profile.address_check_is_stale(),
            )),
        ),
        DesiredSource::Fixed(desired) => (Ok(desired), None),
        // 위에서 따로 처리했다.
        DesiredSource::Relink { .. } | DesiredSource::DeviceEdit { .. } => return entry,
    };
    match desired {
        Ok(desired) => {
            let new = current.with_network(&desired);
            entry
                .violations
                .extend(validate_settings(&new, &desired.wifi_auth, options));
            if let Some((check, stale)) = stored_check {
                entry.violations.extend(stored_check_violations(
                    kind,
                    check,
                    stale,
                    &current,
                    &new,
                    options.warn_unchecked_addresses,
                ));
            }
            entry.changes = diff(&current, &new);
            entry.new = Some(new);
        }
        Err(violation) => {
            entry.violations.push(violation);
            entry
                .violations
                .extend(validate_device_fields(&current, options));
        }
    }

    entry.device_status = Some(page.status);
    entry.extra_fields = page.extra_fields;
    entry.current = Some(current);
    entry
}

/// 탈리 여러 대를 함께 봐야 알 수 있는 문제(명세 N6, T2).
fn cross_check(entries: &mut [PlanEntry], reserved: &[Ipv4Addr], renumbering: bool) {
    // 같은 주소가 대상 목록에 두 번.
    let mut by_address: BTreeMap<Ipv4Addr, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_address.entry(entry.address).or_default().push(index);
    }
    for (address, indices) in &by_address {
        if indices.len() > 1 {
            for &index in indices {
                entries[index].violations.push(Violation::error(
                    Rule::Target,
                    None,
                    format!(
                        "{address} 이(가) 대상 목록에 {}번 들어 있습니다.",
                        indices.len()
                    ),
                ));
            }
        }
    }

    // 새 고정 IP 중복.
    let mut by_new_ip: BTreeMap<Ipv4Addr, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if let Some(ip) = entry.new_ip() {
            by_new_ip.entry(ip).or_default().push(index);
        }
    }
    for (ip, indices) in &by_new_ip {
        if indices.len() > 1 {
            for &index in indices {
                entries[index].violations.push(Violation::error(
                    Rule::N6,
                    Some("tIP"),
                    format!("새 주소 {ip} 이(가) 탈리 {}대에 겹칩니다.", indices.len()),
                ));
            }
        }
        if reserved.contains(ip) {
            for &index in indices {
                entries[index].violations.push(Violation::error(
                    Rule::N6,
                    Some("tIP"),
                    format!("새 주소 {ip} 은(는) 이미 다른 탈리에 배정했습니다."),
                ));
            }
        }
    }

    // 새 주소가 다른 대상 탈리의 현재 주소와 같다.
    // - 그 탈리를 읽었으면: 같은 와이파이에 있을 때만 충돌이다(다른 와이파이면 같은 숫자여도 무관).
    // - 그 탈리를 **읽지 못했으면**: 어느 와이파이에 있는지 모른다. 비어 있다고 가정하지 않고 막는다.
    let occupied: Vec<(usize, Ipv4Addr, Option<String>)> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let ssid = entry
                .current
                .as_ref()
                .map(|current| current.wifi_ssid.clone());
            (index, entry.address, ssid)
        })
        .collect();
    for (index, entry) in entries.iter_mut().enumerate() {
        let Some(new) = entry.new.as_ref().filter(|new| new.static_ip) else {
            continue;
        };
        let ip = new.tally_ip;
        let others = || {
            occupied
                .iter()
                .filter(|(other, address, _)| *other != index && *address == ip)
        };
        if others().any(|(_, _, ssid)| ssid.as_deref() == Some(new.wifi_ssid.as_str())) {
            entry.violations.push(Violation::error(
                Rule::N6,
                Some("tIP"),
                format!(
                    "새 주소 {ip} 은(는) 같은 와이파이에 있는 다른 대상 탈리가 지금 쓰고 있습니다."
                ),
            ));
        } else if others().any(|(_, _, ssid)| ssid.is_none()) {
            entry.violations.push(Violation::error(
                Rule::N6,
                Some("tIP"),
                format!(
                    "새 주소 {ip} 은(는) 설정을 읽지 못한 다른 대상 탈리의 현재 주소입니다. 그 탈리가 어느 와이파이에 있는지 알 수 없어 보내지 않습니다. 그 탈리를 먼저 읽을 수 있게 하거나 대상에서 빼세요."
                ),
            ));
        }
    }

    // 번호를 바꿀 수 있는 계획은 만든 뒤에 바꾼 뒤 번호로 따로 본다.
    if renumbering {
        return;
    }

    // 탈리 번호 중복은 경고(같은 카메라에 탈리 두 대를 달 수도 있다).
    let mut by_number: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if let Some(current) = &entry.current {
            by_number.entry(current.tally_no).or_default().push(index);
        }
    }
    for (number, indices) in &by_number {
        if indices.len() > 1 {
            for &index in indices {
                entries[index].violations.push(Violation::warning(
                    Rule::T2,
                    Some(field::TALLY_NO),
                    format!(
                        "탈리 번호 {number}번이 {}대입니다. 번호는 ATEM 입력 번호와 같습니다.",
                        indices.len()
                    ),
                ));
            }
        }
    }
}

/// 변경 전/후 차이. 계획이 바꿀 수 있는 값만 비교한다: 기기 설정 변경의 번호·LED 막대 밝기와
/// 장소 이동의 네트워크 값.
fn diff(current: &TallySettings, new: &TallySettings) -> Vec<FieldChange> {
    let mut changes = Vec::new();
    let mut push = |field: &'static str, label: &'static str, before: String, after: String| {
        if before != after {
            changes.push(FieldChange {
                field,
                label,
                before,
                after,
            });
        }
    };

    push(
        field::TALLY_NO,
        "탈리 번호",
        current.tally_no.to_string(),
        new.tally_no.to_string(),
    );
    push(
        field::NEOPIXEL_BRIGHTNESS,
        "LED 막대 밝기",
        device_edit::brightness_text(current.neopixel_brightness),
        device_edit::brightness_text(new.neopixel_brightness),
    );
    push(
        field::SSID,
        "와이파이 이름",
        current.wifi_ssid.clone(),
        new.wifi_ssid.clone(),
    );
    let (before, after) = match (&current.wifi_password, &new.wifi_password) {
        (Some(old), Some(new)) if old == new => (String::new(), String::new()),
        (Some(_), Some(_)) => ("(가림)".to_string(), "(가림, 새 비밀번호)".to_string()),
        (None, Some(_)) => (
            "(탈리에서 읽을 수 없음)".to_string(),
            "(가림, 프로필의 비밀번호)".to_string(),
        ),
        (Some(_), None) => ("(가림)".to_string(), "(없음 — 열린 네트워크)".to_string()),
        (None, None) => (String::new(), String::new()),
    };
    push(field::PASSWORD, "와이파이 비밀번호", before, after);

    let mode = |static_ip: bool| if static_ip { "고정 IP" } else { "DHCP" }.to_string();
    push(
        field::STATIC_IP,
        "주소 방식",
        mode(current.static_ip),
        mode(new.static_ip),
    );
    if new.static_ip {
        // DHCP에서 고정으로 바뀔 때는 옛 값이 쓰이지 않던 값임을 표시한다.
        let before = |ip: Ipv4Addr| {
            if current.static_ip {
                ip.to_string()
            } else {
                format!("{ip} (사용 안 함)")
            }
        };
        push(
            "tIP",
            "탈리 IP",
            before(current.tally_ip),
            new.tally_ip.to_string(),
        );
        push(
            "mask",
            "서브넷 마스크",
            before(current.subnet_mask),
            new.subnet_mask.to_string(),
        );
        push(
            "gate",
            "게이트웨이",
            before(current.gateway),
            new.gateway.to_string(),
        );
    }
    push(
        "aIP",
        "중계 PC 주소",
        current.relay_ip.to_string(),
        new.relay_ip.to_string(),
    );
    changes
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::html::{FirmwareFamily, PageError};
    use crate::profile::{sample_profile, Addressing, TallyIpEntry, TallyIpRule};
    use crate::secret::Secret;
    use crate::settings::sample_settings;
    use crate::validate::Severity;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn page(settings: TallySettings) -> TallyPage {
        TallyPage {
            settings,
            firmware: FirmwareFamily::V3_2OrNewer,
            status: TallyStatus::default(),
            extra_fields: Vec::new(),
        }
    }

    /// 비전홀에 있는 `number`번 탈리(192.168.0.50+번호).
    fn tally(number: u16) -> TallySettings {
        let mut settings = sample_settings();
        settings.tally_no = number;
        settings.tally_name = format!("tally-{number:02}");
        settings.tally_ip = Ipv4Addr::from(u32::from(ip("192.168.0.50")) + u32::from(number));
        settings
    }

    fn read(number: u16) -> TallyRead {
        let settings = tally(number);
        TallyRead::new(
            MoveTarget {
                address: settings.tally_ip,
                expected_tally_no: Some(number),
            },
            Ok(page(settings)),
        )
    }

    fn opts() -> ValidationOptions {
        ValidationOptions::default()
    }

    fn error_rules(entry: &PlanEntry) -> Vec<Rule> {
        entry
            .violations()
            .iter()
            .filter(|v| v.is_error())
            .map(|v| v.rule)
            .collect()
    }

    #[test]
    fn move_plan_computes_new_settings_and_diff() {
        let plan = MovePlan::for_move(&sample_profile(), vec![read(1), read(3)], &opts());
        assert_eq!(plan.kind(), PlanKind::Move);
        assert_eq!(plan.label(), "렉케이스");
        assert_eq!(plan.ready_count(), 2);

        let entry = &plan.entries()[1];
        assert_eq!(entry.readiness(), Readiness::Ready);
        assert!(entry.violations().is_empty());
        let new = entry.new_settings().unwrap();
        assert_eq!(new.wifi_ssid, "RackCase-AP");
        assert_eq!(new.tally_ip, ip("192.168.50.53"));
        assert_eq!(new.subnet_mask, ip("255.255.255.0"));
        assert_eq!(new.gateway, ip("192.168.50.1"));
        assert_eq!(new.relay_ip, ip("192.168.50.10"));
        assert_eq!(entry.new_ip(), Some(ip("192.168.50.53")));
        // 장소와 무관한 값은 읽은 그대로.
        assert_eq!(new.tally_no, 3);
        assert_eq!(new.tally_name, "tally-03");
        assert_eq!(new.led_brightness, 200);
        assert_eq!(new.neopixel_amount, 8);

        let changed: Vec<&str> = entry.changes().iter().map(|c| c.field).collect();
        assert_eq!(changed, vec!["ssid", "pwd", "tIP", "gate", "aIP"]);
        let tip = &entry.changes()[2];
        assert_eq!(
            (tip.before.as_str(), tip.after.as_str()),
            ("192.168.0.53", "192.168.50.53")
        );
    }

    #[test]
    fn preview_never_contains_passwords() {
        let plan = MovePlan::for_move(&sample_profile(), vec![read(1)], &opts());
        let debug = format!("{plan:?}");
        let json = serde_json::to_string(&plan).unwrap();
        for text in [&debug, &json] {
            assert!(!text.contains("rack-pass"), "{text}");
            assert!(!text.contains("old-pass"), "{text}");
        }
        assert!(json.contains("192.168.50.51"));
    }

    #[test]
    fn unchanged_password_is_not_listed_as_a_change() {
        let mut profile = sample_profile();
        profile.wifi_password = Some(Secret::new("old-pass-1234"));
        let plan = MovePlan::for_move(&profile, vec![read(1)], &opts());
        assert!(plan.entries()[0].changes().iter().all(|c| c.field != "pwd"));
    }

    #[test]
    fn missing_password_rejects_every_tally() {
        let mut profile = sample_profile();
        profile.wifi_password = None;
        let plan = MovePlan::for_move(&profile, vec![read(1), read(2)], &opts());
        assert_eq!(plan.ready_count(), 0);
        for entry in plan.entries() {
            assert_eq!(entry.readiness(), Readiness::Rejected);
            assert_eq!(error_rules(entry), vec![Rule::W1]);
        }
    }

    #[test]
    fn identity_mismatch_is_rejected() {
        let settings = tally(5);
        let read = TallyRead::new(
            MoveTarget {
                address: settings.tally_ip,
                expected_tally_no: Some(3),
            },
            Ok(page(settings)),
        );
        let plan = MovePlan::for_move(&sample_profile(), vec![read], &opts());
        assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
        assert_eq!(error_rules(&plan.entries()[0]), vec![Rule::Identity]);
    }

    #[test]
    fn expected_number_is_optional() {
        let settings = tally(5);
        let read = TallyRead::new(
            MoveTarget {
                address: settings.tally_ip,
                expected_tally_no: None,
            },
            Ok(page(settings)),
        );
        let plan = MovePlan::for_move(&sample_profile(), vec![read], &opts());
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        assert_eq!(plan.entries()[0].new_ip(), Some(ip("192.168.50.55")));
    }

    #[test]
    fn read_failure_is_kept_separate_from_rejection() {
        let failed = TallyRead::new(
            MoveTarget {
                address: ip("192.168.0.52"),
                expected_tally_no: Some(2),
            },
            Err(FailureReason::ConnectTimeout),
        );
        let old = TallyRead::new(
            MoveTarget {
                address: ip("192.168.0.54"),
                expected_tally_no: None,
            },
            Err(PageError::UnsupportedFirmware {
                family: FirmwareFamily::V3_1,
            }
            .into()),
        );
        let plan = MovePlan::for_move(&sample_profile(), vec![read(1), failed, old], &opts());
        assert_eq!(plan.ready_count(), 1);
        assert_eq!(plan.entries()[1].readiness(), Readiness::ReadFailed);
        assert_eq!(
            plan.entries()[1].read_error(),
            Some(&FailureReason::ConnectTimeout)
        );
        assert!(plan.entries()[1].new_settings().is_none());
        assert_eq!(plan.entries()[2].readiness(), Readiness::ReadFailed);
    }

    #[test]
    fn duplicate_new_ip_rejects_both_tallies() {
        // 같은 번호의 탈리 두 대 → 같은 새 주소.
        let mut second = tally(3);
        second.tally_name = "tally-03b".into();
        let second_read = TallyRead::new(
            MoveTarget {
                address: ip("192.168.0.60"),
                expected_tally_no: Some(3),
            },
            Ok(page(second)),
        );
        let plan = MovePlan::for_move(
            &sample_profile(),
            vec![read(3), second_read, read(1)],
            &opts(),
        );
        assert_eq!(plan.ready_count(), 1);
        for index in [0, 1] {
            let entry = &plan.entries()[index];
            assert_eq!(entry.readiness(), Readiness::Rejected);
            assert_eq!(error_rules(entry), vec![Rule::N6]);
            // 번호 중복 자체는 경고.
            assert!(entry
                .violations()
                .iter()
                .any(|v| v.rule == Rule::T2 && v.severity == Severity::Warning));
        }
        assert_eq!(plan.entries()[2].readiness(), Readiness::Ready);
    }

    #[test]
    fn duplicate_target_address_rejects_both() {
        let plan = MovePlan::for_move(&sample_profile(), vec![read(1), read(1)], &opts());
        assert_eq!(plan.ready_count(), 0);
        assert!(error_rules(&plan.entries()[0]).contains(&Rule::Target));
        assert!(error_rules(&plan.entries()[1]).contains(&Rule::Target));
    }

    #[test]
    fn reserved_addresses_are_rejected() {
        let profile = sample_profile();
        let inputs = vec![PlanInput {
            read: read(3),
            desired: DesiredSource::Profile(&profile),
        }];
        let plan = build(
            PlanKind::Recovery,
            "렉케이스".into(),
            inputs,
            &opts(),
            &[ip("192.168.50.53")],
        );
        assert_eq!(error_rules(&plan.entries()[0]), vec![Rule::N6]);
    }

    #[test]
    fn new_ip_occupied_by_another_target_on_the_same_wifi_is_rejected() {
        // 같은 와이파이 안에서 번호표만 바꾸는 경우: 1번의 새 주소가 2번의 현재 주소.
        let mut profile = sample_profile();
        profile.wifi_ssid = "VisionHall-AP".into();
        profile.relay_ip = ip("192.168.0.10");
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.0.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![
                    TallyIpEntry {
                        tally_no: 1,
                        ip: ip("192.168.0.52"),
                    },
                    TallyIpEntry {
                        tally_no: 2,
                        ip: ip("192.168.0.70"),
                    },
                ],
            },
        };
        let plan = MovePlan::for_move(&profile, vec![read(1), read(2)], &opts());
        assert_eq!(error_rules(&plan.entries()[0]), vec![Rule::N6]);
        assert_eq!(plan.entries()[1].readiness(), Readiness::Ready);

        // 다른 와이파이로 가는 것이면 같은 숫자여도 충돌이 아니다.
        profile.wifi_ssid = "RackCase-AP".into();
        let plan = MovePlan::for_move(&profile, vec![read(1), read(2)], &opts());
        assert_eq!(plan.ready_count(), 2);
    }

    /// 같은 와이파이 안에서 1번의 새 주소가 2번의 현재 주소(192.168.0.52)가 되는 프로필.
    fn renumbering_profile() -> SiteProfile {
        let mut profile = sample_profile();
        profile.wifi_ssid = "VisionHall-AP".into();
        profile.relay_ip = ip("192.168.0.10");
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.0.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![
                    TallyIpEntry {
                        tally_no: 1,
                        ip: ip("192.168.0.52"),
                    },
                    TallyIpEntry {
                        tally_no: 2,
                        ip: ip("192.168.0.70"),
                    },
                ],
            },
        };
        profile
    }

    #[test]
    fn new_ip_held_by_a_target_that_could_not_be_read_is_rejected() {
        // 2번(192.168.0.52)을 읽지 못했다: 꺼졌거나, 응답이 없거나, 옛 펌웨어다.
        // 그 주소가 비었다고 가정하면 1번을 그 자리에 보내 IP 충돌을 만들 수 있다.
        for reason in [
            FailureReason::ResponseTimeout,
            FailureReason::ConnectTimeout,
            PageError::UnsupportedFirmware {
                family: FirmwareFamily::V3_1,
            }
            .into(),
        ] {
            let unreadable = TallyRead::new(
                MoveTarget {
                    address: ip("192.168.0.52"),
                    expected_tally_no: Some(2),
                },
                Err(reason.clone()),
            );
            let plan =
                MovePlan::for_move(&renumbering_profile(), vec![read(1), unreadable], &opts());
            assert_eq!(plan.ready_count(), 0, "{reason:?}");
            assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
            assert_eq!(error_rules(&plan.entries()[0]), vec![Rule::N6]);
            assert_eq!(plan.entries()[1].readiness(), Readiness::ReadFailed);
        }

        // 다른 와이파이로 옮기는 프로필이어도, 읽지 못한 탈리가 어느 와이파이에 있는지는 모른다.
        let mut profile = renumbering_profile();
        profile.wifi_ssid = "RackCase-AP".into();
        let unreadable = TallyRead::new(
            MoveTarget {
                address: ip("192.168.0.52"),
                expected_tally_no: Some(2),
            },
            Err(FailureReason::ConnectTimeout),
        );
        let plan = MovePlan::for_move(&profile, vec![read(1), unreadable], &opts());
        assert_eq!(error_rules(&plan.entries()[0]), vec![Rule::N6]);

        // 겹치지 않는 주소로 가는 탈리는 읽기 실패한 다른 대상 때문에 막히지 않는다.
        let unreadable = TallyRead::new(
            MoveTarget {
                address: ip("192.168.0.59"),
                expected_tally_no: Some(9),
            },
            Err(FailureReason::ConnectTimeout),
        );
        let plan = MovePlan::for_move(&renumbering_profile(), vec![read(1), unreadable], &opts());
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
    }

    #[test]
    fn ambiguous_address_table_is_rejected_in_the_plan() {
        // 표에 1번이 두 줄: 어느 주소를 쓸지 알 수 없다. 첫 줄을 고르지 않는다.
        let mut profile = sample_profile();
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.50.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![
                    TallyIpEntry {
                        tally_no: 1,
                        ip: ip("192.168.50.51"),
                    },
                    TallyIpEntry {
                        tally_no: 1,
                        ip: ip("192.168.50.61"),
                    },
                    TallyIpEntry {
                        tally_no: 2,
                        ip: ip("192.168.50.52"),
                    },
                    // 3번과 4번이 같은 주소.
                    TallyIpEntry {
                        tally_no: 3,
                        ip: ip("192.168.50.70"),
                    },
                    TallyIpEntry {
                        tally_no: 4,
                        ip: ip("192.168.50.70"),
                    },
                ],
            },
        };
        let plan = MovePlan::for_move(&profile, vec![read(1), read(2), read(3)], &opts());
        assert_eq!(plan.entries()[0].readiness(), Readiness::Rejected);
        assert_eq!(error_rules(&plan.entries()[0]), vec![Rule::IpRule]);
        assert!(plan.entries()[0].new_settings().is_none());
        // 모호하지 않은 번호는 그대로 된다.
        assert_eq!(plan.entries()[1].readiness(), Readiness::Ready);
        // 4번이 대상에 없어도, 3번의 주소가 표에서 다른 번호와 겹치면 보내지 않는다.
        assert_eq!(plan.entries()[2].readiness(), Readiness::Rejected);
        assert_eq!(error_rules(&plan.entries()[2]), vec![Rule::N6]);
    }

    #[test]
    fn tally_without_address_in_table_is_rejected() {
        let mut profile = sample_profile();
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.50.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![TallyIpEntry {
                    tally_no: 1,
                    ip: ip("192.168.50.61"),
                }],
            },
        };
        let plan = MovePlan::for_move(&profile, vec![read(1), read(2)], &opts());
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        assert_eq!(plan.entries()[1].readiness(), Readiness::Rejected);
        assert_eq!(error_rules(&plan.entries()[1]), vec![Rule::IpRule]);
        assert!(plan.entries()[1].new_settings().is_none());
    }

    #[test]
    fn fresh_chip_values_are_rejected_not_echoed() {
        // 새 칩: 번호 256, LED 모드 255 등(명세 §4.2).
        let mut settings = tally(1);
        settings.tally_no = 256;
        settings.mode_led1 = 255;
        let read = TallyRead::new(
            MoveTarget {
                address: ip("192.168.4.1"),
                expected_tally_no: None,
            },
            Ok(page(settings)),
        );
        let plan = MovePlan::for_move(&sample_profile(), vec![read], &opts());
        let rules = error_rules(&plan.entries()[0]);
        assert!(rules.contains(&Rule::T1));
        assert!(rules.contains(&Rule::T3));
        assert_eq!(plan.ready_count(), 0);
    }

    #[test]
    fn sequential_rule_running_out_of_the_subnet_is_rejected() {
        let mut profile = sample_profile();
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.50.1"),
            tally_ips: TallyIpRule::Sequential {
                first_ip: ip("192.168.50.253"),
            },
        };
        // 3번 → 192.168.50.255 (브로드캐스트), 4번 → 192.168.51.0 (다른 서브넷).
        let plan = MovePlan::for_move(&profile, vec![read(2), read(3), read(4)], &opts());
        assert_eq!(plan.entries()[0].readiness(), Readiness::Ready);
        assert!(error_rules(&plan.entries()[1]).contains(&Rule::N4));
        assert!(error_rules(&plan.entries()[2]).contains(&Rule::N4));
    }

    #[test]
    fn dhcp_profile_turns_static_off_and_lists_the_change() {
        let mut profile = sample_profile();
        profile.addressing = Addressing::Dhcp;
        let plan = MovePlan::for_move(&profile, vec![read(1)], &opts());
        let entry = &plan.entries()[0];
        assert_eq!(entry.readiness(), Readiness::Ready);
        assert_eq!(entry.new_ip(), None);
        assert!(!entry.new_settings().unwrap().static_ip);
        let changed: Vec<&str> = entry.changes().iter().map(|c| c.field).collect();
        assert_eq!(changed, vec!["ssid", "pwd", "staticIP", "aIP"]);
    }

    #[test]
    fn warnings_do_not_block() {
        let mut settings = tally(1);
        settings.tally_name = "Tally Light 1".into();
        let read = TallyRead::new(
            MoveTarget {
                address: settings.tally_ip,
                expected_tally_no: Some(1),
            },
            Ok(page(settings)),
        );
        let plan = MovePlan::for_move(&sample_profile(), vec![read], &opts());
        let entry = &plan.entries()[0];
        assert_eq!(entry.readiness(), Readiness::Ready);
        assert_eq!(entry.violations().len(), 1);
        assert_eq!(entry.violations()[0].severity, Severity::Warning);
    }
}
