//! 탈리용 가짜 ATEM 서버(UDP 9910).
//!
//! 명세 `docs/protocol.md` §6.3의 규칙 R1~R17을 구현한다. 펌웨어 소스(GPL)를 옮기지 않고
//! 명세만 보고 썼다. 상태 기계([`ServerCore`])는 소켓 없이 돌아가서 바이트 단위로 시험한다.
//!
//! 명세와 다르게 한 점(이유는 `docs/engine-notes.md`):
//! - 변경이 없어도 주기적으로 `TlIn` + 빈 AckRequest를 다시 보낸다(유실 자가복구).
//! - "확인됨" 판정은 마지막 id 비교 대신, 현재 상태를 담아 보낸 `TlIn` id 중 하나라도
//!   Ack되면 전달된 것으로 본다.
//! - 초기화된 세션이 보낸 Hello/재전송 패킷(R10에서 무시)은 무수신 타이머를 되돌리지 않는다.
//! - Hello 수락 재송신 간격은 1500ms 대신 250ms다(총괄 결정).
//! - 같은 IP에서 새 Hello가 오면 그 IP의 옛 세션을 바로 버린다(§6.5 G1, 기본 켬).

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atem_proto::{flag, hello, Header};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{debug, error, info, warn};

use crate::defaults::{Timings, TALLY_SLOTS};
use crate::mixer::Frame;
use crate::model::{BindErrorKind, Event, ServerState};
use crate::probe;
use crate::util::lock;

/// 현재 상태를 담아 보내고 아직 확인받지 못한 `TlIn` id를 기억하는 개수.
const UNACKED_KEEP: usize = 16;
/// 기억하는 탈리 장치(IP) 수 상한.
const MAX_DEVICES: usize = 256;
/// 같은 IP의 탈리 번호를 다시 읽기까지 두는 간격.
const PROBE_INTERVAL: Duration = Duration::from_secs(60);
/// 접속 직후 탈리가 바쁠 때를 피해 번호를 읽으러 가기 전 기다리는 시간.
const PROBE_DELAY: Duration = Duration::from_millis(1500);
/// 번호 읽기 제한 시간.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// 같은 IP의 새 접속 때문에 옛 세션을 버릴 때 남기는 이유.
const REPLACED_REASON: &str = "같은 IP에서 새 포트로 다시 접속";
/// 스냅샷용 상태를 갱신하는 최대 간격.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(200);

