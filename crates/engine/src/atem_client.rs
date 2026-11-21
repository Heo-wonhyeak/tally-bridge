//! 실제 ATEM에 붙는 읽기 전용 클라이언트.
//!
//! 연결 모델(Hello → Ack → 순서 보장 수신, 재전송 요청은 보내지 않음, 무수신 재접속,
//! 15비트 패킷 id)은 MIT 라이선스인 sofie-atem-connection의
//! `src/lib/atemSocketChild.ts`(© Norsk rikskringkasting AS)가 쓰는 방식을 따랐고,
//! 코드는 명세(`docs/protocol.md` §5)를 보고 새로 썼다.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atem_proto::{flag, hello, Header};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, watch};
use tracing::{debug, info, warn};

use crate::defaults::Timings;
use crate::mixer::Mixer;
use crate::model::{AtemState, AtemTarget, Event, TargetOrigin};
use crate::util::lock;

/// 순서가 앞선 패킷을 잠시 쥐고 있는 최대 개수와 최대 거리(명세 §5.1).
const AHEAD_WINDOW: u16 = 256;

/// 첫 패킷이 오기 전까지 Hello Ack를 다시 보내는 간격.
const HELLO_ACK_RESEND: Duration = Duration::from_millis(250);

/// 제품명을 못 받았을 때 쓰는 이름.
const UNKNOWN_PRODUCT: &str = "Unknown ATEM";

/// 접속 지시. `generation`이 바뀌면 같은 대상이라도 다시 붙는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TargetSpec {
    pub target: Option<AtemTarget>,
    pub origin: Option<TargetOrigin>,
    pub generation: u64,
}

/// 스냅샷에 쓰는 ATEM 쪽 상태.
#[derive(Debug, Clone)]
pub(crate) struct AtemInner {
    pub state: AtemState,
    pub target: Option<AtemTarget>,
    pub origin: Option<TargetOrigin>,
    pub product_name: Option<String>,
    pub model_code: Option<u8>,
    pub protocol_version: Option<String>,
    pub me_count: Option<u8>,
    pub source_count: Option<u8>,
    pub input_count: Option<u8>,
    pub rtt: Option<Duration>,
    pub last_recv: Option<Instant>,
    pub connected_since: Option<Instant>,
    pub reconnect_count: u32,
    pub last_error: Option<String>,
}

impl AtemInner {
    fn idle() -> AtemInner {
        AtemInner {
            state: AtemState::Idle,
            target: None,
            origin: None,
            product_name: None,
            model_code: None,
            protocol_version: None,
            me_count: None,
            source_count: None,
            input_count: None,
            rtt: None,
            last_recv: None,
            connected_since: None,
            reconnect_count: 0,
            last_error: None,
        }
    }
}

pub(crate) struct AtemShared {
    pub inner: Mutex<AtemInner>,
}

impl AtemShared {
    pub(crate) fn new() -> AtemShared {
        AtemShared {
            inner: Mutex::new(AtemInner::idle()),
        }
    }
}

/// 제품명을 알았을 때 부르는 함수.
pub(crate) type IdentifiedFn = Arc<dyn Fn(&str, AtemTarget) + Send + Sync>;
/// 초기 동기화를 마쳐 송출을 시작했을 때(연결됨) 부른다.
pub(crate) type ConnectedFn = Arc<dyn Fn(AtemTarget) + Send + Sync>;

/// 클라이언트 태스크가 쓰는 것들.
#[derive(Clone)]
pub(crate) struct ClientCtx {
    pub shared: Arc<AtemShared>,
    pub mixer: Arc<Mixer>,
    pub events: broadcast::Sender<Event>,
    pub timings: Timings,
    /// 제품명을 알았을 때 부른다. 여기서 프로필 매핑을 적용한다.
    pub on_identified: IdentifiedFn,
    /// 초기 동기화를 마쳐 연결됨이 됐을 때 부른다('이전 출처로 다시 연결'에 쓸 출처는 이때만 갱신한다).
    pub on_connected: ConnectedFn,
}

impl ClientCtx {
    fn set_state(&self, state: AtemState) {
        let (changed, target) = {
            let mut inner = lock(&self.shared.inner);
            let changed = inner.state != state;
            inner.state = state;
            (changed, inner.target)
        };
        if changed {
            info!(?state, ?target, "ATEM 연결 상태");
            let _ = self.events.send(Event::AtemState { state, target });
        }
    }

