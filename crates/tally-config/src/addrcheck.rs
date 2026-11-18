//! 새 주소를 다른 기기가 이미 쓰고 있는지 확인한다.
//!
//! 이 크레이트는 대상 탈리끼리의 주소 중복만 알 수 있다(명세 U12). 대상 밖 기기(공유기가 나눠 준
//! 주소를 받은 노트북, 다른 고정 IP 장비)와의 충돌은 두 가지로 막는다.
//!
//! 1. **저장된 주소 점검**([`crate::profile::AddressCheck`]): 각 장소의 PC가 자기 장소의 탈리 주소를
//!    점검해 장소 프로필에 저장한다. 다른 장소로 옮길 때(출발 PC는 도착 네트워크를 볼 수 없다)
//!    그 결과로 미리보기를 막거나 경고한다.
//! 2. **보내기 직전 확인**([`AddressProber`]): 같은 네트워크 안에서 주소를 바꿀 때(같은 와이파이로
//!    다시 쓰기, 복구 모드) 미리보기를 만들 때와 보내기 직전에 새 주소를 직접 확인한다.
//!
//! 실제 확인 방법(핑·ARP)은 이 크레이트 밖(엔진)에 있다. 이 크레이트는 결과만 받아 검증 위반으로
//! 바꾼다. 확인은 위반을 **더할 뿐** 없애지 않는다. 검증을 통과한 항목만 전송된다는 약속은 그대로다.

use std::future::Future;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::plan::{PlanEntry, PlanKind};
use crate::profile::AddressCheck;
use crate::settings::TallySettings;
use crate::validate::{Rule, Violation};

/// 주소 하나를 확인한 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AddressProbe {
    /// 응답하는 기기가 없다(꺼진 기기·응답을 막은 기기는 알 수 없다).
    Free,
    /// 기기가 응답했다.
    InUse {
        /// 응답한 기기의 기기 번호(MAC). 모르면 `None`.
        mac: Option<String>,
    },
    /// 응답은 없지만 최근에 이 주소를 쓴 기기의 기록(ARP)이 있다.
    Recorded {
        /// 기록에 있는 기기 번호(MAC).
        mac: String,
    },
    /// 확인하지 못했다(이 PC가 그 네트워크에 없음, 확인 도구를 쓸 수 없음 등).
    NotChecked {
        /// 사용자에게 보여 줄 이유.
        reason: String,
    },
}

/// 주소 하나를 확인하는 함수. 보통 엔진의 핑·ARP 확인을 감싼다.
pub type AddressProber =
    Arc<dyn Fn(Ipv4Addr) -> Pin<Box<dyn Future<Output = AddressProbe> + Send>> + Send + Sync>;

/// 저장된 주소 점검 결과로 미리보기 위반을 만든다(장소 프로필로 만드는 계획에만 쓴다).
///
/// - 점검에서 "다른 기기가 사용 중"으로 나온 주소면 오류(번호가 다른 탈리가 쓰고 있던 경우 포함).
/// - `warn_unchecked`가 켜져 있고, 다른 네트워크로 옮기거나 복구 모드인데 이 주소를 점검한 적이
///   없으면 경고(같은 네트워크 안이면 보내기 직전 확인이 대신한다).
///
/// `check`는 지금 네트워크의 점검만 넘긴다([`crate::SiteProfile::valid_address_check`]). `stale`은
/// 점검 결과가 있었지만 그 뒤 장소의 네트워크 설정이 바뀌어 버린 경우다(경고 문구가 달라진다).
pub(crate) fn stored_check_violations(
    kind: PlanKind,
    check: Option<&AddressCheck>,
    stale: bool,
    current: &TallySettings,
    new: &TallySettings,
    warn_unchecked: bool,
) -> Vec<Violation> {
    if !new.static_ip {
        return Vec::new();
    }
    let ip = new.tally_ip;
    if let Some(found) = check.and_then(|check| check.in_use(ip)) {
        let device = match found.describe() {
            text if text.is_empty() => String::new(),
            text => format!("({text})"),
        };
        return vec![Violation::error(
            Rule::AddrInUse,
            Some("tIP"),
            format!(
                "새 주소 {ip} 을(를) 그 장소의 다른 기기{device}가 쓰고 있습니다(주소 점검 결과). 그 기기의 주소를 바꾸거나 프로필의 탈리 주소를 옮긴 뒤 다시 점검하세요."
            ),
        )];
    }
    let other_network = kind == PlanKind::Recovery || current.wifi_ssid != new.wifi_ssid;
    if warn_unchecked && other_network && !check.is_some_and(|check| check.covers(ip)) {
        if stale {
            return vec![Violation::warning(
                Rule::AddrCheck,
                Some("tIP"),
                format!(
                    "새 주소 {ip}: 주소 점검을 한 뒤 장소의 와이파이 이름·중계 PC·주소 규칙이 바뀌어 예전 점검 결과를 쓰지 않습니다. 그 장소의 PC에서 '이 장소에서 주소 점검'을 다시 하세요."
                ),
            )];
        }
        return vec![Violation::warning(
            Rule::AddrCheck,
            Some("tIP"),
            format!(
                "새 주소 {ip} 을(를) 그 장소의 다른 기기가 쓰는지 확인하지 않았습니다. 그 장소의 PC에서 '이 장소에서 주소 점검'을 하고 프로필을 다시 가져오면 확인할 수 있습니다."
            ),
        )];
    }
    Vec::new()
}

