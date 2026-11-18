//! 가짜 탈리 웹 설정 페이지(포트 80 흉내).
//!
//! 탈리 장소 이동 화면을 실기 없이 확인하려고 만든 시뮬레이터용 서버다. 명세
//! (`tally-config-api.md` §2~§3)의 **서술**만 보고 새로 썼고 펌웨어 코드를 옮기지 않았다.
//!
//! - `GET /` → 상태표(신호 세기 포함)와 설정 폼. 속성이 공백 없이 붙은 압축 형태다.
//! - `POST /save` → 받은 필드만 반영하고 "Settings saved successfully." 200으로 답한다.
//!   `ssid`만 오고 `pwd`가 없으면 열린 네트워크로 저장한다(펌웨어 함정 흉내).
//!
//! 저장해도 이 서버의 주소는 바뀌지 않는다(실제 탈리는 재시작해 새 주소로 옮겨 간다). 그래서 이동
//! 화면에서는 이동 전 주소와 이동 후 주소를 모두 같은 서버로 돌려 둔다(`TALLYBRIDGE_SIM_ROUTES`).

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::lock;

/// 가짜 탈리가 기억하는 설정.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebDevice {
    /// 탈리 이름.
    pub name: String,
    /// 탈리 번호(1부터, 폼에 보이는 값).
    pub tally_no: u16,
    /// LED·네오픽셀 설정(그대로 돌려준다).
    pub mode_led1: u8,
    /// LED 2 모드.
    pub mode_led2: u8,
    /// LED 밝기.
    pub led_bright: u8,
    /// 네오픽셀 개수.
    pub neo_amount: u16,
    /// 상태 LED 위치.
    pub neo_status: u8,
    /// 네오픽셀 밝기.
    pub neo_bright: u8,
    /// 와이파이 이름.
    pub ssid: String,
    /// 와이파이 비밀번호(빈 값이면 열린 네트워크).
    pub pwd: String,
    /// 고정 IP 사용.
    pub static_ip: bool,
    /// 탈리 주소.
    pub ip: Ipv4Addr,
    /// 서브넷 마스크.
    pub mask: Ipv4Addr,
    /// 게이트웨이.
    pub gate: Ipv4Addr,
    /// ATEM(중계 PC) 주소.
    pub atem: Ipv4Addr,
    /// 상태표에 보일 신호 세기(dBm).
    pub signal_dbm: i32,
    /// 상태표의 "ATEM switcher status" 문구.
    pub atem_status: String,
}

impl WebDevice {
    /// `number`번 탈리. 주소는 `ip`, 중계 PC는 `relay`.
    pub fn new(number: u16, ip: Ipv4Addr, relay: Ipv4Addr, ssid: &str, pwd: &str) -> WebDevice {
        let o = ip.octets();
        WebDevice {
            name: format!("tally-{number:02}"),
            tally_no: number,
            mode_led1: 1,
            mode_led2: 2,
            led_bright: 180,
            neo_amount: 8,
            neo_status: 3,
            neo_bright: 90,
            ssid: ssid.to_string(),
            pwd: pwd.to_string(),
            static_ip: true,
            ip,
            mask: Ipv4Addr::new(255, 255, 255, 0),
            gate: Ipv4Addr::new(o[0], o[1], o[2], 1),
            atem: relay,
            signal_dbm: -55,
            atem_status: "Connected".into(),
        }
    }

