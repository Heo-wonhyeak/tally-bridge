//! 탈리 전용 최소 HTTP/1.1 클라이언트.
//!
//! # 왜 직접 만들었나
//!
//! 탈리의 웹 서버(ESP8266WebServer)는 평문 HTTP에 요청 두 가지(`GET /`, `POST /save`)만 받는다.
//! 필요한 것은 범용 클라이언트의 기능(TLS, 리다이렉트, 연결 재사용, 압축)이 아니라 다음이다.
//!
//! - **"요청을 다 보냈는가"와 "응답이 어디까지 왔는가"를 따로 아는 것.** 탈리는 200을 보낸 뒤
//!   약 0.3초 만에 재시작하므로 응답이 잘리거나 연결이 리셋될 수 있고, 이것을 "저장됐을 수 있음"으로
//!   해석해야 한다(명세 §2.4, §6.6). reqwest·hyper는 이 경우를 뭉뚱그린 오류 하나로 돌려준다.
//! - **헤더와 본문을 한 번의 쓰기로 보내는 것.** 탈리는 본문을 기다리는 동안 탈리 표시 처리가 멈춘다
//!   (명세 §5.5).
//! - 요청마다 새 연결, `Connection: close`, 연결·전체 시간 제한.
//!
//! tokio의 `TcpStream` 위에 이것만 구현했다. 의존성이 늘지 않고(맥·윈도우 모두 tokio만 필요)
//! 응답 해석을 순수 함수로 시험할 수 있다.
//!
//! # 보내는 곳 제한
//!
//! 탈리의 `/save`에는 인증이 없다(명세 §5.7). 그래서 사설 대역(10/8, 172.16/12, 192.168/16)과
//! 링크로컬(169.254/16)의 80번 포트로만 보낸다. 시험용으로는 탈리 IP를 이 PC의 루프백 포트에
//! 대응시키는 길만 열어 둔다([`TallyHttp::with_loopback_routes`]).

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tallybridge_tally_lock::{TallyGuard, TallyLocks};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout_at, Instant};

use crate::encode::FormBody;
use crate::error::FailureReason;

/// 탈리 웹 서버 포트.
pub const TALLY_HTTP_PORT: u16 = 80;
/// 저장 성공 응답 본문에 들어 있는 문구.
pub const SAVE_SUCCESS_MARKER: &str = "Settings saved successfully";
/// 받아들이는 응답의 최대 크기. 설정 페이지는 수 KB다.
const MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// 시간 제한과 재시도.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpOptions {
    /// 연결 시간 제한(명세 §5.5: 3초).
    pub connect_timeout: Duration,
    /// 요청 하나의 전체 시간 제한(명세 §5.5: 8초).
    pub total_timeout: Duration,
    /// 시도 횟수(1 이상). 읽기는 전송 오류면 다시 시도하고, 저장은 **연결조차 못 한 경우에만**
    /// 다시 시도한다(요청이 나간 뒤에는 저장됐을 수 있으므로 자동으로 다시 보내지 않는다).
    pub attempts: u32,
    /// 다시 시도하기 전 대기.
    pub retry_delay: Duration,
    /// 사설 대역이 아닌 주소로도 보낸다. 내부망이 공인 대역을 쓰는 특수한 경우에만 켠다.
    pub allow_public_addresses: bool,
}

impl Default for HttpOptions {
    fn default() -> Self {
        HttpOptions {
            connect_timeout: Duration::from_secs(3),
            total_timeout: Duration::from_secs(8),
            attempts: 2,
            retry_delay: Duration::from_millis(500),
            allow_public_addresses: false,
        }
    }
}

/// 저장 요청이 "수락됨"으로 분류된 근거. 어느 것도 **새 장소 도착**을 뜻하지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptEvidence {
    /// HTTP 200과 "Settings saved successfully." 문구를 받았다.
    SavedMessage,
    /// HTTP 200 상태줄은 받았지만 본문이 잘렸다(재시작으로 끊긴 것으로 본다).
    Status200Only,
    /// 요청을 다 보낸 뒤 응답 없이 연결이 끊겼다. 저장됐을 **수 있다**(명세 §6.6-1).
    ConnectionLostAfterSend,
}

