//! 전송 전 안전 검증 — 명세 §5.
//!
//! 탈리는 받은 값을 검증하지 않고 저장한 뒤 재시작한다. 주소가 틀린 채 와이파이 접속만 성공하면
//! 설정 AP도 켜지지 않아 USB 없이는 되돌리기 어렵다(명세 §4.2). 그래서 여기서 오류(`Error`)가
//! 하나라도 나오면 전송하지 않는다. 경고(`Warning`)는 미리보기에 보여 주되 전송은 막지 않는다.
//!
//! 메시지에는 비밀번호를 넣지 않는다.

use std::fmt;
use std::net::Ipv4Addr;

use serde::Serialize;

use crate::profile::{Addressing, SiteProfile, TallyIpRule};
use crate::settings::{field, TallySettings, WifiAuth};

/// 규칙 번호. `N*`·`T*`·`W*`는 명세 §5의 번호 그대로다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum Rule {
    /// 옥텟은 0~255의 10진수.
    N1,
    /// 탈리 IP는 유니캐스트.
    N2,
    /// 서브넷 마스크는 연속한 1비트, /8~/30.
    N3,
    /// 탈리 IP와 게이트웨이는 같은 서브넷, 네트워크·브로드캐스트 주소 금지.
    N4,
    /// 중계 PC 주소.
    N5,
    /// 주소 중복 금지.
    N6,
    /// 탈리 번호 1~40.
    T1,
    /// 탈리 번호 중복(경고).
    T2,
    /// LED·네오픽셀 값 범위.
    T3,
    /// `ssid`와 `pwd`는 함께, 보안 네트워크에 빈 비밀번호 금지.
    W1,
    /// SSID 1~32바이트.
    W2,
    /// 비밀번호 8~63자 또는 64자 hex.
    W3,
    /// 브라우저 설정 페이지와의 호환(30자 초과 경고).
    W4,
    /// `"` `<` `>` `&`와 제어 문자.
    W5,
    /// 탈리 이름.
    W7,
    /// 목록의 번호와 실제 탈리 번호가 다르다(이 크레이트의 규칙).
    Identity,
    /// 프로필에 이 번호의 주소가 없다(이 크레이트의 규칙).
    IpRule,
    /// 대상 목록 자체의 문제(같은 주소가 두 번 등, 이 크레이트의 규칙).
    Target,
    /// 새 주소를 탈리가 아닌 다른 기기가 쓰고 있다(주소 점검·보내기 직전 확인, 이 크레이트의 규칙).
    AddrInUse,
    /// 새 주소가 비어 있는지 확인하지 못했다(경고, 이 크레이트의 규칙).
    AddrCheck,
}

impl Rule {
    /// 규칙 번호 문자열.
    pub fn code(self) -> &'static str {
        match self {
            Rule::N1 => "N1",
            Rule::N2 => "N2",
            Rule::N3 => "N3",
            Rule::N4 => "N4",
            Rule::N5 => "N5",
            Rule::N6 => "N6",
            Rule::T1 => "T1",
            Rule::T2 => "T2",
            Rule::T3 => "T3",
            Rule::W1 => "W1",
            Rule::W2 => "W2",
            Rule::W3 => "W3",
            Rule::W4 => "W4",
            Rule::W5 => "W5",
            Rule::W7 => "W7",
            Rule::Identity => "IDENTITY",
            Rule::IpRule => "IP_RULE",
            Rule::Target => "TARGET",
            Rule::AddrInUse => "ADDR_IN_USE",
            Rule::AddrCheck => "ADDR_CHECK",
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// 위반의 무게.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// 전송을 막는다.
    Error,
    /// 알리기만 한다.
    Warning,
}

/// 검증 위반 하나.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Violation {
    /// 어긴 규칙.
    pub rule: Rule,
    /// 무게.
    pub severity: Severity,
    /// 관련 폼 필드(대표 이름). 없을 수 있다.
    pub field: Option<&'static str>,
    /// 사용자에게 보여 줄 설명.
    pub message: String,
}

impl Violation {
    pub(crate) fn error(
        rule: Rule,
        field: Option<&'static str>,
        message: impl Into<String>,
    ) -> Self {
        Violation {
            rule,
            severity: Severity::Error,
            field,
            message: message.into(),
        }
    }

    pub(crate) fn warning(
        rule: Rule,
        field: Option<&'static str>,
        message: impl Into<String>,
    ) -> Self {
        Violation {
            rule,
            severity: Severity::Warning,
            field,
            message: message.into(),
        }
    }

    /// 전송을 막는 위반인지.
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.rule, self.message)
    }
}

/// 전송을 막는 위반이 있는지.
pub fn has_errors(violations: &[Violation]) -> bool {
    violations.iter().any(Violation::is_error)
}

/// 검증 옵션. 기본값이 가장 엄격하다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationOptions {
    /// SSID·비밀번호·이름의 `<` `>` `&`를 오류 대신 경고로 본다(명세 W5 "쓰려면 경고").
    /// `"`와 제어 문자는 이 옵션과 무관하게 항상 오류다(설정 페이지가 깨져 다시 읽을 수 없게 된다).
    pub allow_html_sensitive_chars: bool,
    /// 중계 PC가 탈리와 다른 서브넷(게이트웨이 경유)이어도 오류 대신 경고로 본다(명세 N5).
    pub allow_relay_via_gateway: bool,
    /// 중계 PC 주소가 게이트웨이와 같아도 오류 대신 경고로 본다(명세 N6은 금지).
    /// 중계 PC가 직접 공유기 역할(인터넷 공유)을 하는 구성임을 확인한 경우에만 켠다.
    pub allow_relay_is_gateway: bool,
    /// 허용하는 가장 큰 탈리 번호(명세 T1: 40). 40보다 크게 줘도 40까지만 허용한다.
    pub max_tally_no: u16,
    /// 다른 네트워크로 옮기는데 도착 장소에서 그 주소를 점검한 기록이 없으면 경고를 붙인다
    /// ([`crate::addrcheck`]). 기본은 끔(점검 기록에서 "사용 중"으로 나온 주소는 이 옵션과 무관하게
    /// 항상 오류다).
    pub warn_unchecked_addresses: bool,
}

