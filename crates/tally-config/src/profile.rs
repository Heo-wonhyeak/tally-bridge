//! 장소 프로필: 한 장소(비전홀, 렉케이스 등)에서 탈리가 써야 하는 네트워크 설정.
//!
//! 탈리는 설정을 1벌만 저장하므로(명세 §0-3) 장소별 설정은 이 프로그램이 들고 있다가
//! 옮길 때 통째로 다시 써 준다.
//!
//! 비밀번호는 `Serialize`에서 빠진다. 파일로 내보낼 때만 [`SiteProfile::export_json`]에서
//! 포함 여부를 고른다.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::secret::{self, Secret};
use crate::settings::{DesiredAddressing, DesiredNetwork, WifiAuth};
use crate::validate::{Rule, Violation};

/// 내보내기 파일의 형식 이름.
pub const PROFILE_FORMAT: &str = "tallybridge.site-profile";
/// 내보내기 파일의 형식 버전.
pub const PROFILE_VERSION: u32 = 1;

/// 장소 프로필.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteProfile {
    /// 장소 이름(예: "비전홀", "렉케이스").
    pub name: String,
    /// 와이파이 이름.
    pub wifi_ssid: String,
    /// 와이파이 비밀번호. 직렬화되지 않는다.
    #[serde(default, skip_serializing)]
    pub wifi_password: Option<Secret>,
    /// 비밀번호 없는 열린 네트워크인지. `true`일 때만 비밀번호 없이 전송한다.
    #[serde(default)]
    pub open_network: bool,
    /// 중계 PC(맥미니) 주소. 탈리의 ATEM IP(`aIP`)로 들어간다.
    pub relay_ip: Ipv4Addr,
    /// 탈리 주소를 정하는 방식.
    pub addressing: Addressing,
    /// 이 장소에서 한 주소 점검의 결과(탈리 주소를 다른 기기가 쓰고 있는지). 한 적이 없으면 `None`.
    ///
    /// 그 장소의 네트워크에 있는 PC만 점검할 수 있다. 내보내기 파일에 함께 들어가므로, 도착 장소의
    /// PC에서 점검한 프로필을 출발 장소에서 가져오면 보내기 전에 결과를 볼 수 있다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_check: Option<AddressCheck>,
}

/// 주소 점검 한 번의 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressCheck {
    /// 점검한 시각(유닉스 ms).
    pub checked_unix_ms: u64,
    /// 점검한 주소.
    pub checked: Vec<Ipv4Addr>,
    /// 그중 다른 기기(탈리가 아닌 기기, 또는 번호가 다른 탈리)가 쓰고 있던 주소.
    #[serde(default)]
    pub in_use: Vec<AddressInUse>,
    /// 점검한 네트워크(와이파이 이름·중계 PC·주소 규칙). 프로필의 이 값이 바뀌면 이 점검은 다른
    /// 네트워크의 결과이므로 쓰지 않는다([`SiteProfile::valid_address_check`]). 이 값이 없는 옛
    /// 형식의 점검도 어느 네트워크인지 알 수 없어 쓰지 않는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<CheckedNetwork>,
}

/// 주소 점검을 한 네트워크를 가리키는 값.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedNetwork {
    /// 와이파이 이름.
    pub wifi_ssid: String,
    /// 중계 PC 주소.
    pub relay_ip: Ipv4Addr,
    /// 탈리 주소 규칙.
    pub addressing: Addressing,
}

impl CheckedNetwork {
    /// 이 프로필의 지금 네트워크.
    pub fn of(profile: &SiteProfile) -> CheckedNetwork {
        CheckedNetwork {
            wifi_ssid: profile.wifi_ssid.clone(),
            relay_ip: profile.relay_ip,
            addressing: profile.addressing.clone(),
        }
    }
}

