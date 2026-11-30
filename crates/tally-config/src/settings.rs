//! 탈리 한 대의 설정(설정 페이지의 폼 필드와 1:1).

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::secret::Secret;

/// 설정 페이지 폼 필드 이름(명세 §2.3).
pub mod field {
    /// 탈리 이름(DHCP 호스트명).
    pub const TALLY_NAME: &str = "tName";
    /// 탈리 번호(1부터).
    pub const TALLY_NO: &str = "tNo";
    /// LED 1 모드.
    pub const MODE_LED1: &str = "tModeLED1";
    /// LED 2 모드.
    pub const MODE_LED2: &str = "tModeLED2";
    /// LED 밝기.
    pub const LED_BRIGHTNESS: &str = "ledBright";
    /// 네오픽셀 개수.
    pub const NEOPIXEL_AMOUNT: &str = "neoPxAmount";
    /// 상태 LED 위치.
    pub const NEOPIXEL_STATUS: &str = "neoPxStatus";
    /// 네오픽셀 밝기.
    pub const NEOPIXEL_BRIGHTNESS: &str = "neoPxBright";
    /// 와이파이 이름.
    pub const SSID: &str = "ssid";
    /// 와이파이 비밀번호.
    pub const PASSWORD: &str = "pwd";
    /// 고정 IP 사용 여부.
    pub const STATIC_IP: &str = "staticIP";
    /// 탈리 IP 옥텟.
    pub const TALLY_IP: [&str; 4] = ["tIP1", "tIP2", "tIP3", "tIP4"];
    /// 서브넷 마스크 옥텟.
    pub const SUBNET_MASK: [&str; 4] = ["mask1", "mask2", "mask3", "mask4"];
    /// 게이트웨이 옥텟.
    pub const GATEWAY: [&str; 4] = ["gate1", "gate2", "gate3", "gate4"];
    /// ATEM(= 중계 PC) IP 옥텟.
    pub const RELAY_IP: [&str; 4] = ["aIP1", "aIP2", "aIP3", "aIP4"];

    /// v3.2.0 이상 설정 페이지에 있어야 하는 필드 전체.
    pub fn all() -> impl Iterator<Item = &'static str> {
        [
            TALLY_NAME,
            TALLY_NO,
            MODE_LED1,
            MODE_LED2,
            LED_BRIGHTNESS,
            NEOPIXEL_AMOUNT,
            NEOPIXEL_STATUS,
            NEOPIXEL_BRIGHTNESS,
            SSID,
            PASSWORD,
            STATIC_IP,
        ]
        .into_iter()
        .chain(TALLY_IP)
        .chain(SUBNET_MASK)
        .chain(GATEWAY)
        .chain(RELAY_IP)
    }
}

/// 탈리 한 대의 설정. 설정 페이지에서 읽은 값이거나 보낼 값이다.
///
/// `wifi_password`는 직렬화되지 않는다(백업에 넣을지는 백업 저장소 정책이 정한다).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TallySettings {
    /// `tName`.
    pub tally_name: String,
    /// `tNo`. 폼에 보이는 값(1부터)이다. 새 칩은 256으로 읽힌다.
    pub tally_no: u16,
    /// `tModeLED1` (1~4).
    pub mode_led1: u8,
    /// `tModeLED2` (1~4).
    pub mode_led2: u8,
    /// `ledBright` (0~255).
    pub led_brightness: u8,
    /// `neoPxAmount` (0~1000).
    pub neopixel_amount: u16,
    /// `neoPxStatus` (1~3).
    pub neopixel_status: u8,
    /// `neoPxBright` (0~255).
    pub neopixel_brightness: u8,
    /// `ssid`.
    pub wifi_ssid: String,
    /// `pwd`. 읽을 때는 탈리가 와이파이에 접속 중일 때만 채워진다.
    /// 보낼 때 `None`이면 빈 값(열린 네트워크)으로 보낸다.
    #[serde(default, skip_serializing)]
    pub wifi_password: Option<Secret>,
    /// `staticIP`.
    pub static_ip: bool,
    /// `tIP1..4`.
    pub tally_ip: Ipv4Addr,
    /// `mask1..4`.
    pub subnet_mask: Ipv4Addr,
    /// `gate1..4`.
    pub gateway: Ipv4Addr,
    /// `aIP1..4`. 탈리가 접속할 ATEM 주소 = 중계 PC 주소.
    pub relay_ip: Ipv4Addr,
}

/// 보낼 와이파이 인증 정보.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WifiAuth {
    /// 비밀번호가 있는 네트워크.
    Password(Secret),
    /// 열린 네트워크(사용자가 명시적으로 고른 경우).
    Open,
    /// 비밀번호를 모른다(비밀번호 없이 가져온 프로필 등). 이 상태로는 전송하지 않는다.
    Missing,
}

/// 보낼 주소 설정.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesiredAddressing {
    /// 고정 IP.
    Static {
        /// 탈리 IP.
        ip: Ipv4Addr,
        /// 서브넷 마스크.
        subnet_mask: Ipv4Addr,
        /// 게이트웨이.
        gateway: Ipv4Addr,
    },
    /// DHCP. 탈리에 남아 있는 옛 IP 값은 건드리지 않는다(명세 N8).
    Dhcp,
}

