//! 시험용 가짜 탈리 HTTP 서버.
//!
//! 명세(`tally-config-api.md` §2~§3)에 적힌 **동작 서술**을 보고 새로 쓴 것이다. 탈리 펌웨어 코드를
//! 옮긴 것이 아니며, 실기 동작과 같다는 보장도 없다(실기 대조는 README의 체크리스트).
//!
//! 흉내 내는 것:
//! - `GET /` → 속성이 공백 없이 붙은 설정 페이지. 비밀번호는 와이파이에 접속 중일 때만 채운다.
//!   태그 모양은 원본 v3.3.3 소스를 따라 재현한 페이지에 맞췄다(2026-11-30): 표 하나 안에 상태 줄과
//!   폼이 함께 있고, SSID 칸은 `<input type ="text"…`(이름과 `=` 사이 빈칸), 고정 IP 체크박스는
//!   `…onchange="…"checked/>`, ATEM 주소 줄은 `</td>` 없이 끝난다. 스크립트·꾸밈 글자는 새로 적었다.
//!   [`Battery`]를 주면 배터리 표시판 펌웨어처럼 `Battery voltage` 줄과 `batRed`·`batGreen` 칸이 더해진다.
//! - `POST /save` → 받은 필드만 반영(없는 필드는 현재값 유지), 숫자는 `atol` 식 해석,
//!   `ssid`만 오고 `pwd`가 없으면 열린 네트워크로 저장, 인자가 없으면 응답 없이 끊음.
//! - 저장 응답을 다 못 보내고 끊기는 경우, 아예 답하지 않는 경우 등.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// 탈리가 기억하는 설정(EEPROM + SDK 와이파이 설정).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    /// 0부터 세는 번호(폼에는 +1로 보인다).
    pub tally_index: u8,
    pub mode_led1: u8,
    pub mode_led2: u8,
    pub led_bright: u8,
    pub neo_amount: u16,
    pub neo_status: u8,
    pub neo_bright: u8,
    pub static_ip: bool,
    pub ip: [u8; 4],
    pub mask: [u8; 4],
    pub gate: [u8; 4],
    pub atem: [u8; 4],
    pub ssid: String,
    /// 빈 문자열이면 열린 네트워크로 저장된 것.
    pub pwd: String,
    /// 배터리 표시판 펌웨어의 추가 설정. `None`이면 원본 펌웨어다.
    pub battery: Option<Battery>,
}

/// 배터리 표시판 펌웨어(원본 v3.3.3에 배터리 표시를 더한 것)의 추가 설정.
///
/// 페이지에 찍히는 모양만 흉내 낸다. `batRed`·`batGreen` 저장(볼트 → 밀리볼트 변환, 범위 밖은 미설정)은
/// 흉내 내지 않는다: 이 크레이트는 그 칸을 보내지 않고, 시험은 받은 본문에 그 칸이 없는지를 본다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Battery {
    /// `batRed` 칸의 값(볼트, 글자 그대로).
    pub red: String,
    /// `batGreen` 칸의 값. `None`이면 빨강만 있는 빌드라 칸이 없다.
    pub green: Option<String>,
}

impl Battery {
    /// 빨강만 있는 빌드.
    pub fn red_only() -> Battery {
        Battery {
            red: "3.55".into(),
            green: None,
        }
    }

    /// 빨강·초록 빌드.
    pub fn red_green() -> Battery {
        Battery {
            red: "3.55".into(),
            green: Some("4.05".into()),
        }
    }
}

impl Device {
    /// 비전홀에 있는 `number`번 탈리(192.168.0.50+번호, 고정 IP).
    pub fn vision_hall(number: u8) -> Device {
        Device {
            name: format!("tally-{number:02}"),
            tally_index: number - 1,
            mode_led1: 1,
            mode_led2: 2,
            led_bright: 180,
            neo_amount: 8,
            neo_status: 3,
            neo_bright: 90,
            static_ip: true,
            ip: [192, 168, 0, 50 + number],
            mask: [255, 255, 255, 0],
            gate: [192, 168, 0, 1],
            atem: [192, 168, 0, 10],
            ssid: "VisionHall-AP".into(),
            pwd: "vision-pass-1234".into(),
            battery: None,
        }
    }

