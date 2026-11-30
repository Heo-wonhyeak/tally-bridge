//! `GET /` 설정 페이지 HTML에서 현재 설정을 읽는다 — 명세 §3.1, §3.2.
//!
//! 탈리에는 JSON API가 없어 HTML을 읽어야 한다. 페이지는 속성이 공백 없이 붙은 압축 형태이고
//! (`type="text"size="30"name="tName"value="…"required/`), 값이 HTML 이스케이프 없이 들어간다.
//! 그래서 정규식 대신 속성 사이 공백을 요구하지 않는 작은 태그 분석기를 쓴다.
//!
//! - 값은 **엔티티를 풀지 않고 그대로** 읽는다(펌웨어가 이스케이프하지 않으므로 그것이 원문이다).
//! - 값에 `"`가 들어가 속성이 깨진 흔적이 보이면 추측하지 않고 오류로 끝낸다.
//! - 오류 메시지에는 읽은 **값을 넣지 않는다**(깨진 페이지에서는 비밀번호 조각일 수 있다).
//! - 값을 읽는 칸(27칸의 입력칸·선택 상자)의 태그에서 속성 이름과 `=` 사이의 빈칸은 읽기 실패가 된다.
//!   **알려진 한 곳만 예외다**: 원본 펌웨어 v3.3.3은 SSID 칸을
//!   `<input type ="text"size="30"maxlength="30"name="ssid"value="…`로 낸다. 분석기를 느슨하게 하지 않고,
//!   분석기에 넘기기 전에 그 머리 그대로인 하나뿐인 SSID 칸의 빈칸만 지운다([`normalize_ssid_quirk`]).
//!   값을 읽는 다른 칸의 빈칸은 여전히 읽기 실패다. 값을 읽지 않는 태그(모르는 추가 칸, 고정 IP의 숨은
//!   칸, 저장 버튼)의 빈칸은 예전부터 실패가 아니다(모르는 칸은 `name` 앞 빈칸이면 `extra_fields`에서
//!   빠진다).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

use serde::Serialize;

use crate::secret::Secret;
use crate::settings::{field, TallySettings};

/// 폼 필드 집합으로 구분한 펌웨어 계열(명세 §3.2). HTTP로는 버전 문자열을 알 수 없다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FirmwareFamily {
    /// v2.0 계열(`tModeLED*` 없음).
    V2_0,
    /// v2.1 ~ v2.1.1.
    V2_1,
    /// v3.0 ~ v3.0.1.
    V3_0,
    /// v3.1 ~ v3.1.3.
    V3_1,
    /// v3.2.0 이상(v3.3.3 포함). 이 계열만 일괄 변경을 지원한다.
    V3_2OrNewer,
}

impl FirmwareFamily {
    /// 사람이 읽을 이름.
    pub fn label(self) -> &'static str {
        match self {
            FirmwareFamily::V2_0 => "v2.0 계열",
            FirmwareFamily::V2_1 => "v2.1 계열",
            FirmwareFamily::V3_0 => "v3.0 계열",
            FirmwareFamily::V3_1 => "v3.1 계열",
            FirmwareFamily::V3_2OrNewer => "v3.2.0 이상",
        }
    }

    /// v3.2.0 이상인지.
    pub fn is_v3_2_or_newer(self) -> bool {
        self == FirmwareFamily::V3_2OrNewer
    }
}

impl fmt::Display for FirmwareFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// 필드 이름 집합으로 펌웨어 계열을 가린다. 탈리 설정 페이지가 아니면 `None`.
pub fn detect_firmware<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<FirmwareFamily> {
    let names: BTreeSet<&str> = names.into_iter().collect();
    let has = |name: &str| names.contains(name);
    if !(has(field::TALLY_NAME) && has(field::TALLY_NO) && has(field::SSID)) {
        return None;
    }
    Some(if has(field::LED_BRIGHTNESS) {
        FirmwareFamily::V3_2OrNewer
    } else if has(field::NEOPIXEL_BRIGHTNESS) {
        FirmwareFamily::V3_1
    } else if has(field::NEOPIXEL_AMOUNT) || has(field::NEOPIXEL_STATUS) {
        FirmwareFamily::V3_0
    } else if has(field::MODE_LED1) || has(field::MODE_LED2) {
        FirmwareFamily::V2_1
    } else {
        FirmwareFamily::V2_0
    })
}

/// 설정 페이지를 읽지 못한 이유.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PageError {
    /// 탈리 설정 페이지가 아니다.
    #[error("탈리 설정 페이지가 아닙니다(설정 입력칸을 찾지 못했습니다).")]
    NotTallyPage,
    /// v3.2.0 미만 펌웨어.
    #[error("지원하지 않는 펌웨어입니다({family}). v3.2.0 이상에서만 일괄 변경합니다.")]
    UnsupportedFirmware {
        /// 필드 집합으로 추정한 계열.
        family: FirmwareFamily,
    },
    /// 있어야 할 입력칸이 없다.
    #[error("설정 페이지에 `{field}` 입력칸이 없습니다.")]
    MissingField {
        /// 폼 필드 이름.
        field: String,
    },
    /// 숫자여야 할 값이 숫자가 아니거나 범위를 벗어났다.
    #[error("`{field}` 값을 숫자로 읽을 수 없습니다.")]
    InvalidNumber {
        /// 폼 필드 이름.
        field: String,
    },
    /// 같은 입력칸이 여러 번 나오고 값이 다르다.
    #[error("`{field}` 입력칸이 여러 번 나와 어느 값이 맞는지 알 수 없습니다.")]
    AmbiguousField {
        /// 폼 필드 이름.
        field: String,
    },
    /// 선택 상자에 선택된 항목이 없다.
    #[error("`{field}`에 선택된 항목이 없습니다. 브라우저로 설정 페이지를 열어 먼저 저장하세요.")]
    NoSelection {
        /// 폼 필드 이름.
        field: String,
    },
    /// 값에 따옴표 등이 들어가 HTML이 깨졌다.
    #[error(
        "`{field}` 입력칸의 HTML이 깨져 있습니다(값에 따옴표가 들어 있을 수 있습니다). \
         브라우저로 값을 고친 뒤 다시 시도하세요."
    )]
    MalformedField {
        /// 폼 필드 이름.
        field: String,
    },
    /// 체크박스와 상태표의 고정 IP 여부가 서로 다르다.
    #[error("고정 IP 사용 여부가 페이지 안에서 서로 다르게 읽혔습니다.")]
    StaticIpMismatch,
}

/// 탈리가 보고한 와이파이 접속 상태(명세 §3.1 "Connection Status").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WifiState {
    /// Connected to network.
    Connected,
    /// Network not found.
    NetworkNotFound,
    /// Invalid password.
    InvalidPassword,
    /// Changing state...
    ChangingState,
    /// Station mode disabled.
    StationDisabled,
    /// Timeout.
    Timeout,
    /// 그 밖의 문구.
    Other,
}

impl WifiState {
    fn from_text(text: &str) -> WifiState {
        let lower = text.to_ascii_lowercase();
        if lower.starts_with("connected") {
            WifiState::Connected
        } else if lower.contains("not found") {
            WifiState::NetworkNotFound
        } else if lower.contains("invalid password") {
            WifiState::InvalidPassword
        } else if lower.contains("changing state") {
            WifiState::ChangingState
        } else if lower.contains("disabled") {
            WifiState::StationDisabled
        } else if lower.contains("timeout") {
            WifiState::Timeout
        } else {
            WifiState::Other
        }
    }
}

/// 페이지 위쪽 상태표에서 읽은 값. 표시용이며 못 읽은 항목은 `None`이다(읽기 실패로 치지 않는다).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TallyStatus {
    /// "Connection Status" 원문.
    pub connection_status: Option<String>,
    /// 접속 상태 분류.
    pub wifi: Option<WifiState>,
    /// 실제 IP("Tally Light IP"). 설정값과 다를 수 있다(DHCP).
    pub ip: Option<Ipv4Addr>,
    /// 실제 서브넷 마스크.
    pub subnet_mask: Option<Ipv4Addr>,
    /// 실제 게이트웨이.
    pub gateway: Option<Ipv4Addr>,
    /// 신호 세기(dBm).
    pub signal_dbm: Option<i32>,
    /// "ATEM switcher status" 원문.
    pub atem_status: Option<String>,
    /// 상태표의 "Static IP: True/False".
    pub static_ip: Option<bool>,
}

/// 설정 페이지에서 읽은 전체 내용.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TallyPage {
    /// 폼의 현재 설정.
    pub settings: TallySettings,
    /// 필드 집합으로 가린 펌웨어 계열.
    pub firmware: FirmwareFamily,
    /// 상태표.
    pub status: TallyStatus,
    /// 이 크레이트가 모르는 입력칸 이름(새 펌웨어일 수 있다). 보내지 않으므로 탈리의 현재값이 유지된다.
    pub extra_fields: Vec<String>,
}

/// 설정 페이지 HTML을 읽는다.
pub fn parse_settings_page(html: &str) -> Result<TallyPage, PageError> {
    // 알려진 한 곳(원본 v3.3.3의 SSID 칸)만 맞춘 글을 읽는다. 바꾼 횟수는 여기서는 쓰지 않는다.
    let (html, _replaced) = normalize_ssid_quirk(html);
    parse_normalized(&html)
}

