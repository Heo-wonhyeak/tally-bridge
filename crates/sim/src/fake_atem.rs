//! 가짜 ATEM 스위처.
//!
//! 실 ATEM처럼 Hello에 답하고, Ack를 받으면 상태 덤프(`_ver`, `_pin`, `_top`, …, `PrgI`,
//! `PrvI`, `TlIn`, `InCm`)를 AckRequest 패킷으로 보내고, 확인받지 못한 패킷은 재전송하며,
//! 한가할 때는 빈 AckRequest로 keepalive를 보낸다. `TlIn`은 M/E 1 Program/Preview에
//! "추가 플래그"(키어·SuperSource 경유 소스 흉내)를 더해 계산한다.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atem_proto::{flag, hello, Header};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

use crate::lock;
use crate::lossy::Dice;

/// 재전송 간격.
const RETRANSMIT_AFTER: Duration = Duration::from_millis(100);
/// keepalive 간격(실 ATEM 값은 미확인, 명세 U1).
const KEEPALIVE: Duration = Duration::from_millis(500);
/// 클라이언트 무수신 해제 시간.
const SESSION_TIMEOUT: Duration = Duration::from_millis(5000);

/// 가짜 ATEM 설정.
#[derive(Debug, Clone)]
pub struct FakeAtemConfig {
    /// 바인드 주소. 포트 0이면 빈 포트를 쓴다.
    pub bind: SocketAddr,
    /// `_pin` 제품명.
    pub product_name: String,
    /// `_pin` 모델 코드.
    pub model_code: u8,
    /// M/E 수.
    pub me_count: u8,
    /// 외부 입력 수(`TlIn` 개수).
    pub inputs: usize,
    /// 양방향 패킷 유실 확률.
    pub loss: f64,
    /// 난수 시드.
    pub seed: u64,
    /// 덤프를 크게 만드는 채움 패킷 수(큰 모델 흉내).
    pub filler_packets: usize,
    /// 동시 세션 수 한도. 넘으면 Hello에 만원(3)으로 답한다.
    pub max_sessions: usize,
    /// Hello 응답 헤더에 넣는 packet id(b10-11). 클라이언트는 이 값으로 Ack해야 덤프가
    /// 시작되고, 덤프의 packet id는 이 값 다음부터 매겨진다. 실 ATEM에서 흔한 값은 0이다.
    pub hello_packet_id: u16,
    /// 덤프의 n번째 패킷(0부터)을 주어진 시간 동안 보내지 않는다(재전송도 그 뒤에 시작).
    /// 뒤따르는 패킷은 정상으로 보내므로 클라이언트 쪽에 누락 구간이 오래 남는다.
    pub withhold_dump_packet: Option<(usize, Duration)>,
    /// 덤프 끝에 `InCm`을 보낼지. 끄면 `InCm`을 보내지 않는 장비를 흉내 낸다.
    pub send_init_complete: bool,
}

impl Default for FakeAtemConfig {
    fn default() -> Self {
        FakeAtemConfig {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            product_name: "ATEM Television Studio HD8 ISO".to_string(),
            model_code: 0x1c,
            me_count: 1,
            inputs: 8,
            loss: 0.0,
            seed: 1,
            filler_packets: 4,
            max_sessions: 8,
            hello_packet_id: 0,
            withhold_dump_packet: None,
            send_init_complete: true,
        }
    }
}

/// 가짜 ATEM 통계.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FakeAtemStats {
    /// 받은 Hello 수.
    pub hellos: u64,
    /// 덤프를 보낸(세션이 맺어진) 횟수.
    pub established: u64,
    /// 재전송한 패킷 수.
    pub retransmits: u64,
    /// 유실 주입으로 버린 패킷 수(양방향).
    pub dropped: u64,
    /// 받은 패킷 수(유실 주입 전, 모든 클라이언트).
    pub received: u64,
}

/// 실 ATEM에 가도 되는 패킷인지: 표준 Hello(20바이트, 엔진·탈리와 같은 바이트)이거나
/// 명령이 없는 12바이트 헤더(Ack, Hello Ack, 빈 AckRequest, 재전송 요청).
pub fn is_standard_client_packet(data: &[u8]) -> bool {
    data == atem_proto::hello_request() || data.len() == atem_proto::HEADER_LEN
}

struct Unacked {
    id: u16,
    bytes: Vec<u8>,
    sent_at: Instant,
}