    /// 받은 인자를 반영한다. 인자가 하나도 없으면 `false`(저장하지 않음).
    pub fn apply(&mut self, args: &[(String, String)]) -> bool {
        if args.is_empty() {
            return false;
        }
        let mut ssid = String::new();
        let mut pwd = String::new();
        for (name, value) in args {
            let number = atol(value);
            match name.as_str() {
                "tName" => {
                    let mut end = value.len().min(31);
                    while !value.is_char_boundary(end) {
                        end -= 1;
                    }
                    self.name = value[..end].to_string();
                }
                "tNo" => self.tally_index = (number - 1) as u8,
                "tModeLED1" => self.mode_led1 = number as u8,
                "tModeLED2" => self.mode_led2 = number as u8,
                "ledBright" => self.led_bright = number as u8,
                "neoPxAmount" => self.neo_amount = number as u16,
                "neoPxStatus" => self.neo_status = number as u8,
                "neoPxBright" => self.neo_bright = number as u8,
                "ssid" => ssid = value.clone(),
                "pwd" => pwd = value.clone(),
                "staticIP" => self.static_ip = value == "true",
                other => {
                    for (prefix, target) in [
                        ("tIP", &mut self.ip),
                        ("mask", &mut self.mask),
                        ("gate", &mut self.gate),
                        ("aIP", &mut self.atem),
                    ] {
                        if let Some(index) = other
                            .strip_prefix(prefix)
                            .and_then(|digit| digit.parse::<usize>().ok())
                            .filter(|index| (1..=4).contains(index))
                        {
                            // 256 이상은 조용히 mod 256.
                            target[index - 1] = number as u8;
                        }
                    }
                }
            }
        }
        // 와이파이 설정: SSID가 비었거나 길이 한도를 넘으면 조용히 무시된다.
        // SSID가 있으면 비밀번호가 비어 있어도 그대로(열린 네트워크로) 저장된다.
        if !ssid.is_empty() && ssid.len() <= 32 && pwd.len() <= 64 {
            self.ssid = ssid;
            self.pwd = pwd;
        }
        true
    }

    fn ip_inputs(prefix: &str, class: &str, octets: [u8; 4]) -> String {
        (1..=4)
            .map(|i| {
                format!(
                    "<input class=\"{class}\"type=\"text\"size=\"3\"maxlength=\"3\"name=\"{prefix}{i}\"pattern=\"\\d{{0,3}}\"value=\"{}\"required/>",
                    octets[i - 1]
                )
            })
            .collect::<Vec<_>>()
            .join(". ")
    }