/// 바인드 지시. `generation`이 바뀌면 같은 주소라도 소켓을 다시 연다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BindSpec {
    pub ip: Ipv4Addr,
    pub port: u16,
    pub generation: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct ClientRow {
    pub addr: SocketAddrV4,
    pub initialized: bool,
    pub last_recv: Instant,
    pub connected_at: Instant,
    pub resends: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct DeviceRow {
    pub ip: Ipv4Addr,
    pub tally_no: Option<u8>,
    pub active_sessions: u32,
    pub connects: u32,
    pub disconnects: u32,
    pub last_recv: Option<Instant>,
}

#[derive(Debug, Clone)]
pub(crate) struct ServerInner {
    pub socket: ServerState,
    pub bind_ip: Ipv4Addr,
    /// 지금 게시한 소켓 상태가 따르는 바인딩 요청 세대([`BindSpec::generation`]).
    pub generation: u64,
    pub port: u16,
    pub clients: Vec<ClientRow>,
    pub devices: Vec<DeviceRow>,
    pub rejected: u64,
    pub invalid: u64,
}

pub(crate) struct ServerShared {
    pub inner: Mutex<ServerInner>,
}

impl ServerShared {
    pub(crate) fn new(spec: BindSpec) -> ServerShared {
        ServerShared {
            inner: Mutex::new(ServerInner {
                socket: ServerState::Starting,
                bind_ip: spec.ip,
                generation: spec.generation,
                port: spec.port,
                clients: Vec::new(),
                devices: Vec::new(),
                rejected: 0,
                invalid: 0,
            }),
        }
    }
}

#[derive(Debug)]
struct Client {
    initialized: bool,
    session: u16,
    local_id: u16,
    /// 현재 상태를 담아 보냈지만 아직 Ack되지 않은 `TlIn` id들. 비어 있으면 전달 확인됨.
    unacked: Vec<u16>,
    last_recv: Instant,
    last_send: Instant,
    last_tlin: Instant,
    last_hello: Instant,
    connected_at: Instant,
    resends: u32,
}

#[derive(Debug, Default)]
struct Device {
    tally_no: Option<u8>,
    connects: u32,
    disconnects: u32,
    last_recv: Option<Instant>,
    last_probe: Option<Instant>,
    probing: bool,
}

/// 소켓과 분리한 서버 상태 기계. 보낼 패킷은 `out`에, 알릴 일은 `notes`에 쌓는다.
pub(crate) struct ServerCore {
    timings: Timings,
    max_clients: usize,
    probe_enabled: bool,
    /// 같은 IP의 새 Hello가 오면 옛 세션을 바로 버릴지(명세 §6.5 G1).
    replace_same_ip: bool,
    frame: Frame,
    clients: HashMap<SocketAddrV4, Client>,
    devices: HashMap<Ipv4Addr, Device>,
    rejected: u64,
    invalid: u64,
    pub out: Vec<(SocketAddrV4, Vec<u8>)>,
    pub notes: Vec<Event>,
    pub probes: Vec<Ipv4Addr>,
}

fn push_tlin(
    out: &mut Vec<(SocketAddrV4, Vec<u8>)>,
    addr: SocketAddrV4,
    client: &mut Client,
    frame: &Frame,
    now: Instant,
) {
    client.local_id = atem_proto::next_server_id(client.local_id);
    out.push((
        addr,
        atem_proto::tlin_packet(flag::ACK_REQUEST, client.session, client.local_id, frame),
    ));
    if client.unacked.len() >= UNACKED_KEEP {
        client.unacked.remove(0);
    }
    client.unacked.push(client.local_id);
    client.last_send = now;
    client.last_tlin = now;
}

fn push_empty(
    out: &mut Vec<(SocketAddrV4, Vec<u8>)>,
    addr: SocketAddrV4,
    client: &mut Client,
    now: Instant,
) {
    client.local_id = atem_proto::next_server_id(client.local_id);
    out.push((
        addr,
        atem_proto::ack_request_empty(client.session, client.local_id).to_vec(),
    ));
    client.last_send = now;
}

impl ServerCore {
    pub(crate) fn new(
        timings: Timings,
        max_clients: usize,
        probe_enabled: bool,
        replace_same_ip: bool,
    ) -> ServerCore {
        ServerCore {
            timings,
            max_clients,
            probe_enabled,
            replace_same_ip,
            frame: [0u8; TALLY_SLOTS],
            clients: HashMap::new(),
            devices: HashMap::new(),
            rejected: 0,
            invalid: 0,
            out: Vec::new(),
            notes: Vec::new(),
            probes: Vec::new(),
        }
    }

    /// 데이터그램 하나를 처리한다(R1~R11).
    pub(crate) fn on_datagram(&mut self, addr: SocketAddrV4, data: &[u8], now: Instant) {
        // R1
        let header = match Header::parse(data) {
            Ok(header) => header,
            Err(_) => {
                self.invalid += 1;
                return;
            }
        };
        let Some(client) = self.clients.get_mut(&addr) else {
            if !header.has(flag::HELLO) {
                return; // R4
            }
            if self.replace_same_ip {
                // G1: 탈리는 다시 접속할 때마다 포트를 바꾼다. 같은 IP의 옛 세션은 이미 죽은
                // 것이므로 5초를 기다리지 않고 바로 비운다.
                let stale: Vec<SocketAddrV4> = self
                    .clients
                    .keys()
                    .filter(|old| old.ip() == addr.ip())
                    .copied()
                    .collect();
                for old in stale {
                    self.remove_client(old, REPLACED_REASON);
                }
            }
            if self.clients.len() >= self.max_clients {
                // R3
                self.rejected += 1;
                self.out.push((
                    addr,
                    atem_proto::hello_response(header.session, hello::FULL).to_vec(),
                ));
                self.notes
                    .push(Event::TallyClientRejected { ip: *addr.ip() });
                return;
            }
            // R2
            self.clients.insert(
                addr,
                Client {
                    initialized: false,
                    session: header.session,
                    local_id: 0,
                    unacked: Vec::new(),
                    last_recv: now,
                    last_send: now,
                    last_tlin: now,
                    last_hello: now,
                    connected_at: now,
                    resends: 0,
                },
            );
            self.out.push((
                addr,
                atem_proto::hello_response(header.session, hello::ACCEPT).to_vec(),
            ));
            self.touch_device(*addr.ip(), now);
            return;
        };

        if client.initialized && (header.has(flag::HELLO) || header.has(flag::RETRANSMIT)) {
            return; // R10
        }
        // R11
        client.last_recv = now;
        client.session = header.session;

        let mut connected = false;
        if !client.initialized {
            // R5: Ack가 오면 TlIn(id 1) 다음에 빈 AckRequest(id 2). 그 밖에는 무시(R6).
            if header.has(flag::ACK) {
                push_tlin(&mut self.out, addr, client, &self.frame, now);
                push_empty(&mut self.out, addr, client, now);
                client.initialized = true;
                connected = true;
            }
        } else {
            if header.has(flag::ACK) && client.unacked.contains(&header.acked_id) {
                client.unacked.clear(); // R7
            }
            if header.has(flag::ACK_REQUEST) {
                // R8
                self.out.push((
                    addr,
                    atem_proto::ack(client.session, header.packet_id).to_vec(),
                ));
                client.last_send = now;
            }
            if header.has(flag::RETRANSMIT_REQUEST) {
                // R9
                self.out.push((
                    addr,
                    atem_proto::tlin_packet(
                        flag::RETRANSMIT | flag::ACK | flag::ACK_REQUEST,
                        client.session,
                        header.retransmit_from.wrapping_add(1),
                        &self.frame,
                    ),
                ));
                client.last_send = now;
            }
        }

        let ip = *addr.ip();
        let device = self.touch_device(ip, now);
        if connected {
            device.connects = device.connects.saturating_add(1);
            self.notes.push(Event::TallyClientConnected {
                ip,
                port: addr.port(),
            });
            self.want_probe(ip, now);
        }
    }

    /// 탈리 상태가 바뀌었다(R12, R17). 초기화된 모든 세션에 바로 보낸다.
    pub(crate) fn on_frame(&mut self, frame: Frame, now: Instant) {
        if self.frame == frame {
            return;
        }
        self.frame = frame;
        for (addr, client) in self.clients.iter_mut() {
            if client.initialized {
                client.unacked.clear();
                push_tlin(&mut self.out, *addr, client, &self.frame, now);
            }
        }
    }

    /// 유지 루프(R13~R16 + 주기적 재송신).
    pub(crate) fn on_tick(&mut self, now: Instant) {
        let timings = &self.timings;
        let mut expired = Vec::new();
        for (addr, client) in self.clients.iter_mut() {
            let since = |at: Instant| now.saturating_duration_since(at);
            if since(client.last_recv) >= timings.tally_timeout {
                expired.push(*addr); // R15, R16
                continue;
            }
            if !client.initialized {
                if since(client.last_hello) >= timings.tally_hello_resend {
                    // R6
                    self.out.push((
                        *addr,
                        atem_proto::hello_response(client.session, hello::ACCEPT).to_vec(),
                    ));
                    client.last_hello = now;
                    client.last_send = now;
                }
                continue;
            }
            if !client.unacked.is_empty() {
                if since(client.last_tlin) >= timings.tally_resend {
                    // R13
                    push_tlin(&mut self.out, *addr, client, &self.frame, now);
                    client.resends = client.resends.saturating_add(1);
                }
            } else if timings
                .tally_refresh
                .is_some_and(|every| since(client.last_tlin) >= every)
            {
                // 주기적 전체 상태 재송신. 접속 때와 같은 순서(TlIn → 빈 AckRequest)로 보낸다.
                push_tlin(&mut self.out, *addr, client, &self.frame, now);
                push_empty(&mut self.out, *addr, client, now);
            } else if since(client.last_recv) >= timings.tally_keepalive
                && since(client.last_send) >= timings.tally_keepalive
            {
                push_empty(&mut self.out, *addr, client, now); // R14
            }
        }
        for addr in expired {
            self.remove_client(addr, "5초 동안 응답 없음");
        }
    }

    /// 탈리 번호 읽기 결과를 반영한다.
    pub(crate) fn on_probe_result(&mut self, ip: Ipv4Addr, result: Option<u8>) {
        let Some(device) = self.devices.get_mut(&ip) else {
            return;
        };
        device.probing = false;
        if let Some(tally_no) = result {
            if device.tally_no != Some(tally_no) {
                device.tally_no = Some(tally_no);
                self.notes.push(Event::TallyNumberLearned { ip, tally_no });
            }
        }
    }

    /// 모든 세션을 버린다(소켓을 다시 열 때). 탈리는 5초 뒤 스스로 다시 붙는다.
    pub(crate) fn drop_all(&mut self, reason: &str) {
        let addrs: Vec<SocketAddrV4> = self.clients.keys().copied().collect();
        for addr in addrs {
            self.remove_client(addr, reason);
        }
    }

    fn remove_client(&mut self, addr: SocketAddrV4, reason: &str) {
        let Some(client) = self.clients.remove(&addr) else {
            return;
        };
        if client.initialized {
            if let Some(device) = self.devices.get_mut(addr.ip()) {
                device.disconnects = device.disconnects.saturating_add(1);
            }
            self.notes.push(Event::TallyClientDisconnected {
                ip: *addr.ip(),
                port: addr.port(),
                reason: reason.to_string(),
            });
        }
    }

    fn touch_device(&mut self, ip: Ipv4Addr, now: Instant) -> &mut Device {
        if !self.devices.contains_key(&ip) && self.devices.len() >= MAX_DEVICES {
            // 세션이 없는 장치 중 가장 오래된 것을 지운다.
            let active: Vec<Ipv4Addr> = self.clients.keys().map(|a| *a.ip()).collect();
            let oldest = self
                .devices
                .iter()
                .filter(|(ip, _)| !active.contains(ip))
                .min_by_key(|(_, d)| d.last_recv)
                .map(|(ip, _)| *ip);
            if let Some(oldest) = oldest {
                self.devices.remove(&oldest);
            }
        }
        let device = self.devices.entry(ip).or_default();
        device.last_recv = Some(now);
        device
    }

    fn want_probe(&mut self, ip: Ipv4Addr, now: Instant) {
        if !self.probe_enabled {
            return;
        }
        let Some(device) = self.devices.get_mut(&ip) else {
            return;
        };
        let recent = device
            .last_probe
            .is_some_and(|at| now.saturating_duration_since(at) < PROBE_INTERVAL);
        if device.probing || (device.tally_no.is_some() && recent) {
            return;
        }
        device.probing = true;
        device.last_probe = Some(now);
        self.probes.push(ip);
    }

    #[cfg(test)]
    fn client_count(&self) -> usize {
        self.clients.len()
    }

    fn rows(&self) -> (Vec<ClientRow>, Vec<DeviceRow>) {
        let mut clients: Vec<ClientRow> = self
            .clients
            .iter()
            .map(|(addr, c)| ClientRow {
                addr: *addr,
                initialized: c.initialized,
                last_recv: c.last_recv,
                connected_at: c.connected_at,
                resends: c.resends,
            })
            .collect();
        clients.sort_by_key(|c| c.addr);
        let mut devices: Vec<DeviceRow> = self
            .devices
            .iter()
            .map(|(ip, d)| DeviceRow {
                ip: *ip,
                tally_no: d.tally_no,
                active_sessions: self.clients.keys().filter(|a| a.ip() == ip).count() as u32,
                connects: d.connects,
                disconnects: d.disconnects,
                last_recv: d.last_recv,
            })
            .collect();
        devices.sort_by_key(|d| d.ip);
        (clients, devices)
    }
}

/// 서버 태스크가 쓰는 것들.
#[derive(Clone)]
pub(crate) struct ServerCtx {
    pub shared: Arc<ServerShared>,
    pub frame_rx: watch::Receiver<Frame>,
    pub bind_rx: watch::Receiver<BindSpec>,
    pub events: broadcast::Sender<Event>,
    pub timings: Timings,
    pub max_clients: usize,
    /// 탈리 번호를 읽을 웹 포트. `None`이면 읽지 않는다.
    pub probe_port: Option<u16>,
    /// 탈리 요청 잠금(장소 이동과 함께 쓴다).
    pub locks: probe::TallyLocks,
    /// 같은 IP의 새 Hello가 오면 옛 세션을 바로 버릴지.
    pub replace_same_ip: bool,
}

/// 바인드 오류를 사용자에게 보여 줄 말로 바꾼다.
pub(crate) fn describe_bind_error(spec: BindSpec, error: &io::Error) -> (BindErrorKind, String) {
    let BindSpec { ip, port, .. } = spec;
    match error.kind() {
        io::ErrorKind::AddrInUse => (
            BindErrorKind::AddrInUse,
            format!(
                "UDP {port} 포트를 다른 프로그램이 쓰고 있어 탈리 서버를 열 수 없습니다. \
                 TallyBridge가 이미 실행 중이거나, ATEM 시뮬레이터·다른 탈리 중계 프로그램이 \
                 같은 포트를 쓰고 있는지 확인하세요. 포트가 비면 자동으로 다시 엽니다."
            ),
        ),
        io::ErrorKind::AddrNotAvailable => (
            BindErrorKind::AddrNotAvailable,
            format!(
                "{ip} 주소가 지금 이 PC에 없어 탈리 서버를 열 수 없습니다. PC의 IP가 바뀌었는지 \
                 확인하거나 바인드 인터페이스를 '전체(0.0.0.0)'로 바꾸세요. 주소가 돌아오면 \
                 자동으로 다시 엽니다."
            ),
        ),
        io::ErrorKind::PermissionDenied => (
            BindErrorKind::PermissionDenied,
            format!(
                "권한이 없어 UDP {port} 포트를 열 수 없습니다. 방화벽·보안 프로그램 설정을 \
                 확인하세요. 윈도우에서는 다른 프로그램이 이 포트를 독점한 경우에도 이 오류가 납니다."
            ),
        ),
        _ => (
            BindErrorKind::Other,
            format!("UDP {ip}:{port}를 열지 못했습니다: {error}"),
        ),
    }
}

fn bind(spec: BindSpec) -> io::Result<UdpSocket> {
    // 주소 재사용 옵션을 켜지 않는다. 포트가 이미 쓰이면 조용히 겹치지 않고 오류가 나야 한다.
    let socket = std::net::UdpSocket::bind(SocketAddrV4::new(spec.ip, spec.port))?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket)
}