/// 펌웨어가 의미 있게 쓰는 가장 큰 탈리 번호(명세 T1: 41은 항상 꺼져 있다).
pub const FIRMWARE_MAX_TALLY_NO: u16 = 40;

impl Default for ValidationOptions {
    fn default() -> Self {
        ValidationOptions {
            allow_html_sensitive_chars: false,
            allow_relay_via_gateway: false,
            allow_relay_is_gateway: false,
            max_tally_no: FIRMWARE_MAX_TALLY_NO,
            warn_unchecked_addresses: false,
        }
    }
}

/// 브라우저 설정 페이지 입력칸의 `maxlength`.
const BROWSER_MAX_CHARS: usize = 30;

// ───────────────────────── 주소 ─────────────────────────

/// 사용자 입력 IPv4 문자열을 엄격하게 읽는다(명세 N1: 옥텟 4개, 각 0~255의 10진수, 빈 값 금지).
pub fn parse_ipv4_strict(text: &str) -> Result<Ipv4Addr, Violation> {
    let invalid = || {
        Violation::error(
            Rule::N1,
            None,
            "IP 주소는 0~255 사이 숫자 네 개를 점으로 이어 적어야 합니다(예: 192.168.0.10).",
        )
    };
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 4 {
        return Err(invalid());
    }
    let mut octets = [0u8; 4];
    for (octet, part) in octets.iter_mut().zip(parts) {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        *octet = part.parse().map_err(|_| invalid())?;
    }
    Ok(Ipv4Addr::from(octets))
}

/// 서브넷 마스크의 접두 길이. 1비트가 연속하지 않으면 `None`.
pub fn mask_prefix_len(mask: Ipv4Addr) -> Option<u8> {
    let bits = u32::from(mask);
    let ones = bits.leading_ones();
    if bits.checked_shl(ones).unwrap_or(0) == 0 {
        u8::try_from(ones).ok()
    } else {
        None
    }
}

/// 호스트에 줄 수 있는 유니캐스트 주소인지(명세 N2: 0.x, 127.x, 224~255.x 금지).
fn is_unicast_host(ip: Ipv4Addr) -> bool {
    let first = ip.octets()[0];
    first != 0 && first != 127 && first < 224
}

#[derive(Clone, Copy)]
struct Subnet {
    network: u32,
    mask: u32,
}

impl Subnet {
    fn of(ip: Ipv4Addr, mask: Ipv4Addr) -> Subnet {
        let mask = u32::from(mask);
        Subnet {
            network: u32::from(ip) & mask,
            mask,
        }
    }

    fn contains(self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & self.mask == self.network
    }

    /// 네트워크 주소이거나 브로드캐스트 주소인지.
    fn is_reserved(self, ip: Ipv4Addr) -> bool {
        let ip = u32::from(ip);
        ip == self.network || ip == (self.network | !self.mask)
    }
}

/// 마스크가 쓸 수 있는 값인지(명세 N3). 쓸 수 있으면 접두 길이를 준다.
fn check_mask(mask: Ipv4Addr) -> Result<u8, Violation> {
    let Some(prefix) = mask_prefix_len(mask) else {
        return Err(Violation::error(
            Rule::N3,
            Some("mask"),
            format!("서브넷 마스크 {mask} 은(는) 1비트가 연속하지 않아 쓸 수 없습니다."),
        ));
    };
    if !(8..=30).contains(&prefix) {
        return Err(Violation::error(
            Rule::N3,
            Some("mask"),
            format!("서브넷 마스크 {mask} (/{prefix}) 은(는) 쓸 수 없습니다. /8~/30만 허용합니다."),
        ));
    }
    Ok(prefix)
}

/// 고정 IP 설정을 검증한다(명세 N2~N4).
pub fn validate_static(ip: Ipv4Addr, mask: Ipv4Addr, gateway: Ipv4Addr) -> Vec<Violation> {
    let mut out = Vec::new();
    if !is_unicast_host(ip) {
        out.push(Violation::error(
            Rule::N2,
            Some("tIP"),
            format!(
                "탈리 IP {ip} 은(는) 장비에 줄 수 없는 주소입니다(0.x, 127.x, 224~255.x 금지)."
            ),
        ));
    }
    if let Err(violation) = check_mask(mask) {
        out.push(violation);
        return out;
    }
    let subnet = Subnet::of(ip, mask);
    if subnet.is_reserved(ip) {
        out.push(Violation::error(
            Rule::N4,
            Some("tIP"),
            format!("탈리 IP {ip} 은(는) 이 서브넷의 네트워크 주소 또는 브로드캐스트 주소입니다."),
        ));
    }
    if !subnet.contains(gateway) {
        out.push(Violation::error(
            Rule::N4,
            Some("gate"),
            format!("게이트웨이 {gateway} 이(가) 탈리 IP {ip} 와(과) 같은 서브넷({mask})에 있지 않습니다."),
        ));
    } else if subnet.is_reserved(gateway) {
        out.push(Violation::error(
            Rule::N4,
            Some("gate"),
            format!("게이트웨이 {gateway} 은(는) 이 서브넷의 네트워크 주소 또는 브로드캐스트 주소입니다."),
        ));
    } else if gateway == ip {
        out.push(Violation::error(
            Rule::N4,
            Some("gate"),
            format!("탈리 IP와 게이트웨이가 같은 주소({ip})입니다."),
        ));
    }
    out
}