    fn options(labels: &[&str], selected: u8) -> String {
        labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let value = i + 1;
                let mark = if usize::from(selected) == value {
                    "selected"
                } else {
                    ""
                };
                format!("<option value=\"{value}\"{mark}>{label}</option>")
            })
            .collect()
    }

    /// 설정 페이지를 만든다. `sta_connected`가 거짓이면 설정 AP로 접속한 상태다.
    pub fn render_page(&self, sta_connected: bool) -> String {
        let dotted = |o: [u8; 4]| format!("{}.{}.{}.{}", o[0], o[1], o[2], o[3]);
        let modes = ["Normal", "Preview stay on", "Program only", "On Air"];
        let status = if sta_connected {
            "Connected to network"
        } else {
            "Network not found"
        };
        let actual_ip = if sta_connected {
            dotted(self.ip)
        } else {
            "192.168.4.1".to_string()
        };
        let pwd = if sta_connected { self.pwd.as_str() } else { "" };
        // 스위처에 붙지 못한 탈리: 와이파이에 붙어 있을 때와 아닐 때 문구가 다르다.
        let atem_status = if sta_connected {
            "Disconnected - No response from switcher"
        } else {
            "Disconnected - Waiting for WiFi"
        };
        let checked = if self.static_ip { "checked" } else { "" };
        // 배터리 표시판: 상태표에 전압 줄, 폼의 LED 밝기 아래에 칸이 더해진다.
        let (battery_status, battery_inputs) = match &self.battery {
            None => (String::new(), String::new()),
            Some(battery) => {
                let mut inputs = format!(
                    "<tr><td>Battery red at or below:</td><td><input type=\"number\"size=\"5\"min=\"3\"max=\"5.5\"step=\"0.01\"name=\"batRed\"value=\"{}\"/> V</td></tr>",
                    battery.red
                );
                if let Some(green) = &battery.green {
                    inputs.push_str(&format!(
                        "<tr><td>Battery green at or above:</td><td><input type=\"number\"size=\"5\"min=\"3\"max=\"5.5\"step=\"0.01\"name=\"batGreen\"value=\"{green}\"/> V</td></tr>"
                    ));
                }
                (
                    "<tr><td><br></td></tr><tr><td>Battery voltage:</td><td colspan=\"2\">3.95 V</td></tr><tr><td><br></td></tr>".to_string(),
                    inputs,
                )
            }
        };
        format!(
            "<!DOCTYPE html><html><head><meta charset=\"ASCII\"><meta name=\"viewport\"content=\"width=device-width,initial-scale=1.0\"><title>Tally Light setup</title></head>\
<script>function toggleStaticIPFields(){{var on=document.getElementById(\"staticIP\").checked;var a=document.querySelectorAll('.tIP');for(var i=0;i<a.length;i++){{a[i].disabled=!on}}document.getElementById(\"staticIPHidden\").disabled=on}}function load(){{toggleStaticIPFields()}}</script>\
<style>a{{color:#07E}}</style><body style=\"font-family:sans-serif;white-space:nowrap;\"onload=\"load()\">\
<table cellpadding=\"2\"style=\"width:100%\">\
<tr bgcolor=\"#777777\"style=\"color:#fff;font-size:.8em;\"><td colspan=\"3\"><h1>&nbsp;Tally Light setup</h1><h2>&nbsp;Status:</h2></td></tr>\
<tr><td><br></td><td></td><td style=\"width:100%;\"></td></tr>\
<tr><td>Connection Status:</td><td colspan=\"2\">{status}</td></tr>\
<tr><td>Network name (SSID):</td><td colspan=\"2\">{ssid}</td></tr>\
<tr><td><br></td></tr>\
<tr><td>Signal strength:</td><td colspan=\"2\">-61 dBm</td></tr>\
{battery_status}\
<tr><td>Static IP:</td><td colspan=\"2\">{static_text}</td></tr>\
<tr><td>Tally Light IP:</td><td colspan=\"2\">{actual_ip}</td></tr>\
<tr><td>Subnet mask: </td><td colspan=\"2\">{mask}</td></tr>\
<tr><td>Gateway: </td><td colspan=\"2\">{gate}</td></tr>\
<tr><td><br></td></tr>\
<tr><td>ATEM switcher status:</td><td colspan=\"2\">{atem_status}</td></tr>\
<tr><td>ATEM switcher IP:</td><td colspan=\"2\">{atem}</td></tr>\
<tr><td><br></td></tr>\
<tr bgcolor=\"#777777\"style=\"color:#fff;font-size:.8em;\"><td colspan=\"3\"><h2>&nbsp;Settings:</h2></td></tr>\
<tr><td><br></td></tr>\
<form action=\"/save\"method=\"post\">\
<tr><td>Tally Light name: </td><td><input type=\"text\"size=\"30\"maxlength=\"30\"name=\"tName\"value=\"{name}\"required/></td></tr>\
<tr><td><br></td></tr>\
<tr><td>Tally Light number: </td><td><input type=\"number\"size=\"5\"min=\"1\"max=\"41\"name=\"tNo\"value=\"{number}\"required/></td></tr>\
<tr><td>Tally Light mode (LED 1):&nbsp;</td><td><select name=\"tModeLED1\">{mode1}</select></td></tr>\
<tr><td>Tally Light mode (LED 2):</td><td><select name=\"tModeLED2\">{mode2}</select></td></tr>\
<tr><td> Led brightness: </td><td><input type=\"number\"size=\"5\"min=\"0\"max=\"255\"name=\"ledBright\"value=\"{led}\"required/></td></tr>\
{battery_inputs}\
<tr><td><br></td></tr>\
<tr><td>Amount of Neopixels:</td><td><input type=\"number\"size=\"5\"min=\"0\"max=\"1000\"name=\"neoPxAmount\"value=\"{neo_amount}\"required/></td></tr>\
<tr><td>Neopixel status LED: </td><td><select name=\"neoPxStatus\">{neo_status}</select></td></tr>\
<tr><td> Neopixel brightness: </td><td><input type=\"number\"size=\"5\"min=\"0\"max=\"255\"name=\"neoPxBright\"value=\"{neo_bright}\"required/></td></tr>\
<tr><td><br></td></tr>\
<tr><td>Network name(SSID): </td><td><input type =\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"value=\"{ssid}\"required/></td></tr>\
<tr><td>Network password: </td><td><input type=\"password\"size=\"30\"maxlength=\"30\"name=\"pwd\"pattern=\"^$|.{{8,32}}\"value=\"{pwd}\"/></td></tr>\
<tr><td><br></td></tr>\
<tr><td>Use static IP: </td><td><input type=\"hidden\"id=\"staticIPHidden\"name=\"staticIP\"value=\"false\"/><input id=\"staticIP\"type=\"checkbox\"name=\"staticIP\"value=\"true\"onchange=\"toggleStaticIPFields()\"{checked}/></td></tr>\
<tr><td>Tally Light IP: </td><td>{ip_inputs}</td></tr>\
<tr><td>Subnet mask: </td><td>{mask_inputs}</td></tr>\
<tr><td>Gateway: </td><td>{gate_inputs}</td></tr>\
<tr><td><br></td></tr>\
<tr><td>ATEM switcher IP: </td><td>{atem_inputs}</tr>\
<tr><td><br></td></tr>\
<tr><td/><td style=\"float: right;\"><input type=\"submit\"value=\"Save Changes\"/></td></tr></form>\
<tr bgcolor=\"#cccccc\"style=\"font-size: .8em;\"><td colspan=\"3\"><p>&nbsp;Synthetic test page (not firmware output). <a href=\"https://example.invalid/\">about</a></p></td></tr>\
</table></body></html>",
            ssid = self.ssid,
            static_text = if self.static_ip { "True" } else { "False" },
            mask = dotted(self.mask),
            gate = dotted(self.gate),
            atem = dotted(self.atem),
            name = self.name,
            number = u16::from(self.tally_index) + 1,
            mode1 = Device::options(&modes, self.mode_led1),
            mode2 = Device::options(&modes, self.mode_led2),
            led = self.led_bright,
            neo_amount = self.neo_amount,
            neo_status = Device::options(&["First LED", "Last LED", "None"], self.neo_status),
            neo_bright = self.neo_bright,
            ip_inputs = Device::ip_inputs("tIP", "tIP", self.ip),
            mask_inputs = Device::ip_inputs("mask", "tIP", self.mask),
            gate_inputs = Device::ip_inputs("gate", "tIP", self.gate),
            atem_inputs = Device::ip_inputs("aIP", "IP", self.atem),
        )
    }
}