impl AcceptEvidence {
    /// 탈리가 저장했다고 직접 답했는지.
    pub fn is_explicit(self) -> bool {
        self == AcceptEvidence::SavedMessage
    }
}

/// 저장 요청의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PostOutcome {
    Accepted(AcceptEvidence),
    Failed {
        reason: FailureReason,
        /// 요청의 일부라도 탈리로 나갔을 수 있는지.
        request_sent: bool,
    },
}

struct Inner {
    options: HttpOptions,
    /// 탈리 IP → 이 PC의 루프백 포트(시험·시뮬레이터용).
    loopback_routes: HashMap<Ipv4Addr, u16>,
    /// 탈리별 직렬화 잠금(탈리는 한 번에 클라이언트 하나만 처리한다, 명세 §5.5). 엔진과 함께 쓰려면
    /// [`TallyHttp::with_routes_and_locks`]로 같은 목록을 넘긴다.
    locks: TallyLocks,
}

/// 탈리와 통신하는 클라이언트. 복제해도 탈리별 직렬화 잠금을 공유한다.
#[derive(Clone)]
pub struct TallyHttp {
    inner: Arc<Inner>,
}

impl fmt::Debug for TallyHttp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TallyHttp")
            .field("options", &self.inner.options)
            .field("loopback_routes", &self.inner.loopback_routes.len())
            .finish()
    }
}

impl Default for TallyHttp {
    fn default() -> Self {
        TallyHttp::new(HttpOptions::default())
    }
}

impl TallyHttp {
    /// 실제 탈리용 클라이언트(탈리 IP의 80번 포트).
    pub fn new(options: HttpOptions) -> Self {
        TallyHttp::with_loopback_routes(options, HashMap::new())
    }

    /// 일부 탈리 IP를 이 PC의 루프백 포트(`127.0.0.1:포트`)로 돌린다. 가짜 탈리 서버로 시험할 때만 쓴다.
    pub fn with_loopback_routes(options: HttpOptions, routes: HashMap<Ipv4Addr, u16>) -> Self {
        TallyHttp::with_routes_and_locks(options, routes, TallyLocks::new())
    }

    /// 탈리 요청 잠금을 밖에서 받는다. 같은 탈리에 요청하는 다른 곳(엔진의 번호·신호 읽기)과 같은
    /// 목록을 넘기면, 그쪽 요청과도 겹치지 않는다. `routes`는 [`TallyHttp::with_loopback_routes`]와 같다.
    pub fn with_routes_and_locks(
        options: HttpOptions,
        routes: HashMap<Ipv4Addr, u16>,
        locks: TallyLocks,
    ) -> Self {
        TallyHttp {
            inner: Arc::new(Inner {
                options,
                loopback_routes: routes,
                locks,
            }),
        }
    }

    /// 쓰고 있는 탈리 요청 잠금 목록.
    pub fn locks(&self) -> &TallyLocks {
        &self.inner.locks
    }

    /// 설정값.
    pub fn options(&self) -> &HttpOptions {
        &self.inner.options
    }