    fn render(&self) -> String {
        let octets = |prefix: &str, class: &str, ip: Ipv4Addr| {
            ip.octets()
                .iter()
                .enumerate()
                .map(|(i, value)| {
                    format!(
                        "<input {class}type=\"text\"size=\"3\"maxlength=\"3\"name=\"{prefix}{}\"pattern=\"\\d{{0,3}}\"value=\"{value}\"required/>",
                        i + 1
                    )
                })
                .collect::<Vec<_>>()
                .join(". ")
        };
        let options = |labels: &[&str], selected: u8| {
            labels
                .iter()
                .enumerate()
                .map(|(i, label)| {
                    let mark = if usize::from(selected) == i + 1 {
                        "selected"
                    } else {
                        ""
                    };
                    format!("<option value=\"{}\"{mark}>{label}</option>", i + 1)
                })
                .collect::<String>()
        };
        let modes = ["Normal", "Preview stay on", "Program only", "On Air"];
        let (checked, hidden) = if self.static_ip {
            ("checked ", "disabled")
        } else {
            ("", "")
        };
        format!(
            "<!DOCTYPE html><html><head><meta charset=\"ASCII\"><title>Tally Light setup</title></head><body>\
<table class=\"s\"><tr><td colspan=\"2\"><h1>&nbsp;Tally Light setup</h1></td></tr>\
<tr><td>Connection Status:</td><td>Connected to network</td></tr>\
<tr><td>Network name (SSID):</td><td>{ssid}</td></tr>\
<tr><td>Signal strength:</td><td>{signal} dBm</td></tr>\
<tr><td>Static IP:</td><td>{static_text}</td></tr>\
<tr><td>Tally Light IP:</td><td>{ip}</td></tr>\
<tr><td>Subnet mask: </td><td>{mask}</td></tr>\
<tr><td>Gateway: </td><td>{gate}</td></tr>\
<tr><td>ATEM switcher status:</td><td>{atem_status}</td></tr>\
<tr><td>ATEM switcher IP:</td><td>{atem}</td></tr></table>\
<form action=\"/save\"method=\"post\"><table>\
<tr><td>Tally Light name: </td><td><input type=\"text\"size=\"30\"maxlength=\"30\"name=\"tName\"value=\"{name}\"required/></td></tr>\
<tr><td>Tally Light number: </td><td><input type=\"number\"size=\"5\"min=\"1\"max=\"41\"name=\"tNo\"value=\"{number}\"required/></td></tr>\
<tr><td>Tally Light mode (LED 1):&nbsp;</td><td><select name=\"tModeLED1\">{mode1}</select></td></tr>\
<tr><td>Tally Light mode (LED 2):</td><td><select name=\"tModeLED2\">{mode2}</select></td></tr>\
<tr><td>Led brightness: </td><td><input type=\"number\"size=\"5\"min=\"0\"max=\"255\"name=\"ledBright\"value=\"{led}\"required/></td></tr>\
<tr><td>Amount of Neopixels:</td><td><input type=\"number\"size=\"5\"min=\"0\"max=\"1000\"name=\"neoPxAmount\"value=\"{neo_amount}\"required/></td></tr>\
<tr><td>Neopixel status LED: </td><td><select name=\"neoPxStatus\">{neo_status}</select></td></tr>\
<tr><td>Neopixel brightness: </td><td><input type=\"number\"size=\"5\"min=\"0\"max=\"255\"name=\"neoPxBright\"value=\"{neo_bright}\"required/></td></tr>\
<tr><td>Network name (SSID): </td><td><input type=\"text\"size=\"30\"maxlength=\"30\"name=\"ssid\"value=\"{ssid}\"required/></td></tr>\
<tr><td>Network password: </td><td><input type=\"password\"size=\"30\"maxlength=\"30\"name=\"pwd\"pattern=\"^$|.{{8,32}}\"value=\"{pwd}\"/></td></tr>\
<tr><td>Use static IP: </td><td><input type=\"hidden\"id=\"staticIPHidden\"name=\"staticIP\"value=\"false\"{hidden}/><input type=\"checkbox\"id=\"staticIP\"name=\"staticIP\"value=\"true\"{checked}onchange=\"toggleStaticIPFields(this)\"/></td></tr>\
<tr><td>Tally Light IP: </td><td>{ip_inputs}</td></tr>\
<tr><td>Subnet mask: </td><td>{mask_inputs}</td></tr>\
<tr><td>Gateway: </td><td>{gate_inputs}</td></tr>\
<tr><td>ATEM switcher IP: </td><td>{atem_inputs}</td></tr>\
<tr><td/><td><input type=\"submit\"value=\"Save Changes\"/></td></tr></table></form></body></html>",
            ssid = self.ssid,
            signal = self.signal_dbm,
            static_text = if self.static_ip { "True" } else { "False" },
            ip = self.ip,
            mask = self.mask,
            gate = self.gate,
            atem = self.atem,
            atem_status = self.atem_status,
            name = self.name,
            number = self.tally_no,
            mode1 = options(&modes, self.mode_led1),
            mode2 = options(&modes, self.mode_led2),
            led = self.led_bright,
            neo_amount = self.neo_amount,
            neo_status = options(&["First LED", "Last LED", "None"], self.neo_status),
            neo_bright = self.neo_bright,
            pwd = self.pwd,
            ip_inputs = octets("tIP", "class=\"tIP\"", self.ip),
            mask_inputs = octets("mask", "class=\"tIP\"", self.mask),
            gate_inputs = octets("gate", "class=\"tIP\"", self.gate),
            atem_inputs = octets("aIP", "", self.atem),
        )
    }