enum Stop {
    Rebind,
    Shutdown,
}

pub(crate) async fn run(mut ctx: ServerCtx) {
    let mut core = ServerCore::new(
        ctx.timings.clone(),
        ctx.max_clients,
        ctx.probe_port.is_some(),
        ctx.replace_same_ip,
    );
    let (probe_tx, mut probe_rx) = mpsc::unbounded_channel::<(Ipv4Addr, Option<u8>)>();
    loop {
        let spec = *ctx.bind_rx.borrow_and_update();
        let socket = match bind(spec) {
            Ok(socket) => socket,
            Err(e) => {
                let (kind, message) = describe_bind_error(spec, &e);
                set_socket_state(
                    &ctx,
                    spec,
                    spec.port,
                    ServerState::BindFailed { kind, message },
                );
                tokio::select! {
                    changed = ctx.bind_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    _ = tokio::time::sleep(ctx.timings.bind_retry) => {}
                }
                continue;
            }
        };
        let port = socket.local_addr().map(|a| a.port()).unwrap_or(spec.port);
        set_socket_state(&ctx, spec, port, ServerState::Listening);
        core.on_frame(*ctx.frame_rx.borrow_and_update(), Instant::now());
        let stop = serve(&mut ctx, &mut core, &socket, &probe_tx, &mut probe_rx).await;
        core.drop_all("탈리 서버 소켓을 다시 엶");
        flush_notes(&ctx, &mut core);
        publish(&ctx, &core);
        match stop {
            Stop::Rebind => continue,
            Stop::Shutdown => return,
        }
    }
}

