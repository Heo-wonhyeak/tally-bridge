//! 이 PC로 연결: 같은 와이파이에 붙어 있지만 **예전 중계기 주소**(D1 중계기나 이전 프로그램 PC)를
//! ATEM switcher IP로 보고 있는 탈리를 이 PC로 돌린다.
//!
//! 바꾸는 것은 `aIP`(중계 PC 주소) **하나뿐**이다. 와이파이 이름·비밀번호·고정 IP·마스크·게이트웨이·
//! 이름·번호·LED 설정은 설정 페이지에서 읽은 값을 그대로 다시 보낸다(전체 필드 전송 규칙은 같다).
//! 비밀번호는 탈리가 와이파이에 접속해 있을 때 설정 페이지에 보이는 값을 쓴다. 보이지 않으면
//! 보내지 않는다(빈 `pwd`는 열린 네트워크로 저장된다, 명세 §3.3).
//!
//! 새 중계 PC 주소는 탈리와 **같은 네트워크**(탈리가 보고한 실제 주소·마스크 기준)에 있어야 한다.
//! 다른 네트워크의 주소를 넣으면 탈리가 그 PC를 찾지 못해 분홍 LED에 머문다.

use std::net::Ipv4Addr;

use crate::html::TallyStatus;
use crate::settings::{field, DesiredAddressing, DesiredNetwork, TallySettings, WifiAuth};
use crate::validate::{
    mask_prefix_len, validate_relay, validate_settings, Rule, ValidationOptions, Violation,
};

/// 읽은 설정에서 `aIP`만 바꾼 새 설정. 비밀번호는 읽은 값(없으면 없음)이다.
pub(crate) fn relink_settings(current: &TallySettings, relay_ip: Ipv4Addr) -> TallySettings {
    current.with_network(&relink_desired(current, relay_ip))
}

/// 읽은 설정을 그대로 두고 중계 PC 주소만 바꾸는 네트워크 설정.
pub(crate) fn relink_desired(current: &TallySettings, relay_ip: Ipv4Addr) -> DesiredNetwork {
    DesiredNetwork {
        wifi_ssid: current.wifi_ssid.clone(),
        wifi_auth: match &current.wifi_password {
            Some(password) => WifiAuth::Password(password.clone()),
            None => WifiAuth::Missing,
        },
        addressing: if current.static_ip {
            DesiredAddressing::Static {
                ip: current.tally_ip,
                subnet_mask: current.subnet_mask,
                gateway: current.gateway,
            }
        } else {
            DesiredAddressing::Dhcp
        },
        relay_ip,
    }
}

/// 탈리가 실제로 쓰는 주소와 마스크. 상태표 값을 먼저 쓰고, 없으면 고정 IP 설정값을 쓴다.
fn actual_network(current: &TallySettings, status: &TallyStatus) -> Option<(Ipv4Addr, Ipv4Addr)> {
    match (status.ip, status.subnet_mask) {
        (Some(ip), Some(mask)) => Some((ip, mask)),
        _ if current.static_ip => Some((current.tally_ip, current.subnet_mask)),
        _ => None,
    }
}

/// `relay`가 탈리와 같은 네트워크에 있는지 본다. 문제가 있으면 오류를 돌려준다.
pub fn relay_subnet_violation(
    current: &TallySettings,
    status: &TallyStatus,
    relay: Ipv4Addr,
) -> Option<Violation> {
    let Some((ip, mask)) = actual_network(current, status) else {
        return Some(Violation::error(
            Rule::N5,
            Some("aIP"),
            "탈리의 실제 주소와 서브넷 마스크를 설정 페이지에서 읽지 못해, 이 PC 주소가 탈리와 같은 네트워크인지 확인할 수 없습니다. 보내지 않습니다.",
        ));
    };
    let Some(prefix) = mask_prefix_len(mask).filter(|prefix| (1..=31).contains(prefix)) else {
        return Some(Violation::error(
            Rule::N5,
            Some("aIP"),
            format!("탈리가 보고한 서브넷 마스크 {mask} 을(를) 쓸 수 없어 같은 네트워크인지 확인할 수 없습니다."),
        ));
    };
    let bits = u32::MAX << (32 - u32::from(prefix));
    if u32::from(ip) & bits != u32::from(relay) & bits {
        return Some(Violation::error(
            Rule::N5,
            Some("aIP"),
            format!(
                "이 PC 주소 {relay} 이(가) 탈리({ip}/{prefix})와 같은 네트워크가 아닙니다. 탈리와 같은 네트워크에 연결된 이 PC 주소를 고르세요."
            ),
        ));
    }
    None
}