// ───────────────────────── 알려진 한 곳 맞추기 ─────────────────────────

/// 원본 펌웨어 v3.3.3이 내는 SSID 칸의 머리 전체(값을 여는 따옴표까지). `type`과 `=` 사이에 빈칸이
/// 하나 있다.
const SSID_QUIRK: &str = "<input type =\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"value=\"";
/// 그 빈칸 하나를 지운 모양. 분석기는 이 모양만 읽는다.
const SSID_QUIRK_FIXED: &str =
    "<input type=\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"value=\"";

/// 분석기가 SSID 입력칸으로 읽는 태그(`name`이 `ssid`인 `<input>`)가 시작하는 자리들.
///
/// [`Scan::new`]가 입력칸을 모으는 기준과 같다. 자리는 분석기([`tokenize`])가 정하므로 속성 값·
/// 스크립트·주석 안에 든 글자는 들지 않는다.
fn ssid_input_starts(html: &str) -> Vec<usize> {
    tokenize(html)
        .into_iter()
        .filter_map(|node| match node {
            Node::Open {
                start, name, attrs, ..
            } if name == "input" && attr(&attrs, "name") == Some(field::SSID) => Some(start),
            _ => None,
        })
        .collect()
}

/// 분석기에 넘길 글과 바꾼 횟수(0 또는 1)를 돌려준다.
///
/// 규칙은 하나다: 태그가 시작하는 자리에 정확히 [`SSID_QUIRK`]가 있고, 그 자리의 빈칸 하나를 지운
/// 글([`SSID_QUIRK_FIXED`])에서 SSID 입력칸이 **그 태그 하나뿐**이면 그 글을 넘긴다. 그 밖에는 한
/// 글자도 바꾸지 않는다.
///
/// - 그 머리로 시작하는 태그가 없으면 받은 글 그대로다(예전 분석기와 같은 글을 읽는다). 머리가 한
///   글자라도 다르면 여기에 든다.
/// - SSID 입력칸이 또 있으면(빈칸 없는 정상 칸, 같은 머리의 칸, 저장된 값이 만들어 넣은 칸) 원본
///   펌웨어가 낸 모양이 아니므로 **하나도 바꾸지 않는다**. 그 페이지는 예전처럼 깨진 칸으로 걸린다.
///
/// 예전 분석기는 이 머리로 시작하는 태그를 언제나 깨진 SSID 입력칸으로 읽는다. 그래서
/// - 예전 분석기가 읽던 페이지에는 그런 태그가 없다. 이 함수는 그 페이지를 건드리지 않는다.
/// - 이 함수 때문에 새로 읽히는 페이지는, 하나뿐인 SSID 칸의 이 빈칸 하나만 지우면 예전 분석기가
///   읽던 페이지뿐이다.
fn normalize_ssid_quirk(html: &str) -> (Cow<'_, str>, usize) {
    if !html.contains(SSID_QUIRK) {
        return (Cow::Borrowed(html), 0);
    }
    let Some(at) = ssid_input_starts(html)
        .into_iter()
        .find(|&start| html.as_bytes()[start..].starts_with(SSID_QUIRK.as_bytes()))
    else {
        return (Cow::Borrowed(html), 0);
    };
    let fixed = format!(
        "{}{SSID_QUIRK_FIXED}{}",
        &html[..at],
        &html[at + SSID_QUIRK.len()..]
    );
    if ssid_input_starts(&fixed) != [at] {
        return (Cow::Borrowed(html), 0);
    }
    (Cow::Owned(fixed), 1)
}

/// [`normalize_ssid_quirk`]를 거친 글을 읽는다.
fn parse_normalized(html: &str) -> Result<TallyPage, PageError> {
    let scan = Scan::new(html);
    let family = detect_firmware(scan.field_names()).ok_or(PageError::NotTallyPage)?;
    if !family.is_v3_2_or_newer() {
        return Err(PageError::UnsupportedFirmware { family });
    }

    let password = scan.input(field::PASSWORD)?;
    let status = scan.status();
    let static_ip = scan.static_ip()?;
    if status
        .static_ip
        .is_some_and(|reported| reported != static_ip)
    {
        return Err(PageError::StaticIpMismatch);
    }

    let settings = TallySettings {
        tally_name: scan.input(field::TALLY_NAME)?.to_string(),
        tally_no: scan.number(field::TALLY_NO)?,
        mode_led1: scan.choice(field::MODE_LED1)?,
        mode_led2: scan.choice(field::MODE_LED2)?,
        led_brightness: scan.number(field::LED_BRIGHTNESS)?,
        neopixel_amount: scan.number(field::NEOPIXEL_AMOUNT)?,
        neopixel_status: scan.choice(field::NEOPIXEL_STATUS)?,
        neopixel_brightness: scan.number(field::NEOPIXEL_BRIGHTNESS)?,
        wifi_ssid: scan.input(field::SSID)?.to_string(),
        wifi_password: (!password.is_empty()).then(|| Secret::new(password)),
        static_ip,
        tally_ip: scan.ip(field::TALLY_IP)?,
        subnet_mask: scan.ip(field::SUBNET_MASK)?,
        gateway: scan.ip(field::GATEWAY)?,
        relay_ip: scan.ip(field::RELAY_IP)?,
    };

    let known: BTreeSet<&str> = field::all().collect();
    let extra_fields = scan
        .field_names()
        .filter(|name| !known.contains(name))
        .map(str::to_string)
        .collect();

    Ok(TallyPage {
        settings,
        firmware: family,
        status,
        extra_fields,
    })
}

// ───────────────────────── 태그 분석기 ─────────────────────────

struct Attr<'a> {
    /// 소문자로 바꾼 속성 이름.
    name: String,
    value: Option<&'a str>,
}

enum Node<'a> {
    Open {
        /// 태그를 여는 `<`의 바이트 위치.
        start: usize,
        name: String,
        attrs: Vec<Attr<'a>>,
        malformed: bool,
    },
    Close {
        name: String,
    },
    Text(&'a str),
}

fn find_byte(bytes: &[u8], from: usize, needle: u8) -> Option<usize> {
    bytes
        .get(from..)?
        .iter()
        .position(|&b| b == needle)
        .map(|offset| from + offset)
}

/// 대소문자를 가리지 않고 `needle`(소문자 ASCII)을 찾는다.
fn find_ascii_ci(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
        .map(|offset| from + offset)
}

/// HTML을 태그와 글자 토막으로 나눈다. 구분자가 모두 ASCII라 자르는 위치는 항상 글자 경계다.
fn tokenize(html: &str) -> Vec<Node<'_>> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut nodes = Vec::new();
    let mut i = 0;
    while i < len {
        if bytes[i] != b'<' {
            let end = find_byte(bytes, i, b'<').unwrap_or(len);
            nodes.push(Node::Text(&html[i..end]));
            i = end;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            i = find_ascii_ci(bytes, i + 4, b"-->").map_or(len, |p| p + 3);
            continue;
        }
        match bytes.get(i + 1).copied() {
            Some(b'/') => {
                let end = find_byte(bytes, i, b'>').unwrap_or(len);
                let name = html[i + 2..end].trim().to_ascii_lowercase();
                nodes.push(Node::Close { name });
                i = (end + 1).min(len);
            }
            Some(c) if c.is_ascii_alphabetic() => {
                let (node, mut next) = parse_open_tag(html, i);
                // 스크립트·스타일 안의 '<'는 태그가 아니다.
                if let Node::Open { name, .. } = &node {
                    if name == "script" || name == "style" {
                        let closing = format!("</{name}");
                        next = match find_ascii_ci(bytes, next, closing.as_bytes()) {
                            Some(p) => find_byte(bytes, p, b'>').map_or(len, |end| end + 1),
                            None => len,
                        };
                    }
                }
                nodes.push(node);
                i = next;
            }
            Some(b'!') | Some(b'?') => {
                i = find_byte(bytes, i, b'>').map_or(len, |end| end + 1);
            }
            _ => {
                // 태그가 아닌 '<' 한 글자.
                nodes.push(Node::Text(&html[i..i + 1]));
                i += 1;
            }
        }
    }
    nodes
}

