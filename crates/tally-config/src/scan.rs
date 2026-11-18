//! 탈리 찾기: 이 PC의 네트워크에서 탈리 설정 페이지(`GET /`, 80번 포트)를 찾는다.
//!
//! - **읽기만 한다.** `GET /` 말고는 아무것도 보내지 않는다(저장 요청 없음).
//! - **사용자가 눌렀을 때만** 부른다(주기적으로 돌리지 않는다). 호출하는 쪽이 지킨다.
//! - 한 번에 여는 연결 수를 `concurrency`로 제한하고(기본 [`DEFAULT_SCAN_CONCURRENCY`]), 주소마다 짧은
//!   시간 제한([`scan_http_options`])을 쓴다. 다시 시도하지 않는다.
//! - 받은 [`TallyHttp`]의 탈리 요청 잠금을 그대로 쓴다. 엔진의 번호·신호 읽기, 장소 이동과 같은 잠금을
//!   넘기면 같은 탈리로 요청이 겹치지 않는다(탈리 웹 서버는 한 번에 하나만 처리한다).
//! - 사설 대역 주소로만 보낸다([`TallyHttp`]의 규칙 그대로).
//! - 탈리인지는 기존 설정 페이지 해석기([`parse_settings_page`])로 가린다.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::error::FailureReason;
use crate::html::{parse_settings_page, FirmwareFamily, PageError, TallyPage};
use crate::http::{HttpOptions, TallyHttp};

/// 한 번에 여는 연결 수의 기본값.
pub const DEFAULT_SCAN_CONCURRENCY: usize = 16;
/// 한 번에 찾을 수 있는 주소 수의 상한(/22 하나 정도).
pub const MAX_SCAN_ADDRESSES: usize = 1024;
/// 자동 범위로 잡는 가장 큰 네트워크(/24 = 주소 254개). 더 크면 시작~끝 주소를 받는다.
pub const AUTO_RANGE_MIN_PREFIX: u8 = 24;

/// 탈리 찾기에 쓸 시간 제한. 연결 0.8초·전체 3초, 다시 시도하지 않는다.
pub fn scan_http_options() -> HttpOptions {
    HttpOptions {
        connect_timeout: Duration::from_millis(800),
        total_timeout: Duration::from_secs(3),
        attempts: 1,
        retry_delay: Duration::from_millis(0),
        allow_public_addresses: false,
    }
}

/// 주소 하나를 찾아본 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScanOutcome {
    /// 탈리 설정 페이지(v3.2.0 이상)를 읽었다.
    Tally {
        /// 읽은 페이지. 비밀번호는 직렬화되지 않는다.
        page: TallyPage,
    },
    /// 탈리지만 지원하지 않는 옛 펌웨어다(번호 등은 읽지 않는다).
    OldFirmware {
        /// 필드 집합으로 가린 계열.
        family: FirmwareFamily,
    },
    /// 탈리 설정 페이지로 보이지만 읽지 못했다(값이 깨졌거나 페이지가 잘림).
    UnreadableTally {
        /// 이유(값은 들어 있지 않다).
        reason: String,
    },
    /// 웹 응답은 있지만 탈리가 아니다(공유기, 프린터 등).
    NotTally {
        /// 무엇이 달랐는지.
        detail: String,
    },
    /// 응답이 없다(기기가 없거나 80번 포트를 열지 않았다).
    NoResponse {
        /// 이유.
        reason: String,
    },
}

impl ScanOutcome {
    /// 탈리 설정 페이지를 읽었는지.
    pub fn is_tally(&self) -> bool {
        matches!(self, ScanOutcome::Tally { .. })
    }
}

/// 주소 하나의 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanResult {
    /// 찾아본 주소.
    pub address: Ipv4Addr,
    /// 결과.
    pub outcome: ScanOutcome,
}

/// `GET /`의 결과를 분류한다(통신 없음).
pub fn classify(result: Result<String, FailureReason>) -> ScanOutcome {
    match result {
        Ok(html) => match parse_settings_page(&html) {
            Ok(page) => ScanOutcome::Tally { page },
            Err(PageError::NotTallyPage) => ScanOutcome::NotTally {
                detail: "웹 페이지는 있지만 탈리 설정 페이지가 아닙니다.".into(),
            },
            Err(PageError::UnsupportedFirmware { family }) => ScanOutcome::OldFirmware { family },
            Err(error) => ScanOutcome::UnreadableTally {
                reason: error.to_string(),
            },
        },
        Err(
            reason @ (FailureReason::HttpStatus { .. }
            | FailureReason::UnexpectedResponse { .. }
            | FailureReason::ResponseTooLarge),
        ) => ScanOutcome::NotTally {
            detail: reason.to_string(),
        },
        Err(reason) => ScanOutcome::NoResponse {
            reason: reason.to_string(),
        },
    }
}