/// 탈리 한 대에 적용할 네트워크 설정(장소 프로필 + 탈리 번호로 계산하거나 백업에서 가져온다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredNetwork {
    /// 와이파이 이름.
    pub wifi_ssid: String,
    /// 와이파이 인증.
    pub wifi_auth: WifiAuth,
    /// 주소 설정.
    pub addressing: DesiredAddressing,
    /// 중계 PC 주소.
    pub relay_ip: Ipv4Addr,
}

impl TallySettings {
    /// 이 설정에 든 비밀번호를 그대로 쓰는 인증 정보. 비밀번호가 없으면(설정 페이지에서 읽지 못했으면)
    /// [`WifiAuth::Missing`]이다. 열린 네트워크로 보지 않는다.
    pub(crate) fn read_auth(&self) -> WifiAuth {
        match &self.wifi_password {
            Some(password) => WifiAuth::Password(password.clone()),
            None => WifiAuth::Missing,
        }
    }

    /// 현재 설정에 네트워크 설정만 바꿔 넣은 새 설정을 만든다.
    ///
    /// 이름·번호·LED 설정은 현재값을 그대로 둔다(명세 T3: 읽은 값을 되돌려 보낸다).
    pub fn with_network(&self, desired: &DesiredNetwork) -> TallySettings {
        let mut new = self.clone();
        new.wifi_ssid = desired.wifi_ssid.clone();
        new.wifi_password = match &desired.wifi_auth {
            WifiAuth::Password(secret) => Some(secret.clone()),
            WifiAuth::Open | WifiAuth::Missing => None,
        };
        new.relay_ip = desired.relay_ip;
        match desired.addressing {
            DesiredAddressing::Static {
                ip,
                subnet_mask,
                gateway,
            } => {
                new.static_ip = true;
                new.tally_ip = ip;
                new.subnet_mask = subnet_mask;
                new.gateway = gateway;
            }
            DesiredAddressing::Dhcp => new.static_ip = false,
        }
        new
    }
}

#[cfg(test)]
pub(crate) fn sample_settings() -> TallySettings {
    TallySettings {
        tally_name: "tally-03".into(),
        tally_no: 3,
        mode_led1: 1,
        mode_led2: 2,
        led_brightness: 200,
        neopixel_amount: 8,
        neopixel_status: 3,
        neopixel_brightness: 120,
        wifi_ssid: "VisionHall-AP".into(),
        wifi_password: Some(Secret::new("old-pass-1234")),
        static_ip: true,
        tally_ip: Ipv4Addr::new(192, 168, 0, 53),
        subnet_mask: Ipv4Addr::new(255, 255, 255, 0),
        gateway: Ipv4Addr::new(192, 168, 0, 1),
        relay_ip: Ipv4Addr::new(192, 168, 0, 10),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn with_network_keeps_device_fields() {
        let current = sample_settings();
        let desired = DesiredNetwork {
            wifi_ssid: "RackCase-AP".into(),
            wifi_auth: WifiAuth::Password(Secret::new("new-pass-5678")),
            addressing: DesiredAddressing::Static {
                ip: Ipv4Addr::new(192, 168, 50, 53),
                subnet_mask: Ipv4Addr::new(255, 255, 255, 0),
                gateway: Ipv4Addr::new(192, 168, 50, 1),
            },
            relay_ip: Ipv4Addr::new(192, 168, 50, 10),
        };
        let new = current.with_network(&desired);
        assert_eq!(new.tally_name, current.tally_name);
        assert_eq!(new.tally_no, 3);
        assert_eq!(new.mode_led2, 2);
        assert_eq!(new.led_brightness, 200);
        assert_eq!(new.neopixel_amount, 8);
        assert_eq!(new.wifi_ssid, "RackCase-AP");
        assert_eq!(new.tally_ip, Ipv4Addr::new(192, 168, 50, 53));
        assert_eq!(new.relay_ip, Ipv4Addr::new(192, 168, 50, 10));
        assert!(new.static_ip);
    }

    #[test]
    fn dhcp_keeps_old_ip_values() {
        let current = sample_settings();
        let desired = DesiredNetwork {
            wifi_ssid: "X".into(),
            wifi_auth: WifiAuth::Open,
            addressing: DesiredAddressing::Dhcp,
            relay_ip: Ipv4Addr::new(10, 0, 0, 20),
        };
        let new = current.with_network(&desired);
        assert!(!new.static_ip);
        assert_eq!(new.tally_ip, current.tally_ip);
        assert_eq!(new.wifi_password, None);
    }

    #[test]
    fn serialization_never_contains_password() {
        let json = serde_json::to_string(&sample_settings()).unwrap();
        assert!(!json.contains("old-pass"));
        assert!(!json.contains("wifi_password"));
        let debug = format!("{:?}", sample_settings());
        assert!(!debug.contains("old-pass"));
    }

    #[test]
    fn field_list_has_27_names() {
        assert_eq!(field::all().count(), 27);
    }
}