/// 중계 PC 주소를 검증한다(명세 N5, N6). `static_net`은 고정 IP일 때의 (탈리 IP, 마스크, 게이트웨이).
pub fn validate_relay(
    relay: Ipv4Addr,
    static_net: Option<(Ipv4Addr, Ipv4Addr, Ipv4Addr)>,
    options: &ValidationOptions,
) -> Vec<Violation> {
    let mut out = Vec::new();
    if !is_unicast_host(relay) {
        out.push(Violation::error(
            Rule::N5,
            Some("aIP"),
            format!("중계 PC 주소 {relay} 은(는) 장비 주소로 쓸 수 없습니다(0.x, 127.x, 224~255.x 금지)."),
        ));
        return out;
    }
    let Some((ip, mask, gateway)) = static_net else {
        return out;
    };
    if check_mask(mask).is_err() {
        // 마스크 오류는 validate_static이 이미 알린다.
        return out;
    }
    let subnet = Subnet::of(ip, mask);
    if !subnet.contains(relay) {
        let message = format!(
            "중계 PC 주소 {relay} 이(가) 탈리 IP {ip} 와(과) 같은 서브넷({mask})에 있지 않습니다."
        );
        out.push(if options.allow_relay_via_gateway {
            Violation::warning(
                Rule::N5,
                Some("aIP"),
                format!("{message} 게이트웨이를 거쳐 닿는지 확인하세요."),
            )
        } else {
            Violation::error(Rule::N5, Some("aIP"), message)
        });
        return out;
    }
    if subnet.is_reserved(relay) {
        out.push(Violation::error(
            Rule::N5,
            Some("aIP"),
            format!("중계 PC 주소 {relay} 은(는) 이 서브넷의 네트워크 주소 또는 브로드캐스트 주소입니다."),
        ));
    }
    if relay == ip {
        out.push(Violation::error(
            Rule::N6,
            Some("aIP"),
            format!("탈리 IP와 중계 PC 주소가 같습니다({ip})."),
        ));
    }
    if relay == gateway {
        // 명세 N6: 중계 PC ≠ 게이트웨이. 공유기 주소를 중계 PC 칸에 잘못 넣는 실수를 막는다.
        let message = format!(
            "중계 PC 주소와 게이트웨이가 같습니다({relay}). 공유기 주소를 중계 PC 주소로 넣은 것은 아닌지 확인하세요."
        );
        out.push(if options.allow_relay_is_gateway {
            Violation::warning(Rule::N6, Some("aIP"), message)
        } else {
            Violation::error(Rule::N6, Some("aIP"), message)
        });
    }
    out
}

// ───────────────────────── 와이파이 ─────────────────────────

/// 설정 페이지를 깨뜨리는 문자를 검사한다(명세 W5, §5.4의 NUL 금지).
fn check_chars(
    value: &str,
    field: &'static str,
    what: &str,
    options: &ValidationOptions,
    out: &mut Vec<Violation>,
) {
    if value.chars().any(char::is_control) {
        out.push(Violation::error(
            Rule::W5,
            Some(field),
            format!("{what}에 제어 문자가 들어 있습니다."),
        ));
    }
    if value.contains('"') {
        out.push(Violation::error(
            Rule::W5,
            Some(field),
            format!(
                "{what}에 큰따옴표(\")가 있으면 탈리 설정 페이지가 깨져 다시 읽을 수 없게 됩니다."
            ),
        ));
    }
    if value.contains(['<', '>', '&']) {
        let message = format!(
            "{what}에 < > & 문자가 있습니다. 탈리 설정 페이지가 이 문자를 그대로 내보내 브라우저에서 값이 달라 보일 수 있습니다."
        );
        out.push(if options.allow_html_sensitive_chars {
            Violation::warning(Rule::W5, Some(field), message)
        } else {
            Violation::error(Rule::W5, Some(field), message)
        });
    }
}

/// SSID와 비밀번호를 검증한다(명세 W1~W5).
pub fn validate_wifi(ssid: &str, auth: &WifiAuth, options: &ValidationOptions) -> Vec<Violation> {
    let mut out = Vec::new();

    if ssid.is_empty() {
        out.push(Violation::error(
            Rule::W2,
            Some(field::SSID),
            "와이파이 이름(SSID)이 비어 있습니다.",
        ));
    } else if ssid.len() > 32 {
        out.push(Violation::error(
            Rule::W2,
            Some(field::SSID),
            format!(
                "와이파이 이름(SSID)이 {}바이트입니다. 32바이트를 넘으면 탈리가 거부합니다.",
                ssid.len()
            ),
        ));
    } else if ssid.chars().count() > BROWSER_MAX_CHARS {
        out.push(Violation::warning(
            Rule::W4,
            Some(field::SSID),
            "와이파이 이름이 30자를 넘습니다. 탈리의 브라우저 설정 페이지에서는 30자까지만 입력됩니다.",
        ));
    }
    check_chars(ssid, field::SSID, "와이파이 이름(SSID)", options, &mut out);

    match auth {
        WifiAuth::Missing => out.push(Violation::error(
            Rule::W1,
            Some(field::PASSWORD),
            "와이파이 비밀번호가 없습니다. 비밀번호 없이 보내면 탈리가 열린 네트워크로 저장합니다.",
        )),
        WifiAuth::Open => out.push(Violation::warning(
            Rule::W1,
            Some(field::PASSWORD),
            "비밀번호 없는 열린 네트워크로 저장합니다.",
        )),
        WifiAuth::Password(secret) => {
            validate_password(secret.expose(), options, &mut out);
        }
    }
    out
}