/// 주소들을 찾아본다. 결과는 주소 순서대로다.
///
/// 동시에 여는 연결은 `concurrency`(1 이상)를 넘지 않는다. `done`이 있으면 끝난 주소 수를 센다
/// (진행 표시용).
pub async fn scan_addresses(
    http: &TallyHttp,
    addresses: &[Ipv4Addr],
    concurrency: usize,
    done: Option<Arc<AtomicUsize>>,
) -> Vec<ScanResult> {
    let gate = Arc::new(Semaphore::new(concurrency.max(1)));
    let mut tasks = JoinSet::new();
    for (index, &address) in addresses.iter().enumerate() {
        let http = http.clone();
        let gate = Arc::clone(&gate);
        let done = done.clone();
        tasks.spawn(async move {
            let outcome = match gate.acquire_owned().await {
                Ok(_permit) => classify(http.get_root(address).await),
                Err(_) => ScanOutcome::NoResponse {
                    reason: "찾기를 멈췄습니다.".into(),
                },
            };
            if let Some(done) = done {
                done.fetch_add(1, Ordering::Relaxed);
            }
            (index, ScanResult { address, outcome })
        });
    }
    let mut results: Vec<Option<ScanResult>> = vec![None; addresses.len()];
    while let Some(joined) = tasks.join_next().await {
        if let Ok((index, result)) = joined {
            if let Some(slot) = results.get_mut(index) {
                *slot = Some(result);
            }
        }
    }
    results
        .into_iter()
        .zip(addresses)
        .map(|(result, &address)| {
            result.unwrap_or(ScanResult {
                address,
                outcome: ScanOutcome::NoResponse {
                    reason: "찾는 작업이 비정상 종료했습니다.".into(),
                },
            })
        })
        .collect()
}

fn network_bits(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - u32::from(prefix.min(32)))
    }
}

/// 이 PC의 주소 `ip`/`prefix` 네트워크 전체(네트워크·브로드캐스트·`ip` 자신 제외).
///
/// /24보다 큰 네트워크(`prefix` < 24)는 주소가 너무 많아 자동으로 잡지 않는다(시작~끝 주소를 받는다).
pub fn auto_scan_range(ip: Ipv4Addr, prefix: u8) -> Result<Vec<Ipv4Addr>, String> {
    if prefix < AUTO_RANGE_MIN_PREFIX {
        return Err(format!(
            "이 네트워크(/{prefix})는 주소가 많아 자동으로 찾지 않습니다. 찾을 시작 주소와 끝 주소를 입력하세요."
        ));
    }
    if prefix > 30 {
        return Err(format!(
            "이 연결(/{prefix})에는 다른 기기의 주소가 없습니다. 다른 연결을 고르세요."
        ));
    }
    let bits = network_bits(prefix);
    let network = u32::from(ip) & bits;
    let broadcast = network | !bits;
    Ok(((network + 1)..broadcast)
        .map(Ipv4Addr::from)
        .filter(|candidate| *candidate != ip)
        .collect())
}

