//! 탈리 번호와 신호 세기 읽기.
//!
//! ATEM 프로토콜에는 탈리가 자기 번호를 알려 주는 필드가 없다. 대신 펌웨어가 80번 포트에
//! 띄우는 설정 페이지에 `name="tNo"value="N"` 입력란이 있어(명세 §2.5), 그 페이지를 한 번
//! GET해서 N을 읽는다. 같은 페이지의 상태표에 "Signal strength: -NN dBm"도 있어 함께 읽는다.
//! 페이지를 읽기만 하고 아무것도 바꾸지 않는다. 실패하면 "모름"으로 둔다.
//!
//! 탈리 웹 서버는 한 번에 클라이언트 하나만 처리한다. 그래서 모든 요청은 [`TallyLocks`]로 탈리
//! 주소별 잠금을 쥔 채 보낸다. 앱은 같은 잠금 목록을 탈리 장소 이동(설정 읽기·저장)에도 넘겨,
//! 엔진의 읽기와 이동의 요청이 같은 탈리로 동시에 나가지 않게 한다.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

pub use tallybridge_tally_lock::TallyLocks;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 응답을 읽는 최대 크기.
const MAX_BODY: usize = 64 * 1024;

/// 다른 요청(예: 장소 이동의 설정 저장)이 그 탈리를 쓰는 동안 기다리는 최대 시간. 넘으면 이번
/// 읽기는 건너뛴다(그 요청 쪽 제한 시간은 재시도까지 합쳐 20초를 넘지 않는다).
pub const LOCK_WAIT: Duration = Duration::from_secs(25);

/// 설정 페이지에서 읽은 것.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TallyProbe {
    /// 탈리 번호(1..=41).
    pub tally_no: Option<u8>,
    /// 와이파이 신호 세기(dBm, 보통 −30 ~ −90).
    pub signal_dbm: Option<i32>,
}

/// 설정 페이지 HTML에서 탈리 번호(1..=41)를 꺼낸다.
pub fn parse_tally_number(html: &str) -> Option<u8> {
    let after_name = &html[html.find("name=\"tNo\"")?..];
    // 같은 input 태그 안의 value만 본다.
    let tag = &after_name[..after_name.find('>').unwrap_or(after_name.len())];
    let value = &tag[tag.find("value=\"")? + "value=\"".len()..];
    let digits = &value[..value.find('"')?];
    let number = digits.trim().parse::<u8>().ok()?;
    (1..=41).contains(&number).then_some(number)
}

/// 설정 페이지 HTML의 상태표에서 신호 세기(dBm)를 꺼낸다.
///
/// "Signal strength" 뒤 가까이에 있는 "-NN dBm" 꼴의 숫자를 읽는다. 사이에는 표 태그가 낄 수
/// 있다. 말이 안 되는 값(0 이상, −120 미만)은 버린다.
pub fn parse_signal_dbm(html: &str) -> Option<i32> {
    const LABEL: &str = "Signal strength";
    /// 라벨 뒤 이 범위 안에서만 값을 찾는다(다른 줄의 숫자를 집지 않게).
    const WINDOW: usize = 120;
    let start = html.find(LABEL)? + LABEL.len();
    let mut end = (start + WINDOW).min(html.len());
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let window = &html[start..end];
    let unit = window.find("dBm")?;
    let before = window[..unit].trim_end();
    let digits_start = before
        .rfind(|c: char| !c.is_ascii_digit())
        .map_or(0, |index| index + 1);
    let digits = &before[digits_start..];
    if digits.is_empty() {
        return None;
    }
    let negative = before[..digits_start].ends_with('-');
    let value: i32 = digits.parse().ok()?;
    let value = if negative { -value } else { value };
    (-120..0).contains(&value).then_some(value)
}

/// `ip:port`의 설정 페이지를 읽어 탈리 번호를 추정한다.
pub async fn probe_tally_number(
    locks: &TallyLocks,
    ip: Ipv4Addr,
    port: u16,
    timeout: Duration,
) -> Option<u8> {
    probe_tally(locks, ip, port, timeout).await?.tally_no
}

/// `ip:port`의 설정 페이지를 읽어 탈리 번호와 신호 세기를 꺼낸다. 못 읽은 것은 `None`이다.
///
/// 그 탈리의 요청 잠금을 쥔 채 읽는다. 다른 요청이 [`LOCK_WAIT`] 넘게 잠금을 쥐고 있으면 읽지
/// 않고 바깥 `None`을 돌려준다("읽어 봤지만 탈리 페이지가 아님"과 구분한다).
pub async fn probe_tally(
    locks: &TallyLocks,
    ip: Ipv4Addr,
    port: u16,
    timeout: Duration,
) -> Option<TallyProbe> {
    let _guard = tokio::time::timeout(LOCK_WAIT, locks.lock(ip)).await.ok()?;
    Some(probe_unlocked(ip, port, timeout).await)
}