    fn resolve(&self, ip: Ipv4Addr) -> Result<SocketAddr, FailureReason> {
        if let Some(&port) = self.inner.loopback_routes.get(&ip) {
            return Ok(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        }
        if !self.inner.options.allow_public_addresses && !(ip.is_private() || ip.is_link_local()) {
            return Err(FailureReason::TargetNotAllowed { address: ip });
        }
        Ok(SocketAddr::from((ip, TALLY_HTTP_PORT)))
    }

    async fn lock_for(&self, ip: Ipv4Addr) -> TallyGuard {
        self.inner.locks.lock(ip).await
    }

    /// `GET /`으로 설정 페이지 HTML을 받는다.
    pub(crate) async fn get_root(&self, ip: Ipv4Addr) -> Result<String, FailureReason> {
        let addr = self.resolve(ip)?;
        let _guard = self.lock_for(ip).await;
        let request = format!(
            "GET / HTTP/1.1\r\nHost: {ip}\r\nAccept: text/html\r\nConnection: close\r\n\r\n"
        );
        let options = self.inner.options;
        let attempts = options.attempts.max(1);
        let mut attempt = 1;
        loop {
            let (result, retryable) =
                match raw_exchange(addr, request.as_bytes(), &options, &no_check).await {
                    Err(failure) => (Err(failure.into_reason()), true),
                    Ok(exchange) => classify_page(&exchange),
                };
            match result {
                Ok(html) => return Ok(html),
                Err(reason) if retryable && attempt < attempts => {
                    tracing::debug!(%ip, attempt, %reason, "설정 페이지 읽기 재시도");
                    attempt += 1;
                    sleep(options.retry_delay).await;
                }
                Err(reason) => return Err(reason),
            }
        }
    }

    /// `POST /save`로 설정을 보낸다. 본문은 검증을 통과한 계획에서만 만들어진다.
    ///
    /// `before_send`는 시도마다 두 번 부른다: 그 탈리의 잠금을 얻은 뒤 연결하기 전(빠른 거부)과, **TCP 연결이
    /// 성공한 뒤 첫 바이트를 쓰기 직전**(최종 확인, 연결을 맺는 사이 바뀐 것도 막는다). `Err`면 보내지 않고
    /// [`FailureReason::DestinationRejected`]로 끝낸다(이번 시도는 아무것도 쓰지 않았고 앞선 시도는 연결조차 못
    /// 한 경우뿐이라 `request_sent: false`. 이전 단계에서 나간 적이 있으면 호출자가 그 이력을 지킨다).
    pub(crate) async fn post_save(
        &self,
        ip: Ipv4Addr,
        body: &FormBody,
        before_send: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> PostOutcome {
        let addr = match self.resolve(ip) {
            Ok(addr) => addr,
            Err(reason) => {
                return PostOutcome::Failed {
                    reason,
                    request_sent: false,
                }
            }
        };
        let _guard = self.lock_for(ip).await;
        // 헤더와 본문을 한 버퍼에 담아 한 번에 쓴다(명세 §5.5).
        let mut request = format!(
            "POST /save HTTP/1.1\r\nHost: {ip}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend_from_slice(body.expose().as_bytes());

        let options = self.inner.options;
        let attempts = options.attempts.max(1);
        let mut attempt = 1;
        loop {
            if let Err(detail) = before_send() {
                tracing::warn!(%ip, attempt, %detail, "보내기 직전 목적지 확인에서 거부돼 보내지 않습니다");
                return PostOutcome::Failed {
                    reason: FailureReason::DestinationRejected { detail },
                    request_sent: false,
                };
            }
            match raw_exchange(addr, &request, &options, before_send).await {
                // 쓰기 직전 목적지 확인이 거부했다. 다시 시도하지 않는다.
                Err(ConnectFailure::Rejected(detail)) => {
                    tracing::warn!(%ip, attempt, %detail, "연결 뒤 쓰기 직전 목적지 확인에서 거부돼 보내지 않습니다");
                    return PostOutcome::Failed {
                        reason: FailureReason::DestinationRejected { detail },
                        request_sent: false,
                    };
                }
                // 연결조차 못 했으면 아무것도 나가지 않았으므로 다시 시도해도 안전하다.
                Err(failure) if attempt < attempts => {
                    tracing::debug!(%ip, attempt, reason = %failure.clone().into_reason(), "저장 요청 연결 재시도");
                    attempt += 1;
                    sleep(options.retry_delay).await;
                }
                Err(failure) => {
                    return PostOutcome::Failed {
                        reason: failure.into_reason(),
                        request_sent: false,
                    }
                }
                Ok(exchange) => return classify_save(&exchange),
            }
        }
    }
}

// ───────────────────────── 전송 계층 ─────────────────────────

/// 연결 단계의 실패(요청이 전혀 나가지 않았다).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConnectFailure {
    Timeout,
    Io(String),
    /// 연결은 됐지만 첫 쓰기 직전 목적지 확인이 거부했다(아무것도 쓰지 않았다).
    Rejected(String),
}

impl ConnectFailure {
    fn into_reason(self) -> FailureReason {
        match self {
            ConnectFailure::Timeout => FailureReason::ConnectTimeout,
            ConnectFailure::Io(detail) => FailureReason::ConnectFailed { detail },
            ConnectFailure::Rejected(detail) => FailureReason::DestinationRejected { detail },
        }
    }
}

/// 첫 쓰기 직전 확인이 없는 요청(설정 읽기).
fn no_check() -> Result<(), String> {
    Ok(())
}

/// 요청이 어디까지 나갔는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    /// 쓰는 도중 실패했다. 일부 또는 전부가 나갔을 수 있다.
    Partial,
    /// 전부 썼다.
    Full,
}

/// 응답 읽기가 끝난 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// 응답 하나를 끝까지 받았다.
    Complete,
    /// 상대가 연결을 닫았다.
    Eof,
    /// 리셋 등 연결 오류.
    Io(io::ErrorKind),
    /// 전체 시간 제한.
    Timeout,
    /// 크기 제한 초과.
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawExchange {
    sent: Sent,
    response: Vec<u8>,
    end: End,
}

async fn raw_exchange(
    addr: SocketAddr,
    request: &[u8],
    options: &HttpOptions,
    before_write: &(dyn Fn() -> Result<(), String> + Send + Sync),
) -> Result<RawExchange, ConnectFailure> {
    let started = Instant::now();
    let deadline = started + options.total_timeout;
    let connect_deadline = (started + options.connect_timeout).min(deadline);
    let mut stream = match timeout_at(connect_deadline, TcpStream::connect(addr)).await {
        Err(_) => return Err(ConnectFailure::Timeout),
        Ok(Err(error)) => return Err(ConnectFailure::Io(error.to_string())),
        Ok(Ok(stream)) => stream,
    };
    // 작은 요청이 지연 없이 한 번에 나가게 한다. 실패해도 동작에는 지장이 없다.
    let _ = stream.set_nodelay(true);
    // 연결은 됐지만 아직 아무것도 쓰지 않았다. 여기서 마지막으로 확인한다(연결을 맺는 사이 바뀐 것도 막는다).
    if let Err(detail) = before_write() {
        return Err(ConnectFailure::Rejected(detail));
    }

    match timeout_at(deadline, stream.write_all(request)).await {
        Err(_) => {
            return Ok(RawExchange {
                sent: Sent::Partial,
                response: Vec::new(),
                end: End::Timeout,
            })
        }
        Ok(Err(error)) => {
            return Ok(RawExchange {
                sent: Sent::Partial,
                response: Vec::new(),
                end: End::Io(error.kind()),
            })
        }
        Ok(Ok(())) => {}
    }

    let mut response = Vec::new();
    let mut buffer = [0u8; 2048];
    let end = loop {
        if parse_response(&response).is_some_and(|parsed| parsed.framing == Framing::Complete) {
            break End::Complete;
        }
        if response.len() > MAX_RESPONSE_BYTES {
            break End::TooLarge;
        }
        match timeout_at(deadline, stream.read(&mut buffer)).await {
            Err(_) => break End::Timeout,
            Ok(Ok(0)) => break End::Eof,
            Ok(Ok(read)) => response.extend_from_slice(&buffer[..read]),
            Ok(Err(error)) => break End::Io(error.kind()),
        }
    };
    Ok(RawExchange {
        sent: Sent::Full,
        response,
        end,
    })
}

// ───────────────────────── 응답 해석 ─────────────────────────

/// 본문이 어디까지 왔는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// `Content-Length` 또는 청크 끝까지 받았다.
    Complete,
    /// 길이 표시가 없다. 연결이 닫힐 때까지가 본문이다.
    UntilClose,
    /// 헤더나 본문이 덜 왔다.
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedResponse {
    status: u16,
    body: Vec<u8>,
    framing: Framing,
}

/// 상태줄(`HTTP/1.1 200 OK`)에서 상태 코드를 읽는다. 줄이 잘려 있어도 코드까지 왔으면 읽는다.
fn parse_status(raw: &[u8]) -> Option<u16> {
    let rest = raw.strip_prefix(b"HTTP/")?;
    let space = rest.iter().position(|&b| b == b' ')?;
    if space == 0 || space > 8 {
        return None;
    }
    let code = rest.get(space + 1..space + 4)?;
    if !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    match rest.get(space + 4) {
        None | Some(b' ') | Some(b'\r') | Some(b'\n') => {}
        Some(_) => return None,
    }
    std::str::from_utf8(code).ok()?.parse().ok()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// 받은 바이트를 HTTP 응답으로 해석한다. 상태줄도 못 읽으면 `None`.
fn parse_response(raw: &[u8]) -> Option<ParsedResponse> {
    let status = parse_status(raw)?;
    let Some(header_end) = find_subslice(raw, b"\r\n\r\n") else {
        return Some(ParsedResponse {
            status,
            body: Vec::new(),
            framing: Framing::Incomplete,
        });
    };
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let body = &raw[header_end + 4..];

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in head.split("\r\n").skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.trim().eq_ignore_ascii_case("content-length") {
            content_length = value.parse().ok();
        } else if name.trim().eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }

    Some(if chunked {
        let (decoded, complete) = decode_chunked(body);
        ParsedResponse {
            status,
            body: decoded,
            framing: if complete {
                Framing::Complete
            } else {
                Framing::Incomplete
            },
        }
    } else if let Some(length) = content_length {
        if body.len() >= length {
            ParsedResponse {
                status,
                body: body[..length].to_vec(),
                framing: Framing::Complete,
            }
        } else {
            ParsedResponse {
                status,
                body: body.to_vec(),
                framing: Framing::Incomplete,
            }
        }
    } else {
        ParsedResponse {
            status,
            body: body.to_vec(),
            framing: Framing::UntilClose,
        }
    })
}

/// 청크 인코딩을 푼다. 두 번째 값은 끝 청크(크기 0)까지 받았는지.
fn decode_chunked(mut data: &[u8]) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = find_subslice(data, b"\r\n") else {
            return (out, false);
        };
        let size_text = String::from_utf8_lossy(&data[..line_end]);
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_text, 16) else {
            return (out, false);
        };
        data = &data[line_end + 2..];
        if size == 0 {
            return (out, true);
        }
        if data.len() < size {
            out.extend_from_slice(data);
            return (out, false);
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        match data.strip_prefix(b"\r\n") {
            Some(rest) => data = rest,
            None => return (out, false),
        }
    }
}