struct Session {
    session_id: u16,
    /// Hello 응답에 넣어 보낸 packet id. 이 값으로 Ack가 와야 덤프를 시작한다.
    hello_id: u16,
    established: bool,
    last_id: u16,
    unacked: VecDeque<Unacked>,
    last_recv: Instant,
    last_send: Instant,
}

struct State {
    cfg: FakeAtemConfig,
    online: bool,
    program: Vec<u16>,
    preview: Vec<u16>,
    extra: Vec<u8>,
    sessions: HashMap<SocketAddr, Session>,
    dice: Dice,
    session_counter: u16,
    stats: FakeAtemStats,
    /// 표준이 아닌(명령이 실린) 패킷. 실 ATEM에 보내면 안 되는 것이 왔는지 본다.
    unexpected: Vec<Vec<u8>>,
}

type Outgoing = Vec<(SocketAddr, Vec<u8>)>;

impl State {
    fn tlin(&self) -> Vec<u8> {
        (0..self.cfg.inputs)
            .map(|i| {
                let input = (i + 1) as u16;
                let mut flags = self.extra.get(i).copied().unwrap_or(0);
                if self.program.first() == Some(&input) {
                    flags |= 1;
                }
                if self.preview.first() == Some(&input) {
                    flags |= 2;
                }
                flags & 3
            })
            .collect()
    }

    /// 유실 주입을 거쳐 실제로 보낼 것만 `out`에 넣는다.
    fn emit(&mut self, out: &mut Outgoing, addr: SocketAddr, bytes: Vec<u8>) {
        if self.dice.drop_packet() {
            self.stats.dropped += 1;
        } else {
            out.push((addr, bytes));
        }
    }

    /// AckRequest 패킷을 만들어 보내고 확인 대기 목록에 넣는다.
    fn queue(&mut self, out: &mut Outgoing, addr: SocketAddr, payload: &[u8], now: Instant) {
        self.queue_with_hold(out, addr, payload, now, None);
    }

    /// [`State::queue`]와 같지만 `hold`가 있으면 그 시간 동안은 보내지 않는다.
    fn queue_with_hold(
        &mut self,
        out: &mut Outgoing,
        addr: SocketAddr,
        payload: &[u8],
        now: Instant,
        hold: Option<Duration>,
    ) {
        let Some(session) = self.sessions.get_mut(&addr) else {
            return;
        };
        session.last_id = atem_proto::next_client_seen_id(session.last_id);
        let Some(bytes) = atem_proto::packet(
            flag::ACK_REQUEST,
            session.session_id,
            session.last_id,
            payload,
        ) else {
            return;
        };
        // 보류한 패킷은 "보류가 끝나는 때 보낸 것"으로 적어 두어, 그 뒤 재전송 주기에 처음 나간다.
        session.unacked.push_back(Unacked {
            id: session.last_id,
            bytes: bytes.clone(),
            sent_at: now + hold.unwrap_or_default(),
        });
        session.last_send = now;
        if hold.is_none() {
            self.emit(out, addr, bytes);
        }
    }