    fn set_error(&self, message: String) {
        debug!(%message, "ATEM 접속 오류");
        lock(&self.shared.inner).last_error = Some(message);
    }
}

/// 한 번의 접속 시도가 끝난 이유.
enum End {
    /// 접속 대상이 바뀌었다.
    TargetChanged,
    /// 엔진이 내려간다.
    Closed,
    /// Hello에 답이 없었다.
    NoAnswer,
    /// ATEM이 만원이라고 답했다.
    Full,
    /// 맺어졌던 연결이 끊겼다.
    Lost,
}

pub(crate) async fn run(ctx: ClientCtx, mut target_rx: watch::Receiver<TargetSpec>) {
    loop {
        let spec = *target_rx.borrow_and_update();
        ctx.mixer.reset_upstream();
        let Some(target) = spec.target else {
            *lock(&ctx.shared.inner) = AtemInner::idle();
            let _ = ctx.events.send(Event::AtemState {
                state: AtemState::Idle,
                target: None,
            });
            if target_rx.changed().await.is_err() {
                return;
            }
            continue;
        };
        {
            let mut inner = lock(&ctx.shared.inner);
            *inner = AtemInner::idle();
            inner.target = Some(target);
            inner.origin = spec.origin;
        }
        info!(?target, "ATEM 접속을 시작함");

        let mut backoff = ctx.timings.atem_backoff_min;
        let mut ever_connected = false;
        let mut full = false;
        loop {
            ctx.set_state(if full {
                AtemState::Full
            } else if ever_connected {
                AtemState::Reconnecting
            } else {
                AtemState::Connecting
            });
            match attempt(&ctx, target, backoff, &mut target_rx).await {
                End::TargetChanged => break,
                End::Closed => return,
                End::NoAnswer => {
                    full = false;
                    backoff = (backoff * 2).min(ctx.timings.atem_backoff_max);
                }
                End::Full => {
                    full = true;
                    backoff = ctx.timings.atem_backoff_max;
                }
                End::Lost => {
                    full = false;
                    ever_connected = true;
                    backoff = ctx.timings.atem_backoff_min;
                    // 끊긴 동안 틀린 불이 켜져 있지 않게 탈리를 모두 끈다(명세 R17).
                    ctx.mixer.reset_upstream();
                    let mut inner = lock(&ctx.shared.inner);
                    inner.reconnect_count = inner.reconnect_count.saturating_add(1);
                    inner.connected_since = None;
                }
            }
        }
    }
}

/// `wait` 동안 기다리되 대상이 바뀌면 바로 돌아온다.
async fn wait_or_change(
    until: tokio::time::Instant,
    target_rx: &mut watch::Receiver<TargetSpec>,
    otherwise: End,
) -> End {
    tokio::select! {
        changed = target_rx.changed() => {
            if changed.is_err() { End::Closed } else { End::TargetChanged }
        }
        _ = tokio::time::sleep_until(until) => otherwise,
    }
}

async fn open_socket(target: AtemTarget) -> std::io::Result<UdpSocket> {
    // 접속할 때마다 새 소켓(새 로컬 포트)을 쓴다. ATEM은 (IP, 포트)로 세션을 구분한다.
    let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect(target.socket_addr()).await?;
    Ok(socket)
}