/// C의 `atol`: 앞 공백, 부호, 숫자만 읽고 나머지는 버린다. 숫자가 없으면 0.
fn atol(text: &str) -> i64 {
    let text = text.trim_start();
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    sign * digits[..end].parse::<i64>().unwrap_or(0)
}

/// `%XX`를 바이트로, `+`를 공백으로.
fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 본문을 인자로 나눈다. 구분자는 `&`와 `;` 둘 다다.
pub fn parse_form(body: &str) -> Vec<(String, String)> {
    body.split(['&', ';'])
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) => (url_decode(name), url_decode(value)),
            None => (url_decode(pair), String::new()),
        })
        .collect()
}

/// `POST /save`에 어떻게 답할지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveBehavior {
    /// 저장하고 200 + 성공 문구.
    Normal,
    /// 저장하고 200 응답을 쓰다 말고 끊는다(재시작으로 응답이 잘린 경우).
    StatusThenDrop,
    /// 저장하고 아무것도 쓰지 않고 끊는다(응답이 통째로 사라진 경우).
    CloseWithoutResponse,
    /// 저장하지 않고 답도 하지 않는다(멈춘 탈리).
    Hang,
    /// 저장은 했는데 답이 오지 않는다(응답만 사라진 경우). 클라이언트는 시간 초과를 본다.
    SaveThenHang,
    /// 405.
    MethodNotAllowed,
}