fn parse_open_tag(html: &str, start: usize) -> (Node<'_>, usize) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = start + 1;
    let name_start = i;
    while i < len && bytes[i].is_ascii_alphanumeric() {
        i += 1;
    }
    let name = html[name_start..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut malformed = false;
    loop {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= len {
            malformed = true;
            break;
        }
        if bytes[i] == b'>' {
            i += 1;
            break;
        }
        let attr_start = i;
        while i < len && !(bytes[i].is_ascii_whitespace() || matches!(bytes[i], b'=' | b'>' | b'/'))
        {
            i += 1;
        }
        let raw_name = &html[attr_start..i];
        if raw_name.is_empty() {
            // 이름 없이 '='가 나왔다.
            malformed = true;
            i += 1;
            continue;
        }
        if raw_name.contains(['"', '\'', '<']) {
            // 앞 속성 값에 따옴표가 있어 값이 일찍 끝난 흔적.
            malformed = true;
        }
        let mut value = None;
        if i < len && bytes[i] == b'=' {
            i += 1;
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                let value_start = i + 1;
                match find_byte(bytes, value_start, quote) {
                    Some(end) => {
                        value = Some(&html[value_start..end]);
                        i = end + 1;
                    }
                    None => {
                        malformed = true;
                        value = Some(&html[value_start..]);
                        i = len;
                    }
                }
            } else {
                let value_start = i;
                while i < len && !(bytes[i].is_ascii_whitespace() || bytes[i] == b'>') {
                    i += 1;
                }
                value = Some(&html[value_start..i]);
            }
        }
        let attr_name = raw_name.to_ascii_lowercase();
        if attrs.iter().any(|a: &Attr<'_>| a.name == attr_name) {
            // 한 태그에 같은 속성이 두 번: 값 안의 `"value="` 같은 글자가 속성으로 읽힌 흔적이다.
            // 첫 값만 믿고 잘린 값을 읽지 않도록 태그 전체를 깨진 것으로 본다.
            malformed = true;
        }
        attrs.push(Attr {
            name: attr_name,
            value,
        });
    }
    (
        Node::Open {
            start,
            name,
            attrs,
            malformed,
        },
        i,
    )
}

fn attr<'a>(attrs: &[Attr<'a>], name: &str) -> Option<&'a str> {
    attrs.iter().find(|a| a.name == name).and_then(|a| a.value)
}

fn has_attr(attrs: &[Attr<'_>], name: &str) -> bool {
    attrs.iter().any(|a| a.name == name)
}

// ───────────────────────── 필드 수집 ─────────────────────────

struct InputTag<'a> {
    /// 소문자 `type`.
    kind: String,
    value: Option<&'a str>,
    checked: bool,
    malformed: bool,
}

#[derive(Default)]
struct SelectTag<'a> {
    selected: Vec<Option<&'a str>>,
    malformed: bool,
}

struct Scan<'a> {
    inputs: BTreeMap<&'a str, Vec<InputTag<'a>>>,
    selects: BTreeMap<&'a str, Vec<SelectTag<'a>>>,
    /// 공백을 정리한 글자 토막(빈 것 제외).
    texts: Vec<String>,
}

fn normalize_text(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl<'a> Scan<'a> {
    fn new(html: &'a str) -> Scan<'a> {
        let mut scan = Scan {
            inputs: BTreeMap::new(),
            selects: BTreeMap::new(),
            texts: Vec::new(),
        };
        let mut current_select: Option<&'a str> = None;
        // 바로 앞 노드가 이름 있는 <input>이면 그 이름.
        let mut previous_input: Option<&'a str> = None;
        for node in tokenize(html) {
            let mut this_input = None;
            match node {
                Node::Open {
                    name,
                    attrs,
                    malformed,
                    ..
                } => match name.as_str() {
                    "input" => {
                        if let Some(field_name) = attr(&attrs, "name") {
                            this_input = Some(field_name);
                            scan.inputs.entry(field_name).or_default().push(InputTag {
                                kind: attr(&attrs, "type").unwrap_or("text").to_ascii_lowercase(),
                                value: attr(&attrs, "value"),
                                checked: has_attr(&attrs, "checked"),
                                malformed,
                            });
                        }
                    }
                    "select" => {
                        current_select = attr(&attrs, "name");
                        if let Some(field_name) = current_select {
                            scan.selects.entry(field_name).or_default().push(SelectTag {
                                selected: Vec::new(),
                                malformed,
                            });
                        }
                    }
                    "option" => {
                        let select = current_select
                            .and_then(|field_name| scan.selects.get_mut(field_name))
                            .and_then(|tags| tags.last_mut());
                        if let Some(select) = select {
                            select.malformed |= malformed;
                            if has_attr(&attrs, "selected") {
                                select.selected.push(attr(&attrs, "value"));
                            }
                        }
                    }
                    _ => {}
                },
                Node::Close { name } => {
                    if name == "select" {
                        current_select = None;
                    }
                }
                Node::Text(text) => {
                    // 값에 `">`가 있으면 태그가 일찍 닫히고 나머지가 글자로 흘러나온다.
                    if text.contains('"') {
                        if let Some(tags) =
                            previous_input.and_then(|field_name| scan.inputs.get_mut(field_name))
                        {
                            if let Some(tag) = tags.last_mut() {
                                tag.malformed = true;
                            }
                        }
                    }
                    let normalized = normalize_text(text);
                    if !normalized.is_empty() {
                        scan.texts.push(normalized);
                    }
                }
            }
            previous_input = this_input;
        }
        scan
    }

    fn field_names(&self) -> impl Iterator<Item = &'a str> + '_ {
        let names: BTreeSet<&'a str> = self
            .inputs
            .keys()
            .chain(self.selects.keys())
            .copied()
            .collect();
        names.into_iter()
    }

    /// 글자 입력칸의 값.
    fn input(&self, name: &str) -> Result<&'a str, PageError> {
        let tags = self
            .inputs
            .get(name)
            .filter(|tags| !tags.is_empty())
            .ok_or_else(|| PageError::MissingField { field: name.into() })?;
        if tags.iter().any(|tag| tag.malformed) {
            return Err(PageError::MalformedField { field: name.into() });
        }
        let first = tags[0].value.unwrap_or("");
        if tags.iter().any(|tag| tag.value.unwrap_or("") != first) {
            return Err(PageError::AmbiguousField { field: name.into() });
        }
        Ok(first)
    }

    /// 선택 상자에서 선택된 값. 선택 상자가 없으면 같은 이름의 입력칸을 본다.
    fn choice_text(&self, name: &str) -> Result<&'a str, PageError> {
        let Some(tags) = self.selects.get(name) else {
            return self.input(name);
        };
        let [select] = tags.as_slice() else {
            return Err(PageError::AmbiguousField { field: name.into() });
        };
        if select.malformed {
            return Err(PageError::MalformedField { field: name.into() });
        }
        match select.selected.as_slice() {
            [] => Err(PageError::NoSelection { field: name.into() }),
            [Some(value)] => Ok(value),
            [None] => Err(PageError::InvalidNumber { field: name.into() }),
            _ => Err(PageError::AmbiguousField { field: name.into() }),
        }
    }

    fn number<T: FromStr>(&self, name: &str) -> Result<T, PageError> {
        parse_number(name, self.input(name)?)
    }

    fn choice<T: FromStr>(&self, name: &str) -> Result<T, PageError> {
        parse_number(name, self.choice_text(name)?)
    }

    fn ip(&self, names: [&str; 4]) -> Result<Ipv4Addr, PageError> {
        let mut octets = [0u8; 4];
        for (octet, name) in octets.iter_mut().zip(names) {
            *octet = self.number(name)?;
        }
        Ok(Ipv4Addr::from(octets))
    }

    /// 고정 IP 체크박스. 같은 이름의 숨은 필드는 보지 않는다.
    fn static_ip(&self) -> Result<bool, PageError> {
        let name = field::STATIC_IP;
        let boxes: Vec<&InputTag<'_>> = self
            .inputs
            .get(name)
            .map(|tags| tags.iter().filter(|tag| tag.kind == "checkbox").collect())
            .unwrap_or_default();
        match boxes.as_slice() {
            [] => Err(PageError::MissingField { field: name.into() }),
            [checkbox] if checkbox.malformed => {
                Err(PageError::MalformedField { field: name.into() })
            }
            [checkbox] => Ok(checkbox.checked),
            _ => Err(PageError::AmbiguousField { field: name.into() }),
        }
    }

    /// `label` 뒤에 오는 값 후보들. 같은 토막의 콜론 뒤 글자이거나 바로 다음 토막이다.
    fn labelled(&self, label: &str) -> Vec<&str> {
        let mut found = Vec::new();
        for (index, text) in self.texts.iter().enumerate() {
            let Some(head) = text.get(..label.len()) else {
                continue;
            };
            if !head.eq_ignore_ascii_case(label) {
                continue;
            }
            let rest = text[label.len()..].trim_start();
            let rest = match rest.strip_prefix(':') {
                Some(after_colon) => after_colon.trim(),
                None if rest.is_empty() => "",
                None => continue,
            };
            if !rest.is_empty() {
                found.push(rest);
            } else if let Some(next) = self.texts.get(index + 1) {
                found.push(next.as_str());
            }
        }
        found
    }

    fn status(&self) -> TallyStatus {
        let first = |label: &str| self.labelled(label).first().map(|text| text.to_string());
        let ip = |label: &str| {
            self.labelled(label)
                .into_iter()
                .find_map(|text| text.parse::<Ipv4Addr>().ok())
        };
        let connection_status = first("Connection Status");
        TallyStatus {
            wifi: connection_status.as_deref().map(WifiState::from_text),
            connection_status,
            ip: ip("Tally Light IP"),
            subnet_mask: ip("Subnet mask"),
            gateway: ip("Gateway"),
            signal_dbm: self
                .labelled("Signal strength")
                .into_iter()
                .find_map(parse_leading_int),
            atem_status: first("ATEM switcher status"),
            static_ip: self.labelled("Static IP").into_iter().find_map(|text| {
                if text.eq_ignore_ascii_case("true") {
                    Some(true)
                } else if text.eq_ignore_ascii_case("false") {
                    Some(false)
                } else {
                    None
                }
            }),
        }
    }
}