/// 보내기 직전 확인을 할 항목이면 새 주소를 돌려준다.
///
/// 같은 네트워크 안에서(복구 모드이거나 와이파이 이름이 그대로) 고정 IP가 바뀌는 경우만이다.
/// 다른 네트워크로 옮길 때 이 PC에서 새 주소를 확인하면, 이 PC가 있는 네트워크의 엉뚱한 기기를
/// 보게 된다.
pub(crate) fn live_check_target(kind: PlanKind, entry: &PlanEntry) -> Option<Ipv4Addr> {
    let current = entry.current.as_ref()?;
    let new = entry.new.as_ref().filter(|new| new.static_ip)?;
    let same_network = kind == PlanKind::Recovery || current.wifi_ssid == new.wifi_ssid;
    (same_network && new.tally_ip != entry.address).then_some(new.tally_ip)
}

/// 보내기 직전 확인 결과를 위반으로 바꾼다.
///
/// `own`은 탈리의 지금 주소를 확인한 결과다(응답한 기기가 그 탈리 자신인지 기기 번호로 가린다).
pub(crate) fn live_violation(
    ip: Ipv4Addr,
    probe: &AddressProbe,
    own: Option<&AddressProbe>,
) -> Option<Violation> {
    let own_mac = match own {
        Some(AddressProbe::InUse { mac: Some(mac) }) => Some(mac.as_str()),
        _ => None,
    };
    match probe {
        AddressProbe::Free => None,
        AddressProbe::InUse { mac } => {
            if mac.is_some() && mac.as_deref() == own_mac {
                // 응답한 기기가 그 탈리 자신이다.
                return None;
            }
            let device = mac
                .as_deref()
                .map(|mac| format!("(기기 번호 {mac})"))
                .unwrap_or_default();
            Some(Violation::error(
                Rule::AddrInUse,
                Some("tIP"),
                format!(
                    "새 주소 {ip} 에서 이 탈리가 아닌 기기{device}가 응답했습니다. 그 주소로는 보내지 않습니다. 그 기기의 주소를 바꾸거나 프로필의 탈리 주소를 옮기세요."
                ),
            ))
        }
        AddressProbe::Recorded { mac } => Some(Violation::warning(
            Rule::AddrCheck,
            Some("tIP"),
            format!(
                "새 주소 {ip} 은(는) 응답이 없지만 최근에 다른 기기(기기 번호 {mac})가 쓴 기록이 있습니다. 응답을 막아 둔 기기일 수 있으니 확인하세요."
            ),
        )),
        AddressProbe::NotChecked { reason } => Some(Violation::warning(
            Rule::AddrCheck,
            Some("tIP"),
            format!("새 주소 {ip} 을(를) 다른 기기가 쓰는지 확인하지 못했습니다: {reason}"),
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::profile::AddressInUse;
    use crate::settings::sample_settings;
    use crate::validate::Severity;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn moved(ssid: &str, new_ip: &str) -> (TallySettings, TallySettings) {
        let current = sample_settings();
        let mut new = current.clone();
        new.wifi_ssid = ssid.to_string();
        new.static_ip = true;
        new.tally_ip = ip(new_ip);
        (current, new)
    }

    fn check(checked: &[&str], in_use: &[&str]) -> AddressCheck {
        AddressCheck {
            checked_unix_ms: 1,
            checked: checked.iter().map(|text| ip(text)).collect(),
            in_use: in_use
                .iter()
                .map(|text| AddressInUse {
                    ip: ip(text),
                    mac: Some("a4:83:e7:2c:10:9f".into()),
                    tally_no: None,
                })
                .collect(),
            network: None,
        }
    }

    #[test]
    fn stored_check_blocks_addresses_in_use() {
        let (current, new) = moved("RackCase-AP", "192.168.50.53");
        let found = check(&["192.168.50.53"], &["192.168.50.53"]);
        let violations =
            stored_check_violations(PlanKind::Move, Some(&found), false, &current, &new, true);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, Rule::AddrInUse);
        assert!(violations[0].is_error());
        assert!(violations[0].message.contains("a4:83:e7:2c:10:9f"));
    }

    #[test]
    fn address_held_by_a_tally_with_another_number_is_an_error() {
        let (current, new) = moved("RackCase-AP", "192.168.50.51");
        let mut found = check(&["192.168.50.51"], &[]);
        found.in_use.push(AddressInUse {
            ip: ip("192.168.50.51"),
            mac: None,
            tally_no: Some(2),
        });
        let violations =
            stored_check_violations(PlanKind::Move, Some(&found), false, &current, &new, true);
        assert_eq!(violations.len(), 1);
        assert!(violations[0].is_error());
        assert!(
            violations[0].message.contains("탈리 2번"),
            "{}",
            violations[0].message
        );
    }

    #[test]
    fn stale_check_warns_that_it_must_be_redone() {
        let (current, new) = moved("RackCase-AP", "192.168.50.53");
        let violations = stored_check_violations(PlanKind::Move, None, true, &current, &new, true);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, Rule::AddrCheck);
        assert!(!violations[0].is_error());
        assert!(violations[0].message.contains("다시 하세요"));
    }

    #[test]
    fn missing_stored_check_is_a_warning_only_across_networks() {
        let (current, new) = moved("RackCase-AP", "192.168.50.53");
        let violations = stored_check_violations(PlanKind::Move, None, false, &current, &new, true);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, Rule::AddrCheck);
        assert_eq!(violations[0].severity, Severity::Warning);

        // 점검은 했지만 이 주소는 범위 밖이었다: 역시 경고.
        let other = check(&["192.168.50.51"], &[]);
        assert_eq!(
            stored_check_violations(PlanKind::Move, Some(&other), false, &current, &new, true)[0]
                .rule,
            Rule::AddrCheck
        );
        // 점검했고 비어 있었다: 아무것도 없다.
        let clean = check(&["192.168.50.53"], &[]);
        assert!(
            stored_check_violations(PlanKind::Move, Some(&clean), false, &current, &new, true)
                .is_empty()
        );

        // 같은 와이파이 안이면 보내기 직전 확인이 대신하므로 경고하지 않는다.
        let (current, new) = moved(&sample_settings().wifi_ssid, "192.168.0.80");
        assert!(
            stored_check_violations(PlanKind::Move, None, false, &current, &new, true).is_empty()
        );
        // 복구 모드는 같은 와이파이 이름이어도 경고한다(PC가 설정 AP에 붙어 있다).
        assert_eq!(
            stored_check_violations(PlanKind::Recovery, None, false, &current, &new, true).len(),
            1
        );
        // 옵션을 끄면(기본) 점검 기록이 없다는 경고는 붙이지 않는다.
        let (current, new) = moved("RackCase-AP", "192.168.50.53");
        assert!(
            stored_check_violations(PlanKind::Move, None, false, &current, &new, false).is_empty()
        );
        // DHCP로 보내면 확인할 주소가 없다.
        let mut dhcp = new.clone();
        dhcp.static_ip = false;
        assert!(
            stored_check_violations(PlanKind::Recovery, None, false, &current, &dhcp, true)
                .is_empty()
        );
    }

    #[test]
    fn live_results_become_errors_or_warnings() {
        let new_ip = ip("192.168.0.80");
        assert_eq!(live_violation(new_ip, &AddressProbe::Free, None), None);

        let other = AddressProbe::InUse {
            mac: Some("aa:aa:aa:aa:aa:aa".into()),
        };
        let violation = live_violation(new_ip, &other, None).unwrap();
        assert_eq!(violation.rule, Rule::AddrInUse);
        assert!(violation.is_error());

        // 응답한 기기가 탈리 자신(지금 주소와 같은 기기 번호)이면 문제없다.
        let own = AddressProbe::InUse {
            mac: Some("aa:aa:aa:aa:aa:aa".into()),
        };
        assert_eq!(live_violation(new_ip, &other, Some(&own)), None);
        // 기기 번호를 모르면 자신인지 알 수 없으므로 막는다.
        let unknown = AddressProbe::InUse { mac: None };
        assert!(
            live_violation(new_ip, &unknown, Some(&AddressProbe::InUse { mac: None }))
                .unwrap()
                .is_error()
        );

        let recorded = AddressProbe::Recorded {
            mac: "bb:bb:bb:bb:bb:bb".into(),
        };
        assert_eq!(
            live_violation(new_ip, &recorded, None).unwrap().severity,
            Severity::Warning
        );
        let skipped = AddressProbe::NotChecked {
            reason: "이 PC가 그 네트워크에 없습니다".into(),
        };
        let warning = live_violation(new_ip, &skipped, None).unwrap();
        assert_eq!(warning.severity, Severity::Warning);
        assert!(warning.message.contains("그 네트워크에 없습니다"));
    }
}