/// 본문이 끝까지 온 것으로 볼 수 있는지.
fn body_is_complete(framing: Framing, end: End) -> bool {
    match framing {
        Framing::Complete => true,
        Framing::UntilClose => end == End::Eof,
        Framing::Incomplete => false,
    }
}

/// `GET /` 응답을 해석한다. 두 번째 값은 다시 시도할 만한 실패인지.
fn classify_page(exchange: &RawExchange) -> (Result<String, FailureReason>, bool) {
    if exchange.sent == Sent::Partial {
        let reason = match exchange.end {
            End::Timeout => FailureReason::ResponseTimeout,
            End::Io(kind) => FailureReason::SendFailed {
                detail: format!("{kind:?}"),
            },
            _ => FailureReason::ConnectionLost,
        };
        return (Err(reason), true);
    }
    let Some(parsed) = parse_response(&exchange.response) else {
        if exchange.response.is_empty() {
            let reason = match exchange.end {
                End::Timeout => FailureReason::ResponseTimeout,
                _ => FailureReason::ConnectionLost,
            };
            return (Err(reason), true);
        }
        return (
            Err(FailureReason::UnexpectedResponse {
                detail: "HTTP 응답이 아닙니다. 탈리가 아닌 장비일 수 있습니다.".into(),
            }),
            false,
        );
    };
    if parsed.status != 200 {
        return (
            Err(FailureReason::HttpStatus {
                status: parsed.status,
            }),
            false,
        );
    }
    if !body_is_complete(parsed.framing, exchange.end) {
        return match exchange.end {
            End::TooLarge => (Err(FailureReason::ResponseTooLarge), false),
            End::Timeout => (Err(FailureReason::ResponseTimeout), true),
            _ => (Err(FailureReason::ResponseTruncated), true),
        };
    }
    match String::from_utf8(parsed.body) {
        Ok(html) => (Ok(html), false),
        Err(_) => (
            Err(FailureReason::UnexpectedResponse {
                detail: "설정 페이지가 UTF-8이 아닙니다(이름·SSID에 깨진 글자가 있을 수 있습니다). 브라우저로 탈리 설정을 먼저 고치세요.".into(),
            }),
            false,
        ),
    }
}