fn set_socket_state(ctx: &ServerCtx, spec: BindSpec, port: u16, state: ServerState) {
    let changed = {
        let mut inner = lock(&ctx.shared.inner);
        let changed = inner.socket != state || inner.bind_ip != spec.ip || inner.port != port;
        inner.socket = state.clone();
        inner.bind_ip = spec.ip;
        inner.generation = spec.generation;
        inner.port = port;
        changed
    };
    if !changed {
        return;
    }
    match &state {
        ServerState::Listening => info!(ip = %spec.ip, port, "탈리 서버 수신 시작"),
        ServerState::BindFailed { message, .. } => {
            error!(ip = %spec.ip, port, %message, "탈리 서버 바인드 실패")
        }
        ServerState::Starting => {}
    }
    let _ = ctx.events.send(Event::ServerSocket {
        socket: state,
        bind_ip: spec.ip,
        port,
    });
}

fn flush_notes(ctx: &ServerCtx, core: &mut ServerCore) -> bool {
    let any = !core.notes.is_empty();
    for note in core.notes.drain(..) {
        match &note {
            Event::TallyClientConnected { ip, port } => info!(%ip, port, "탈리 접속"),
            Event::TallyClientDisconnected { ip, port, reason } => {
                warn!(%ip, port, %reason, "탈리 해제")
            }
            Event::TallyClientRejected { ip } => warn!(%ip, "탈리 거절(세션 가득 참)"),
            Event::TallyNumberLearned { ip, tally_no } => info!(%ip, tally_no, "탈리 번호 확인"),
            _ => {}
        }
        let _ = ctx.events.send(note);
    }
    any
}

