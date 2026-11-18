//! `POST /save` 본문(`application/x-www-form-urlencoded`) 만들기 — 명세 §5.4.
//!
//! 탈리 쪽 해석기는 `%XX`를 바이트로, `+`를 공백으로 바꾸고 `&`와 `;` 둘 다 인자 구분자로 본다.
//! 그래서 영문·숫자와 `-` `_` `.` `~`만 그대로 두고 나머지는 전부 `%XX`로 보낸다(공백도 `%20`).

use std::fmt;
use std::net::Ipv4Addr;

use crate::settings::{field, TallySettings};

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// 값 하나를 퍼센트 인코딩한다.
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    out
}

/// 인코딩한 저장 요청 본문. 비밀번호가 들어 있어 `Debug`는 길이만 보여 준다.
#[derive(Clone, PartialEq, Eq)]
pub struct FormBody {
    text: String,
}

impl FormBody {
    /// 본문 원문(비밀번호 포함). 로그에 남기지 않는다.
    pub fn expose(&self) -> &str {
        &self.text
    }

    /// 바이트 길이(`Content-Length`).
    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// 비어 있는지.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

impl fmt::Debug for FormBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FormBody({}바이트, 내용 가림)", self.text.len())
    }
}

/// 설정 전체를 브라우저 폼과 같은 순서의 본문으로 만든다.
///
/// - `ssid`와 `pwd`는 항상 함께 넣는다(명세 W1). 비밀번호가 없으면 `pwd=`(빈 값)이다.
/// - `staticIP`는 정확히 한 번 `true`/`false`로 넣는다.
/// - 고정 IP를 끄면 `tIP*`·`mask*`·`gate*`는 브라우저처럼 보내지 않는다(명세 N8, 옛 값 유지).
///
/// 이 함수는 검증하지 않는다. 검증은 [`crate::validate`]가 하고, 이 크레이트의 전송 경로는
/// 검증을 통과한 계획 항목만 여기로 넘긴다.
pub fn encode_save_form(settings: &TallySettings) -> FormBody {
    let mut pairs: Vec<(&str, String)> = vec![
        (field::TALLY_NAME, settings.tally_name.clone()),
        (field::TALLY_NO, settings.tally_no.to_string()),
        (field::MODE_LED1, settings.mode_led1.to_string()),
        (field::MODE_LED2, settings.mode_led2.to_string()),
        (field::LED_BRIGHTNESS, settings.led_brightness.to_string()),
        (field::NEOPIXEL_AMOUNT, settings.neopixel_amount.to_string()),
        (field::NEOPIXEL_STATUS, settings.neopixel_status.to_string()),
        (
            field::NEOPIXEL_BRIGHTNESS,
            settings.neopixel_brightness.to_string(),
        ),
        (field::SSID, settings.wifi_ssid.clone()),
        (
            field::PASSWORD,
            settings
                .wifi_password
                .as_ref()
                .map(|secret| secret.expose().to_string())
                .unwrap_or_default(),
        ),
        (field::STATIC_IP, settings.static_ip.to_string()),
    ];
    if settings.static_ip {
        push_octets(&mut pairs, field::TALLY_IP, settings.tally_ip);
        push_octets(&mut pairs, field::SUBNET_MASK, settings.subnet_mask);
        push_octets(&mut pairs, field::GATEWAY, settings.gateway);
    }
    push_octets(&mut pairs, field::RELAY_IP, settings.relay_ip);

    let text = pairs
        .iter()
        .map(|(name, value)| format!("{name}={}", percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    FormBody { text }
}

fn push_octets(pairs: &mut Vec<(&'static str, String)>, names: [&'static str; 4], ip: Ipv4Addr) {
    for (name, octet) in names.into_iter().zip(ip.octets()) {
        pairs.push((name, octet.to_string()));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::secret::Secret;
    use crate::settings::sample_settings;

    #[test]
    fn unreserved_characters_stay() {
        assert_eq!(percent_encode("Abc-123_x.y~z"), "Abc-123_x.y~z");
    }

    #[test]
    fn separators_and_specials_are_encoded() {
        // 명세 §5.4: ';'도 구분자, '+'는 공백으로 해석되므로 모두 인코딩한다.
        assert_eq!(percent_encode("a&b;c=d+e%f"), "a%26b%3Bc%3Dd%2Be%25f");
        assert_eq!(percent_encode("p w"), "p%20w");
        assert_eq!(percent_encode("\"<>#?/\\"), "%22%3C%3E%23%3F%2F%5C");
        assert_eq!(percent_encode("!*'()"), "%21%2A%27%28%29");
    }

    #[test]
    fn non_ascii_is_utf8_bytes() {
        assert_eq!(percent_encode("교회"), "%EA%B5%90%ED%9A%8C");
    }

    #[test]
    fn full_form_matches_browser_order() {
        let mut settings = sample_settings();
        settings.wifi_ssid = "Rack Case".into();
        settings.wifi_password = Some(Secret::new("p+w&d;=%1 a"));
        let body = encode_save_form(&settings);
        assert_eq!(
            body.expose(),
            "tName=tally-03&tNo=3&tModeLED1=1&tModeLED2=2&ledBright=200&neoPxAmount=8\
             &neoPxStatus=3&neoPxBright=120&ssid=Rack%20Case&pwd=p%2Bw%26d%3B%3D%251%20a\
             &staticIP=true&tIP1=192&tIP2=168&tIP3=0&tIP4=53\
             &mask1=255&mask2=255&mask3=255&mask4=0\
             &gate1=192&gate2=168&gate3=0&gate4=1\
             &aIP1=192&aIP2=168&aIP3=0&aIP4=10"
        );
        assert_eq!(body.len(), body.expose().len());
        // 본문에 날것의 구분자가 값 안에서 나오지 않는다: 인자 수는 정확히 27개.
        assert_eq!(body.expose().split(['&', ';']).count(), 27);
        assert!(!body.expose().contains('+'));
    }

    #[test]
    fn ssid_and_pwd_always_travel_together() {
        let mut settings = sample_settings();
        settings.wifi_password = None;
        let body = encode_save_form(&settings);
        assert!(body.expose().contains("&ssid=VisionHall-AP&pwd=&staticIP="));
    }

    #[test]
    fn dhcp_omits_static_fields_and_sends_static_ip_once() {
        let mut settings = sample_settings();
        settings.static_ip = false;
        let body = encode_save_form(&settings);
        let text = body.expose();
        assert_eq!(text.matches("staticIP=").count(), 1);
        assert!(text.contains("staticIP=false"));
        assert!(!text.contains("tIP1="));
        assert!(!text.contains("mask1="));
        assert!(!text.contains("gate1="));
        assert!(text.ends_with("&aIP1=192&aIP2=168&aIP3=0&aIP4=10"));
    }

    #[test]
    fn debug_does_not_show_body() {
        let body = encode_save_form(&sample_settings());
        let debug = format!("{body:?}");
        assert!(!debug.contains("old-pass"));
        assert!(!debug.contains("ssid"));
    }
}