    /// 받은 인자를 반영한다(받은 필드만). 인자가 없으면 `false`.
    fn apply(&mut self, args: &[(String, String)]) -> bool {
        if args.is_empty() {
            return false;
        }
        let number = |value: &str| value.trim().parse::<i64>().unwrap_or(0);
        let mut ssid = None;
        let mut pwd = String::new();
        let mut octet_fields: Vec<(&str, usize, u8)> = Vec::new();
        for (name, value) in args {
            match name.as_str() {
                "tName" => self.name = value.chars().take(31).collect(),
                "tNo" => self.tally_no = number(value).clamp(0, 255) as u16,
                "tModeLED1" => self.mode_led1 = number(value) as u8,
                "tModeLED2" => self.mode_led2 = number(value) as u8,
                "ledBright" => self.led_bright = number(value) as u8,
                "neoPxAmount" => self.neo_amount = number(value) as u16,
                "neoPxStatus" => self.neo_status = number(value) as u8,
                "neoPxBright" => self.neo_bright = number(value) as u8,
                "ssid" => ssid = Some(value.clone()),
                "pwd" => pwd = value.clone(),
                "staticIP" => self.static_ip = value == "true",
                other => {
                    for prefix in ["tIP", "mask", "gate", "aIP"] {
                        if let Some(index) = other
                            .strip_prefix(prefix)
                            .and_then(|digit| digit.parse::<usize>().ok())
                            .filter(|index| (1..=4).contains(index))
                        {
                            octet_fields.push((prefix, index - 1, number(value) as u8));
                        }
                    }
                }
            }
        }
        for (prefix, index, value) in octet_fields {
            let target = match prefix {
                "tIP" => &mut self.ip,
                "mask" => &mut self.mask,
                "gate" => &mut self.gate,
                _ => &mut self.atem,
            };
            let mut octets = target.octets();
            octets[index] = value;
            *target = Ipv4Addr::from(octets);
        }
        if let Some(ssid) = ssid.filter(|ssid| !ssid.is_empty() && ssid.len() <= 32) {
            self.ssid = ssid;
            self.pwd = pwd;
        }
        true
    }
}

fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                {
                    Some(byte) => {
                        out.push(byte);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form(body: &str) -> Vec<(String, String)> {
    body.split(['&', ';'])
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) => (url_decode(name), url_decode(value)),
            None => (url_decode(pair), String::new()),
        })
        .collect()
}