fn publish(ctx: &ServerCtx, core: &ServerCore) {
    let (clients, devices) = core.rows();
    let mut inner = lock(&ctx.shared.inner);
    inner.clients = clients;
    inner.devices = devices;
    inner.rejected = core.rejected;
    inner.invalid = core.invalid;
}

async fn serve(
    ctx: &mut ServerCtx,
    core: &mut ServerCore,
    socket: &UdpSocket,
    probe_tx: &mpsc::UnboundedSender<(Ipv4Addr, Option<u8>)>,
    probe_rx: &mut mpsc::UnboundedReceiver<(Ipv4Addr, Option<u8>)>,
) -> Stop {
    let mut tick = tokio::time::interval(ctx.timings.tally_tick);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = [0u8; 2048];
    let mut last_publish = Instant::now();
    let mut recv_errors = 0u32;
    loop {
        tokio::select! {
            biased;
            changed = ctx.frame_rx.changed() => {
                if changed.is_err() {
                    return Stop::Shutdown;
                }
                let frame = *ctx.frame_rx.borrow_and_update();
                core.on_frame(frame, Instant::now());
            }
            changed = ctx.bind_rx.changed() => {
                return if changed.is_err() { Stop::Shutdown } else { Stop::Rebind };
            }
            received = socket.recv_from(&mut buf) => match received {
                Ok((n, SocketAddr::V4(addr))) => {
                    recv_errors = 0;
                    core.on_datagram(addr, &buf[..n], Instant::now());
                }
                Ok(_) => {}
                Err(e) => {
                    // 윈도우는 사라진 탈리로 보낸 뒤 ICMP가 돌아오면 여기서 오류를 낸다. 무시한다.
                    recv_errors += 1;
                    debug!(%e, "탈리 서버 수신 오류");
                    if recv_errors > 16 {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
            },
            Some((ip, result)) = probe_rx.recv() => core.on_probe_result(ip, result),
            _ = tick.tick() => core.on_tick(Instant::now()),
        }

        for (addr, packet) in core.out.drain(..) {
            if let Err(e) = socket.send_to(&packet, addr).await {
                debug!(%addr, %e, "탈리로 송신 실패");
            }
        }
        if let Some(port) = ctx.probe_port {
            for ip in core.probes.drain(..) {
                let tx = probe_tx.clone();
                let locks = ctx.locks.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(PROBE_DELAY).await;
                    let result = probe::probe_tally_number(&locks, ip, port, PROBE_TIMEOUT).await;
                    let _ = tx.send((ip, result));
                });
            }
        }
        let noted = flush_notes(ctx, core);
        if noted || last_publish.elapsed() >= PUBLISH_INTERVAL {
            publish(ctx, core);
            last_publish = Instant::now();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect()
    }

    fn addr(last: u8, port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::new(192, 168, 0, last), port)
    }

    /// 기본 설정(같은 IP 세션 교체 켬)의 상태 기계.
    fn core(max: usize) -> ServerCore {
        ServerCore::new(Timings::default(), max, true, true)
    }

    /// 같은 IP 세션 교체를 끈(펌웨어 서버와 같은) 상태 기계.
    fn core_keeping_old_sessions(max: usize) -> ServerCore {
        ServerCore::new(Timings::default(), max, true, false)
    }

    fn take(core: &mut ServerCore) -> Vec<Vec<u8>> {
        core.out.drain(..).map(|(_, p)| p).collect()
    }

    fn frame(values: &[u8]) -> Frame {
        let mut frame = [0u8; TALLY_SLOTS];
        frame[..values.len()].copy_from_slice(values);
        frame
    }

    const HELLO: &str = "10 14 53 ab 00 00 00 00 00 3a 00 00 01 00 00 00 00 00 00 00";
    const HELLO_ACK: &str = "80 0c 53 ab 00 00 00 00 00 03 00 00";

    /// Hello → Ack까지 마친 세션을 만든다.
    fn connect(core: &mut ServerCore, a: SocketAddrV4, now: Instant) {
        core.on_datagram(a, &hex(HELLO), now);
        core.on_datagram(a, &hex(HELLO_ACK), now);
        core.out.clear();
        core.notes.clear();
    }

    #[test]
    fn handshake_matches_spec_flow() {
        let mut core = core(40);
        let now = Instant::now();
        let a = addr(50, 51000);
        core.on_frame(frame(&[3]), now);

        // R2
        core.on_datagram(a, &hex(HELLO), now);
        assert_eq!(
            take(&mut core),
            vec![hex(
                "10 14 53 ab 00 00 00 00 00 00 00 00 02 00 00 00 00 00 00 00"
            )]
        );

        // R5: TlIn id 1(N=40, 64바이트) 다음에 빈 AckRequest id 2
        core.on_datagram(a, &hex(HELLO_ACK), now);
        let out = take(&mut core);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].len(), 64);
        assert_eq!(
            &out[0][..23],
            &hex("08 40 53 ab 00 00 00 00 00 00 00 01 00 34 00 00 54 6c 49 6e 00 28 03")[..]
        );
        assert!(out[0][23..].iter().all(|b| *b == 0));
        assert_eq!(out[1], hex("08 0c 53 ab 00 00 00 00 00 00 00 02"));
        assert!(matches!(
            core.notes.as_slice(),
            [Event::TallyClientConnected { port: 51000, .. }]
        ));
        assert_eq!(core.probes, vec![*a.ip()]);
    }

    #[test]
    fn bad_packets_are_ignored() {
        let mut core = core(40);
        let now = Instant::now();
        let a = addr(50, 51000);
        // R1: 짧은 패킷, 길이 불일치
        core.on_datagram(a, &[0x10, 0x14], now);
        core.on_datagram(
            a,
            &hex("10 15 53 ab 00 00 00 00 00 3a 00 00 01 00 00 00 00 00 00 00"),
            now,
        );
        // R4: 모르는 주소의 Hello 아닌 패킷
        core.on_datagram(a, &hex(HELLO_ACK), now);
        assert!(core.out.is_empty());
        assert_eq!(core.client_count(), 0);
        assert_eq!(core.invalid, 2);
    }

    #[test]
    fn rejects_when_full() {
        let mut core = core(2);
        let now = Instant::now();
        connect(&mut core, addr(1, 50001), now);
        connect(&mut core, addr(2, 50002), now);
        // R3
        core.on_datagram(addr(3, 50003), &hex(HELLO), now);
        assert_eq!(
            take(&mut core),
            vec![hex(
                "10 14 53 ab 00 00 00 00 00 00 00 00 03 00 00 00 00 00 00 00"
            )]
        );
        assert_eq!(core.client_count(), 2);
        assert_eq!(core.rejected, 1);
        assert!(matches!(
            core.notes.as_slice(),
            [Event::TallyClientRejected { .. }]
        ));
    }

    #[test]
    fn hello_accept_is_resent_until_ack() {
        let mut core = core(40);
        let t0 = Instant::now();
        let a = addr(50, 51000);
        core.on_datagram(a, &hex(HELLO), t0);
        core.out.clear();
        // R6: Ack가 아닌 패킷은 무시
        core.on_datagram(a, &hex("08 0c 53 ab 00 00 00 00 00 00 00 07"), t0);
        assert!(core.out.is_empty());
        // Hello 수락은 250ms마다 다시 보낸다(명세 1500ms에서 총괄 결정으로 줄임).
        core.on_tick(t0 + Duration::from_millis(200));
        assert!(core.out.is_empty());
        core.on_tick(t0 + Duration::from_millis(250));
        assert_eq!(
            take(&mut core),
            vec![hex(
                "10 14 53 ab 00 00 00 00 00 00 00 00 02 00 00 00 00 00 00 00"
            )]
        );
        core.on_tick(t0 + Duration::from_millis(400));
        assert!(core.out.is_empty());
        core.on_tick(t0 + Duration::from_millis(500));
        assert_eq!(take(&mut core).len(), 1);
        // R16: 수신이 5초 끊기면 삭제(위의 패킷으로 마지막 수신은 t0)
        core.on_tick(t0 + Duration::from_millis(5000));
        assert_eq!(core.client_count(), 0);
        assert!(
            core.notes.is_empty(),
            "초기화 전 세션은 끊김으로 세지 않는다"
        );
    }

    #[test]
    fn change_is_sent_immediately_and_resent_until_acked() {
        let mut core = core(40);
        let t0 = Instant::now();
        let a = addr(50, 51000);
        connect(&mut core, a, t0);
        // 초기 TlIn(id 1)을 Ack
        core.on_datagram(a, &hex("80 0c 53 ab 00 01 00 00 00 00 00 00"), t0);

        // R12
        let t1 = t0 + Duration::from_millis(100);
        core.on_frame(frame(&[1, 2]), t1);
        let out = take(&mut core);
        assert_eq!(out.len(), 1);
        assert_eq!(&out[0][10..12], &[0, 3]);
        assert_eq!(&out[0][22..24], &[1, 2]);

        // R13: 250ms 뒤 새 id로 재송신
        core.on_tick(t1 + Duration::from_millis(200));
        assert!(core.out.is_empty());
        core.on_tick(t1 + Duration::from_millis(250));
        let out = take(&mut core);
        assert_eq!(out.len(), 1);
        assert_eq!(&out[0][10..12], &[0, 4]);

        // 먼저 보낸 id 3의 Ack가 늦게 와도 같은 상태이므로 전달된 것으로 본다.
        core.on_datagram(
            a,
            &hex("80 0c 53 ab 00 03 00 00 00 00 00 00"),
            t1 + Duration::from_millis(260),
        );
        core.on_tick(t1 + Duration::from_millis(600));
        assert!(core.out.is_empty());
    }

    #[test]
    fn stale_ack_does_not_confirm_new_state() {
        let mut core = core(40);
        let t0 = Instant::now();
        let a = addr(50, 51000);
        connect(&mut core, a, t0);
        core.on_frame(frame(&[1]), t0);
        core.out.clear();
        // 예전 상태(id 1)의 Ack
        core.on_datagram(a, &hex("80 0c 53 ab 00 01 00 00 00 00 00 00"), t0);
        core.on_tick(t0 + Duration::from_millis(250));
        assert_eq!(take(&mut core).len(), 1, "새 상태는 아직 확인되지 않았다");
    }

    #[test]
    fn refresh_and_keepalive() {
        let mut core = core(40);
        let t0 = Instant::now();
        let a = addr(50, 51000);
        connect(&mut core, a, t0);
        core.on_datagram(a, &hex("80 0c 53 ab 00 01 00 00 00 00 00 00"), t0);

        // 변경이 없어도 1초마다 TlIn + 빈 AckRequest
        core.on_tick(t0 + Duration::from_millis(900));
        assert!(core.out.is_empty());
        core.on_tick(t0 + Duration::from_millis(1000));
        let out = take(&mut core);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].len(), 64);
        assert_eq!(out[1], hex("08 0c 53 ab 00 00 00 00 00 00 00 04"));

        // 주기 재송신을 끄면 R14 keepalive(1.5초)만 나간다.
        let timings = Timings {
            tally_refresh: None,
            ..Timings::default()
        };
        let mut core = ServerCore::new(timings, 40, false, true);
        connect(&mut core, a, t0);
        core.on_datagram(a, &hex("80 0c 53 ab 00 01 00 00 00 00 00 00"), t0);
        core.on_tick(t0 + Duration::from_millis(1400));
        assert!(core.out.is_empty());
        core.on_tick(t0 + Duration::from_millis(1500));
        assert_eq!(
            take(&mut core),
            vec![hex("08 0c 53 ab 00 00 00 00 00 00 00 03")]
        );
    }

    #[test]
    fn acks_client_ack_requests() {
        let mut core = core(40);
        let now = Instant::now();
        let a = addr(50, 51000);
        connect(&mut core, a, now);
        // R8
        core.on_datagram(a, &hex("08 0c 53 ab 00 00 00 00 00 00 00 09"), now);
        assert_eq!(
            take(&mut core),
            vec![hex("80 0c 53 ab 00 09 00 00 00 00 00 00")]
        );
    }

    #[test]
    fn retransmit_request_gets_resent_tlin() {
        let mut core = core(40);
        let now = Instant::now();
        let a = addr(50, 51000);
        core.on_frame(frame(&[3]), now);
        connect(&mut core, a, now);
        // R9: id 1을 못 받음 → b6-7 = 0 → 응답 id = 1, 플래그 0xA8
        core.on_datagram(a, &hex("40 0c 53 ab 00 00 00 00 01 00 00 00"), now);
        let out = take(&mut core);
        assert_eq!(out.len(), 1);
        assert_eq!(
            &out[0][..23],
            &hex("a8 40 53 ab 00 00 00 00 00 00 00 01 00 34 00 00 54 6c 49 6e 00 28 03")[..]
        );
    }

    #[test]
    fn initialized_client_ignores_hello_and_times_out() {
        let mut core = core(40);
        let t0 = Instant::now();
        let a = addr(50, 51000);
        connect(&mut core, a, t0);
        // R10: 같은 주소의 Hello는 무시하고 무수신 타이머도 되돌리지 않는다.
        core.on_datagram(a, &hex(HELLO), t0 + Duration::from_millis(4000));
        assert!(core.out.is_empty());
        // R15
        core.on_tick(t0 + Duration::from_millis(5000));
        assert_eq!(core.client_count(), 0);
        assert!(matches!(
            core.notes.as_slice(),
            [Event::TallyClientDisconnected { .. }]
        ));
        let (_, devices) = core.rows();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].connects, 1);
        assert_eq!(devices[0].disconnects, 1);
        assert_eq!(devices[0].active_sessions, 0);
    }

    #[test]
    fn reconnect_from_new_port_replaces_old_session() {
        // 기본(G1 켬): 같은 IP의 새 Hello가 오면 옛 세션을 바로 버린다.
        let mut core = core(40);
        let t0 = Instant::now();
        let old = addr(50, 51000);
        let new = addr(50, 52000);
        core.on_frame(frame(&[3]), t0);
        connect(&mut core, old, t0);
        connect(&mut core, addr(51, 51000), t0); // 다른 IP의 탈리는 건드리지 않는다.

        let t1 = t0 + Duration::from_millis(1000);
        core.on_datagram(new, &hex(HELLO), t1);
        assert_eq!(core.client_count(), 2, "옛 세션은 바로 사라진다");
        assert!(matches!(
            core.notes.as_slice(),
            [Event::TallyClientDisconnected { port: 51000, .. }]
        ));
        core.notes.clear();
        assert_eq!(
            take(&mut core),
            vec![hex(
                "10 14 53 ab 00 00 00 00 00 00 00 00 02 00 00 00 00 00 00 00"
            )]
        );
        // 새 세션은 평소처럼 초기화되고 현재 상태를 받는다.
        core.on_datagram(new, &hex(HELLO_ACK), t1);
        let out = take(&mut core);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0][22], 3);
        // 옛 포트로는 더 보내지 않는다.
        core.on_tick(t1 + Duration::from_millis(1000));
        assert!(core.out.iter().all(|(to, _)| *to != old));

        let (clients, devices) = core.rows();
        assert!(clients.iter().all(|c| c.addr != old));
        let device = devices.iter().find(|d| d.ip == *new.ip()).unwrap();
        assert_eq!(device.connects, 2);
        assert_eq!(device.disconnects, 1);
        assert_eq!(device.active_sessions, 1);
        assert_eq!(core.rejected, 0);
    }

    #[test]
    fn same_port_hello_is_not_treated_as_reconnect() {
        // 같은 (IP, 포트)의 Hello 재전송은 세션 교체가 아니다(R6, R10 그대로).
        let mut core = core(40);
        let t0 = Instant::now();
        let a = addr(50, 51000);
        core.on_datagram(a, &hex(HELLO), t0);
        core.on_datagram(a, &hex(HELLO), t0);
        assert_eq!(core.client_count(), 1);
        core.on_datagram(a, &hex(HELLO_ACK), t0);
        core.out.clear();
        core.notes.clear();
        core.on_datagram(a, &hex(HELLO), t0);
        assert_eq!(core.client_count(), 1);
        assert!(core.out.is_empty());
        assert!(core.notes.is_empty());
    }

    #[test]
    fn mass_reconnect_of_40_has_no_rejects() {
        // 탈리 40대(서로 다른 IP)가 가득 찬 상태에서 한꺼번에 새 포트로 다시 붙는다.
        let run = |mut core: ServerCore| -> (u64, usize, usize) {
            let t0 = Instant::now();
            for i in 0..40u8 {
                connect(&mut core, addr(100 + i, 51000), t0);
            }
            assert_eq!(core.client_count(), 40);
            let t1 = t0 + Duration::from_millis(1000);
            for i in 0..40u8 {
                let new = addr(100 + i, 52000);
                core.on_datagram(new, &hex(HELLO), t1);
                core.on_datagram(new, &hex(HELLO_ACK), t1);
            }
            let (clients, _) = core.rows();
            let reconnected = clients
                .iter()
                .filter(|c| c.addr.port() == 52000 && c.initialized)
                .count();
            (core.rejected, core.client_count(), reconnected)
        };

        // 기본(G1 켬): 거절 없이 40대 모두 바로 다시 붙는다.
        assert_eq!(run(core(40)), (0, 40, 40));
        // G1을 끄면(펌웨어 서버와 같은 동작) 옛 세션이 자리를 차지해 모두 거절된다.
        assert_eq!(run(core_keeping_old_sessions(40)), (40, 40, 0));
    }

    #[test]
    fn reconnect_from_new_port_takes_new_slot_when_replacement_is_off() {
        let mut core = core_keeping_old_sessions(40);
        let t0 = Instant::now();
        connect(&mut core, addr(50, 51000), t0);
        let t1 = t0 + Duration::from_millis(1000);
        connect(&mut core, addr(50, 52000), t1);
        assert_eq!(core.client_count(), 2);
        // 새 세션만 계속 응답한다.
        for ms in [2000u64, 3000, 4000, 5000] {
            let now = t0 + Duration::from_millis(ms);
            core.on_datagram(
                addr(50, 52000),
                &hex("80 0c 53 ab 00 00 00 00 00 00 00 00"),
                now,
            );
            core.on_tick(now);
        }
        assert_eq!(core.client_count(), 1);
        let (clients, devices) = core.rows();
        assert_eq!(clients[0].addr.port(), 52000);
        assert_eq!(devices[0].connects, 2);
        assert_eq!(devices[0].disconnects, 1);
    }

    #[test]
    fn upstream_loss_sends_all_zero() {
        let mut core = core(40);
        let now = Instant::now();
        let a = addr(50, 51000);
        core.on_frame(frame(&[1, 2]), now);
        connect(&mut core, a, now);
        // R17
        core.on_frame([0u8; TALLY_SLOTS], now);
        let out = take(&mut core);
        assert_eq!(out.len(), 1);
        assert!(out[0][22..].iter().all(|b| *b == 0));
    }

    #[test]
    fn packet_ids_wrap_to_one() {
        let mut core = core(40);
        let now = Instant::now();
        let a = addr(50, 51000);
        connect(&mut core, a, now);
        core.clients.get_mut(&a).unwrap().local_id = 32767;
        core.on_frame(frame(&[1]), now);
        let out = take(&mut core);
        assert_eq!(&out[0][10..12], &[0, 1]);
    }

    #[test]
    fn probe_results_update_device() {
        let mut core = core(40);
        let now = Instant::now();
        let a = addr(50, 51000);
        connect(&mut core, a, now);
        core.on_probe_result(*a.ip(), Some(7));
        assert!(matches!(
            core.notes.as_slice(),
            [Event::TallyNumberLearned { tally_no: 7, .. }]
        ));
        // 실패는 이미 아는 번호를 지우지 않는다.
        core.on_probe_result(*a.ip(), None);
        let (_, devices) = core.rows();
        assert_eq!(devices[0].tally_no, Some(7));
    }

    #[test]
    fn bind_errors_are_described() {
        let spec = BindSpec {
            ip: Ipv4Addr::UNSPECIFIED,
            port: 9910,
            generation: 0,
        };
        let (kind, message) = describe_bind_error(spec, &io::Error::from(io::ErrorKind::AddrInUse));
        assert_eq!(kind, BindErrorKind::AddrInUse);
        assert!(message.contains("9910"));
        let (kind, _) =
            describe_bind_error(spec, &io::Error::from(io::ErrorKind::AddrNotAvailable));
        assert_eq!(kind, BindErrorKind::AddrNotAvailable);
        let (kind, _) = describe_bind_error(spec, &io::Error::other("x"));
        assert_eq!(kind, BindErrorKind::Other);
    }
}