/// 이 PC로 연결 계획의 검사. `validate_settings`(전체 필드)에 더해 이 작업만의 규칙을 본다.
pub(crate) fn relink_violations(
    current: &TallySettings,
    new: &TallySettings,
    status: &TallyStatus,
    check_subnet: bool,
    options: &ValidationOptions,
) -> Vec<Violation> {
    let auth = match &new.wifi_password {
        Some(password) => WifiAuth::Password(password.clone()),
        None => WifiAuth::Missing,
    };
    let mut out: Vec<Violation> = validate_settings(new, &auth, options)
        .into_iter()
        .map(|violation| {
            // 비밀번호가 없는 이유를 이 작업에 맞게 설명한다.
            if violation.rule == Rule::W1 && matches!(auth, WifiAuth::Missing) {
                Violation::error(
                    Rule::W1,
                    Some(field::PASSWORD),
                    "탈리 설정 페이지에서 와이파이 비밀번호를 읽지 못했습니다. 비밀번호 없이 보내면 열린 네트워크로 저장되므로 보내지 않습니다. 브라우저로 탈리 설정 페이지를 열어 비밀번호 칸에 와이파이 비밀번호를 직접 넣고 ATEM switcher IP를 바꿔 저장하세요(도움말 '우회 방법').",
                )
            } else {
                violation
            }
        })
        .collect();
    if !check_subnet {
        // 되돌리기: 그 탈리가 쓰던 원래 중계 PC 주소를 그대로 돌린다. 원래 주소가 다른 네트워크였어도
        // 막지 않도록 공통 검사의 중계 PC 서브넷·게이트웨이 비교(aIP의 N5·N6)를 빼고, 장비에 줄 수 있는
        // 주소인지(0.x·127.x·224~255.x 금지)만 다시 본다.
        out.retain(|violation| {
            !(matches!(violation.rule, Rule::N5 | Rule::N6) && violation.field == Some("aIP"))
        });
        out.extend(validate_relay(new.relay_ip, None, options));
    }
    if current.relay_ip == new.relay_ip {
        out.push(Violation::error(
            Rule::Target,
            Some("aIP"),
            format!(
                "이 탈리는 이미 {} 을(를) ATEM switcher IP로 쓰고 있어 바꿀 것이 없습니다. 대상에서 빼세요.",
                new.relay_ip
            ),
        ));
    }
    let subnet_reported = out
        .iter()
        .any(|violation| violation.rule == Rule::N5 && violation.is_error());
    if check_subnet && !subnet_reported {
        out.extend(relay_subnet_violation(current, status, new.relay_ip));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::settings::sample_settings;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    #[test]
    fn only_relay_changes() {
        let current = sample_settings();
        let new = relink_settings(&current, ip("192.168.0.20"));
        let mut expected = current.clone();
        expected.relay_ip = ip("192.168.0.20");
        // 비밀번호까지 포함해 aIP 말고는 모두 같다.
        assert_eq!(new, expected);
        assert_eq!(new.wifi_password, current.wifi_password);
    }

    #[test]
    fn dhcp_tally_keeps_dhcp_and_old_ip_values() {
        let mut current = sample_settings();
        current.static_ip = false;
        let new = relink_settings(&current, ip("192.168.0.20"));
        assert!(!new.static_ip);
        assert_eq!(new.tally_ip, current.tally_ip);
        assert_eq!(new.subnet_mask, current.subnet_mask);
    }

    #[test]
    fn relay_in_another_subnet_is_rejected() {
        let current = sample_settings();
        let status = TallyStatus {
            ip: Some(ip("192.168.0.53")),
            subnet_mask: Some(ip("255.255.255.0")),
            ..TallyStatus::default()
        };
        assert!(relay_subnet_violation(&current, &status, ip("192.168.0.20")).is_none());
        let violation = relay_subnet_violation(&current, &status, ip("10.10.0.7")).unwrap();
        assert!(violation.is_error());
        assert_eq!(violation.rule, Rule::N5);
        assert!(violation.message.contains("같은 네트워크가 아닙니다"));
    }

    #[test]
    fn dhcp_tally_without_status_cannot_be_checked() {
        let mut current = sample_settings();
        current.static_ip = false;
        let violation =
            relay_subnet_violation(&current, &TallyStatus::default(), ip("192.168.0.20")).unwrap();
        assert!(violation.is_error());
        // 상태표에 실제 주소가 있으면 그것으로 본다.
        let status = TallyStatus {
            ip: Some(ip("192.168.7.40")),
            subnet_mask: Some(ip("255.255.255.0")),
            ..TallyStatus::default()
        };
        assert!(relay_subnet_violation(&current, &status, ip("192.168.7.2")).is_none());
        assert!(relay_subnet_violation(&current, &status, ip("192.168.0.20")).is_some());
    }

    #[test]
    fn missing_password_blocks_with_a_relink_message() {
        let mut current = sample_settings();
        current.wifi_password = None;
        let new = relink_settings(&current, ip("192.168.0.20"));
        let violations = relink_violations(
            &current,
            &new,
            &TallyStatus::default(),
            true,
            &ValidationOptions::default(),
        );
        let w1: Vec<&Violation> = violations.iter().filter(|v| v.rule == Rule::W1).collect();
        assert_eq!(w1.len(), 1);
        assert!(w1[0].is_error());
        assert!(w1[0].message.contains("읽지 못했습니다"));
    }

    #[test]
    fn revert_keeps_an_original_relay_in_another_subnet_but_new_relink_does_not() {
        // 192.168.0.53/24 탈리의 원래 aIP가 다른 네트워크(10.0.0.10)였던 경우.
        let mut current = sample_settings();
        current.relay_ip = ip("192.168.0.20");
        let back = relink_settings(&current, ip("10.0.0.10"));
        let status = TallyStatus::default();
        let options = ValidationOptions::default();
        // 되돌리기(check_subnet = false): 막지 않는다.
        let revert = relink_violations(&current, &back, &status, false, &options);
        assert!(revert.iter().all(|v| !v.is_error()), "{revert:?}");
        // 새로 연결(check_subnet = true): 다른 네트워크라 막는다.
        let relink = relink_violations(&current, &back, &status, true, &options);
        assert!(
            relink.iter().any(|v| v.rule == Rule::N5 && v.is_error()),
            "{relink:?}"
        );
        // 되돌리기여도 장비에 줄 수 없는 주소는 막는다.
        let bad = relink_settings(&current, ip("127.0.0.1"));
        let revert = relink_violations(&current, &bad, &status, false, &options);
        assert!(
            revert.iter().any(|v| v.rule == Rule::N5 && v.is_error()),
            "{revert:?}"
        );
    }

    #[test]
    fn already_pointing_here_is_rejected() {
        let current = sample_settings();
        let new = relink_settings(&current, current.relay_ip);
        let violations = relink_violations(
            &current,
            &new,
            &TallyStatus::default(),
            true,
            &ValidationOptions::default(),
        );
        assert!(violations
            .iter()
            .any(|v| v.rule == Rule::Target && v.is_error()));
    }

    #[test]
    fn static_subnet_mismatch_is_reported_once() {
        let current = sample_settings();
        let new = relink_settings(&current, ip("10.0.0.20"));
        let status = TallyStatus {
            ip: Some(ip("192.168.0.53")),
            subnet_mask: Some(ip("255.255.255.0")),
            ..TallyStatus::default()
        };
        let violations =
            relink_violations(&current, &new, &status, true, &ValidationOptions::default());
        assert_eq!(
            violations.iter().filter(|v| v.rule == Rule::N5).count(),
            1,
            "{violations:?}"
        );
        // 비밀번호가 있으면 W1은 없다.
        assert!(violations.iter().all(|v| v.rule != Rule::W1));
    }
}