fn validate_password(password: &str, options: &ValidationOptions, out: &mut Vec<Violation>) {
    let field_name = Some(field::PASSWORD);
    let bytes = password.len();
    if bytes == 0 {
        out.push(Violation::error(
            Rule::W1,
            field_name,
            "와이파이 비밀번호가 비어 있습니다. 빈 값으로 보내면 탈리가 열린 네트워크로 저장합니다.",
        ));
        return;
    }
    if bytes < 8 {
        out.push(Violation::error(
            Rule::W3,
            field_name,
            "와이파이 비밀번호가 8자보다 짧습니다.",
        ));
    } else if bytes > 64 {
        out.push(Violation::error(
            Rule::W3,
            field_name,
            "와이파이 비밀번호가 64바이트를 넘습니다. 탈리가 거부합니다.",
        ));
    } else if bytes == 64 && !password.bytes().all(|b| b.is_ascii_hexdigit()) {
        out.push(Violation::error(
            Rule::W3,
            field_name,
            "64자 비밀번호는 16진수 키(0-9, a-f)로만 쓸 수 있습니다. 일반 비밀번호는 8~63자입니다.",
        ));
    }
    if !password.is_ascii() {
        out.push(Violation::warning(
            Rule::W3,
            field_name,
            "와이파이 비밀번호에 영문·숫자·기호가 아닌 글자가 있습니다. 탈리가 접속하지 못할 수 있습니다.",
        ));
    }
    if (8..=64).contains(&bytes) && password.chars().count() > BROWSER_MAX_CHARS {
        out.push(Violation::warning(
            Rule::W4,
            field_name,
            "와이파이 비밀번호가 30자를 넘습니다. 탈리의 브라우저 설정 페이지에서는 이 비밀번호를 다시 저장할 수 없습니다.",
        ));
    }
    check_chars(password, field::PASSWORD, "와이파이 비밀번호", options, out);
}

// ───────────────────────── 탈리 자체 값 ─────────────────────────

/// 실제로 허용하는 가장 큰 탈리 번호. 옵션으로 범위를 좁힐 수는 있어도 펌웨어 한도(40)를 넘길 수는 없다.
pub(crate) fn effective_max_tally_no(options: &ValidationOptions) -> u16 {
    options.max_tally_no.min(FIRMWARE_MAX_TALLY_NO)
}

/// 그대로 되돌려 보내는 값(번호·LED·이름)을 검증한다(명세 T1, T3, W7).
///
/// 이 값들은 장소 이동으로 바뀌지 않지만, 범위를 벗어난 값(새 칩의 255 등)을 그대로 다시
/// 저장하지 않도록 막는다. 걸리면 브라우저로 탈리 설정을 먼저 고쳐야 한다.
pub fn validate_device_fields(
    settings: &TallySettings,
    options: &ValidationOptions,
) -> Vec<Violation> {
    let mut out = Vec::new();
    let max_tally_no = effective_max_tally_no(options);
    if settings.tally_no < 1 || settings.tally_no > max_tally_no {
        out.push(Violation::error(
            Rule::T1,
            Some(field::TALLY_NO),
            format!(
                "탈리 번호가 {} 입니다. 1~{max_tally_no} 이어야 합니다. 브라우저로 탈리 설정을 먼저 고치세요.",
                settings.tally_no
            ),
        ));
    }
    for (name, value) in [
        (field::MODE_LED1, settings.mode_led1),
        (field::MODE_LED2, settings.mode_led2),
    ] {
        if !(1..=4).contains(&value) {
            out.push(Violation::error(
                Rule::T3,
                Some(name),
                format!("LED 모드({name})가 {value} 입니다. 1~4 여야 합니다."),
            ));
        }
    }
    if settings.neopixel_amount > 1000 {
        out.push(Violation::error(
            Rule::T3,
            Some(field::NEOPIXEL_AMOUNT),
            format!(
                "네오픽셀 개수가 {} 입니다. 0~1000 이어야 합니다.",
                settings.neopixel_amount
            ),
        ));
    }
    if !(1..=3).contains(&settings.neopixel_status) {
        out.push(Violation::error(
            Rule::T3,
            Some(field::NEOPIXEL_STATUS),
            format!(
                "상태 LED 위치가 {} 입니다. 1~3 이어야 합니다.",
                settings.neopixel_status
            ),
        ));
    }

    let name = settings.tally_name.as_str();
    if name.is_empty() {
        out.push(Violation::error(
            Rule::W7,
            Some(field::TALLY_NAME),
            "탈리 이름이 비어 있습니다.",
        ));
    } else if name.len() > 30 {
        out.push(Violation::error(
            Rule::W7,
            Some(field::TALLY_NAME),
            "탈리 이름이 30바이트를 넘습니다(탈리가 잘라 저장합니다).",
        ));
    } else if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        out.push(Violation::warning(
            Rule::W7,
            Some(field::TALLY_NAME),
            "탈리 이름에 영문·숫자·하이픈이 아닌 글자가 있습니다. 공유기에 호스트명이 다르게 보일 수 있습니다.",
        ));
    }
    check_chars(name, field::TALLY_NAME, "탈리 이름", options, &mut out);
    out
}