/// 다른 기기가 쓰고 있던 주소 하나.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressInUse {
    /// 주소.
    pub ip: Ipv4Addr,
    /// 그 기기의 기기 번호(MAC). 모르면 `None`.
    #[serde(default)]
    pub mac: Option<String>,
    /// 그 기기가 탈리였다면 그 탈리의 번호(프로필에서 이 주소를 쓰기로 한 번호와 다르다).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tally_no: Option<u8>,
}

impl AddressInUse {
    /// 화면에 보여 줄 기기 설명(예: "탈리 2번", "기기 번호 a4:…"). 모르면 빈 문자열.
    pub fn describe(&self) -> String {
        match (self.tally_no, self.mac.as_deref()) {
            (Some(no), _) => format!("탈리 {no}번"),
            (None, Some(mac)) => format!("기기 번호 {mac}"),
            (None, None) => String::new(),
        }
    }
}

impl AddressCheck {
    /// 이 주소가 점검에서 "다른 기기가 사용 중"으로 나왔으면 그 기록.
    pub fn in_use(&self, ip: Ipv4Addr) -> Option<&AddressInUse> {
        self.in_use.iter().find(|entry| entry.ip == ip)
    }

    /// 이 주소를 점검했는지.
    pub fn covers(&self, ip: Ipv4Addr) -> bool {
        self.checked.contains(&ip)
    }
}

/// 탈리 주소를 정하는 방식.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Addressing {
    /// 고정 IP.
    Static {
        /// 서브넷 마스크.
        subnet_mask: Ipv4Addr,
        /// 게이트웨이.
        gateway: Ipv4Addr,
        /// 탈리별 IP 규칙.
        tally_ips: TallyIpRule,
    },
    /// DHCP(공유기가 주소를 준다). 새 주소는 이 크레이트가 알 수 없다.
    Dhcp,
}

/// 탈리별 고정 IP 규칙.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum TallyIpRule {
    /// 1번 탈리의 주소를 정하고 번호만큼 이어 붙인다: N번 = `first_ip` + (N − 1).
    Sequential {
        /// 1번 탈리의 주소.
        first_ip: Ipv4Addr,
    },
    /// 번호별 주소를 직접 적은 표.
    Table {
        /// 번호 → 주소.
        entries: Vec<TallyIpEntry>,
    },
}

/// 주소 표의 한 줄.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TallyIpEntry {
    /// 탈리 번호(1부터).
    pub tally_no: u16,
    /// 그 탈리의 주소.
    pub ip: Ipv4Addr,
}

/// 내보낼 때 비밀번호를 넣을지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordExport {
    /// 비밀번호를 평문으로 넣는다. 파일을 받은 사람은 누구나 볼 수 있다.
    Include,
    /// 비밀번호를 뺀다. 가져온 쪽에서 다시 입력해야 한다.
    Omit,
}

/// 프로필 내보내기/가져오기 오류.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    /// JSON 형식이 틀렸다(틀린 IP 주소 포함).
    #[error("프로필 파일을 읽을 수 없습니다: {0}")]
    Json(String),
    /// 다른 종류의 파일이다.
    #[error("TallyBridge 장소 프로필 파일이 아닙니다.")]
    WrongFormat,
    /// 모르는 버전이다.
    #[error("프로필 파일 버전 {0} 은(는) 이 프로그램이 읽을 수 없습니다.")]
    UnsupportedVersion(u32),
}

#[derive(Deserialize)]
struct ImportFile {
    #[serde(default)]
    format: String,
    #[serde(default)]
    version: u32,
    profile: SiteProfile,
}

impl SiteProfile {
    /// 지금 네트워크에서 한 주소 점검 결과. 점검 뒤 와이파이 이름·중계 PC·주소 규칙이 바뀌었거나
    /// 어느 네트워크인지 모르는 옛 점검이면 `None`이다.
    pub fn valid_address_check(&self) -> Option<&AddressCheck> {
        self.address_check
            .as_ref()
            .filter(|check| check.network.as_ref() == Some(&CheckedNetwork::of(self)))
    }