/// 사용자가 준 시작~끝 주소. 이 PC의 주소 `ip`/`prefix`와 같은 네트워크 안이어야 하고
/// [`MAX_SCAN_ADDRESSES`]개를 넘지 않는다. `ip` 자신과 네트워크·브로드캐스트 주소는 뺀다.
pub fn manual_scan_range(
    start: Ipv4Addr,
    end: Ipv4Addr,
    ip: Ipv4Addr,
    prefix: u8,
) -> Result<Vec<Ipv4Addr>, String> {
    if u32::from(start) > u32::from(end) {
        return Err("시작 주소가 끝 주소보다 뒤에 있습니다.".into());
    }
    let bits = network_bits(prefix.min(32));
    let network = u32::from(ip) & bits;
    let broadcast = network | !bits;
    for (label, value) in [("시작 주소", start), ("끝 주소", end)] {
        if u32::from(value) & bits != network {
            return Err(format!(
                "{label} {value} 이(가) 이 PC의 네트워크({}/{prefix})에 있지 않습니다.",
                Ipv4Addr::from(network)
            ));
        }
    }
    let count = u64::from(u32::from(end)) - u64::from(u32::from(start)) + 1;
    if count > MAX_SCAN_ADDRESSES as u64 {
        return Err(format!(
            "주소가 {count}개입니다. 한 번에 {MAX_SCAN_ADDRESSES}개까지만 찾습니다. 범위를 줄이세요."
        ));
    }
    Ok((u32::from(start)..=u32::from(end))
        .filter(|value| *value != network && *value != broadcast)
        .map(Ipv4Addr::from)
        .filter(|candidate| *candidate != ip)
        .collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Instant;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const PAGE: &str = include_str!("../tests/fixtures/settings_page_v3_2plus.html");

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    /// 받은 요청마다 `body`를 `delay` 뒤에 돌려주는 서버. 동시 연결 최댓값과 받은 요청 첫 줄을 기록한다.
    async fn server(
        body: &'static str,
        delay: Duration,
    ) -> (u16, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (a, p, l) = (active.clone(), peak.clone(), lines.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (active, peak, lines) = (a.clone(), p.clone(), l.clone());
                tokio::spawn(async move {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    lines
                        .lock()
                        .unwrap()
                        .push(text.lines().next().unwrap_or("").to_string());
                    tokio::time::sleep(delay).await;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (port, peak, lines)
    }

    /// 연결은 받지만 아무 답도 하지 않는 서버.
    async fn silent_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        port
    }

    /// 아무도 듣지 않는 포트.
    async fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    }

    fn quick() -> HttpOptions {
        HttpOptions {
            connect_timeout: Duration::from_millis(300),
            total_timeout: Duration::from_millis(600),
            ..scan_http_options()
        }
    }

    #[tokio::test]
    async fn tells_tally_other_device_and_silence_apart() {
        let (tally_port, _, tally_lines) = server(PAGE, Duration::ZERO).await;
        let (router_port, _, _) = server(
            "<html><head><title>Router</title></head><body><form><input name=\"user\"/></form></body></html>",
            Duration::ZERO,
        )
        .await;
        let silent = silent_server().await;
        let closed = closed_port().await;
        let routes = HashMap::from([
            (ip("192.168.0.51"), tally_port),
            (ip("192.168.0.1"), router_port),
            (ip("192.168.0.60"), silent),
            (ip("192.168.0.61"), closed),
        ]);
        let http = TallyHttp::with_loopback_routes(quick(), routes);
        let done = Arc::new(AtomicUsize::new(0));
        let addresses = [
            ip("192.168.0.1"),
            ip("192.168.0.51"),
            ip("192.168.0.60"),
            ip("192.168.0.61"),
            // 사설 대역이 아닌 주소로는 보내지 않는다.
            ip("8.8.8.8"),
        ];
        let results = scan_addresses(&http, &addresses, 4, Some(done.clone())).await;
        assert_eq!(done.load(Ordering::SeqCst), 5);
        let order: Vec<Ipv4Addr> = results.iter().map(|r| r.address).collect();
        assert_eq!(order, addresses.to_vec());

        assert!(
            matches!(results[0].outcome, ScanOutcome::NotTally { .. }),
            "{:?}",
            results[0]
        );
        match &results[1].outcome {
            ScanOutcome::Tally { page } => {
                assert!(page.settings.tally_no >= 1);
                // 비밀번호는 직렬화되지 않는다.
                let json = serde_json::to_string(&results[1]).unwrap();
                assert!(!json.contains("wifi_password"), "{json}");
            }
            other => panic!("탈리로 보지 않았다: {other:?}"),
        }
        assert!(
            matches!(results[2].outcome, ScanOutcome::NoResponse { .. }),
            "{:?}",
            results[2]
        );
        assert!(
            matches!(results[3].outcome, ScanOutcome::NoResponse { .. }),
            "{:?}",
            results[3]
        );
        assert!(
            matches!(results[4].outcome, ScanOutcome::NoResponse { .. }),
            "{:?}",
            results[4]
        );
        // 탈리에는 GET / 하나만 보냈다.
        assert_eq!(tally_lines.lock().unwrap().as_slice(), ["GET / HTTP/1.1"]);
    }

    #[tokio::test]
    async fn old_firmware_and_broken_pages_are_reported() {
        let old = "<form><input name=\"tName\" value=\"a\"/><input name=\"tNo\" value=\"1\"/><input name=\"ssid\" value=\"x\"/></form>";
        assert!(matches!(
            classify(Ok(old.to_string())),
            ScanOutcome::OldFirmware {
                family: FirmwareFamily::V2_0
            }
        ));
        let broken = PAGE.replace("name=\"aIP4\"", "name=\"aIPx\"");
        assert!(matches!(
            classify(Ok(broken)),
            ScanOutcome::UnreadableTally { .. }
        ));
        assert!(matches!(
            classify(Err(FailureReason::HttpStatus { status: 404 })),
            ScanOutcome::NotTally { .. }
        ));
        assert!(matches!(
            classify(Err(FailureReason::ConnectTimeout)),
            ScanOutcome::NoResponse { .. }
        ));
    }

    #[tokio::test]
    async fn never_opens_more_connections_than_the_limit() {
        let (port, peak, lines) = server(PAGE, Duration::from_millis(60)).await;
        let addresses: Vec<Ipv4Addr> = (1..=48).map(|n| Ipv4Addr::new(192, 168, 0, n)).collect();
        let routes: HashMap<Ipv4Addr, u16> = addresses.iter().map(|a| (*a, port)).collect();
        for limit in [4usize, 16] {
            peak.store(0, Ordering::SeqCst);
            let http = TallyHttp::with_loopback_routes(quick(), routes.clone());
            let started = Instant::now();
            let results = scan_addresses(&http, &addresses, limit, None).await;
            assert_eq!(results.len(), 48);
            assert!(results.iter().all(|r| r.outcome.is_tally()));
            let peak = peak.load(Ordering::SeqCst);
            assert!(peak <= limit, "동시 연결 {peak} > 상한 {limit}");
            assert!(peak >= 2, "동시에 하나씩만 열었다(상한 {limit})");
            // 상한 4면 48개 × 60ms / 4 ≈ 0.7초 이상 걸린다.
            if limit == 4 {
                assert!(started.elapsed() >= Duration::from_millis(600));
            }
        }
        assert!(lines
            .lock()
            .unwrap()
            .iter()
            .all(|line| line == "GET / HTTP/1.1"));
    }

    #[tokio::test]
    async fn shares_the_per_tally_lock() {
        // 같은 주소를 두 번 넣어도 같은 탈리에는 한 번에 하나씩만 간다(잠금 공유).
        let (port, peak, _) = server(PAGE, Duration::from_millis(80)).await;
        let routes = HashMap::from([(ip("192.168.0.51"), port)]);
        let http = TallyHttp::with_loopback_routes(quick(), routes);
        let addresses = [ip("192.168.0.51"); 4];
        let results = scan_addresses(&http, &addresses, 16, None).await;
        assert!(results.iter().all(|r| r.outcome.is_tally()));
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn auto_range_covers_small_networks_only() {
        let hosts = auto_scan_range(ip("192.168.0.23"), 24).unwrap();
        assert_eq!(hosts.len(), 253);
        assert_eq!(hosts.first(), Some(&ip("192.168.0.1")));
        assert_eq!(hosts.last(), Some(&ip("192.168.0.254")));
        assert!(!hosts.contains(&ip("192.168.0.23")));
        assert_eq!(auto_scan_range(ip("10.0.0.6"), 29).unwrap().len(), 5);
        assert!(auto_scan_range(ip("10.1.2.3"), 16)
            .unwrap_err()
            .contains("시작 주소"));
        assert!(auto_scan_range(ip("100.80.1.2"), 32).is_err());
    }

    #[test]
    fn manual_range_stays_inside_this_pc_network() {
        let hosts =
            manual_scan_range(ip("10.1.0.250"), ip("10.1.1.5"), ip("10.1.0.9"), 16).unwrap();
        assert_eq!(hosts.len(), 12);
        assert!(
            manual_scan_range(ip("10.2.0.1"), ip("10.2.0.9"), ip("10.1.0.9"), 16)
                .unwrap_err()
                .contains("네트워크")
        );
        assert!(manual_scan_range(ip("10.1.0.9"), ip("10.1.0.1"), ip("10.1.0.9"), 16).is_err());
        assert!(
            manual_scan_range(ip("10.1.0.1"), ip("10.1.8.1"), ip("10.1.0.9"), 16)
                .unwrap_err()
                .contains("1024")
        );
        // 자기 자신과 네트워크 주소는 뺀다.
        let hosts = manual_scan_range(ip("10.1.0.0"), ip("10.1.0.10"), ip("10.1.0.9"), 16).unwrap();
        assert_eq!(hosts.len(), 9);
    }
}