/// 돌아가는 가짜 탈리 웹 서버. 버리면 멈춘다.
pub struct FakeWeb {
    device: Arc<Mutex<WebDevice>>,
    saves: Arc<Mutex<u32>>,
    addrs: Vec<SocketAddr>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for FakeWeb {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl FakeWeb {
    /// 여러 주소에서 같은 탈리 페이지를 연다(같은 설정을 함께 쓴다).
    pub async fn start(device: WebDevice, binds: &[SocketAddr]) -> std::io::Result<FakeWeb> {
        let device = Arc::new(Mutex::new(device));
        let saves = Arc::new(Mutex::new(0u32));
        let mut addrs = Vec::new();
        let mut tasks = Vec::new();
        for bind in binds {
            let listener = TcpListener::bind(bind).await?;
            addrs.push(listener.local_addr()?);
            let device = device.clone();
            let saves = saves.clone();
            tasks.push(tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let device = device.clone();
                    let saves = saves.clone();
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(10),
                            handle(stream, device, saves),
                        )
                        .await;
                    });
                }
            }));
        }
        Ok(FakeWeb {
            device,
            saves,
            addrs,
            tasks,
        })
    }

    /// 실제로 열린 주소들(포트 0으로 열었으면 OS가 고른 포트).
    pub fn addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// 지금 설정.
    pub fn device(&self) -> WebDevice {
        lock(&self.device).clone()
    }

    /// 상태표의 ATEM 접속 문구를 바꾼다(시뮬레이터가 접속 상태를 흉내 낼 때).
    pub fn set_atem_status(&self, text: &str) {
        lock(&self.device).atem_status = text.to_string();
    }

    /// 저장 요청을 받은 횟수.
    pub fn saves(&self) -> u32 {
        *lock(&self.saves)
    }
}

fn response(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

async fn handle(mut stream: TcpStream, device: Arc<Mutex<WebDevice>>, saves: Arc<Mutex<u32>>) {
    let mut data = Vec::new();
    let mut buf = [0u8; 2048];
    let header_end = loop {
        if let Some(position) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break position;
        }
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
        if data.len() > 64 * 1024 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(64 * 1024);
    let mut body = data[header_end + 4..].to_vec();
    while body.len() < length {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(length);
    let mut parts = head.lines().next().unwrap_or("").split(' ');
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let reply = match (method, path) {
        (_, "/") => response("200 OK", &lock(&device).render()),
        ("POST", "/save") => {
            let args = parse_form(&String::from_utf8_lossy(&body));
            if lock(&device).apply(&args) {
                *lock(&saves) += 1;
                response(
                    "200 OK",
                    "<!DOCTYPE html><html><body>Settings saved successfully.</body></html>",
                )
            } else {
                return;
            }
        }
        (_, "/save") => response(
            "405 Method Not Allowed",
            "Request without posting settings not allowed",
        ),
        _ => response("404 Not Found", "404 - Page not found"),
    };
    let _ = stream.write_all(&reply).await;
    let _ = stream.flush().await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    async fn get(addr: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn serves_page_and_applies_saves() {
        let device = WebDevice::new(
            3,
            Ipv4Addr::new(192, 168, 0, 53),
            Ipv4Addr::new(192, 168, 0, 10),
            "VisionHall-AP",
            "vision-pass-1234",
        );
        let web = FakeWeb::start(device, &["127.0.0.1:0".parse().unwrap()])
            .await
            .unwrap();
        let addr = web.addrs()[0];
        let page = get(addr, "GET / HTTP/1.1\r\nConnection: close\r\n\r\n").await;
        assert!(page.contains("name=\"tNo\"value=\"3\""));
        assert!(page.contains("Signal strength:</td><td>-55 dBm"));
        assert_eq!(
            tallybridge_engine::probe::parse_signal_dbm(&page),
            Some(-55)
        );

        let body = "ssid=RackCase-AP&pwd=rack%2Bpass%265678&staticIP=true&tIP1=192&tIP2=168&tIP3=50&tIP4=53&aIP3=50";
        let request = format!(
            "POST /save HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let reply = get(addr, &request).await;
        assert!(reply.contains("Settings saved successfully"));
        let device = web.device();
        assert_eq!(device.ssid, "RackCase-AP");
        assert_eq!(device.pwd, "rack+pass&5678");
        assert_eq!(device.ip, Ipv4Addr::new(192, 168, 50, 53));
        assert_eq!(device.atem, Ipv4Addr::new(192, 168, 50, 10));
        assert_eq!(device.name, "tally-03");
        assert_eq!(web.saves(), 1);

        // GET /save 는 405, 인자 없는 POST 는 응답 없이 끊는다.
        assert!(get(addr, "GET /save HTTP/1.1\r\n\r\n")
            .await
            .contains("405"));
        let empty = get(
            addr,
            "POST /save HTTP/1.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(empty.is_empty());
        assert_eq!(web.saves(), 1);
    }
}