    fn queue_all(&mut self, out: &mut Outgoing, payload: &[u8], now: Instant) {
        let addrs: Vec<SocketAddr> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.established)
            .map(|(a, _)| *a)
            .collect();
        for addr in addrs {
            self.queue(out, addr, payload, now);
        }
    }

    fn send_dump(&mut self, out: &mut Outgoing, addr: SocketAddr, now: Instant) {
        let mut first = atem_proto::cmd_version(2, 30);
        first.extend(atem_proto::cmd_product_id(
            &self.cfg.product_name,
            self.cfg.model_code,
        ));
        first.extend(atem_proto::cmd_topology(
            self.cfg.me_count,
            (self.cfg.inputs + 6).min(255) as u8,
        ));
        let mut payloads = vec![first];

        // 엔진이 모르는 큰 명령. 큰 모델의 수십 패킷짜리 덤프를 흉내 낸다.
        let filler = atem_proto::encode_command(b"XfiL", &[0xAB; 1000]);
        for _ in 0..self.cfg.filler_packets {
            payloads.push(filler.clone());
        }

        let mut state = Vec::new();
        for me in 0..self.cfg.me_count {
            let program = self.program.get(usize::from(me)).copied().unwrap_or(0);
            let preview = self.preview.get(usize::from(me)).copied().unwrap_or(0);
            state.extend(atem_proto::cmd_program_input(me, program));
            state.extend(atem_proto::cmd_preview_input(me, preview));
        }
        state.extend(atem_proto::cmd_tally_by_index(&self.tlin()));
        payloads.push(state);

        if self.cfg.send_init_complete {
            payloads.push(atem_proto::cmd_init_complete());
        }
        for (index, payload) in payloads.iter().enumerate() {
            let hold = self
                .cfg
                .withhold_dump_packet
                .filter(|(held, _)| *held == index)
                .map(|(_, hold)| hold);
            self.queue_with_hold(out, addr, payload, now, hold);
        }
        self.stats.established += 1;
    }

    fn on_datagram(&mut self, out: &mut Outgoing, addr: SocketAddr, data: &[u8], now: Instant) {
        if !self.online {
            return;
        }
        self.stats.received += 1;
        if !is_standard_client_packet(data) && self.unexpected.len() < 64 {
            self.unexpected.push(data.to_vec());
        }
        let Ok(header) = Header::parse(data) else {
            return;
        };
        if self.dice.drop_packet() {
            self.stats.dropped += 1;
            return;
        }
        if header.has(flag::HELLO) {
            self.stats.hellos += 1;
            if !self.sessions.contains_key(&addr) && self.sessions.len() >= self.cfg.max_sessions {
                let reply = atem_proto::hello_response(header.session, hello::FULL).to_vec();
                self.emit(out, addr, reply);
                return;
            }
            self.session_counter = self.session_counter.wrapping_add(1);
            self.sessions.insert(
                addr,
                Session {
                    session_id: 0x8000 | (self.session_counter & 0x7FFF),
                    hello_id: self.cfg.hello_packet_id & atem_proto::PACKET_ID_MASK,
                    established: false,
                    last_id: self.cfg.hello_packet_id & atem_proto::PACKET_ID_MASK,
                    unacked: VecDeque::new(),
                    last_recv: now,
                    last_send: now,
                },
            );
            let mut reply = atem_proto::hello_response(header.session, hello::ACCEPT).to_vec();
            let hello_id = (self.cfg.hello_packet_id & atem_proto::PACKET_ID_MASK).to_be_bytes();
            reply[10..12].copy_from_slice(&hello_id);
            self.emit(out, addr, reply);
            return;
        }
        let Some(session) = self.sessions.get_mut(&addr) else {
            return;
        };
        session.last_recv = now;
        if header.has(flag::ACK) {
            if !session.established {
                // Hello 응답의 packet id로 Ack한 클라이언트에게만 덤프를 시작한다(명세 §5.1).
                if header.acked_id == session.hello_id {
                    session.established = true;
                    self.send_dump(out, addr, now);
                }
            } else {
                // 누적 확인: acked 이하의 패킷을 모두 지운다.
                while let Some(front) = session.unacked.front() {
                    if atem_proto::id_ahead_by(front.id, header.acked_id) < 0x4000 {
                        session.unacked.pop_front();
                    } else {
                        break;
                    }
                }
            }
        }
    }

    fn on_tick(&mut self, out: &mut Outgoing, now: Instant) {
        if !self.online {
            return;
        }
        self.sessions
            .retain(|_, s| now.saturating_duration_since(s.last_recv) < SESSION_TIMEOUT);
        let addrs: Vec<SocketAddr> = self.sessions.keys().copied().collect();
        for addr in addrs {
            let mut resend = Vec::new();
            let mut idle = false;
            if let Some(session) = self.sessions.get_mut(&addr) {
                for packet in session.unacked.iter_mut().take(64) {
                    if now.saturating_duration_since(packet.sent_at) >= RETRANSMIT_AFTER {
                        packet.sent_at = now;
                        let mut bytes = packet.bytes.clone();
                        bytes[0] |= flag::RETRANSMIT;
                        resend.push(bytes);
                    }
                }
                if !resend.is_empty() {
                    session.last_send = now;
                }
                idle = session.established
                    && now.saturating_duration_since(session.last_send) >= KEEPALIVE;
            }
            self.stats.retransmits += resend.len() as u64;
            for bytes in resend {
                self.emit(out, addr, bytes);
            }
            if idle {
                self.queue(out, addr, &[], now);
            }
        }
    }
}

/// 돌아가는 가짜 ATEM. 버리면 멈춘다.
pub struct FakeAtem {
    socket: Arc<UdpSocket>,
    state: Arc<Mutex<State>>,
    addr: SocketAddr,
    tasks: Vec<JoinHandle<()>>,
}