/// 숫자만으로 된 값을 읽는다(부호·공백·빈 값은 오류).
fn parse_number<T: FromStr>(name: &str, text: &str) -> Result<T, PageError> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PageError::InvalidNumber { field: name.into() });
    }
    text.parse()
        .map_err(|_| PageError::InvalidNumber { field: name.into() })
}

/// "-58 dBm" → -58.
fn parse_leading_int(text: &str) -> Option<i32> {
    let end = text
        .char_indices()
        .find(|&(index, c)| !(c.is_ascii_digit() || (index == 0 && c == '-')))
        .map_or(text.len(), |(index, _)| index);
    text[..end].parse().ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// 원본 v3.3.3 소스를 따라 재현한 페이지의 태그 모양(표 하나 안의 상태 줄과 폼, SSID 칸의
    /// `type ="text"`, 체크박스의 `…"checked/>`, `</td>` 없는 ATEM 주소 줄)에 맞춘 합성 페이지.
    /// 펌웨어 문자열을 옮긴 것이 아니고, 실기에서 받은 페이지도 아니다(실기 대조는 README의 체크리스트).
    const PAGE: &str = include_str!("../tests/fixtures/settings_page_v3_2plus.html");
    /// 배터리 표시판(빨강만): 상태표에 `Battery voltage` 줄, 폼에 `batRed` 칸이 더 있다.
    const BATTERY_RED: &str = include_str!("../tests/fixtures/settings_page_battery_red.html");
    /// 배터리 표시판(빨강·초록): `batGreen` 칸도 있다.
    const BATTERY_RED_GREEN: &str =
        include_str!("../tests/fixtures/settings_page_battery_red_green.html");

    /// 고정 IP 체크박스가 켜진 모양과 꺼진 모양.
    const CHECKED: &str = "onchange=\"toggleStaticIPFields()\"checked/>";
    const UNCHECKED: &str = "onchange=\"toggleStaticIPFields()\"/>";
    /// 상태표의 "Static IP" 값 칸.
    const STATUS_STATIC_TRUE: &str = "<td colspan=\"2\">True</td>";
    const STATUS_STATIC_FALSE: &str = "<td colspan=\"2\">False</td>";

    /// `from`이 정확히 한 번 나올 때만 바꾼다(바꿀 자리가 없어 시험이 헛도는 일을 막는다).
    #[track_caller]
    fn swap(html: &str, from: &str, to: &str) -> String {
        assert_eq!(
            html.matches(from).count(),
            1,
            "바꿀 자리가 하나가 아니다: {from}"
        );
        html.replace(from, to)
    }

    #[test]
    fn parses_connected_page() {
        let page = parse_settings_page(PAGE).unwrap();
        assert_eq!(page.firmware, FirmwareFamily::V3_2OrNewer);
        assert!(page.extra_fields.is_empty());
        let s = &page.settings;
        assert_eq!(s.tally_name, "tally-03");
        assert_eq!(s.tally_no, 3);
        assert_eq!(s.mode_led1, 1);
        assert_eq!(s.mode_led2, 2);
        assert_eq!(s.led_brightness, 255);
        assert_eq!(s.neopixel_amount, 8);
        assert_eq!(s.neopixel_status, 3);
        assert_eq!(s.neopixel_brightness, 120);
        assert_eq!(s.wifi_ssid, "VisionHall-AP");
        assert_eq!(
            s.wifi_password.as_ref().unwrap().expose(),
            "fixture-pass-1234"
        );
        assert!(s.static_ip);
        assert_eq!(s.tally_ip, Ipv4Addr::new(192, 168, 0, 53));
        assert_eq!(s.subnet_mask, Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(s.gateway, Ipv4Addr::new(192, 168, 0, 1));
        assert_eq!(s.relay_ip, Ipv4Addr::new(192, 168, 0, 10));

        let st = &page.status;
        assert_eq!(
            st.connection_status.as_deref(),
            Some("Connected to network")
        );
        assert_eq!(st.wifi, Some(WifiState::Connected));
        assert_eq!(st.ip, Some(Ipv4Addr::new(192, 168, 0, 53)));
        assert_eq!(st.subnet_mask, Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(st.gateway, Some(Ipv4Addr::new(192, 168, 0, 1)));
        assert_eq!(st.signal_dbm, Some(-58));
        assert_eq!(st.atem_status.as_deref(), Some("Connected"));
        assert_eq!(st.static_ip, Some(true));
    }

    #[test]
    fn debug_and_json_of_page_hide_password() {
        let page = parse_settings_page(PAGE).unwrap();
        assert!(!format!("{page:?}").contains("fixture-pass"));
        assert!(!serde_json::to_string(&page)
            .unwrap()
            .contains("fixture-pass"));
    }

    #[test]
    fn ap_mode_page_has_no_password_and_dhcp() {
        // 설정 AP로 접속했을 때: pwd가 비어 있고 고정 IP가 꺼져 있다.
        let html = swap(PAGE, "value=\"fixture-pass-1234\"", "value=\"\"");
        let html = swap(&html, CHECKED, UNCHECKED);
        let html = swap(&html, STATUS_STATIC_TRUE, STATUS_STATIC_FALSE);
        let html = swap(&html, "Connected to network", "Network not found");
        let page = parse_settings_page(&html).unwrap();
        assert_eq!(page.settings.wifi_password, None);
        assert!(!page.settings.static_ip);
        assert_eq!(page.status.wifi, Some(WifiState::NetworkNotFound));
        // 옛 고정 IP 값은 그대로 읽힌다.
        assert_eq!(page.settings.tally_ip, Ipv4Addr::new(192, 168, 0, 53));
    }

    #[test]
    fn spaced_attributes_and_single_quotes_also_parse() {
        let html = PAGE
            .replace(
                "<input type=\"text\"size=\"30\"maxlength=\"30\"name=\"tName\"value=\"tally-03\"required/>",
                "<INPUT type='text' size='30' NAME='tName' VALUE='tally-03' required />",
            )
            .replace("value=\"2\"selected>", "value=\"2\" selected=\"selected\">");
        let page = parse_settings_page(&html).unwrap();
        assert_eq!(page.settings.tally_name, "tally-03");
        assert_eq!(page.settings.mode_led2, 2);
    }

    #[test]
    fn values_are_not_entity_decoded() {
        let html = PAGE.replace("value=\"VisionHall-AP\"", "value=\"A&amp;B <net>\"");
        let page = parse_settings_page(&html).unwrap();
        assert_eq!(page.settings.wifi_ssid, "A&amp;B <net>");
    }

    #[test]
    fn non_tally_page_is_rejected() {
        let err = parse_settings_page(
            "<html><body><h1>Router login</h1><input name=\"user\"></body></html>",
        )
        .unwrap_err();
        assert_eq!(err, PageError::NotTallyPage);
        assert_eq!(
            parse_settings_page("").unwrap_err(),
            PageError::NotTallyPage
        );
    }

    fn without_field(html: &str, name: &str) -> String {
        // 해당 입력칸의 name을 다른 이름으로 바꿔 없는 것처럼 만든다.
        html.replace(&format!("name=\"{name}\""), "name=\"zzz\"")
    }

    #[test]
    fn firmware_family_from_field_set() {
        let v3_1 = without_field(PAGE, "ledBright");
        assert_eq!(
            parse_settings_page(&v3_1).unwrap_err(),
            PageError::UnsupportedFirmware {
                family: FirmwareFamily::V3_1
            }
        );
        let v3_0 = without_field(&v3_1, "neoPxBright");
        assert_eq!(
            parse_settings_page(&v3_0).unwrap_err(),
            PageError::UnsupportedFirmware {
                family: FirmwareFamily::V3_0
            }
        );
        let v2_1 = without_field(&without_field(&v3_0, "neoPxAmount"), "neoPxStatus");
        assert_eq!(
            parse_settings_page(&v2_1).unwrap_err(),
            PageError::UnsupportedFirmware {
                family: FirmwareFamily::V2_1
            }
        );
        let v2_0 = without_field(&without_field(&v2_1, "tModeLED1"), "tModeLED2");
        assert_eq!(
            parse_settings_page(&v2_0).unwrap_err(),
            PageError::UnsupportedFirmware {
                family: FirmwareFamily::V2_0
            }
        );
        assert_eq!(detect_firmware(["tName", "tNo"]), None);
        assert_eq!(
            detect_firmware(field::all()),
            Some(FirmwareFamily::V3_2OrNewer)
        );
    }

    #[test]
    fn missing_relay_fields_are_reported() {
        // 테스트 서버 빌드에는 aIP 칸이 없다(명세 §2.3).
        let html = without_field(PAGE, "aIP3");
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::MissingField {
                field: "aIP3".into()
            }
        );
    }

    #[test]
    fn unknown_fields_are_listed() {
        let html = PAGE.replace(
            "</form>",
            "<input type=\"text\"name=\"futureField\"value=\"1\"/></form>",
        );
        let page = parse_settings_page(&html).unwrap();
        assert_eq!(page.extra_fields, vec!["futureField".to_string()]);
    }

    #[test]
    fn non_numeric_values_are_errors_without_echoing_the_value() {
        let html = PAGE.replace("name=\"tNo\"value=\"3\"", "name=\"tNo\"value=\"secretish\"");
        let err = parse_settings_page(&html).unwrap_err();
        assert_eq!(
            err,
            PageError::InvalidNumber {
                field: "tNo".into()
            }
        );
        assert!(!err.to_string().contains("secretish"));

        let html = PAGE.replace(
            "name=\"tIP4\"pattern=\"\\d{0,3}\"value=\"53\"",
            "name=\"tIP4\"value=\"\"",
        );
        assert_ne!(html, PAGE);
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::InvalidNumber {
                field: "tIP4".into()
            }
        );
        let html = PAGE.replace(
            "name=\"gate1\"pattern=\"\\d{0,3}\"value=\"192\"",
            "name=\"gate1\"value=\"256\"",
        );
        assert_ne!(html, PAGE);
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::InvalidNumber {
                field: "gate1".into()
            }
        );
    }

    #[test]
    fn fresh_chip_number_256_is_readable() {
        // 새 칩은 tNo 칸에 256이 보인다(명세 §4.2). 읽기는 되고 검증 단계에서 거부한다.
        let html = PAGE.replace("name=\"tNo\"value=\"3\"", "name=\"tNo\"value=\"256\"");
        assert_eq!(parse_settings_page(&html).unwrap().settings.tally_no, 256);
    }

    #[test]
    fn select_without_selection_is_an_error() {
        let html = PAGE.replace(
            "<option value=\"1\"selected>Normal",
            "<option value=\"1\">Normal",
        );
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::NoSelection {
                field: "tModeLED1".into()
            }
        );
    }

    #[test]
    fn quote_inside_value_is_detected() {
        // SSID에 따옴표: 속성이 일찍 끝나고 나머지가 속성 이름처럼 보인다.
        let html = PAGE.replace("value=\"VisionHall-AP\"", "value=\"Vision\"Hall\"");
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::MalformedField {
                field: "ssid".into()
            }
        );
        // 비밀번호에 `">`: 태그가 일찍 닫히고 나머지가 글자로 흘러나온다.
        let html = PAGE.replace("value=\"fixture-pass-1234\"", "value=\"abc\">def9876\"");
        let err = parse_settings_page(&html).unwrap_err();
        assert_eq!(
            err,
            PageError::MalformedField {
                field: "pwd".into()
            }
        );
        assert!(!err.to_string().contains("def9876"));
    }

    #[test]
    fn value_that_smuggles_a_duplicate_attribute_is_detected() {
        // 비밀번호 `abcdefgh"value="ijklmnop`: 이스케이프 없이 들어가면 value 속성이 두 개가 된다.
        // 첫 값(abcdefgh)만 읽으면 잘린 비밀번호가 백업·되돌리기에 쓰인다.
        let html = PAGE.replace(
            "value=\"fixture-pass-1234\"",
            "value=\"abcdefgh\"value=\"ijklmnop\"",
        );
        assert_ne!(html, PAGE);
        let err = parse_settings_page(&html).unwrap_err();
        assert_eq!(
            err,
            PageError::MalformedField {
                field: "pwd".into()
            }
        );
        assert!(!err.to_string().contains("abcdefgh") && !err.to_string().contains("ijklmnop"));

        // 이름 `cam"name="other`: name 속성이 두 개.
        let html = PAGE.replace("value=\"tally-03\"", "value=\"cam\"name=\"other\"");
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::MalformedField {
                field: "tName".into()
            }
        );
        // SSID `Hall"size="9`: 값이 아닌 속성이 겹쳐도 태그를 믿지 않는다.
        let html = PAGE.replace("value=\"VisionHall-AP\"", "value=\"Hall\"size=\"9\"");
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::MalformedField {
                field: "ssid".into()
            }
        );
        // 선택 상자의 option도 마찬가지.
        let html = PAGE.replace(
            "<option value=\"1\"selected>Normal",
            "<option value=\"1\"value=\"4\"selected>Normal",
        );
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::MalformedField {
                field: "tModeLED1".into()
            }
        );
    }

    #[test]
    fn duplicated_field_with_different_values_is_ambiguous() {
        let html = PAGE.replace(
            "</form>",
            "<input type=\"text\"name=\"tName\"value=\"Other\"/></form>",
        );
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::AmbiguousField {
                field: "tName".into()
            }
        );
        // SSID 칸이 둘인 경우: 빈칸 없는 모양의 페이지에서는 예전과 같이 어느 값인지 알 수 없다는 오류다.
        let duplicate = "<input type=\"text\"name=\"ssid\"value=\"Other\"/></form>";
        let plain = PAGE.replace(SSID_QUIRK, SSID_QUIRK_FIXED);
        assert_ne!(plain, PAGE);
        assert_eq!(
            parse_settings_page(&plain.replace("</form>", duplicate)).unwrap_err(),
            PageError::AmbiguousField {
                field: "ssid".into()
            }
        );
        // 실제 모양의 페이지에서는 SSID 입력칸이 둘이면 알려진 한 곳을 맞추지 않으므로 깨진 칸이다.
        assert_eq!(
            parse_settings_page(&PAGE.replace("</form>", duplicate)).unwrap_err(),
            PageError::MalformedField {
                field: "ssid".into()
            }
        );
    }

    #[test]
    fn static_ip_mismatch_between_checkbox_and_status_is_an_error() {
        let html = swap(PAGE, STATUS_STATIC_TRUE, STATUS_STATIC_FALSE);
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::StaticIpMismatch
        );
        let html = swap(PAGE, CHECKED, UNCHECKED);
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::StaticIpMismatch
        );
    }

    #[test]
    fn status_table_is_optional() {
        // 상태 줄을 모두 뺀다(표 머리 줄과 폼만 남는다).
        let start = PAGE.find("<tr><td>Connection Status:").unwrap();
        let end = PAGE.find("<form").unwrap();
        let html = format!("{}{}", &PAGE[..start], &PAGE[end..]);
        let page = parse_settings_page(&html).unwrap();
        assert_eq!(page.status.connection_status, None);
        assert_eq!(page.status.static_ip, None);
        assert!(page.settings.static_ip);
    }

    #[test]
    fn script_content_is_skipped() {
        // 스크립트 안의 '<'와 따옴표가 태그·입력칸으로 읽히지 않는다.
        let html = swap(
            PAGE,
            "<style>",
            "<script>if(a<b){x='<input name=\"ssid\"value=\"Fake\">'}</script><style>",
        );
        assert_eq!(
            parse_settings_page(&html).unwrap().settings.wifi_ssid,
            "VisionHall-AP"
        );
    }

    #[test]
    fn truncated_page_is_an_error_not_a_guess() {
        let cut = PAGE.find("name=\"mask3\"").unwrap();
        let err = parse_settings_page(&PAGE[..cut]).unwrap_err();
        assert!(matches!(
            err,
            PageError::MissingField { .. } | PageError::MalformedField { .. }
        ));
    }

    // ───────── 실제 v3.3.3 모양: 속성 이름과 '=' 사이의 빈칸 ─────────

    #[test]
    fn real_page_shape_with_a_space_before_equals_parses() {
        // 원본 v3.3.3은 SSID 칸만 `type ="text"`로 쓴다. 예전 분석기는 이것을 깨진 칸으로 봤다.
        let ssid_input =
            "<input type =\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"value=\"VisionHall-AP\"required/>";
        for html in [PAGE, BATTERY_RED, BATTERY_RED_GREEN] {
            assert_eq!(html.matches(ssid_input).count(), 1);
            assert_eq!(
                parse_settings_page(html).unwrap().settings.wifi_ssid,
                "VisionHall-AP"
            );
        }
        // 실제 모양의 나머지: 폼이 표 안에 있고, ATEM 주소 줄은 `</td>` 없이 끝나고, 숨은 칸에는
        // `disabled`가 없다.
        assert!(PAGE.contains("<tr><td><br></td></tr><form action=\"/save\"method=\"post\"><tr>"));
        assert!(PAGE.contains("name=\"aIP4\"pattern=\"\\d{0,3}\"value=\"10\"required/></tr>"));
        assert!(PAGE.contains(
            "<input type=\"hidden\"id=\"staticIPHidden\"name=\"staticIP\"value=\"false\"/>"
        ));
    }

    #[test]
    fn dhcp_page_reads_unchecked_checkbox() {
        let html = swap(PAGE, CHECKED, UNCHECKED);
        let html = swap(&html, STATUS_STATIC_TRUE, STATUS_STATIC_FALSE);
        let page = parse_settings_page(&html).unwrap();
        assert!(!page.settings.static_ip);
        assert_eq!(page.status.static_ip, Some(false));
    }

    #[test]
    fn battery_pages_parse_and_list_the_battery_fields_as_extra() {
        let original = parse_settings_page(PAGE).unwrap();
        for (html, extra) in [
            (BATTERY_RED, vec!["batRed"]),
            (BATTERY_RED_GREEN, vec!["batGreen", "batRed"]),
        ] {
            assert!(
                html.contains("<tr><td>Battery voltage:</td><td colspan=\"2\">3.95 V</td></tr>")
            );
            let page = parse_settings_page(html).unwrap();
            assert_eq!(page.extra_fields, extra);
            // 27칸의 값과 상태표는 원본 모양과 똑같이 읽힌다.
            assert_eq!(page.settings, original.settings);
            assert_eq!(page.status, original.status);
            assert_eq!(page.firmware, FirmwareFamily::V3_2OrNewer);
            // 저장 본문은 27칸이고 배터리 칸은 없다(보내지 않으므로 탈리의 현재값이 유지된다).
            let body = crate::encode::encode_save_form(&page.settings);
            let names: Vec<&str> = body
                .expose()
                .split('&')
                .map(|pair| pair.split_once('=').unwrap().0)
                .collect();
            assert_eq!(names, field::all().collect::<Vec<_>>());
            assert_eq!(names.len(), 27);
            assert!(!body.expose().contains("bat"));
        }
        // 초록 기준을 정하지 않은 탈리는 칸이 비어 있다. 그래도 읽힌다.
        let html = swap(
            BATTERY_RED_GREEN,
            "name=\"batGreen\"value=\"4.05\"",
            "name=\"batGreen\"value=\"\"",
        );
        assert_eq!(
            parse_settings_page(&html).unwrap().extra_fields,
            vec!["batGreen", "batRed"]
        );
    }

    // ───────── 알려진 한 곳: 원본 v3.3.3 SSID 칸의 `<input type ="text"…` ─────────

    /// 값이 든 원본 모양의 SSID 칸 전체. fixture마다 정확히 한 번 나온다.
    const SSID_INPUT: &str = "<input type =\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"value=\"VisionHall-AP\"required/>";
    /// 원본 펌웨어가 다른 칸에는 내지 않는 짧은 조각(`type`과 `=` 사이의 빈칸).
    const SHORT_QUIRK: &str = "<input type =\"text\"";

    /// SSID 칸의 빈칸 하나만 없앤 사본. 예전(7b83c73) 분석기가 읽던 모양이다.
    #[track_caller]
    fn despaced(html: &str) -> String {
        swap(html, SSID_QUIRK, SSID_QUIRK_FIXED)
    }

    /// 예전(7b83c73) 분석기의 판정. `parse_normalized`는 그 분석기 그대로다(정규화를 거치지 않는다).
    fn head(html: &str) -> Result<TallyPage, PageError> {
        parse_normalized(html)
    }

    /// 정규화가 한 글자도 바꾸지 않고 받은 글을 그대로 넘기는지. 그러면 판정은 예전 분석기의 것이다.
    #[track_caller]
    fn assert_untouched(html: &str) {
        let (text, replaced) = normalize_ssid_quirk(html);
        assert!(matches!(text, Cow::Borrowed(_)), "글을 새로 만들었다");
        assert_eq!(text, html);
        assert_eq!(replaced, 0);
        assert_eq!(parse_settings_page(html), head(html));
    }

    /// 정규화가 SSID 칸의 빈칸 하나만 지우는지. 그러면 판정은 예전 분석기가 그 사본을 읽은 것이다.
    #[track_caller]
    fn assert_fixed_once(html: &str) {
        let (text, replaced) = normalize_ssid_quirk(html);
        assert_eq!(replaced, 1);
        assert_eq!(text, despaced(html));
        assert_eq!(text.len() + 1, html.len());
        assert_eq!(parse_settings_page(html), head(&despaced(html)));
    }

    /// 탈리가 하듯 저장된 값을 이스케이프 없이 넣은 페이지. SSID는 상태표에도 찍힌다.
    #[track_caller]
    fn with_stored_value(page: &str, name: &str, stored: &str) -> String {
        match name {
            "tName" => swap(page, "value=\"tally-03\"", &format!("value=\"{stored}\"")),
            "pwd" => swap(
                page,
                "value=\"fixture-pass-1234\"",
                &format!("value=\"{stored}\""),
            ),
            "ssid" => {
                let html = swap(
                    page,
                    "value=\"VisionHall-AP\"",
                    &format!("value=\"{stored}\""),
                );
                swap(
                    &html,
                    "<td colspan=\"2\">VisionHall-AP</td>",
                    &format!("<td colspan=\"2\">{stored}</td>"),
                )
            }
            other => panic!("모르는 칸: {other}"),
        }
    }

    fn malformed(name: &str) -> PageError {
        PageError::MalformedField { field: name.into() }
    }

    #[test]
    fn known_quirk_is_fixed_exactly_once_on_real_shape_pages() {
        // 맞추는 바이트열은 원본 펌웨어가 내는 SSID 칸의 머리 전체(값을 여는 따옴표까지)다.
        assert_eq!(
            SSID_QUIRK,
            "<input type =\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"value=\""
        );
        assert_eq!(
            SSID_QUIRK_FIXED,
            "<input type=\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"value=\""
        );
        assert!(SSID_INPUT.starts_with(SSID_QUIRK));
        for html in [PAGE, BATTERY_RED, BATTERY_RED_GREEN] {
            assert_eq!(html.matches(SSID_INPUT).count(), 1);
            // 예전 분석기는 이 모양을 깨진 SSID 칸으로 본다.
            assert_eq!(head(html).unwrap_err(), malformed("ssid"));
            // 정규화는 그 한 곳의 빈칸 하나만 지우고, 읽은 결과는 예전 분석기가 그 사본을 읽은 것과 같다.
            assert_fixed_once(html);
            assert_eq!(
                parse_settings_page(html).unwrap().settings.wifi_ssid,
                "VisionHall-AP"
            );
        }
    }

    #[test]
    fn pages_whose_ssid_input_never_had_the_blank_are_read_as_before() {
        // SSID 칸에 처음부터 빈칸이 없는 페이지(예전 분석기가 읽던 모양)는 글자 하나 건드리지 않는다.
        let plain = despaced(PAGE);
        assert_untouched(&plain);
        assert_eq!(
            parse_settings_page(&plain).unwrap(),
            parse_settings_page(PAGE).unwrap()
        );
        assert_untouched("");
        assert_untouched("<html><body><h1>Router login</h1><input name=\"user\"></body></html>");
        // 잘린 페이지(알려진 자리 앞에서 끊김).
        assert_untouched(&PAGE[..PAGE.find("name=\"neoPxBright\"").unwrap()]);

        // 그런 페이지의 다른 자리에 빈칸 낀 `<input type ="text"…`가 있어도 마찬가지다.
        // 모두 예전 분석기와 같은 글을 읽고 같은 판정을 낸다.
        // ① 폼 밖의 같은 이름 입력칸(속성 사이 빈칸): 예전처럼 깨진 SSID 칸으로 거부한다.
        let html = swap(
            &plain,
            "</table>",
            "<input type =\"text\" name=\"ssid\" value=\"VisionHall-AP\"></table>",
        );
        assert_untouched(&html);
        assert_eq!(parse_settings_page(&html).unwrap_err(), malformed("ssid"));
        // ② 폼 밖의 같은 이름 입력칸(속성이 붙은 모양, 다른 값): 예전 분석기는 이 태그를 칸으로 세지
        //    않아 페이지를 읽었다. 지금도 읽고, 읽은 값도 같다.
        let html = swap(
            &plain,
            "</table>",
            "<input type =\"text\"name=\"ssid\"value=\"Other\"/></table>",
        );
        assert_untouched(&html);
        assert_eq!(
            parse_settings_page(&html).unwrap(),
            parse_settings_page(&plain).unwrap()
        );
        // ③ 폼 밖에 원본 머리 그대로의 SSID 칸이 하나 더: 이미 다른 SSID 입력칸이 있으므로 고치지 않는다.
        let html = swap(&plain, "</table>", &format!("{SSID_INPUT}</table>"));
        assert_untouched(&html);
        assert_eq!(parse_settings_page(&html).unwrap_err(), malformed("ssid"));
        // ④ 저장된 비밀번호(62바이트)가 태그를 닫고 같은 이름·같은 값의 입력칸을 만든 경우.
        //    고치면 잘린 비밀번호 `abcdefgh`가 읽힌다. 예전처럼 깨진 SSID 칸으로 거부한다.
        let stored = "abcdefgh\"><input type =\"text\" name=\"ssid\" value=\"VisionHall-AP";
        assert_eq!(stored.len(), 62);
        let html = with_stored_value(&plain, "pwd", stored);
        assert_untouched(&html);
        let err = parse_settings_page(&html).unwrap_err();
        assert_eq!(err, malformed("ssid"));
        assert!(!err.to_string().contains("abcdefgh"));
        // 그 조각의 빈칸만 지운 글이라면 예전 분석기가 잘린 비밀번호를 읽는다(그래서 지우지 않는다).
        let if_fixed = swap(&html, SHORT_QUIRK, "<input type=\"text\"");
        assert_eq!(
            head(&if_fixed)
                .unwrap()
                .settings
                .wifi_password
                .unwrap()
                .expose(),
            "abcdefgh"
        );
    }

    #[test]
    fn other_whitespace_shapes_are_not_fixed() {
        // 알려진 바이트열이 아니면 한 글자도 바꾸지 않는다. 판정은 예전 분석기 그대로다(읽기 실패).
        let plain_tag = SSID_INPUT.replace("type =", "type=");
        let cases = [
            // `=` 앞뒤의 다른 공백 모양.
            (SSID_INPUT.replace("type =", "type= "), malformed("ssid")),
            (SSID_INPUT.replace("type =", "type = "), malformed("ssid")),
            (SSID_INPUT.replace("type =", "type  ="), malformed("ssid")),
            (SSID_INPUT.replace("type =", "type\t="), malformed("ssid")),
            (SSID_INPUT.replace("type =", "type\n="), malformed("ssid")),
            // 태그 이름 뒤의 다른 공백.
            (
                SSID_INPUT.replace("<input type", "<input  type"),
                malformed("ssid"),
            ),
            (
                SSID_INPUT.replace("<input type", "<input\ttype"),
                malformed("ssid"),
            ),
            // 대소문자·따옴표·값이 다른 것.
            (SSID_INPUT.replace("<input", "<INPUT"), malformed("ssid")),
            (SSID_INPUT.replace("type =", "TYPE ="), malformed("ssid")),
            (SSID_INPUT.replace("\"text\"", "'text'"), malformed("ssid")),
            (
                SSID_INPUT.replace("\"text\"", "\"TEXT\""),
                malformed("ssid"),
            ),
            (SSID_INPUT.replace("\"text\"", "text "), malformed("ssid")),
            // 머리의 나머지가 한 글자라도 다른 것(다른 빌드가 낼 법한 모양).
            (
                SSID_INPUT.replace("\"text\"size", "\"text\" size"),
                malformed("ssid"),
            ),
            (
                SSID_INPUT.replace("size=\"30\"", "size=\"32\""),
                malformed("ssid"),
            ),
            (
                SSID_INPUT.replace("maxlength=\"30\"", "maxlength=\"32\""),
                malformed("ssid"),
            ),
            (
                SSID_INPUT.replace("maxlength=\"30\"name", "maxlength=\"30\" name"),
                malformed("ssid"),
            ),
            (
                SSID_INPUT.replace("name=\"ssid\"value", "name=\"ssid\" value"),
                malformed("ssid"),
            ),
            // 값을 여는 따옴표가 다르면 값이 뒤 칸을 삼킨다(비밀번호 칸이 없는 페이지가 된다).
            (
                SSID_INPUT.replace("value=\"", "value='"),
                PageError::MissingField {
                    field: "pwd".into(),
                },
            ),
            // 다른 속성의 빈칸.
            (plain_tag.replace("size=", "size ="), malformed("ssid")),
            (plain_tag.replace("value=", "value ="), malformed("ssid")),
            (plain_tag.replace("value=", "value= "), malformed("ssid")),
            (SSID_INPUT.replace("value=", "value ="), malformed("ssid")),
            // `name ="ssid"`는 칸 이름을 잃어 SSID 칸이 없는 페이지가 된다.
            (
                plain_tag.replace("name=", "name ="),
                PageError::NotTallyPage,
            ),
            (
                SSID_INPUT.replace("name=", "name ="),
                PageError::NotTallyPage,
            ),
        ];
        for (tag, expected) in cases {
            assert!(!tag.starts_with(SSID_QUIRK), "{tag}");
            let html = swap(PAGE, SSID_INPUT, &tag);
            assert_untouched(&html);
            assert_eq!(parse_settings_page(&html).unwrap_err(), expected, "{tag}");
        }

        // 값을 읽는 다른 칸에 빈칸이 있으면: SSID 칸의 한 곳만 맞추고, 그 칸은 예전처럼 걸린다.
        let elsewhere = [
            (
                "<input type=\"text\"size=\"30\"maxlength=\"30\"name=\"tName\"",
                "<input type =\"text\"size=\"30\"maxlength=\"30\"name=\"tName\"",
                malformed("tName"),
            ),
            (
                "<input type=\"number\"size=\"5\"min=\"1\"max=\"41\"name=\"tNo\"",
                "<input type =\"number\"size=\"5\"min=\"1\"max=\"41\"name=\"tNo\"",
                malformed("tNo"),
            ),
            (
                "<input type=\"password\"size=\"30\"maxlength=\"30\"name=\"pwd\"",
                "<input type =\"password\"size=\"30\"maxlength=\"30\"name=\"pwd\"",
                malformed("pwd"),
            ),
            (
                "name=\"tName\"value=\"tally-03\"",
                "name=\"tName\"value =\"tally-03\"",
                malformed("tName"),
            ),
            (
                "<select name=\"tModeLED1\">",
                "<select name =\"tModeLED1\">",
                PageError::MissingField {
                    field: "tModeLED1".into(),
                },
            ),
            (
                "<option value=\"1\"selected>Normal",
                "<option value =\"1\"selected>Normal",
                malformed("tModeLED1"),
            ),
            (
                "<input id=\"staticIP\"type=\"checkbox\"",
                "<input id=\"staticIP\"type =\"checkbox\"",
                PageError::MissingField {
                    field: "staticIP".into(),
                },
            ),
        ];
        for (from, to, expected) in elsewhere {
            let html = swap(PAGE, from, to);
            assert_fixed_once(&html);
            assert_eq!(parse_settings_page(&html).unwrap_err(), expected, "{to}");
        }
    }

    #[test]
    fn blank_in_a_tag_whose_value_is_not_read_is_not_a_read_failure() {
        // 읽기 실패로 드러나는 것은 값을 읽는 칸(27칸의 입력칸·선택 상자)의 빈칸이다. 값을 읽지 않는
        // 태그의 빈칸은 예전 분석기와 똑같이 실패가 아니다(7b83c73부터 그렇다. 느슨해진 것이 아니다).
        // 모르는 칸(배터리 표시판의 batRed)의 `name` 앞 빈칸: 그 칸이 extra_fields에서 빠질 뿐이다.
        let html = swap(BATTERY_RED, "name=\"batRed\"", "name =\"batRed\"");
        assert_fixed_once(&html);
        let page = parse_settings_page(&html).unwrap();
        assert!(page.extra_fields.is_empty());
        assert_eq!(
            page.settings,
            parse_settings_page(BATTERY_RED).unwrap().settings
        );
        // 모르는 칸의 `name` 바로 앞 속성(step)의 빈칸: 뒤따르는 `name`이 앞 속성에 붙어 읽혀 이름을
        // 잃는다. 이것도 그 칸이 extra_fields에서 빠질 뿐이다.
        let html = swap(
            BATTERY_RED,
            "step=\"0.01\"name=\"batRed\"",
            "step =\"0.01\"name=\"batRed\"",
        );
        assert_fixed_once(&html);
        let page = parse_settings_page(&html).unwrap();
        assert!(page.extra_fields.is_empty());
        assert_eq!(
            page.settings,
            parse_settings_page(BATTERY_RED).unwrap().settings
        );
        // 모르는 칸의 `value` 속성 빈칸(이름 뒤): 이름은 그대로 extra_fields에 나온다.
        let html = swap(
            BATTERY_RED,
            "name=\"batRed\"value=",
            "name=\"batRed\"value =",
        );
        assert_fixed_once(&html);
        assert_eq!(
            parse_settings_page(&html).unwrap(),
            parse_settings_page(BATTERY_RED).unwrap()
        );
        // 고정 IP의 숨은 칸(체크박스만 읽는다)과 저장 버튼.
        for (from, to) in [
            (
                "<input type=\"hidden\"id=\"staticIPHidden\"",
                "<input type =\"hidden\"id=\"staticIPHidden\"",
            ),
            (
                "<input type=\"submit\"value=\"Save Changes\"/>",
                "<input type =\"submit\"value=\"Save Changes\"/>",
            ),
        ] {
            let html = swap(PAGE, from, to);
            assert_fixed_once(&html);
            assert_eq!(
                parse_settings_page(&html).unwrap(),
                parse_settings_page(PAGE).unwrap(),
                "{to}"
            );
        }
    }

    #[test]
    fn same_bytes_inside_values_scripts_and_comments_are_not_touched() {
        // 작은따옴표 값 안: 온전한 값이다. 빈칸을 지우면 값이 달라지므로 건드리지 않는다.
        let html = swap(
            PAGE,
            "name=\"tName\"value=\"tally-03\"",
            &format!("name=\"tName\"value='{SSID_QUIRK}'"),
        );
        assert_eq!(html.matches(SSID_QUIRK).count(), 2);
        let (text, replaced) = normalize_ssid_quirk(&html);
        assert_eq!(replaced, 1);
        // 진짜 SSID 칸(뒤쪽 것)만 고쳤다.
        let genuine = html.rfind(SSID_QUIRK).unwrap();
        assert_eq!(
            text,
            format!(
                "{}{SSID_QUIRK_FIXED}{}",
                &html[..genuine],
                &html[genuine + SSID_QUIRK.len()..]
            )
        );
        assert_eq!(
            parse_settings_page(&html).unwrap().settings.tally_name,
            SSID_QUIRK
        );
        // SSID 칸에 빈칸이 없는 페이지라면 값 안의 것 하나뿐이고, 그것은 태그 시작이 아니다.
        let plain = text.into_owned();
        assert_eq!(plain.matches(SSID_QUIRK).count(), 1);
        assert_untouched(&plain);
        assert_eq!(
            parse_settings_page(&plain).unwrap().settings.tally_name,
            SSID_QUIRK
        );

        // 탈리가 이스케이프 없이 넣은 저장값 안(큰따옴표 값이 일찍 끝난다): 태그 시작이 아니다.
        for name in ["tName", "pwd"] {
            let stored = format!("x{SSID_QUIRK}");
            let html = with_stored_value(PAGE, name, &stored);
            assert_eq!(html.matches(SSID_QUIRK).count(), 2);
            let (text, replaced) = normalize_ssid_quirk(&html);
            assert_eq!(replaced, 1, "{name}");
            assert_eq!(text.len() + 1, html.len());
            // 저장값 안의 것은 그대로 남아 있다.
            assert_eq!(text.matches(&stored).count(), 1, "{name}");
            assert_eq!(parse_settings_page(&html), head(&text), "{name}");
            assert_eq!(
                parse_settings_page(&html).unwrap_err(),
                malformed(name),
                "{name}"
            );
        }

        // 스크립트와 주석 안.
        for hidden in [
            format!("<script>var s='{SSID_QUIRK}';</script><style>"),
            format!("<!-- {SSID_QUIRK}Fake\"/> --><style>"),
        ] {
            let html = swap(PAGE, "<style>", &hidden);
            assert_eq!(html.matches(SSID_QUIRK).count(), 2);
            let (text, replaced) = normalize_ssid_quirk(&html);
            assert_eq!(replaced, 1, "{hidden}");
            assert_eq!(text.matches(hidden.as_str()).count(), 1, "{hidden}");
            assert_eq!(
                parse_settings_page(&html).unwrap(),
                parse_settings_page(PAGE).unwrap(),
                "{hidden}"
            );
        }
    }

    #[test]
    fn nothing_is_fixed_when_another_ssid_input_exists() {
        // 원본 펌웨어는 SSID 입력칸을 하나만 낸다. 고친 글에 SSID 입력칸이 또 있으면 하나도 고치지 않는다.
        // 원본 머리 그대로의 칸이 두 번(둘 다 태그 시작).
        let html = swap(PAGE, "</table>", &format!("{SSID_INPUT}</table>"));
        assert_untouched(&html);
        assert_eq!(parse_settings_page(&html).unwrap_err(), malformed("ssid"));
        // 빈칸 없는 같은 이름 입력칸이 따로 있는 경우(같은 값이어도).
        let html = swap(
            PAGE,
            "</table>",
            "<input type=\"text\"name=\"ssid\"value=\"VisionHall-AP\"/></table>",
        );
        assert_untouched(&html);
        assert_eq!(parse_settings_page(&html).unwrap_err(), malformed("ssid"));

        // 저장된 비밀번호가 태그를 닫고 같은 이름·같은 값의 입력칸을 만든 경우(실제 모양의 페이지).
        let stored = "abcdefgh\"><input type =\"text\" name=\"ssid\" value=\"VisionHall-AP";
        let html = with_stored_value(PAGE, "pwd", stored);
        assert_untouched(&html);
        let err = parse_settings_page(&html).unwrap_err();
        assert_eq!(err, malformed("ssid"));
        assert!(!err.to_string().contains("abcdefgh"));
        // 'SSID 칸의 빈칸 하나만 없앤 사본'도 예전 분석기는 같은 이유로 거부한다.
        assert_eq!(head(&despaced(&html)).unwrap_err(), malformed("ssid"));

        // 저장된 값이 태그를 닫고 원본 머리 전체(60바이트)를 만들어 넣은 경우.
        let stored = format!("\">{SSID_QUIRK}ab");
        assert_eq!((SSID_QUIRK.len(), stored.len()), (60, 64));
        let html = with_stored_value(PAGE, "pwd", &stored);
        assert_eq!(html.matches(SSID_QUIRK).count(), 2);
        assert_untouched(&html);
        assert_eq!(parse_settings_page(&html).unwrap_err(), malformed("ssid"));
    }

    #[test]
    fn short_quirk_made_by_a_stored_value_is_left_to_the_old_parser() {
        // 저장된 값이 `<input type ="text"`로 시작하는 태그를 만들어도 원본 머리 전체가 아니면 건드리지
        // 않는다. SSID 칸의 한 곳만 맞추고 나머지는 예전 분석기가 그 사본을 읽은 판정 그대로다.
        // 비밀번호가 같은 이름(pwd)의 입력칸을 만든 경우: 예전처럼 깨진 칸이다.
        let html = with_stored_value(
            PAGE,
            "pwd",
            "abc\"><input type =\"text\" name=\"pwd\" value=\"abc",
        );
        assert_fixed_once(&html);
        let err = parse_settings_page(&html).unwrap_err();
        assert_eq!(err, malformed("pwd"));
        assert!(!err.to_string().contains("abc"));

        // 저장된 SSID가 그 조각이면 상태표의 글자 자리가 태그 시작이 된다. 그 태그는 고치지 않는다.
        let html = with_stored_value(PAGE, "ssid", SHORT_QUIRK);
        assert_eq!(html.matches(SHORT_QUIRK).count(), 3);
        assert_eq!(html.matches(SSID_QUIRK).count(), 1);
        assert_fixed_once(&html);
        assert_eq!(parse_settings_page(&html).unwrap_err(), malformed("ssid"));

        // 상태표 자리의 그 태그를 고치면 뒤따르는 작은따옴표가 페이지 끝까지 삼켜 '탈리가 아닌 페이지'가
        // 되는 값. 그 태그는 고치지 않으므로 예전 분석기가 사본을 읽은 판정(깨진 SSID 칸) 그대로다.
        let html = with_stored_value(PAGE, "ssid", "abc<input type =\"text\"='='");
        assert_fixed_once(&html);
        assert_eq!(parse_settings_page(&html).unwrap_err(), malformed("ssid"));
    }

    #[test]
    fn only_the_one_blank_decides_what_is_newly_read() {
        // 따옴표가 든 저장값을 세 칸(이름, SSID, 비밀번호)에 넣은 페이지마다:
        // ① 실제 모양: 정규화한 글은 'SSID 칸의 빈칸 하나만 없앤 사본'과 글자 하나까지 같고, 그래서
        //    판정(읽은 값 전부 또는 오류)도 예전 분석기가 그 사본을 읽은 것과 같다.
        // ② SSID 칸에 처음부터 빈칸이 없는 모양: 한 글자도 바꾸지 않는다(예전 분석기와 같은 글).
        // 같은 비교를 저장소 밖에서 더 긴 조합(426만 건)으로 돌린 결과는 README에 적었다.
        let tokens = [
            "\"",
            " ",
            "=",
            "/",
            ">",
            "x",
            "y",
            "<br>",
            "'",
            "z=a",
            "value",
            "name",
            "<b ",
            "</td><td>",
            "<input ",
            "name=\"tNo\"",
            "value=\"3",
            "x = \"1\" ",
            // 알려진 조각을 값이 만들어 넣는 경우.
            "<input type =\"text\"",
            "<input type =\"text\" name=\"ssid\" value=\"VisionHall-AP",
        ];
        let mut tails: Vec<String> = tokens.iter().map(|token| (*token).to_string()).collect();
        for first in tokens {
            for second in tokens {
                tails.push(format!("{first}{second}"));
            }
        }
        let plain = despaced(PAGE);
        let (mut cases, mut fixed, mut read, mut rejected) = (0, 0, 0, 0);
        for tail in tails.iter().filter(|tail| tail.contains('"')) {
            let stored = format!("abc{tail}");
            for name in ["tName", "ssid", "pwd"] {
                // ② 빈칸 없는 모양.
                assert_untouched(&with_stored_value(&plain, name, &stored));

                // ① 실제 모양.
                let html = with_stored_value(PAGE, name, &stored);
                let reference = despaced(&html);
                let (text, replaced) = normalize_ssid_quirk(&html);
                let result = parse_settings_page(&html);
                if replaced == 1 {
                    assert_eq!(text, reference, "{name}: {stored}");
                    assert_eq!(result, head(&reference), "{name}: {stored}");
                    fixed += 1;
                } else {
                    // 고치지 않은 페이지는 예전 분석기 그대로라 읽히지 않는다(SSID 칸이 깨진 칸이다).
                    assert!(matches!(text, Cow::Borrowed(_)), "{name}: {stored}");
                    assert_eq!(result, head(&html), "{name}: {stored}");
                    assert!(result.is_err(), "{name}: {stored}");
                }
                // 실제 모양 그대로는 예전 분석기가 하나도 읽지 못했다.
                assert!(head(&html).is_err(), "{name}: {stored}");
                cases += 1;
                match result {
                    Ok(_) => read += 1,
                    Err(_) => rejected += 1,
                }
            }
        }
        assert_eq!(cases, 630);
        assert!(fixed > 0 && fixed < cases, "{fixed} / {cases}");
        // 대부분은 깨진 칸으로 거부된다. 읽히는 것은 예전 분석기도 읽던 것(README '남은 위험')뿐이다.
        assert!(rejected > read && read > 0, "{read} / {rejected}");
    }

    #[test]
    fn leading_int_parser() {
        assert_eq!(parse_leading_int("-58 dBm"), Some(-58));
        assert_eq!(parse_leading_int("0"), Some(0));
        assert_eq!(parse_leading_int("dBm"), None);
    }
}