/// `POST /save` 응답을 해석한다(명세 §2.4, §6.6, §8.2).
///
/// - 200 + 성공 문구 → 수락(명시).
/// - 200인데 본문이 잘림 → 수락(상태줄만). 탈리는 응답 직후 재시작한다.
/// - 요청을 다 보낸 뒤 응답 없이 연결이 끊김 → 수락(저장됐을 수 있음).
/// - 요청을 다 보냈는데 시간 안에 아무 응답도 없음 → 실패.
/// - 405·404 등 → 실패.
fn classify_save(exchange: &RawExchange) -> PostOutcome {
    let failed = |reason| PostOutcome::Failed {
        reason,
        request_sent: true,
    };
    if exchange.sent == Sent::Partial {
        return failed(match exchange.end {
            End::Timeout => FailureReason::ResponseTimeout,
            End::Io(kind) => FailureReason::SendFailed {
                detail: format!("{kind:?}"),
            },
            _ => FailureReason::ConnectionLost,
        });
    }
    let Some(parsed) = parse_response(&exchange.response) else {
        if !exchange.response.is_empty() {
            return failed(FailureReason::UnexpectedResponse {
                detail: "HTTP 응답이 아닙니다. 탈리가 아닌 장비일 수 있습니다.".into(),
            });
        }
        return match exchange.end {
            End::Eof | End::Io(_) => PostOutcome::Accepted(AcceptEvidence::ConnectionLostAfterSend),
            End::Timeout => failed(FailureReason::ResponseTimeout),
            End::TooLarge => failed(FailureReason::ResponseTooLarge),
            End::Complete => failed(FailureReason::ConnectionLost),
        };
    };
    if parsed.status != 200 {
        return failed(FailureReason::HttpStatus {
            status: parsed.status,
        });
    }
    if find_subslice(&parsed.body, SAVE_SUCCESS_MARKER.as_bytes()).is_some() {
        return PostOutcome::Accepted(AcceptEvidence::SavedMessage);
    }
    if parsed.framing == Framing::Complete {
        // 온전한 200 응답인데 탈리의 저장 문구가 없다.
        return failed(FailureReason::UnexpectedResponse {
            detail: "200 응답에 저장 완료 문구가 없습니다. 탈리가 아닌 장비일 수 있습니다.".into(),
        });
    }
    PostOutcome::Accepted(AcceptEvidence::Status200Only)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn exchange(response: &[u8], end: End) -> RawExchange {
        RawExchange {
            sent: Sent::Full,
            response: response.to_vec(),
            end,
        }
    }

    const SAVED: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 28\r\nConnection: close\r\n\r\nSettings saved successfully.";

    #[test]
    fn status_line_parsing() {
        assert_eq!(parse_status(b"HTTP/1.1 200 OK\r\n"), Some(200));
        assert_eq!(
            parse_status(b"HTTP/1.0 405 Method Not Allowed\r\n"),
            Some(405)
        );
        assert_eq!(parse_status(b"HTTP/1.1 200"), Some(200));
        assert_eq!(parse_status(b"HTTP/1.1 20"), None);
        assert_eq!(parse_status(b"HTTP/1.1 2000"), None);
        assert_eq!(parse_status(b"SSH-2.0-OpenSSH"), None);
        assert_eq!(parse_status(b""), None);
    }

    #[test]
    fn content_length_framing() {
        let parsed = parse_response(SAVED).unwrap();
        assert_eq!(parsed.status, 200);
        assert_eq!(parsed.framing, Framing::Complete);
        assert_eq!(parsed.body, b"Settings saved successfully.");

        let cut = &SAVED[..SAVED.len() - 5];
        assert_eq!(parse_response(cut).unwrap().framing, Framing::Incomplete);
        let head_only = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n";
        assert_eq!(
            parse_response(head_only).unwrap().framing,
            Framing::Incomplete
        );
        let no_length = b"HTTP/1.1 200 OK\r\n\r\nhello";
        let parsed = parse_response(no_length).unwrap();
        assert_eq!(parsed.framing, Framing::UntilClose);
        assert_eq!(parsed.body, b"hello");
        // 헤더 이름은 대소문자를 가리지 않는다.
        let lower = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nokEXTRA";
        assert_eq!(parse_response(lower).unwrap().body, b"ok");
    }

    #[test]
    fn chunked_framing() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;x=1\r\n world\r\n0\r\n\r\n";
        let parsed = parse_response(raw).unwrap();
        assert_eq!(parsed.framing, Framing::Complete);
        assert_eq!(parsed.body, b"hello world");

        let cut = &raw[..raw.len() - 8];
        assert_eq!(parse_response(cut).unwrap().framing, Framing::Incomplete);
        assert_eq!(decode_chunked(b"zz\r\nabc"), (Vec::new(), false));
        assert_eq!(decode_chunked(b"A\r\n12345"), (b"12345".to_vec(), false));
    }

    #[test]
    fn save_with_success_message_is_accepted() {
        assert_eq!(
            classify_save(&exchange(SAVED, End::Complete)),
            PostOutcome::Accepted(AcceptEvidence::SavedMessage)
        );
        // 문구까지 왔으면 뒤가 잘려도 명시적 수락이다.
        let raw =
            b"HTTP/1.1 200 OK\r\nContent-Length: 90\r\n\r\n<html>Settings saved successfully.";
        assert_eq!(
            classify_save(&exchange(raw, End::Io(io::ErrorKind::ConnectionReset))),
            PostOutcome::Accepted(AcceptEvidence::SavedMessage)
        );
    }

    #[test]
    fn save_with_truncated_200_is_accepted_as_status_only() {
        for end in [
            End::Eof,
            End::Io(io::ErrorKind::ConnectionReset),
            End::Timeout,
        ] {
            for raw in [
                &b"HTTP/1.1 200"[..],
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n",
                b"HTTP/1.1 200 OK\r\nContent-Length: 60\r\n\r\n<html>Sett",
            ] {
                assert_eq!(
                    classify_save(&exchange(raw, end)),
                    PostOutcome::Accepted(AcceptEvidence::Status200Only),
                    "{end:?}"
                );
            }
        }
    }

    #[test]
    fn save_with_connection_lost_and_no_response_may_have_been_saved() {
        for end in [
            End::Eof,
            End::Io(io::ErrorKind::ConnectionReset),
            End::Io(io::ErrorKind::ConnectionAborted),
        ] {
            assert_eq!(
                classify_save(&exchange(b"", end)),
                PostOutcome::Accepted(AcceptEvidence::ConnectionLostAfterSend)
            );
        }
    }

    #[test]
    fn save_without_any_response_in_time_is_a_failure() {
        assert_eq!(
            classify_save(&exchange(b"", End::Timeout)),
            PostOutcome::Failed {
                reason: FailureReason::ResponseTimeout,
                request_sent: true
            }
        );
    }

    #[test]
    fn save_with_error_status_or_foreign_response_is_a_failure() {
        let not_allowed = b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(
            classify_save(&exchange(not_allowed, End::Complete)),
            PostOutcome::Failed {
                reason: FailureReason::HttpStatus { status: 405 },
                request_sent: true
            }
        );
        let other = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        assert!(matches!(
            classify_save(&exchange(other, End::Complete)),
            PostOutcome::Failed {
                reason: FailureReason::UnexpectedResponse { .. },
                request_sent: true
            }
        ));
        assert!(matches!(
            classify_save(&exchange(b"SSH-2.0-OpenSSH_9.0\r\n", End::Eof)),
            PostOutcome::Failed {
                reason: FailureReason::UnexpectedResponse { .. },
                request_sent: true
            }
        ));
    }

    #[test]
    fn save_with_partial_send_is_a_failure_that_may_have_reached_the_tally() {
        let partial = RawExchange {
            sent: Sent::Partial,
            response: Vec::new(),
            end: End::Io(io::ErrorKind::BrokenPipe),
        };
        assert!(matches!(
            classify_save(&partial),
            PostOutcome::Failed {
                reason: FailureReason::SendFailed { .. },
                request_sent: true
            }
        ));
    }

    #[test]
    fn page_classification() {
        let page = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\npage";
        assert_eq!(
            classify_page(&exchange(page, End::Complete)),
            (Ok("page".into()), false)
        );

        let until_close = b"HTTP/1.1 200 OK\r\n\r\npage";
        assert_eq!(
            classify_page(&exchange(until_close, End::Eof)),
            (Ok("page".into()), false)
        );
        // 길이 표시 없이 리셋으로 끝났으면 끝까지 왔다고 볼 수 없다.
        assert_eq!(
            classify_page(&exchange(
                until_close,
                End::Io(io::ErrorKind::ConnectionReset)
            )),
            (Err(FailureReason::ResponseTruncated), true)
        );

        let cut = b"HTTP/1.1 200 OK\r\nContent-Length: 400\r\n\r\npage";
        assert_eq!(
            classify_page(&exchange(cut, End::Eof)),
            (Err(FailureReason::ResponseTruncated), true)
        );
        assert_eq!(
            classify_page(&exchange(cut, End::Timeout)),
            (Err(FailureReason::ResponseTimeout), true)
        );
        assert_eq!(
            classify_page(&exchange(b"", End::Eof)),
            (Err(FailureReason::ConnectionLost), true)
        );
        let not_found = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(
            classify_page(&exchange(not_found, End::Complete)),
            (Err(FailureReason::HttpStatus { status: 404 }), false)
        );
        let binary = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n\xff\xfe";
        assert!(matches!(
            classify_page(&exchange(binary, End::Complete)),
            (Err(FailureReason::UnexpectedResponse { .. }), false)
        ));
    }

    #[test]
    fn only_private_addresses_are_resolved() {
        let http = TallyHttp::default();
        for ok in [
            "192.168.0.51",
            "10.1.2.3",
            "172.16.0.9",
            "169.254.1.1",
            "192.168.4.1",
        ] {
            let ip: Ipv4Addr = ok.parse().unwrap();
            assert_eq!(http.resolve(ip), Ok(SocketAddr::from((ip, 80))));
        }
        for bad in [
            "8.8.8.8",
            "127.0.0.1",
            "172.32.0.1",
            "0.0.0.0",
            "255.255.255.255",
        ] {
            let ip: Ipv4Addr = bad.parse().unwrap();
            assert_eq!(
                http.resolve(ip),
                Err(FailureReason::TargetNotAllowed { address: ip })
            );
        }
        let open = TallyHttp::new(HttpOptions {
            allow_public_addresses: true,
            ..HttpOptions::default()
        });
        assert!(open.resolve("8.8.8.8".parse().unwrap()).is_ok());

        let routed = TallyHttp::with_loopback_routes(
            HttpOptions::default(),
            HashMap::from([("192.168.0.51".parse().unwrap(), 18080)]),
        );
        assert_eq!(
            routed.resolve("192.168.0.51".parse().unwrap()),
            Ok(SocketAddr::from((Ipv4Addr::LOCALHOST, 18080)))
        );
    }
}
