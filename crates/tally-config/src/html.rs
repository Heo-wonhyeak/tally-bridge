//! `GET /` 설정 페이지 HTML에서 현재 설정을 읽는다 — 명세 §3.1, §3.2.
//!
//! 탈리에는 JSON API가 없어 HTML을 읽어야 한다. 페이지는 속성이 공백 없이 붙은 압축 형태이고
//! (`type="text"size="30"name="tName"value="…"required/`), 값이 HTML 이스케이프 없이 들어간다.
//! 그래서 정규식 대신 속성 사이 공백을 요구하지 않는 작은 태그 분석기를 쓴다.
//!
//! - 값은 **엔티티를 풀지 않고 그대로** 읽는다(펌웨어가 이스케이프하지 않으므로 그것이 원문이다).
//! - 값에 `"`가 들어가 속성이 깨진 흔적이 보이면 추측하지 않고 오류로 끝낸다.
//! - 오류 메시지에는 읽은 **값을 넣지 않는다**(깨진 페이지에서는 비밀번호 조각일 수 있다).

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
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// 명세 §2.3·§3.1의 서술(압축된 속성, 선택 상자, 체크박스+숨은 필드, 상태표)로 만든 합성 페이지.
    /// 실기에서 받은 페이지가 아니다(실기 대조는 README의 체크리스트).
    const PAGE: &str = include_str!("../tests/fixtures/settings_page_v3_2plus.html");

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
        let html = PAGE
            .replace("value=\"fixture-pass-1234\"", "value=\"\"")
            .replace("value=\"true\"checked", "value=\"true\"")
            .replace("<td>True</td>", "<td>False</td>")
            .replace("Connected to network", "Network not found");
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
            "<input type=\"text\"name=\"ssid\"value=\"Other\"/></form>",
        );
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::AmbiguousField {
                field: "ssid".into()
            }
        );
    }

    #[test]
    fn static_ip_mismatch_between_checkbox_and_status_is_an_error() {
        let html = PAGE.replace("<td>True</td>", "<td>False</td>");
        assert_eq!(
            parse_settings_page(&html).unwrap_err(),
            PageError::StaticIpMismatch
        );
    }

    #[test]
    fn status_table_is_optional() {
        let start = PAGE.find("<table class=\"s\"").unwrap();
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
        let html = PAGE.replace(
            "<body>",
            "<script>if(a<b){x='<input name=\"ssid\"value=\"Fake\">'}</script><body>",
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

    #[test]
    fn leading_int_parser() {
        assert_eq!(parse_leading_int("-58 dBm"), Some(-58));
        assert_eq!(parse_leading_int("0"), Some(0));
        assert_eq!(parse_leading_int("dBm"), None);
    }
}