/// [`probe_tally_guarded`]의 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardedProbe {
    /// 다른 요청이 [`LOCK_WAIT`] 넘게 그 탈리를 쓰고 있어 읽지 않았다.
    Busy,
    /// 잠금을 얻은 뒤 다시 보니 읽으면 안 되는 주소가 됐다(예: 두 대 연동 상대로 붙음). 요청하지 않았다.
    Skipped,
    /// 읽었다.
    Done(TallyProbe),
}

/// [`probe_tally`]와 같지만, 잠금을 얻은 **뒤** 요청을 보내기 직전에 `still_wanted`를 다시 본다.
/// 잠금을 기다리는 사이(최대 [`LOCK_WAIT`]) 사정이 바뀌면 아무것도 보내지 않는다.
pub async fn probe_tally_guarded(
    locks: &TallyLocks,
    ip: Ipv4Addr,
    port: u16,
    timeout: Duration,
    still_wanted: impl Fn() -> bool,
) -> GuardedProbe {
    let Ok(_guard) = tokio::time::timeout(LOCK_WAIT, locks.lock(ip)).await else {
        return GuardedProbe::Busy;
    };
    if !still_wanted() {
        return GuardedProbe::Skipped;
    }
    // 연결을 맺는 사이에도 사정이 바뀔 수 있어, 연결 뒤 요청을 쓰기 직전에 한 번 더 본다.
    let html = tokio::time::timeout(timeout, fetch_checked(ip, port, &still_wanted))
        .await
        .ok();
    match html {
        Some(Err(Skipped)) => GuardedProbe::Skipped,
        Some(Ok(page)) => GuardedProbe::Done(parse_probe(page)),
        None => GuardedProbe::Done(TallyProbe::default()),
    }
}

/// [`fetch_checked`]가 연결 뒤 확인에서 요청을 보내지 않았다.
struct Skipped;

/// 받은 페이지에서 번호·신호 세기를 꺼낸다(못 받았으면 모두 모름).
fn parse_probe(html: Option<String>) -> TallyProbe {
    match html {
        Some(html) => TallyProbe {
            tally_no: parse_tally_number(&html),
            signal_dbm: parse_signal_dbm(&html),
        },
        None => TallyProbe::default(),
    }
}

/// [`fetch`]와 같지만 TCP 연결 뒤 요청을 쓰기 직전에 `still_wanted`를 본다. 거짓이면 아무것도 쓰지 않는다.
async fn fetch_checked(
    ip: Ipv4Addr,
    port: u16,
    still_wanted: &impl Fn() -> bool,
) -> Result<Option<String>, Skipped> {
    let Ok(stream) = TcpStream::connect(SocketAddrV4::new(ip, port)).await else {
        return Ok(None);
    };
    if !still_wanted() {
        return Err(Skipped);
    }
    Ok(read_page(stream, ip).await)
}

async fn probe_unlocked(ip: Ipv4Addr, port: u16, timeout: Duration) -> TallyProbe {
    let html = tokio::time::timeout(timeout, fetch(ip, port))
        .await
        .ok()
        .flatten();
    match html {
        Some(html) => TallyProbe {
            tally_no: parse_tally_number(&html),
            signal_dbm: parse_signal_dbm(&html),
        },
        None => TallyProbe::default(),
    }
}

/// 설정 페이지를 탈리 번호 입력란까지 읽는다(상태표는 그 앞에 있다). 끝까지 읽어도 번호가
/// 없으면 받은 만큼 돌려준다.
async fn fetch(ip: Ipv4Addr, port: u16) -> Option<String> {
    let stream = TcpStream::connect(SocketAddrV4::new(ip, port)).await.ok()?;
    read_page(stream, ip).await
}