impl FakeAtem {
    /// 가짜 ATEM을 띄운다. 처음 상태는 M/E 1 Program = 입력 1, Preview = 입력 2.
    pub async fn start(cfg: FakeAtemConfig) -> io::Result<FakeAtem> {
        let socket = Arc::new(UdpSocket::bind(cfg.bind).await?);
        let addr = socket.local_addr()?;
        let me = usize::from(cfg.me_count.max(1));
        let state = Arc::new(Mutex::new(State {
            online: true,
            program: vec![1; me],
            preview: vec![2; me],
            extra: vec![0; cfg.inputs],
            sessions: HashMap::new(),
            dice: Dice::new(cfg.seed, cfg.loss),
            session_counter: 0,
            stats: FakeAtemStats::default(),
            unexpected: Vec::new(),
            cfg,
        }));

        let recv_task = {
            let socket = socket.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                loop {
                    let Ok((n, from)) = socket.recv_from(&mut buf).await else {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        continue;
                    };
                    let mut out = Vec::new();
                    lock(&state).on_datagram(&mut out, from, &buf[..n], Instant::now());
                    for (to, bytes) in out {
                        let _ = socket.send_to(&bytes, to).await;
                    }
                }
            })
        };
        let tick_task = {
            let socket = socket.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                loop {
                    tick.tick().await;
                    let mut out = Vec::new();
                    lock(&state).on_tick(&mut out, Instant::now());
                    for (to, bytes) in out {
                        let _ = socket.send_to(&bytes, to).await;
                    }
                }
            })
        };
        Ok(FakeAtem {
            socket,
            state,
            addr,
            tasks: vec![recv_task, tick_task],
        })
    }

    /// 실제 바인드된 주소.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    async fn broadcast(&self, build: impl FnOnce(&mut State) -> Vec<u8>) -> Instant {
        let mut out = Vec::new();
        {
            let mut state = lock(&self.state);
            let payload = build(&mut state);
            if state.online {
                state.queue_all(&mut out, &payload, Instant::now());
            }
        }
        let sent_at = Instant::now();
        for (to, bytes) in out {
            let _ = self.socket.send_to(&bytes, to).await;
        }
        sent_at
    }

    /// M/E 1의 Program과 Preview를 한 패킷으로 바꾼다. 보내기 직전 시각을 돌려준다.
    pub async fn cut(&self, program: u16, preview: u16) -> Instant {
        self.broadcast(|state| {
            state.program[0] = program;
            state.preview[0] = preview;
            let mut payload = atem_proto::cmd_program_input(0, program);
            payload.extend(atem_proto::cmd_preview_input(0, preview));
            payload.extend(atem_proto::cmd_tally_by_index(&state.tlin()));
            payload
        })
        .await
    }

    /// 임의 M/E의 Program을 바꾼다. M/E 1이 아니면 `TlIn`은 바뀌지 않는다.
    pub async fn set_program(&self, me: u8, source: u16) -> Instant {
        self.broadcast(|state| {
            if let Some(slot) = state.program.get_mut(usize::from(me)) {
                *slot = source;
            }
            let mut payload = atem_proto::cmd_program_input(me, source);
            payload.extend(atem_proto::cmd_tally_by_index(&state.tlin()));
            payload
        })
        .await
    }

    /// 입력(1부터)에 추가 탈리 플래그를 건다(키어·SuperSource 경유 소스 흉내). `TlIn`만 바뀐다.
    pub async fn set_extra_tally(&self, input: u16, flags: u8) -> Instant {
        self.broadcast(|state| {
            if let Some(slot) = state.extra.get_mut(usize::from(input).wrapping_sub(1)) {
                *slot = flags & 3;
            }
            atem_proto::cmd_tally_by_index(&state.tlin())
        })
        .await
    }

    /// 전원을 끄거나 켠다. 끄면 모든 세션을 잊고 아무 패킷에도 답하지 않는다.
    pub fn set_online(&self, online: bool) {
        let mut state = lock(&self.state);
        state.online = online;
        if !online {
            state.sessions.clear();
        }
    }

    /// 유실 확률을 바꾼다.
    pub fn set_loss(&self, loss: f64) {
        lock(&self.state).dice.set_loss(loss);
    }

    /// 맺어진 세션 수.
    pub fn session_count(&self) -> usize {
        lock(&self.state)
            .sessions
            .values()
            .filter(|s| s.established)
            .count()
    }

    /// 통계.
    pub fn stats(&self) -> FakeAtemStats {
        lock(&self.state).stats
    }

    /// 받은 패킷 중 표준이 아닌 것(명령이 실린 것). 엔진은 ATEM에 명령을 보내지 않으므로 비어야 한다.
    pub fn unexpected_packets(&self) -> Vec<Vec<u8>> {
        lock(&self.state).unexpected.clone()
    }
}

impl Drop for FakeAtem {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