/// 탈리 한 대에 보낼 설정 전체를 검증한다.
pub fn validate_settings(
    new: &TallySettings,
    auth: &WifiAuth,
    options: &ValidationOptions,
) -> Vec<Violation> {
    let mut out = validate_device_fields(new, options);
    out.extend(validate_wifi(&new.wifi_ssid, auth, options));
    if new.static_ip {
        out.extend(validate_static(new.tally_ip, new.subnet_mask, new.gateway));
        out.extend(validate_relay(
            new.relay_ip,
            Some((new.tally_ip, new.subnet_mask, new.gateway)),
            options,
        ));
    } else {
        out.extend(validate_relay(new.relay_ip, None, options));
    }
    out
}

/// 와이파이를 바꾸지 않고 **읽은 설정을 그대로 다시 보내는** 계획(이 PC로 연결, 기기 설정 변경)의
/// 전체 검사.
///
/// 비밀번호는 설정 페이지에서 읽은 값(`new.wifi_password`)이다. 읽지 못했으면 W1 오류이고, 그 문구는
/// `missing_password`로 바꾼다(작업마다 안내할 우회 방법이 다르다).
pub(crate) fn validate_as_read(
    new: &TallySettings,
    options: &ValidationOptions,
    missing_password: &str,
) -> Vec<Violation> {
    let auth = new.read_auth();
    validate_settings(new, &auth, options)
        .into_iter()
        .map(|violation| {
            if violation.rule == Rule::W1 && matches!(auth, WifiAuth::Missing) {
                Violation::error(Rule::W1, Some(field::PASSWORD), missing_password)
            } else {
                violation
            }
        })
        .collect()
}

/// 중계 PC 주소를 **새로 정하지 않는** 계획(원래 값으로 되돌리기, 읽은 값 그대로 다시 보내기)에서
/// 그 주소의 검사를 "장비에 줄 수 있는 주소인가"로 좁힌다.
///
/// 공통 검사의 서브넷·게이트웨이 비교(`aIP`의 N5·N6)를 빼고, 주소 형식(0.x·127.x·224~255.x 금지)만
/// 다시 본다. 탈리가 이미 쓰고 있는 주소가 다른 네트워크(게이트웨이 경유)여도 막지 않으려는 것이다.
pub(crate) fn judge_relay_as_address_only(
    violations: &mut Vec<Violation>,
    relay: Ipv4Addr,
    options: &ValidationOptions,
) {
    violations.retain(|violation| {
        !(matches!(violation.rule, Rule::N5 | Rule::N6) && violation.field == Some("aIP"))
    });
    violations.extend(validate_relay(relay, None, options));
}