/// 연결된 스트림에 GET을 쓰고 설정 페이지를 읽는다.
async fn read_page(mut stream: TcpStream, ip: Ipv4Addr) -> Option<String> {
    let request = format!("GET / HTTP/1.1\r\nHost: {ip}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut body = Vec::with_capacity(8192);
    let mut chunk = [0u8; 2048];
    loop {
        // 번호가 이미 보이면 나머지를 기다리지 않는다.
        let text = String::from_utf8_lossy(&body);
        if parse_tally_number(&text).is_some() || body.len() >= MAX_BODY {
            return Some(text.into_owned());
        }
        drop(text);
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => {
                return (!body.is_empty()).then(|| String::from_utf8_lossy(&body).into_owned())
            }
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn guarded_probe_checks_again_after_connect_and_writes_nothing() {
        // 잠금 뒤 확인은 통과했지만 연결을 맺는 사이 그 주소가 연동 상대가 됐다. 요청을 한 바이트도 쓰지 않는다.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX));
        {
            let received = received.clone();
            tokio::spawn(async move {
                if let Ok((mut stream, _)) = listener.accept().await {
                    let mut buf = [0u8; 256];
                    let n = tokio::time::timeout(Duration::from_millis(300), stream.read(&mut buf))
                        .await
                        .map(|r| r.unwrap_or(0))
                        .unwrap_or(0);
                    received.store(n, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let locks = TallyLocks::new();
        let result = probe_tally_guarded(
            &locks,
            Ipv4Addr::LOCALHOST,
            port,
            Duration::from_secs(1),
            || calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0,
        )
        .await;
        assert_eq!(result, GuardedProbe::Skipped);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            received.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "요청을 쓰지 않는다"
        );
    }

    // 펌웨어 설정 페이지의 해당 줄 형식(따옴표 사이에 공백이 없다).
    const PAGE: &str = "<tr><td>Tally Light number: </td><td><input type=\"number\"size=\"5\"min=\"1\"max=\"41\"name=\"tNo\"value=\"7\"required/></td></tr>";

    #[test]
    fn parses_firmware_page() {
        assert_eq!(parse_tally_number(PAGE), Some(7));
        assert_eq!(
            parse_tally_number("<input name=\"tNo\" value=\"41\">"),
            Some(41)
        );
    }

    #[test]
    fn rejects_other_pages() {
        assert_eq!(parse_tally_number("<html>hello</html>"), None);
        assert_eq!(parse_tally_number("name=\"tNo\"value=\"0\""), None);
        assert_eq!(parse_tally_number("name=\"tNo\"value=\"99\""), None);
        assert_eq!(parse_tally_number("name=\"tNo\"value=\"x\""), None);
        // 다른 입력란의 value를 집지 않는다.
        assert_eq!(
            parse_tally_number("<input name=\"tNo\"><input name=\"x\" value=\"3\">"),
            None
        );
        assert_eq!(parse_tally_number(""), None);
    }

    #[tokio::test]
    async fn probes_over_http() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let body = format!("<html>{PAGE}</html>");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        let number = probe_tally_number(
            &TallyLocks::new(),
            Ipv4Addr::LOCALHOST,
            port,
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(number, Some(7));
    }

    #[test]
    fn parses_signal_strength() {
        // 펌웨어 상태표 형식(명세의 서술로 만든 예).
        let page = "<tr><td>Signal strength:</td><td>-61 dBm</td></tr>";
        assert_eq!(parse_signal_dbm(page), Some(-61));
        assert_eq!(parse_signal_dbm("Signal strength: -7 dBm"), Some(-7));
        assert_eq!(
            parse_signal_dbm("Signal strength:</td><td>-100dBm"),
            Some(-100)
        );
        // 말이 안 되는 값과 다른 페이지는 모름이다.
        assert_eq!(parse_signal_dbm("Signal strength: 0 dBm"), None);
        assert_eq!(parse_signal_dbm("Signal strength: 31 dBm"), None);
        assert_eq!(parse_signal_dbm("Signal strength: -300 dBm"), None);
        assert_eq!(parse_signal_dbm("Signal strength: strong"), None);
        assert_eq!(parse_signal_dbm("<html>-61 dBm</html>"), None);
        assert_eq!(parse_signal_dbm(""), None);
        // 라벨에서 멀리 떨어진 값은 집지 않는다.
        let far = format!("Signal strength:{}-61 dBm", " ".repeat(200));
        assert_eq!(parse_signal_dbm(&far), None);
    }

    #[tokio::test]
    async fn probe_reads_number_and_signal_together() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let body = format!(
                    "<html><tr><td>Signal strength:</td><td>-72 dBm</td></tr>{PAGE}</html>"
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        let probe = probe_tally(
            &TallyLocks::new(),
            Ipv4Addr::LOCALHOST,
            port,
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(
            probe.unwrap(),
            TallyProbe {
                tally_no: Some(7),
                signal_dbm: Some(-72)
            }
        );
    }

    #[tokio::test]
    async fn closed_port_is_unknown() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let number = probe_tally_number(
            &TallyLocks::new(),
            Ipv4Addr::LOCALHOST,
            port,
            Duration::from_millis(500),
        )
        .await;
        assert_eq!(number, None);
    }
}