    /// 점검 결과가 있지만 지금 네트워크의 것이 아닌지(화면에 "다시 점검" 안내를 띄울 때 쓴다).
    pub fn address_check_is_stale(&self) -> bool {
        self.address_check.is_some() && self.valid_address_check().is_none()
    }

    /// 보낼 와이파이 인증 정보.
    pub fn wifi_auth(&self) -> WifiAuth {
        match (&self.wifi_password, self.open_network) {
            (Some(secret), false) if !secret.is_empty() => WifiAuth::Password(secret.clone()),
            (None, true) => WifiAuth::Open,
            // 비밀번호가 없는데 열린 네트워크라고 하지도 않았거나, 둘이 모순되면 보내지 않는다.
            _ => WifiAuth::Missing,
        }
    }

    /// 이 번호의 탈리가 쓸 고정 IP. DHCP 프로필이거나, 규칙에 없거나, 표가 모호하면 `None`.
    pub fn tally_ip_for(&self, tally_no: u16) -> Option<Ipv4Addr> {
        let Addressing::Static { tally_ips, .. } = &self.addressing else {
            return None;
        };
        self.resolve_tally_ip(tally_ips, tally_no).ok()
    }

    /// 규칙에서 이 번호의 주소를 찾는다. 표가 모호하면 아무 줄이나 고르지 않고 오류를 낸다.
    fn resolve_tally_ip(
        &self,
        tally_ips: &TallyIpRule,
        tally_no: u16,
    ) -> Result<Ipv4Addr, Violation> {
        let missing = || {
            Violation::error(
                Rule::IpRule,
                Some("tIP"),
                format!(
                    "프로필 \"{}\"에 {tally_no}번 탈리의 주소가 없습니다.",
                    self.name
                ),
            )
        };
        match tally_ips {
            TallyIpRule::Sequential { first_ip } => tally_no
                .checked_sub(1)
                .and_then(|offset| u32::from(*first_ip).checked_add(u32::from(offset)))
                .map(Ipv4Addr::from)
                .ok_or_else(missing),
            TallyIpRule::Table { entries } => {
                let mut rows = entries.iter().filter(|entry| entry.tally_no == tally_no);
                let ip = rows.next().ok_or_else(missing)?.ip;
                if rows.next().is_some() {
                    return Err(Violation::error(
                        Rule::IpRule,
                        Some("tIP"),
                        format!(
                            "프로필 \"{}\"의 주소 표에 {tally_no}번이 여러 줄 있어 어느 주소를 쓸지 알 수 없습니다.",
                            self.name
                        ),
                    ));
                }
                if let Some(other) = entries
                    .iter()
                    .find(|entry| entry.ip == ip && entry.tally_no != tally_no)
                {
                    return Err(Violation::error(
                        Rule::N6,
                        Some("tIP"),
                        format!(
                            "프로필 \"{}\"의 주소 표에서 {ip} 이(가) {tally_no}번과 {}번에 함께 적혀 있습니다.",
                            self.name, other.tally_no
                        ),
                    ));
                }
                Ok(ip)
            }
        }
    }

    /// 이 번호의 탈리에 적용할 네트워크 설정을 계산한다.
    ///
    /// 주소 표가 모호하면(같은 번호가 여러 줄이거나, 이 번호의 주소가 다른 번호에도 적혀 있으면)
    /// 오류다. [`crate::validate::validate_profile`]을 거치지 않고 이동 계획을 만들어도 여기서 걸린다.
    pub fn desired_for(&self, tally_no: u16) -> Result<DesiredNetwork, Violation> {
        let addressing = match &self.addressing {
            Addressing::Dhcp => DesiredAddressing::Dhcp,
            Addressing::Static {
                subnet_mask,
                gateway,
                tally_ips,
            } => DesiredAddressing::Static {
                ip: self.resolve_tally_ip(tally_ips, tally_no)?,
                subnet_mask: *subnet_mask,
                gateway: *gateway,
            },
        };
        Ok(DesiredNetwork {
            wifi_ssid: self.wifi_ssid.clone(),
            wifi_auth: self.wifi_auth(),
            addressing,
            relay_ip: self.relay_ip,
        })
    }