/// 장소 프로필만으로 미리 알 수 있는 문제를 찾는다(프로필 편집 화면용).
///
/// 탈리별 검증은 이동 계획을 만들 때 다시 한다.
pub fn validate_profile(profile: &SiteProfile, options: &ValidationOptions) -> Vec<Violation> {
    let mut out = validate_wifi(&profile.wifi_ssid, &profile.wifi_auth(), options);
    match &profile.addressing {
        Addressing::Dhcp => out.extend(validate_relay(profile.relay_ip, None, options)),
        Addressing::Static {
            subnet_mask,
            gateway,
            tally_ips,
        } => {
            let ips: Vec<Ipv4Addr> = match tally_ips {
                TallyIpRule::Sequential { first_ip } => vec![*first_ip],
                TallyIpRule::Table { entries } => {
                    if entries.is_empty() {
                        out.push(Violation::error(
                            Rule::IpRule,
                            Some("tIP"),
                            "탈리 주소 표가 비어 있습니다.",
                        ));
                    }
                    for (index, entry) in entries.iter().enumerate() {
                        let earlier = &entries[..index];
                        if earlier.iter().any(|e| e.tally_no == entry.tally_no) {
                            out.push(Violation::error(
                                Rule::IpRule,
                                Some(field::TALLY_NO),
                                format!("탈리 주소 표에 {}번이 두 번 있습니다.", entry.tally_no),
                            ));
                        }
                        if earlier.iter().any(|e| e.ip == entry.ip) {
                            out.push(Violation::error(
                                Rule::N6,
                                Some("tIP"),
                                format!("탈리 주소 표에 {} 이(가) 두 번 있습니다.", entry.ip),
                            ));
                        }
                    }
                    entries.iter().map(|e| e.ip).collect()
                }
            };
            if ips.is_empty() {
                if let Err(violation) = check_mask(*subnet_mask) {
                    out.push(violation);
                }
            }
            for ip in ips {
                for violation in validate_static(ip, *subnet_mask, *gateway)
                    .into_iter()
                    .chain(validate_relay(
                        profile.relay_ip,
                        Some((ip, *subnet_mask, *gateway)),
                        options,
                    ))
                {
                    if !out.contains(&violation) {
                        out.push(violation);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::secret::Secret;
    use crate::settings::sample_settings;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn rules(violations: &[Violation]) -> Vec<(Rule, Severity)> {
        violations.iter().map(|v| (v.rule, v.severity)).collect()
    }

    fn errors(violations: &[Violation]) -> Vec<Rule> {
        violations
            .iter()
            .filter(|v| v.is_error())
            .map(|v| v.rule)
            .collect()
    }

    fn opts() -> ValidationOptions {
        ValidationOptions::default()
    }

    fn password(text: &str) -> WifiAuth {
        WifiAuth::Password(Secret::new(text))
    }

    // ── N1 ──

    #[test]
    fn n1_strict_ipv4_parsing() {
        assert_eq!(
            parse_ipv4_strict("192.168.0.10").unwrap(),
            ip("192.168.0.10")
        );
        assert_eq!(parse_ipv4_strict("0.0.0.0").unwrap(), ip("0.0.0.0"));
        for bad in [
            "",
            "192.168.0",
            "192.168.0.10.1",
            "192.168.0.256",
            "192.168..10",
            "192.168.0.-1",
            "192.168.0.+1",
            " 192.168.0.1",
            "192.168.0.1 ",
            "192.168.0.1a",
            "192.168.0.0001",
            "a.b.c.d",
            "300.1.1.1",
        ] {
            let err = parse_ipv4_strict(bad).unwrap_err();
            assert_eq!(err.rule, Rule::N1, "{bad:?}");
            assert!(err.is_error());
        }
    }

    // ── N2 ~ N4 ──

    #[test]
    fn valid_static_config_passes() {
        assert!(
            validate_static(ip("192.168.50.53"), ip("255.255.255.0"), ip("192.168.50.1"))
                .is_empty()
        );
        assert!(validate_static(ip("10.1.2.3"), ip("255.0.0.0"), ip("10.0.0.1")).is_empty());
        assert!(
            validate_static(ip("172.16.5.2"), ip("255.255.255.252"), ip("172.16.5.1")).is_empty()
        );
    }

    #[test]
    fn n2_rejects_non_unicast_tally_ip() {
        for bad in [
            "0.1.2.3",
            "127.0.0.5",
            "224.0.0.5",
            "240.1.1.1",
            "255.255.255.255",
        ] {
            let v = validate_static(ip(bad), ip("255.255.255.0"), ip("192.168.0.1"));
            assert!(errors(&v).contains(&Rule::N2), "{bad}");
        }
    }

    #[test]
    fn n3_mask_rules() {
        assert_eq!(mask_prefix_len(ip("255.255.255.0")), Some(24));
        assert_eq!(mask_prefix_len(ip("255.255.255.255")), Some(32));
        assert_eq!(mask_prefix_len(ip("0.0.0.0")), Some(0));
        assert_eq!(mask_prefix_len(ip("255.0.255.0")), None);
        assert_eq!(mask_prefix_len(ip("255.255.255.1")), None);
        assert_eq!(mask_prefix_len(ip("0.255.255.255")), None);

        for bad in [
            "255.255.255.255", // /32
            "255.255.255.254", // /31
            "0.0.0.0",
            "254.0.0.0", // /7
            "255.0.255.0",
            "255.255.0.255",
        ] {
            let v = validate_static(ip("192.168.0.53"), ip(bad), ip("192.168.0.1"));
            assert_eq!(errors(&v), vec![Rule::N3], "{bad}");
        }
        for good in [
            "255.0.0.0",
            "255.255.0.0",
            "255.255.255.0",
            "255.255.255.252",
            "255.255.254.0",
        ] {
            assert!(check_mask(ip(good)).is_ok(), "{good}");
        }
    }

    #[test]
    fn n4_subnet_rules() {
        let mask = ip("255.255.255.0");
        // 탈리 IP가 네트워크·브로드캐스트 주소.
        assert_eq!(
            errors(&validate_static(ip("192.168.0.0"), mask, ip("192.168.0.1"))),
            vec![Rule::N4]
        );
        assert_eq!(
            errors(&validate_static(
                ip("192.168.0.255"),
                mask,
                ip("192.168.0.1")
            )),
            vec![Rule::N4]
        );
        // 게이트웨이가 다른 서브넷.
        assert_eq!(
            errors(&validate_static(
                ip("192.168.50.53"),
                mask,
                ip("192.168.0.1")
            )),
            vec![Rule::N4]
        );
        // 게이트웨이가 네트워크·브로드캐스트 주소.
        assert_eq!(
            errors(&validate_static(
                ip("192.168.0.53"),
                mask,
                ip("192.168.0.255")
            )),
            vec![Rule::N4]
        );
        assert_eq!(
            errors(&validate_static(
                ip("192.168.0.53"),
                mask,
                ip("192.168.0.0")
            )),
            vec![Rule::N4]
        );
        // 게이트웨이와 탈리가 같은 주소.
        assert_eq!(
            errors(&validate_static(
                ip("192.168.0.53"),
                mask,
                ip("192.168.0.53")
            )),
            vec![Rule::N4]
        );
        // /30의 브로드캐스트.
        assert_eq!(
            errors(&validate_static(
                ip("10.0.0.3"),
                ip("255.255.255.252"),
                ip("10.0.0.1")
            )),
            vec![Rule::N4]
        );
        // 255 게이트웨이(명세 §4.2).
        assert_eq!(
            errors(&validate_static(
                ip("192.168.0.53"),
                mask,
                ip("255.255.255.255")
            )),
            vec![Rule::N4]
        );
    }

    // ── N5, N6 ──

    #[test]
    fn n5_relay_rules() {
        let net = Some((ip("192.168.50.53"), ip("255.255.255.0"), ip("192.168.50.1")));
        assert!(validate_relay(ip("192.168.50.10"), net, &opts()).is_empty());

        for bad in ["0.0.0.0", "255.255.255.255", "127.0.0.1", "224.0.0.1"] {
            assert_eq!(
                errors(&validate_relay(ip(bad), net, &opts())),
                vec![Rule::N5],
                "{bad}"
            );
            assert_eq!(
                errors(&validate_relay(ip(bad), None, &opts())),
                vec![Rule::N5],
                "{bad}"
            );
        }
        // 다른 서브넷: 기본은 오류, 옵션을 켜면 경고.
        let other = validate_relay(ip("192.168.0.10"), net, &opts());
        assert_eq!(rules(&other), vec![(Rule::N5, Severity::Error)]);
        let relaxed = ValidationOptions {
            allow_relay_via_gateway: true,
            ..opts()
        };
        assert_eq!(
            rules(&validate_relay(ip("192.168.0.10"), net, &relaxed)),
            vec![(Rule::N5, Severity::Warning)]
        );
        // 네트워크·브로드캐스트 주소.
        assert_eq!(
            errors(&validate_relay(ip("192.168.50.255"), net, &opts())),
            vec![Rule::N5]
        );
        assert_eq!(
            errors(&validate_relay(ip("192.168.50.0"), net, &opts())),
            vec![Rule::N5]
        );
        // DHCP에서는 서브넷을 모른다: 형식만 본다.
        assert!(validate_relay(ip("10.0.0.20"), None, &opts()).is_empty());
    }

    #[test]
    fn n6_relay_must_differ_from_tally_and_gateway() {
        let net = Some((ip("192.168.50.53"), ip("255.255.255.0"), ip("192.168.50.1")));
        assert_eq!(
            rules(&validate_relay(ip("192.168.50.53"), net, &opts())),
            vec![(Rule::N6, Severity::Error)]
        );
        // 명세 N6: 중계 PC = 게이트웨이는 기본 오류(공유기 주소를 잘못 넣은 경우).
        assert_eq!(
            rules(&validate_relay(ip("192.168.50.1"), net, &opts())),
            vec![(Rule::N6, Severity::Error)]
        );
        // 중계 PC가 공유기 역할임을 확인하고 옵션을 켠 경우에만 경고.
        let relaxed = ValidationOptions {
            allow_relay_is_gateway: true,
            ..opts()
        };
        assert_eq!(
            rules(&validate_relay(ip("192.168.50.1"), net, &relaxed)),
            vec![(Rule::N6, Severity::Warning)]
        );
        // 그 옵션이 탈리 IP = 중계 PC까지 풀어 주지는 않는다.
        assert_eq!(
            rules(&validate_relay(ip("192.168.50.53"), net, &relaxed)),
            vec![(Rule::N6, Severity::Error)]
        );
    }

    // ── W1 ~ W5 ──

    #[test]
    fn valid_wifi_passes() {
        assert!(validate_wifi("RackCase-AP", &password("example-pass-1234"), &opts()).is_empty());
        assert!(validate_wifi("교회 2.4G", &password("p+w;d=%1 a!"), &opts()).is_empty());
        // 8자와 63자 경계.
        assert!(validate_wifi("a", &password("12345678"), &opts()).is_empty());
        assert!(errors(&validate_wifi("a", &password(&"x".repeat(63)), &opts())).is_empty());
        // 64자 hex 키.
        assert!(errors(&validate_wifi("a", &password(&"0aF9".repeat(16)), &opts())).is_empty());
    }

    #[test]
    fn w1_password_is_required_unless_open_is_explicit() {
        assert_eq!(
            rules(&validate_wifi("Net", &WifiAuth::Missing, &opts())),
            vec![(Rule::W1, Severity::Error)]
        );
        assert_eq!(
            rules(&validate_wifi("Net", &password(""), &opts())),
            vec![(Rule::W1, Severity::Error)]
        );
        assert_eq!(
            rules(&validate_wifi("Net", &WifiAuth::Open, &opts())),
            vec![(Rule::W1, Severity::Warning)]
        );
    }

    #[test]
    fn w2_ssid_length() {
        assert_eq!(
            errors(&validate_wifi("", &password("12345678"), &opts())),
            vec![Rule::W2]
        );
        let ssid_32 = "s".repeat(32);
        // 32바이트는 허용하되 브라우저 30자 경고.
        assert_eq!(
            rules(&validate_wifi(&ssid_32, &password("12345678"), &opts())),
            vec![(Rule::W4, Severity::Warning)]
        );
        let ssid_33 = "s".repeat(33);
        assert_eq!(
            errors(&validate_wifi(&ssid_33, &password("12345678"), &opts())),
            vec![Rule::W2]
        );
        // 한글 11자 = 33바이트.
        let korean = "가".repeat(11);
        assert_eq!(
            errors(&validate_wifi(&korean, &password("12345678"), &opts())),
            vec![Rule::W2]
        );
        assert!(validate_wifi(&"가".repeat(10), &password("12345678"), &opts()).is_empty());
    }

    #[test]
    fn w3_password_length() {
        for bad in ["1", "1234567"] {
            assert_eq!(
                errors(&validate_wifi("Net", &password(bad), &opts())),
                vec![Rule::W3],
                "{bad}"
            );
        }
        // 64자인데 hex가 아님.
        assert_eq!(
            errors(&validate_wifi("Net", &password(&"z".repeat(64)), &opts())),
            vec![Rule::W3]
        );
        // 65바이트 이상.
        assert_eq!(
            errors(&validate_wifi("Net", &password(&"a".repeat(65)), &opts())),
            vec![Rule::W3]
        );
        // 비ASCII는 경고.
        assert_eq!(
            rules(&validate_wifi("Net", &password("비밀번호123"), &opts())),
            vec![(Rule::W3, Severity::Warning)]
        );
    }

    #[test]
    fn w4_long_password_warns() {
        assert!(validate_wifi("Net", &password(&"a".repeat(30)), &opts()).is_empty());
        assert_eq!(
            rules(&validate_wifi("Net", &password(&"a".repeat(31)), &opts())),
            vec![(Rule::W4, Severity::Warning)]
        );
        assert_eq!(
            rules(&validate_wifi("Net", &password(&"a".repeat(63)), &opts())),
            vec![(Rule::W4, Severity::Warning)]
        );
    }

    #[test]
    fn w5_page_breaking_characters() {
        let relaxed = ValidationOptions {
            allow_html_sensitive_chars: true,
            ..opts()
        };
        // 큰따옴표와 제어 문자는 항상 오류.
        for options in [&opts(), &relaxed] {
            assert_eq!(
                errors(&validate_wifi("My\"Net", &password("12345678"), options)),
                vec![Rule::W5]
            );
            assert_eq!(
                errors(&validate_wifi("Net", &password("1234\"5678"), options)),
                vec![Rule::W5]
            );
            assert_eq!(
                errors(&validate_wifi("Net", &password("1234\u{0}5678"), options)),
                vec![Rule::W5]
            );
            assert_eq!(
                errors(&validate_wifi("Ne\tt", &password("12345678"), options)),
                vec![Rule::W5]
            );
        }
        // < > & 는 기본 오류, 옵션을 켜면 경고.
        for ssid in ["A&B", "A<B", "A>B"] {
            assert_eq!(
                errors(&validate_wifi(ssid, &password("12345678"), &opts())),
                vec![Rule::W5]
            );
            assert_eq!(
                rules(&validate_wifi(ssid, &password("12345678"), &relaxed)),
                vec![(Rule::W5, Severity::Warning)]
            );
        }
        assert_eq!(
            errors(&validate_wifi("Net", &password("1234&5678"), &opts())),
            vec![Rule::W5]
        );
    }

    #[test]
    fn messages_never_contain_the_password() {
        for pwd in [
            "short!x",
            "contains\"quote99",
            "amp&ersand-9988",
            &"q".repeat(70),
        ] {
            for violation in validate_wifi("Net", &password(pwd), &opts()) {
                assert!(!violation.message.contains(pwd), "{violation}");
                assert!(!format!("{violation:?}").contains(pwd));
            }
        }
    }

    // ── T1, T3, W7 ──

    #[test]
    fn device_fields_pass_for_normal_tally() {
        assert!(validate_device_fields(&sample_settings(), &opts()).is_empty());
    }

    #[test]
    fn t1_tally_number_range() {
        let mut settings = sample_settings();
        for good in [1, 40] {
            settings.tally_no = good;
            assert!(validate_device_fields(&settings, &opts()).is_empty());
        }
        for bad in [0, 41, 256] {
            settings.tally_no = bad;
            assert_eq!(
                errors(&validate_device_fields(&settings, &opts())),
                vec![Rule::T1],
                "{bad}"
            );
        }
        settings.tally_no = 8;
        let narrow = ValidationOptions {
            max_tally_no: 4,
            ..opts()
        };
        assert_eq!(
            errors(&validate_device_fields(&settings, &narrow)),
            vec![Rule::T1]
        );
        // 옵션으로 펌웨어 한도를 넘길 수는 없다(41번은 항상 꺼져 있다).
        settings.tally_no = 41;
        let wide = ValidationOptions {
            max_tally_no: 100,
            ..opts()
        };
        assert_eq!(
            errors(&validate_device_fields(&settings, &wide)),
            vec![Rule::T1]
        );
    }

    #[test]
    fn t3_echoed_values_must_be_in_range() {
        let mut settings = sample_settings();
        settings.mode_led1 = 0;
        settings.mode_led2 = 255;
        settings.neopixel_amount = 1001;
        settings.neopixel_status = 4;
        assert_eq!(
            errors(&validate_device_fields(&settings, &opts())),
            vec![Rule::T3, Rule::T3, Rule::T3, Rule::T3]
        );
        let mut settings = sample_settings();
        settings.neopixel_amount = 1000;
        settings.mode_led1 = 4;
        settings.neopixel_status = 1;
        assert!(validate_device_fields(&settings, &opts()).is_empty());
    }

    #[test]
    fn w7_tally_name() {
        let mut settings = sample_settings();
        settings.tally_name = String::new();
        assert_eq!(
            errors(&validate_device_fields(&settings, &opts())),
            vec![Rule::W7]
        );
        settings.tally_name = "n".repeat(31);
        assert_eq!(
            errors(&validate_device_fields(&settings, &opts())),
            vec![Rule::W7]
        );
        settings.tally_name = "n".repeat(30);
        assert!(validate_device_fields(&settings, &opts()).is_empty());
        // 공백이 있는 이름은 경고만(브라우저가 받아 준 이름을 막지 않는다).
        settings.tally_name = "Tally Light 3".into();
        assert_eq!(
            rules(&validate_device_fields(&settings, &opts())),
            vec![(Rule::W7, Severity::Warning)]
        );
        settings.tally_name = "cam\"3".into();
        assert!(errors(&validate_device_fields(&settings, &opts())).contains(&Rule::W5));
    }

    // ── 전체 ──

    #[test]
    fn full_settings_validation() {
        let mut new = sample_settings();
        assert!(validate_settings(&new, &password("old-pass-1234"), &opts()).is_empty());

        new.subnet_mask = ip("255.255.255.255");
        assert_eq!(
            errors(&validate_settings(
                &new,
                &password("old-pass-1234"),
                &opts()
            )),
            vec![Rule::N3]
        );

        // DHCP면 옛 고정 IP 값이 이상해도 보내지 않으므로 보지 않는다.
        new.static_ip = false;
        assert!(validate_settings(&new, &password("old-pass-1234"), &opts()).is_empty());
    }

    #[test]
    fn has_errors_ignores_warnings() {
        let warning = Violation::warning(Rule::T2, None, "w");
        let error = Violation::error(Rule::N6, None, "e");
        assert!(!has_errors(std::slice::from_ref(&warning)));
        assert!(has_errors(&[warning, error.clone()]));
        assert_eq!(error.to_string(), "[N6] e");
        assert_eq!(serde_json::to_value(&error).unwrap()["rule"], "N6");
    }
}