/// `GET /`에 어떻게 답할지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageBehavior {
    /// 정상 페이지(Content-Length).
    Normal,
    /// 청크 인코딩.
    Chunked,
    /// 길이 표시 없이 보내고 닫는다.
    UntilClose,
    /// Content-Length보다 적게 보내고 끊는다.
    Truncated,
    /// 탈리가 아닌 장비의 페이지.
    NotTally,
    /// `ledBright`가 없는 옛 펌웨어.
    OldFirmware,
}

/// 가짜 탈리의 상태. 시험에서 직접 읽고 바꾼다.
#[derive(Debug)]
pub struct Shared {
    pub device: Device,
    /// 저장된 와이파이에 접속 중인지(거짓이면 설정 AP 상태).
    pub sta_connected: bool,
    pub save: SaveBehavior,
    pub page: PageBehavior,
    /// 응답 전 지연.
    pub delay: Duration,
    /// 받은 `POST /save` 본문 원문.
    pub posts: Vec<String>,
    /// 받은 `POST /save`의 헤더 원문.
    pub post_heads: Vec<String>,
    /// 받은 `GET /` 횟수.
    pub gets: usize,
    /// 저장 후 재시작 횟수.
    pub reboots: usize,
    active: usize,
    /// 동시에 열려 있던 연결의 최대 수.
    pub max_active: usize,
}

pub struct FakeTally {
    pub port: u16,
    shared: Arc<Mutex<Shared>>,
    task: JoinHandle<()>,
}

impl Drop for FakeTally {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct ActiveGuard(Arc<Mutex<Shared>>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.lock().unwrap().active -= 1;
    }
}

impl FakeTally {
    pub async fn start(device: Device) -> FakeTally {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Mutex::new(Shared {
            device,
            sta_connected: true,
            save: SaveBehavior::Normal,
            page: PageBehavior::Normal,
            delay: Duration::ZERO,
            posts: Vec::new(),
            post_heads: Vec::new(),
            gets: 0,
            reboots: 0,
            active: 0,
            max_active: 0,
        }));
        let accept_shared = Arc::clone(&shared);
        let task = tokio::spawn(async move {
            // 연결 처리 태스크를 이 태스크가 쥐고 있어, 서버를 멈추면 열린 연결도 함께 닫힌다.
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                {
                    let mut state = accept_shared.lock().unwrap();
                    state.active += 1;
                    state.max_active = state.max_active.max(state.active);
                }
                let guard = ActiveGuard(Arc::clone(&accept_shared));
                let shared = Arc::clone(&accept_shared);
                connections.spawn(async move {
                    let _guard = guard;
                    handle(stream, shared).await;
                });
            }
        });
        FakeTally { port, shared, task }
    }

    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap()
    }

    /// 서버를 끈다(탈리 전원이 꺼진 경우). 이후 연결은 거부된다.
    pub async fn stop(&self) {
        self.task.abort();
        // 리스닝 소켓이 닫힐 때까지 잠깐 기다린다.
        for _ in 0..200 {
            if TcpStream::connect(("127.0.0.1", self.port)).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("가짜 탈리가 꺼지지 않았습니다");
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 요청 하나를 읽는다: (헤더 원문, 본문).
async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 1024];
    let header_end = loop {
        if let Some(position) = find(&data, b"\r\n\r\n") {
            break position;
        }
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        data.extend_from_slice(&buffer[..read]);
    };
    let head = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = data[header_end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&buffer[..read]);
    }
    body.truncate(length);
    Some((head, String::from_utf8_lossy(&body).into_owned()))
}