    /// 파일로 내보낼 JSON을 만든다.
    pub fn export_json(&self, passwords: PasswordExport) -> Result<String, ProfileError> {
        let mut profile =
            serde_json::to_value(self).map_err(|e| ProfileError::Json(e.to_string()))?;
        if let (PasswordExport::Include, Some(password)) = (passwords, &self.wifi_password) {
            secret::insert_plain(&mut profile, "wifi_password", password);
        }
        let file = serde_json::json!({
            "format": PROFILE_FORMAT,
            "version": PROFILE_VERSION,
            "profile": profile,
        });
        serde_json::to_string_pretty(&file).map_err(|e| ProfileError::Json(e.to_string()))
    }

    /// 내보낸 JSON을 읽는다. 값이 안전한지는 [`crate::validate::validate_profile`]로 따로 확인한다.
    ///
    /// IP 주소는 옥텟 0~255의 10진수 네 개여야 한다(명세 N1). 아니면 여기서 오류다.
    pub fn import_json(text: &str) -> Result<SiteProfile, ProfileError> {
        let file: ImportFile =
            serde_json::from_str(text).map_err(|e| ProfileError::Json(e.to_string()))?;
        if file.format != PROFILE_FORMAT {
            return Err(ProfileError::WrongFormat);
        }
        if file.version != PROFILE_VERSION {
            return Err(ProfileError::UnsupportedVersion(file.version));
        }
        Ok(file.profile)
    }
}