async fn attempt(
    ctx: &ClientCtx,
    target: AtemTarget,
    wait: Duration,
    target_rx: &mut watch::Receiver<TargetSpec>,
) -> End {
    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + wait;
    let socket = match open_socket(target).await {
        Ok(socket) => socket,
        Err(e) => {
            ctx.set_error(format!("소켓을 열지 못함: {e}"));
            return wait_or_change(deadline, target_rx, End::NoAnswer).await;
        }
    };
    if let Err(e) = socket.send(&atem_proto::hello_request()).await {
        ctx.set_error(format!("Hello를 보내지 못함: {e}"));
        return wait_or_change(deadline, target_rx, End::NoAnswer).await;
    }

    let mut buf = [0u8; 2048];

    // 1) Hello 응답을 기다린다.
    let hello_header = loop {
        tokio::select! {
            changed = target_rx.changed() => {
                return if changed.is_err() { End::Closed } else { End::TargetChanged };
            }
            _ = tokio::time::sleep_until(deadline) => {
                ctx.set_error("ATEM이 응답하지 않음".to_string());
                return End::NoAnswer;
            }
            received = socket.recv(&mut buf) => match received {
                Ok(n) => {
                    let Ok(header) = Header::parse(&buf[..n]) else { continue };
                    if !header.has(flag::HELLO) {
                        continue;
                    }
                    if atem_proto::hello_code(&buf[..n]) == Some(hello::FULL) {
                        ctx.set_error("ATEM 접속 수가 가득 참".to_string());
                        ctx.set_state(AtemState::Full);
                        return wait_or_change(deadline, target_rx, End::Full).await;
                    }
                    break header;
                }
                Err(e) => {
                    // 포트 닫힘(ICMP) 등. 답이 없는 것으로 보고 마감까지 기다린다.
                    ctx.set_error(format!("수신 오류: {e}"));
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    };

    let rtt = started.elapsed();
    let mut session = hello_header.session;
    // Hello Ack에는 받은 Hello 응답의 packet id를 넣는다(명세 §5.1). 재전송할 때도 같다.
    let mut hello_id = hello_header.packet_id;
    if let Err(e) = socket
        .send(&atem_proto::hello_ack_for(session, hello_id))
        .await
    {
        ctx.set_error(format!("Ack를 보내지 못함: {e}"));
        return wait_or_change(deadline, target_rx, End::NoAnswer).await;
    }
    let established = Instant::now();
    {
        let mut inner = lock(&ctx.shared.inner);
        inner.rtt = Some(rtt);
        inner.last_recv = Some(established);
        inner.last_error = None;
    }
    ctx.set_state(AtemState::Syncing);

    // 2) 상태 덤프와 이후 변경을 받는다.
    let mut order = RxOrder::new(hello_header.packet_id);
    let mut session_state = SessionState::default();
    let mut last_recv = tokio::time::Instant::now();
    // InCm을 안 보내는 장비를 위한 폴백. 아래 세 조건이 모두 맞을 때만 받은 상태로 시작한다.
    //  1) 순서대로 처리한 명령 패킷이 이 시간만큼 끊겼다(덤프가 끝난 것으로 보인다).
    //  2) 빠진 패킷을 기다리며 쥐고 있는 것이 없다(누락 구간이 남아 있으면 덤프는 진행 중이다).
    //  3) 탈리에 필요한 상태(TlIn과 M/E 1 Program)를 이미 받았다.
    // 하나라도 아니면 Syncing(탈리 소등)으로 남아 ATEM의 재전송을 기다린다.
    let mut fallback_at = last_recv + ctx.timings.atem_init_fallback;
    // 우리 Hello Ack가 유실되면 ATEM은 덤프를 시작하지 않는다. 첫 패킷이 올 때까지 Ack를
    // 짧은 간격으로 다시 보내고, 그래도 조용하면 5초를 기다리지 않고 새로 접속한다.
    let handshake_deadline = last_recv + ctx.timings.atem_backoff_max;
    let mut ack_resend_at = last_recv + HELLO_ACK_RESEND;
    let mut got_data = false;
    // 같은 패킷을 기다리기 시작한 때: (그때까지 순서대로 받은 마지막 id, 시각).
    // ATEM은 확인받지 못한 패킷을 재전송하므로 보통 곧 메워진다. 끊김 판정과 같은 시간 동안
    // 같은 자리에서 한 칸도 나아가지 못하면(그 사이 다른 패킷은 오더라도) 상태를 더는 믿을 수
    // 없으니 끊긴 것으로 보고 새로 접속해 덤프를 다시 받는다. 유실이 잦아 누락이 이어지더라도
    // 순서가 조금씩 나아가는 동안에는 시계를 다시 맞추므로 여기에 걸리지 않는다.
    let mut gap_since: Option<(u16, tokio::time::Instant)> = None;
    loop {
        let timeout_at = last_recv + ctx.timings.atem_timeout;
        let gap_deadline = gap_since.map(|(_, since)| since + ctx.timings.atem_timeout);
        tokio::select! {
            changed = target_rx.changed() => {
                return if changed.is_err() { End::Closed } else { End::TargetChanged };
            }
            _ = tokio::time::sleep_until(ack_resend_at), if !got_data => {
                if tokio::time::Instant::now() >= handshake_deadline {
                    ctx.set_error("Hello 뒤 ATEM이 상태를 보내지 않음".to_string());
                    return End::NoAnswer;
                }
                let _ = socket
                    .send(&atem_proto::hello_ack_for(session, hello_id))
                    .await;
                ack_resend_at += HELLO_ACK_RESEND;
            }
            _ = tokio::time::sleep_until(timeout_at) => {
                warn!(?target, timeout = ?ctx.timings.atem_timeout, "ATEM 무수신으로 끊김 처리");
                ctx.set_error("ATEM에서 수신이 끊김".to_string());
                return End::Lost;
            }
            _ = tokio::time::sleep_until(gap_deadline.unwrap_or(timeout_at)), if gap_deadline.is_some() => {
                warn!(?target, "빠진 패킷이 재전송되지 않아 다시 접속함");
                ctx.set_error("ATEM이 빠진 패킷을 다시 보내지 않음".to_string());
                return End::Lost;
            }
            _ = tokio::time::sleep_until(fallback_at),
                if !session_state.ready && !order.has_gap() && session_state.has_tally_state() =>
            {
                warn!(?target, "InCm 없이 초기화 완료로 처리");
                mark_ready(ctx, target, &mut session_state);
                ctx.mixer.update_upstream(|up| up.ready = true);
            }
            received = socket.recv(&mut buf) => {
                let n = match received {
                    Ok(n) => n,
                    Err(e) => {
                        debug!(%e, "ATEM 수신 오류");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let datagram = &buf[..n];
                let Ok(header) = Header::parse(datagram) else { continue };
                last_recv = tokio::time::Instant::now();
                lock(&ctx.shared.inner).last_recv = Some(Instant::now());
                session = header.session;

                if header.has(flag::HELLO) {
                    // 우리 Ack가 유실돼 ATEM이 Hello 응답을 다시 보낸 경우.
                    hello_id = header.packet_id;
                    let _ = socket
                        .send(&atem_proto::hello_ack_for(session, hello_id))
                        .await;
                    continue;
                }
                got_data = true;
                if header.has(flag::RETRANSMIT_REQUEST) {
                    // 읽기 전용이라 다시 보낼 것이 없다. 빈 AckRequest로 답한다(명세 §5.1).
                    let reply = atem_proto::ack_request_empty(session, header.retransmit_from);
                    let _ = socket.send(&reply).await;
                }
                if header.has(flag::ACK_REQUEST) {
                    let payloads = order.accept(header.packet_id, &datagram[atem_proto::HEADER_LEN..]);
                    for payload in &payloads {
                        if !payload.is_empty() {
                            fallback_at = last_recv + ctx.timings.atem_init_fallback;
                        }
                        apply_payload(ctx, target, payload, &mut session_state);
                    }
                    gap_since = match gap_since {
                        _ if !order.has_gap() => None,
                        Some((stuck_at, since)) if stuck_at == order.last => Some((stuck_at, since)),
                        _ => Some((order.last, last_recv)),
                    };
                    if order.should_ack() {
                        let _ = socket.send(&atem_proto::ack(session, order.last)).await;
                    }
                }
            }
        }
    }
}

#[derive(Debug, Default)]
struct SessionState {
    identified: bool,
    ready: bool,
    /// 이번 접속에서 `TlIn`을 받았는지.
    seen_tlin: bool,
    /// 이번 접속에서 M/E 1의 `PrgI`를 받았는지.
    seen_me1_program: bool,
}

impl SessionState {
    /// InCm 없이 송출을 시작해도 될 만큼 탈리 상태를 받았는지.
    fn has_tally_state(&self) -> bool {
        self.seen_tlin && self.seen_me1_program
    }
}

fn mark_ready(ctx: &ClientCtx, target: AtemTarget, state: &mut SessionState) {
    if state.ready {
        return;
    }
    state.ready = true;
    if !state.identified {
        state.identified = true;
        lock(&ctx.shared.inner).product_name = Some(UNKNOWN_PRODUCT.to_string());
        (ctx.on_identified)(UNKNOWN_PRODUCT, target);
    }
    lock(&ctx.shared.inner).connected_since = Some(Instant::now());
    ctx.set_state(AtemState::Connected);
    (ctx.on_connected)(target);
}

/// 패킷 하나의 명령들을 반영한다.
fn apply_payload(ctx: &ClientCtx, target: AtemTarget, payload: &[u8], state: &mut SessionState) {
    // 1차: 장비 정보. 매핑을 먼저 맞춰 놓아야 송출이 시작될 때 틀린 표를 쓰지 않는다.
    for cmd in atem_proto::commands(payload) {
        match &cmd.name {
            b"_ver" => {
                if let Some((major, minor)) = atem_proto::parse_version(cmd.body) {
                    lock(&ctx.shared.inner).protocol_version = Some(format!("{major}.{minor}"));
                }
            }
            b"_pin" => {
                if let Some(product) = atem_proto::parse_product_id(cmd.body) {
                    let name = if product.name.is_empty() {
                        UNKNOWN_PRODUCT.to_string()
                    } else {
                        product.name
                    };
                    {
                        let mut inner = lock(&ctx.shared.inner);
                        inner.product_name = Some(name.clone());
                        inner.model_code = product.model;
                    }
                    state.identified = true;
                    (ctx.on_identified)(&name, target);
                }
            }
            b"_top" => {
                if let Some(top) = atem_proto::parse_topology(cmd.body) {
                    let mut inner = lock(&ctx.shared.inner);
                    inner.me_count = Some(top.me_count);
                    inner.source_count = Some(top.source_count);
                }
            }
            _ => {}
        }
    }

    let init_complete = atem_proto::commands(payload).any(|cmd| &cmd.name == b"InCm");
    if init_complete && !state.identified {
        // 제품명 없이 덤프가 끝났다. 매핑을 정한 뒤에 송출을 시작한다.
        state.identified = true;
        lock(&ctx.shared.inner).product_name = Some(UNKNOWN_PRODUCT.to_string());
        (ctx.on_identified)(UNKNOWN_PRODUCT, target);
    }

    // 2차: 탈리에 쓰는 상태. 패킷 하나를 한 번에 반영해 중간 상태가 나가지 않게 한다.
    let mut input_count = None;
    let mut saw_me1_program = false;
    let changed = ctx.mixer.update_upstream(|up| {
        let before = (up.program.clone(), up.preview.clone());
        for cmd in atem_proto::commands(payload) {
            match &cmd.name {
                b"PrgI" => {
                    if let Some(input) = atem_proto::parse_source_input(cmd.body) {
                        up.set_program(input.me, input.source);
                        saw_me1_program |= input.me == 0;
                    }
                }
                b"PrvI" => {
                    if let Some(input) = atem_proto::parse_source_input(cmd.body) {
                        up.set_preview(input.me, input.source);
                    }
                }
                b"TlIn" => {
                    if let Some(flags) = atem_proto::parse_tally_by_index(cmd.body) {
                        up.tlin.clear();
                        up.tlin.extend_from_slice(flags);
                        input_count = Some(flags.len().min(255) as u8);
                    }
                }
                _ => {}
            }
        }
        if init_complete {
            up.ready = true;
        }
        let after = (up.program.clone(), up.preview.clone());
        (before != after).then_some(after)
    });

    state.seen_me1_program |= saw_me1_program;
    if let Some(count) = input_count {
        state.seen_tlin = true;
        lock(&ctx.shared.inner).input_count = Some(count);
    }
    if let Some((program, preview)) = changed {
        let _ = ctx.events.send(Event::SourcesChanged { program, preview });
    }
    if init_complete {
        mark_ready(ctx, target, state);
    }
}

/// 순서 보장 수신. 다음 id만 처리하고, 조금 앞선 패킷은 쥐고 있다가 순서가 맞으면 푼다.
struct RxOrder {
    last: u16,
    ahead: BTreeMap<u16, Vec<u8>>,
    ack_needed: bool,
}

impl RxOrder {
    fn new(last: u16) -> RxOrder {
        RxOrder {
            last: last & atem_proto::PACKET_ID_MASK,
            ahead: BTreeMap::new(),
            ack_needed: false,
        }
    }

    /// 빠진 패킷을 기다리며 쥐고 있는 패킷이 있는지(누락 구간이 아직 안 메워졌는지).
    fn has_gap(&self) -> bool {
        !self.ahead.is_empty()
    }

    /// 받은 패킷을 넣고, 이제 처리해도 되는 페이로드들을 순서대로 돌려준다.
    fn accept(&mut self, id: u16, payload: &[u8]) -> Vec<Vec<u8>> {
        let id = id & atem_proto::PACKET_ID_MASK;
        let distance = atem_proto::id_ahead_by(self.last, id);
        let mut ready = Vec::new();
        if distance == 1 {
            ready.push(payload.to_vec());
            self.last = id;
            loop {
                let next = atem_proto::next_client_seen_id(self.last);
                match self.ahead.remove(&next) {
                    Some(buffered) => {
                        ready.push(buffered);
                        self.last = next;
                    }
                    None => break,
                }
            }
            self.ack_needed = true;
        } else if distance == 0 || distance >= 0x4000 {
            // 이미 받은 패킷의 재전송. 우리 Ack가 유실됐다는 뜻이니 다시 Ack한다.
            self.ack_needed = true;
        } else if distance <= AHEAD_WINDOW && self.ahead.len() < usize::from(AHEAD_WINDOW) {
            // 사이 패킷이 빠졌다. ATEM이 재전송하므로 쥐고 기다린다.
            self.ahead.entry(id).or_insert_with(|| payload.to_vec());
        }
        ready
    }

    fn should_ack(&mut self) -> bool {
        std::mem::take(&mut self.ack_needed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_order_packets_are_delivered() {
        let mut order = RxOrder::new(0);
        assert_eq!(order.accept(1, b"a"), vec![b"a".to_vec()]);
        assert!(order.should_ack());
        assert!(!order.should_ack());
        assert_eq!(order.accept(2, b"b"), vec![b"b".to_vec()]);
        assert_eq!(order.last, 2);
    }

    #[test]
    fn gaps_are_buffered_until_filled() {
        let mut order = RxOrder::new(0);
        assert!(order.accept(2, b"b").is_empty());
        assert!(!order.should_ack(), "빠진 패킷이 있으면 Ack하지 않는다");
        assert!(order.accept(4, b"d").is_empty());
        assert!(order.accept(3, b"c").is_empty());
        assert_eq!(
            order.accept(1, b"a"),
            vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec(), b"d".to_vec()]
        );
        assert_eq!(order.last, 4);
        assert!(order.should_ack());
    }

    #[test]
    fn gap_is_visible_until_filled() {
        let mut order = RxOrder::new(0);
        order.accept(1, b"a");
        assert!(!order.has_gap());
        // 2가 빠진 채 3, 4가 왔다: 누락 구간이 남아 있다.
        order.accept(3, b"c");
        order.accept(4, b"d");
        assert!(order.has_gap());
        assert_eq!(order.last, 1);
        order.accept(2, b"b");
        assert!(!order.has_gap());
        assert_eq!(order.last, 4);
    }

    #[test]
    fn fallback_needs_both_tlin_and_me1_program() {
        let mut state = SessionState::default();
        assert!(!state.has_tally_state());
        state.seen_me1_program = true;
        assert!(
            !state.has_tally_state(),
            "TlIn 없이 시작하면 tlin 모드는 전부 꺼진다"
        );
        state.seen_tlin = true;
        assert!(state.has_tally_state());
        let only_tlin = SessionState {
            seen_tlin: true,
            ..SessionState::default()
        };
        assert!(!only_tlin.has_tally_state());
    }

    #[test]
    fn duplicates_are_reacked_not_reprocessed() {
        let mut order = RxOrder::new(0);
        order.accept(1, b"a");
        order.accept(2, b"b");
        order.should_ack();
        assert!(order.accept(1, b"a").is_empty());
        assert!(order.should_ack());
        assert!(order.accept(2, b"b").is_empty());
        assert!(order.should_ack());
        assert_eq!(order.last, 2);
    }

    #[test]
    fn ids_wrap_at_fifteen_bits() {
        let mut order = RxOrder::new(32766);
        assert_eq!(order.accept(32767, b"x").len(), 1);
        assert_eq!(order.accept(0, b"y").len(), 1);
        assert_eq!(order.accept(1, b"z").len(), 1);
        assert_eq!(order.last, 1);
        // wrap 직전의 재전송은 이미 받은 것으로 본다.
        assert!(order.accept(32767, b"x").is_empty());
        assert!(order.should_ack());
    }

    #[test]
    fn far_ahead_packets_are_dropped() {
        let mut order = RxOrder::new(0);
        assert!(order.accept(1000, b"far").is_empty());
        assert!(order.ahead.is_empty());
        assert!(!order.should_ack());
    }
}