fn response(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

async fn handle(mut stream: TcpStream, shared: Arc<Mutex<Shared>>) {
    let Some((head, body)) = read_request(&mut stream).await else {
        return;
    };
    let request_line = head.lines().next().unwrap_or("").to_string();
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let delay = shared.lock().unwrap().delay;
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }

    let reply: Option<Vec<u8>> = match (method, path) {
        (_, "/") => {
            let mut state = shared.lock().unwrap();
            state.gets += 1;
            let page = state.device.render_page(state.sta_connected);
            match state.page {
                PageBehavior::Normal => Some(response("200 OK", &page)),
                PageBehavior::Chunked => {
                    let (first, second) = page.split_at(page.len() / 2);
                    Some(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{first}\r\n{:x}\r\n{second}\r\n0\r\n\r\n",
                            first.len(),
                            second.len()
                        )
                        .into_bytes(),
                    )
                }
                PageBehavior::UntilClose => Some(
                    format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n{page}")
                        .into_bytes(),
                ),
                PageBehavior::Truncated => {
                    let mut full = response("200 OK", &page);
                    full.truncate(full.len() - page.len() / 2);
                    Some(full)
                }
                PageBehavior::NotTally => Some(response(
                    "200 OK",
                    "<html><body><h1>Router</h1><form><input name=\"user\"><input name=\"pass\"type=\"password\"></form></body></html>",
                )),
                PageBehavior::OldFirmware => Some(response(
                    "200 OK",
                    &page.replace("name=\"ledBright\"", "name=\"removed\""),
                )),
            }
        }
        ("POST", "/save") => {
            let urlencoded = head.lines().any(|line| {
                line.split_once(':').is_some_and(|(name, value)| {
                    name.trim().eq_ignore_ascii_case("content-type")
                        && value
                            .trim()
                            .starts_with("application/x-www-form-urlencoded")
                })
            });
            let args = if urlencoded {
                parse_form(&body)
            } else {
                Vec::new()
            };
            // 잠금은 이 블록 안에서만 쥔다(await를 넘기지 않는다).
            let (behavior, reply) = {
                let mut state = shared.lock().unwrap();
                state.posts.push(body.clone());
                state.post_heads.push(head.clone());
                let behavior = state.save;
                let reply = match behavior {
                    SaveBehavior::Hang => None,
                    SaveBehavior::MethodNotAllowed => Some(response(
                        "405 Method Not Allowed",
                        "Request without posting settings not allowed",
                    )),
                    // 인자가 없으면 저장도 응답도 하지 않는다.
                    _ if !state.device.apply(&args) => None,
                    _ => {
                        state.reboots += 1;
                        match behavior {
                            SaveBehavior::Normal => Some(response(
                                "200 OK",
                                "<!DOCTYPE html><html><body>Settings saved successfully.</body></html>",
                            )),
                            SaveBehavior::StatusThenDrop => Some(
                                b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 70\r\nConnection: close\r\n\r\n<!DOCTYPE html><ht".to_vec(),
                            ),
                            _ => None,
                        }
                    }
                };
                (behavior, reply)
            };
            if matches!(behavior, SaveBehavior::Hang | SaveBehavior::SaveThenHang) {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
            reply
        }
        (_, "/save") => Some(response(
            "405 Method Not Allowed",
            "Request without posting settings not allowed",
        )),
        _ => Some(response("404 Not Found", "404 - Page not found")),
    };
    if let Some(bytes) = reply {
        let _ = stream.write_all(&bytes).await;
        let _ = stream.flush().await;
    }
    // 여기서 연결을 닫는다(Connection: close).
}