#[cfg(test)]
pub(crate) fn sample_profile() -> SiteProfile {
    SiteProfile {
        name: "렉케이스".into(),
        wifi_ssid: "RackCase-AP".into(),
        wifi_password: Some(Secret::new("rack-pass-5678")),
        open_network: false,
        relay_ip: Ipv4Addr::new(192, 168, 50, 10),
        addressing: Addressing::Static {
            subnet_mask: Ipv4Addr::new(255, 255, 255, 0),
            gateway: Ipv4Addr::new(192, 168, 50, 1),
            tally_ips: TallyIpRule::Sequential {
                first_ip: Ipv4Addr::new(192, 168, 50, 51),
            },
        },
        address_check: None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::validate::{validate_profile, Severity, ValidationOptions};

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    #[test]
    fn sequential_rule_counts_from_first_ip() {
        let profile = sample_profile();
        assert_eq!(profile.tally_ip_for(1), Some(ip("192.168.50.51")));
        assert_eq!(profile.tally_ip_for(3), Some(ip("192.168.50.53")));
        assert_eq!(profile.tally_ip_for(40), Some(ip("192.168.50.90")));
        assert_eq!(profile.tally_ip_for(0), None);
    }

    #[test]
    fn sequential_rule_does_not_wrap_the_address_space() {
        let mut profile = sample_profile();
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("255.255.255.1"),
            tally_ips: TallyIpRule::Sequential {
                first_ip: ip("255.255.255.254"),
            },
        };
        assert_eq!(profile.tally_ip_for(2), Some(ip("255.255.255.255")));
        assert_eq!(profile.tally_ip_for(3), None);
    }

    #[test]
    fn table_rule_looks_up_by_number() {
        let mut profile = sample_profile();
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.50.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![
                    TallyIpEntry {
                        tally_no: 1,
                        ip: ip("192.168.50.61"),
                    },
                    TallyIpEntry {
                        tally_no: 4,
                        ip: ip("192.168.50.70"),
                    },
                ],
            },
        };
        assert_eq!(profile.tally_ip_for(4), Some(ip("192.168.50.70")));
        assert_eq!(profile.tally_ip_for(2), None);
        let err = profile.desired_for(2).unwrap_err();
        assert_eq!(err.rule, Rule::IpRule);
        assert!(err.is_error());
    }

    #[test]
    fn ambiguous_table_rows_are_errors_not_first_match() {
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
        // 같은 번호가 두 줄.
        assert_eq!(profile.tally_ip_for(1), None);
        let err = profile.desired_for(1).unwrap_err();
        assert_eq!(err.rule, Rule::IpRule);
        assert!(err.is_error());
        // 같은 주소가 두 번호에.
        assert_eq!(profile.tally_ip_for(3), None);
        assert_eq!(profile.desired_for(3).unwrap_err().rule, Rule::N6);
        assert_eq!(profile.desired_for(4).unwrap_err().rule, Rule::N6);
        // 모호하지 않은 줄은 그대로 쓴다.
        assert_eq!(profile.tally_ip_for(2), Some(ip("192.168.50.52")));
        assert!(profile.desired_for(2).is_ok());
    }

    #[test]
    fn desired_network_for_static_and_dhcp() {
        let profile = sample_profile();
        let desired = profile.desired_for(3).unwrap();
        assert_eq!(desired.wifi_ssid, "RackCase-AP");
        assert_eq!(
            desired.addressing,
            DesiredAddressing::Static {
                ip: ip("192.168.50.53"),
                subnet_mask: ip("255.255.255.0"),
                gateway: ip("192.168.50.1"),
            }
        );
        assert_eq!(desired.relay_ip, ip("192.168.50.10"));
        assert!(matches!(desired.wifi_auth, WifiAuth::Password(_)));

        let mut dhcp = sample_profile();
        dhcp.addressing = Addressing::Dhcp;
        assert_eq!(dhcp.tally_ip_for(3), None);
        assert_eq!(
            dhcp.desired_for(3).unwrap().addressing,
            DesiredAddressing::Dhcp
        );
    }

    #[test]
    fn wifi_auth_requires_explicit_open_flag() {
        let mut profile = sample_profile();
        assert!(matches!(profile.wifi_auth(), WifiAuth::Password(_)));
        profile.wifi_password = None;
        assert_eq!(profile.wifi_auth(), WifiAuth::Missing);
        profile.open_network = true;
        assert_eq!(profile.wifi_auth(), WifiAuth::Open);
        // 모순: 열린 네트워크라면서 비밀번호가 있다.
        profile.wifi_password = Some(Secret::new("12345678"));
        assert_eq!(profile.wifi_auth(), WifiAuth::Missing);
        profile.open_network = false;
        profile.wifi_password = Some(Secret::new(""));
        assert_eq!(profile.wifi_auth(), WifiAuth::Missing);
    }

    #[test]
    fn debug_and_serialize_never_show_password() {
        let profile = sample_profile();
        assert!(!format!("{profile:?}").contains("rack-pass"));
        assert!(!format!("{profile:#?}").contains("rack-pass"));
        let json = serde_json::to_string(&profile).unwrap();
        assert!(!json.contains("rack-pass"));
        assert!(!json.contains("wifi_password"));
    }

    #[test]
    fn export_without_password_then_import() {
        let profile = sample_profile();
        let json = profile.export_json(PasswordExport::Omit).unwrap();
        assert!(!json.contains("rack-pass"));
        assert!(json.contains(PROFILE_FORMAT));
        let imported = SiteProfile::import_json(&json).unwrap();
        assert_eq!(imported.wifi_password, None);
        assert_eq!(imported.wifi_auth(), WifiAuth::Missing);
        let mut expected = profile.clone();
        expected.wifi_password = None;
        assert_eq!(imported, expected);
    }

    #[test]
    fn export_with_password_roundtrips() {
        let mut profile = sample_profile();
        profile.wifi_password = Some(Secret::new("p\\w \"q\" 한글 & ;+%"));
        let json = profile.export_json(PasswordExport::Include).unwrap();
        let imported = SiteProfile::import_json(&json).unwrap();
        assert_eq!(imported, profile);
    }

    #[test]
    fn table_and_dhcp_profiles_roundtrip() {
        let mut profile = sample_profile();
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.254.0"),
            gateway: ip("10.0.0.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![TallyIpEntry {
                    tally_no: 7,
                    ip: ip("10.0.1.7"),
                }],
            },
        };
        let json = profile.export_json(PasswordExport::Include).unwrap();
        assert_eq!(SiteProfile::import_json(&json).unwrap(), profile);

        profile.addressing = Addressing::Dhcp;
        profile.open_network = true;
        profile.wifi_password = None;
        let json = profile.export_json(PasswordExport::Include).unwrap();
        assert_eq!(SiteProfile::import_json(&json).unwrap(), profile);
    }

    #[test]
    fn import_rejects_other_files_and_versions() {
        assert!(matches!(
            SiteProfile::import_json("{ not json"),
            Err(ProfileError::Json(_))
        ));
        let json = sample_profile().export_json(PasswordExport::Omit).unwrap();
        let other = json.replace(PROFILE_FORMAT, "something.else");
        assert_eq!(
            SiteProfile::import_json(&other),
            Err(ProfileError::WrongFormat)
        );
        let newer = json.replace("\"version\": 1", "\"version\": 2");
        assert_eq!(
            SiteProfile::import_json(&newer),
            Err(ProfileError::UnsupportedVersion(2))
        );
    }

    #[test]
    fn import_rejects_out_of_range_octets() {
        // 명세 N1: 256 이상은 탈리가 조용히 mod 256 해 버리므로 여기서 걸러야 한다.
        let json = sample_profile().export_json(PasswordExport::Omit).unwrap();
        for bad in [
            "192.168.50.256",
            "192.168.50",
            "192.168.50.",
            "192.168.050.1x",
        ] {
            let broken = json.replace("192.168.50.10", bad);
            assert!(
                matches!(
                    SiteProfile::import_json(&broken),
                    Err(ProfileError::Json(_))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn import_error_does_not_echo_password() {
        let json = r#"{"format":"tallybridge.site-profile","version":1,"profile":{"name":"x","wifi_ssid":"s","wifi_password":123456789,"relay_ip":"10.0.0.2","addressing":{"mode":"dhcp"}}}"#;
        let err = SiteProfile::import_json(json).unwrap_err();
        assert!(!err.to_string().contains("123456789"), "{err}");
    }

    #[test]
    fn profile_validation_finds_problems_before_any_tally_is_read() {
        let options = ValidationOptions::default();
        assert!(validate_profile(&sample_profile(), &options).is_empty());

        let mut profile = sample_profile();
        profile.wifi_password = None;
        profile.relay_ip = ip("192.168.0.10");
        let found = validate_profile(&profile, &options);
        let rules: Vec<Rule> = found.iter().map(|v| v.rule).collect();
        assert!(rules.contains(&Rule::W1));
        assert!(rules.contains(&Rule::N5));

        let mut profile = sample_profile();
        profile.addressing = Addressing::Static {
            subnet_mask: ip("255.255.255.255"),
            gateway: ip("192.168.50.1"),
            tally_ips: TallyIpRule::Table {
                entries: vec![
                    TallyIpEntry {
                        tally_no: 1,
                        ip: ip("192.168.50.61"),
                    },
                    TallyIpEntry {
                        tally_no: 1,
                        ip: ip("192.168.50.62"),
                    },
                    TallyIpEntry {
                        tally_no: 2,
                        ip: ip("192.168.50.61"),
                    },
                ],
            },
        };
        let found = validate_profile(&profile, &options);
        let rules: Vec<(Rule, Severity)> = found.iter().map(|v| (v.rule, v.severity)).collect();
        assert!(rules.contains(&(Rule::IpRule, Severity::Error)));
        assert!(rules.contains(&(Rule::N6, Severity::Error)));
        assert!(rules.contains(&(Rule::N3, Severity::Error)));
        // 같은 마스크 오류가 주소마다 반복되지 않는다.
        assert_eq!(
            rules.iter().filter(|(rule, _)| *rule == Rule::N3).count(),
            1
        );
    }
}
