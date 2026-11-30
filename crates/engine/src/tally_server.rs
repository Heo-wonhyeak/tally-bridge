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
//!
//! 탈리 번호 읽기: 탈리가 접속할 때마다(같은 IP가 다시 붙을 때 포함), 또는 앱이 번호를 바꿨다고 알리면
//! 그 탈리의 번호를 '모름'으로 하고 설정 페이지에서 다시 읽는다. 마지막으로 알던 번호가 지금 송출 중이면
//! 요청을 보내지 않고, 송출이 끝난 뒤에 읽는다. 받은 프레임은 모든 세션에 똑같이 보낸다(시험 신호도 믹서가
//! 프레임에 얹어 주므로 이 파일에는 세션별 사본이 없다).

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atem_proto::{flag, hello, Header};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc, watch, Notify};
use tracing::{debug, error, info, warn};

use crate::defaults::{Timings, TALLY_SLOTS};
use crate::mixer::{on_program, Frame, Mixer};
use crate::model::{BindErrorKind, Event, ServerState};
use crate::probe;
use crate::util::lock;

/// 현재 상태를 담아 보내고 아직 확인받지 못한 `TlIn` id를 기억하는 개수.
const UNACKED_KEEP: usize = 16;
/// 기억하는 탈리 장치(IP) 수 상한.
const MAX_DEVICES: usize = 256;
/// 접속 직후 탈리가 바쁠 때를 피해 번호를 읽으러 가기 전 기다리는 시간.
const PROBE_DELAY: Duration = Duration::from_millis(1500);
/// 번호 읽기 제한 시간.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// 번호를 읽지 못했을 때 다시 읽기까지 기다리는 시간의 시작값. 잇달아 못 읽으면 두 배씩 늘린다.
const PROBE_RETRY_MIN: Duration = Duration::from_secs(15);
/// 다시 읽기 간격의 상한.
const PROBE_RETRY_MAX: Duration = Duration::from_secs(60);
/// 요청을 보내기 직전에 송출 중이 되어 보내지 않았을 때, 다시 살펴보기까지 기다리는 시간.
const PROBE_RECHECK: Duration = Duration::from_millis(500);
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

/// 탈리 한 대(IP)의 번호와 그 읽기 상태.
///
/// 탈리 목록([`ServerInner::devices`])의 줄에 들어 있다. 그래서 번호를 버리는 일(새 세션 시작, 앱의 알림)과
/// 번호를 보는 일(앱이 고른 탈리의 번호 찾기, 웹 요청 직전의 송출 판정)이 모두 목록 잠금 하나 안에서 일어난다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NumberState {
    /// 읽어서 확인한 번호. 다시 읽는 중이면 `None`('모름').
    pub tally_no: Option<u8>,
    /// 마지막으로 읽어서 알던 번호. 번호가 '모름'인 동안의 송출 판정에 쓴다.
    pub hint: Option<u8>,
    /// 앱이 "이 번호로 바꿨다"고 알려 준 새 번호(읽어서 확인할 때까지).
    pub expected: Option<u8>,
    /// 번호를 (다시) 읽어야 한다. 읽을 때까지 남는다(송출 중이라 미룬 읽기도 여기 남아 있다가 나간다).
    need_read: bool,
    /// 나가 있는 읽기의 번호. 그 읽기가 끝났을 때만 지운다. 있는 동안에는 같은 탈리로 또 내보내지 않는다.
    in_flight: Option<u64>,
    /// 이 시각 전에는 읽기를 내보내지 않는다.
    read_after: Option<Instant>,
    /// 지금 필요한 읽기의 번호. 번호를 버릴 때마다 새로 받는다. 결과는 이 번호로 시작한 읽기의 것만 반영한다
    /// (늦게 온 옛 결과가 새 상태를 덮지 않게).
    read_id: u64,
    /// 잇달아 읽지 못한 횟수(다시 읽는 간격을 늘린다).
    failures: u32,
}

impl NumberState {
    /// 번호를 아는 상태(시험용).
    #[cfg(test)]
    pub(crate) fn known(tally_no: u8) -> NumberState {
        NumberState {
            tally_no: Some(tally_no),
            hint: Some(tally_no),
            ..NumberState::default()
        }
    }

    /// 이 탈리가 지금 송출 중일 수 있는지: 확인한 번호, 마지막으로 알던 번호, 앱이 알려 준 새 번호 가운데
    /// **어느 칸이든** 실제 값으로 송출이면 참이다. 참이면 이 탈리에 웹 요청을 보내지 않는다.
    ///
    /// 셋 다 모르는 탈리(한 번도 읽지 못함)는 판정할 길이 없어 거짓이다.
    pub(crate) fn may_be_on_program(&self, real: &Frame) -> bool {
        [self.tally_no, self.hint, self.expected]
            .into_iter()
            .any(|tally_no| on_program(real, tally_no))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DeviceRow {
    pub ip: Ipv4Addr,
    /// 탈리 번호와 그 읽기 상태. 탈리 서버가 목록을 다시 게시해도 같은 IP의 줄로 이어진다.
    pub number: NumberState,
    pub active_sessions: u32,
    pub connects: u32,
    pub disconnects: u32,
    pub last_recv: Option<Instant>,
}

impl DeviceRow {
    /// 세션도 번호도 없는 줄.
    pub(crate) fn new(ip: Ipv4Addr) -> DeviceRow {
        DeviceRow {
            ip,
            number: NumberState::default(),
            active_sessions: 0,
            connects: 0,
            disconnects: 0,
            last_recv: None,
        }
    }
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
    /// 마지막으로 내준 읽기 번호.
    last_read_id: u64,
}

impl ServerInner {
    /// 그 IP의 줄.
    pub(crate) fn device(&self, ip: Ipv4Addr) -> Option<&DeviceRow> {
        self.devices.iter().find(|device| device.ip == ip)
    }

    fn device_mut(&mut self, ip: Ipv4Addr) -> Option<&mut DeviceRow> {
        self.devices.iter_mut().find(|device| device.ip == ip)
    }

    /// 탈리 서버가 본 세션·장치 목록으로 갈아 끼운다. 번호 상태는 같은 IP의 줄에서 이어받고, 목록에서 빠진
    /// 장치의 번호 상태는 함께 사라진다.
    fn set_rows(
        &mut self,
        clients: Vec<ClientRow>,
        mut devices: Vec<DeviceRow>,
        rejected: u64,
        invalid: u64,
    ) {
        for row in &mut devices {
            if let Some(old) = self.device(row.ip) {
                row.number = old.number.clone();
            }
        }
        self.clients = clients;
        self.devices = devices;
        self.rejected = rejected;
        self.invalid = invalid;
    }

    /// 그 탈리의 번호를 '모름'으로 하고 `delay` 뒤에 다시 읽게 한다(새 세션이 시작됐거나 앱이 번호를 바꿨다고
    /// 알렸다). 알던 번호는 송출 판정용으로만 남긴다. `expected`는 앱이 알려 준 새 번호다(모르면 `None`).
    /// 나가 있는 읽기의 결과는 반영하지 않게 된다. 알던 번호가 있었으면 그 번호를 돌려준다.
    ///
    /// 목록에 없는 주소는 아무것도 하지 않는다(접속하면 그때 읽는다).
    pub(crate) fn forget_number(
        &mut self,
        ip: Ipv4Addr,
        now: Instant,
        delay: Duration,
        expected: Option<u8>,
    ) -> Option<u8> {
        self.last_read_id += 1;
        let read_id = self.last_read_id;
        let number = &mut self.device_mut(ip)?.number;
        number.read_id = read_id;
        number.need_read = true;
        number.failures = 0;
        number.read_after = Some(now + delay);
        if expected.is_some() {
            number.expected = expected;
        }
        let old = number.tally_no.take()?;
        number.hint = Some(old);
        Some(old)
    }

    /// 읽기를 `until`까지 미룬다(접속 직후에는 탈리가 바쁘다).
    fn defer_read(&mut self, ip: Ipv4Addr, until: Instant) {
        if let Some(device) = self.device_mut(ip) {
            device.number.read_after = Some(until);
        }
    }

    /// 읽어야 할 번호 가운데 지금 내보낼 수 있는 것을 고른다. `real`은 실제 탈리 프레임, `connected`는 그 IP에
    /// 초기화를 마친 세션이 있는지다.
    ///
    /// 접속해 있고, 기다릴 시간이 지났고, 나가 있는 읽기가 없는 탈리만 고른다. 송출 중일 수 있는 탈리
    /// ([`NumberState::may_be_on_program`])는 고르지 않는다: '읽어야 함' 표시는 남아 있으므로 송출이 끝난 뒤의
    /// 호출에서 나간다.
    fn plan_reads(
        &mut self,
        now: Instant,
        real: &Frame,
        connected: impl Fn(Ipv4Addr) -> bool,
    ) -> Vec<ProbeRequest> {
        let mut requests = Vec::new();
        for row in &mut self.devices {
            let number = &mut row.number;
            if !number.need_read || number.in_flight.is_some() {
                continue;
            }
            if number.read_after.is_some_and(|at| now < at) {
                continue;
            }
            if !connected(row.ip) || number.may_be_on_program(real) {
                continue;
            }
            number.in_flight = Some(number.read_id);
            requests.push(ProbeRequest {
                ip: row.ip,
                read_id: number.read_id,
            });
        }
        requests
    }

    /// 끝난 읽기를 반영한다. 번호를 새로 알았으면 그 이벤트를 돌려준다.
    ///
    /// - 이 줄에서 나가 있던 바로 그 읽기가 아니면 아무것도 하지 않는다(진행 표시도 건드리지 않는다). 장치
    ///   기록이 밀려났다 다시 생긴 줄에 예전 읽기의 결과가 온 경우다.
    /// - 그 읽기를 시작한 뒤 번호를 또 버렸으면 결과를 버린다. '읽어야 함'이 남아 있어 새로 읽는다.
    fn finish_read(
        &mut self,
        ip: Ipv4Addr,
        read_id: u64,
        outcome: ProbeOutcome,
        now: Instant,
    ) -> Option<Event> {
        let number = &mut self.device_mut(ip)?.number;
        if number.in_flight != Some(read_id) {
            return None;
        }
        number.in_flight = None;
        if number.read_id != read_id || !number.need_read {
            return None;
        }
        match outcome {
            ProbeOutcome::Read(Some(tally_no)) => {
                number.tally_no = Some(tally_no);
                number.hint = Some(tally_no);
                number.expected = None;
                number.need_read = false;
                number.failures = 0;
                Some(Event::TallyNumberLearned { ip, tally_no })
            }
            ProbeOutcome::Read(None) | ProbeOutcome::Busy => {
                if number.hint.is_none() && number.expected.is_none() {
                    // 한 번도 번호를 알지 못한 탈리다. 송출 중인지 알 길이 없으므로 다시 읽지 않는다(접속할 때
                    // 한 번만 읽는 예전 동작 그대로). 다시 붙거나 앱이 알리면 그때 읽는다.
                    number.need_read = false;
                } else {
                    // 번호는 '모름'으로 두고 간격을 늘려 가며 다시 읽는다.
                    number.failures = number.failures.saturating_add(1);
                    number.read_after = Some(now + retry_wait(number.failures));
                }
                None
            }
            ProbeOutcome::NotSent => {
                number.read_after = Some(now + PROBE_RECHECK);
                None
            }
        }
    }

    /// 이 탈리에 지금 웹 요청(번호·신호 세기 읽기)을 보내도 되는지. 요청을 보내기 직전에 목록 잠금을 쥐고
    /// 다시 본다: 접속해 있고, 송출 중일 수 있는 번호(확인한 번호·알던 번호·앱이 알려 준 새 번호)가 실제 값으로
    /// 송출이 아니어야 한다.
    pub(crate) fn may_request(&self, ip: Ipv4Addr, real: &Frame) -> bool {
        self.device(ip).is_some_and(|device| {
            device.active_sessions > 0 && !device.number.may_be_on_program(real)
        })
    }

    /// 번호 읽기 `request`를 지금 보내도 되는지: [`Self::may_request`]에 더해, 그 읽기가 아직 필요한 읽기여야
    /// 한다(그 사이 번호를 또 버렸으면 보내지 않는다. 새 읽기가 나간다).
    fn read_wanted(&self, request: ProbeRequest, real: &Frame) -> bool {
        self.may_request(request.ip, real)
            && self.device(request.ip).is_some_and(|device| {
                device.number.need_read && device.number.read_id == request.read_id
            })
    }
}

pub(crate) struct ServerShared {
    pub inner: Mutex<ServerInner>,
    /// 서버 태스크를 깨운다(읽어야 할 번호가 생겼다).
    wake: Notify,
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
                last_read_id: 0,
            }),
            wake: Notify::new(),
        }
    }

    /// 서버 태스크가 읽어야 할 번호를 바로 살피게 한다.
    pub(crate) fn nudge(&self) {
        self.wake.notify_one();
    }
}

/// 번호 읽기 요청 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProbeRequest {
    pub ip: Ipv4Addr,
    /// 이 읽기의 번호. 결과를 돌려줄 때 그대로 준다.
    pub read_id: u64,
}

/// 번호 읽기 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProbeOutcome {
    /// 페이지를 읽었다(번호를 찾지 못했으면 `None`).
    Read(Option<u8>),
    /// 요청을 보내기 직전에 다시 보니 보내면 안 되는 상태였다(송출 중일 수 있음, 접속 끊김, 번호를 또 버림).
    NotSent,
    /// 다른 요청이 그 탈리를 오래 쓰고 있어 읽지 못했다.
    Busy,
}

/// 상태 기계가 본, 탈리 번호에 영향을 주는 일. 소켓 루프가 목록 잠금 안에서 번호 상태에 반영한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NumberEvent {
    /// 그 IP에서 새 세션이 시작됐다(Hello 수락). 다시 붙은 탈리는 그 사이 번호가 바뀌었을 수 있으므로(설정을
    /// 저장하면 재시작한다) 이때 알던 번호를 버린다. 초기화(Ack)를 기다리지 않는다.
    SessionStarted(Ipv4Addr),
    /// 그 세션이 초기화를 마쳤다. 이때부터 번호 읽기를 내보낼 수 있다.
    Connected(Ipv4Addr),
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
    connects: u32,
    disconnects: u32,
    last_recv: Option<Instant>,
}

/// `failures`번 잇달아 읽지 못한 뒤 다시 읽기까지 기다릴 시간.
fn retry_wait(failures: u32) -> Duration {
    let doubled = PROBE_RETRY_MIN.saturating_mul(1u32 << failures.saturating_sub(1).min(8));
    doubled.min(PROBE_RETRY_MAX)
}

/// 소켓과 분리한 서버 상태 기계. 보낼 패킷은 `out`에, 알릴 일은 `notes`에 쌓는다.
pub(crate) struct ServerCore {
    timings: Timings,
    max_clients: usize,
    /// 같은 IP의 새 Hello가 오면 옛 세션을 바로 버릴지(명세 §6.5 G1).
    replace_same_ip: bool,
    frame: Frame,
    clients: HashMap<SocketAddrV4, Client>,
    devices: HashMap<Ipv4Addr, Device>,
    rejected: u64,
    invalid: u64,
    /// 보낼 패킷. 소켓 루프는 [`ServerCore::take_out`]으로만 꺼낸다.
    out: Vec<(SocketAddrV4, Vec<u8>)>,
    pub notes: Vec<Event>,
    /// 탈리 번호에 영향을 주는 일(새 세션 시작, 초기화 완료). 소켓 루프가 목록 잠금 안에서 반영한다.
    pub number_events: Vec<NumberEvent>,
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
    pub(crate) fn new(timings: Timings, max_clients: usize, replace_same_ip: bool) -> ServerCore {
        ServerCore {
            timings,
            max_clients,
            replace_same_ip,
            frame: [0u8; TALLY_SLOTS],
            clients: HashMap::new(),
            devices: HashMap::new(),
            rejected: 0,
            invalid: 0,
            out: Vec::new(),
            notes: Vec::new(),
            number_events: Vec::new(),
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
            self.number_events
                .push(NumberEvent::SessionStarted(*addr.ip()));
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
            self.number_events.push(NumberEvent::Connected(ip));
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

    /// 보낼 패킷을 꺼낸다. 번호에 영향을 주는 일(새 세션 시작 등)이 아직 탈리 목록에 반영되지 않았으면 아무것도
    /// 꺼내지 않는다. Hello 수락이 상대에게 나가기 **전에** 목록에서 옛 번호가 지워지고 그 번호의 시험이 끝나
    /// 있어야 하기 때문이다(수락을 받은 쪽이 보는 목록에 옛 번호가 남아 있으면 그 번호로 시험을 시작할 수 있다).
    /// 목록에 반영한 뒤([`sync_rows`]) 다시 부르면 나온다.
    pub(crate) fn take_out(&mut self) -> Vec<(SocketAddrV4, Vec<u8>)> {
        if !self.number_events.is_empty() {
            return Vec::new();
        }
        std::mem::take(&mut self.out)
    }

    /// 그 IP에 초기화를 마친 세션이 있는지.
    pub(crate) fn connected(&self, ip: Ipv4Addr) -> bool {
        self.clients
            .iter()
            .any(|(addr, client)| *addr.ip() == ip && client.initialized)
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
                // 번호 상태는 목록에 반영할 때 같은 IP의 줄에서 이어받는다([`ServerInner::set_rows`]).
                active_sessions: self.clients.keys().filter(|a| a.ip() == ip).count() as u32,
                connects: d.connects,
                disconnects: d.disconnects,
                last_recv: d.last_recv,
                ..DeviceRow::new(*ip)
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
    /// 탈리에게 보낼 프레임(믹서가 실제 값에 시험 신호를 얹어 게시한 것). 모든 세션에 똑같이 보낸다.
    pub frame_rx: watch::Receiver<Frame>,
    /// 믹서. 번호 읽기 직전의 송출 중 판정(실제 값)과, 번호를 버렸다는 알림에 쓴다.
    pub mixer: Arc<Mixer>,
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
    let mut core = ServerCore::new(ctx.timings.clone(), ctx.max_clients, ctx.replace_same_ip);
    let (probe_tx, mut probe_rx) = mpsc::unbounded_channel::<ProbeDone>();
    // 이 태스크가 다시 떴을 때(감시자가 되살린 경우) 예전 세션·탈리 목록이 남아 보이지 않게 바로 비운다.
    publish(&ctx, &mut core);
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
        publish(&ctx, &mut core);
        flush_notes(&ctx, &mut core);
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

fn flush_notes(ctx: &ServerCtx, core: &mut ServerCore) {
    for note in core.notes.drain(..) {
        match &note {
            Event::TallyClientConnected { ip, port } => info!(%ip, port, "탈리 접속"),
            Event::TallyClientDisconnected { ip, port, reason } => {
                warn!(%ip, port, %reason, "탈리 해제")
            }
            Event::TallyClientRejected { ip } => warn!(%ip, "탈리 거절(세션 가득 참)"),
            _ => {}
        }
        let _ = ctx.events.send(note);
    }
}

/// 탈리 번호 이벤트(번호를 버림·새로 앎)를 낸다. **목록 잠금을 쥔 채**, 그 상태를 바꾼 직후에 부른다. 엔진의
/// 번호 변경 알림도 같은 잠금 안에서 이벤트를 내므로, 이벤트 순서가 상태가 바뀐 순서와 같다.
fn announce_number(events: &broadcast::Sender<Event>, event: Event) {
    match &event {
        Event::TallyNumberLearned { ip, tally_no } => info!(%ip, tally_no, "탈리 번호 확인"),
        Event::TallyNumberForgotten { ip } => info!(%ip, "탈리 번호를 다시 읽음"),
        _ => {}
    }
    let _ = events.send(event);
}

/// 상태 기계가 본 것을 탈리 목록에 반영한다. 목록 잠금을 쥔 채 부른다.
///
/// 세션·장치 줄을 갈아 끼우고, 새 세션이 시작된 탈리의 번호를 버린다. 둘이 한 잠금 안이라, 새 세션이 보이는데
/// 옛 번호가 남아 있는 목록은 밖에서 볼 수 없다. 버린 (IP, 옛 번호)를 돌려준다.
fn sync_rows(inner: &mut ServerInner, core: &mut ServerCore, now: Instant) -> Vec<(Ipv4Addr, u8)> {
    let events = std::mem::take(&mut core.number_events);
    let (clients, devices) = core.rows();
    inner.set_rows(clients, devices, core.rejected, core.invalid);
    let mut forgotten = Vec::new();
    for event in events {
        match event {
            NumberEvent::SessionStarted(ip) => {
                if let Some(old) = inner.forget_number(ip, now, PROBE_DELAY, None) {
                    forgotten.push((ip, old));
                }
            }
            NumberEvent::Connected(ip) => inner.defer_read(ip, now + PROBE_DELAY),
        }
    }
    forgotten
}

/// [`sync_rows`]에 더해, 번호를 버린 탈리마다 그 번호를 깜빡이던 '불 켜 보기'를 끝내고 이벤트를 낸다. 모두 목록
/// 잠금 안이다(잠금 순서: 탈리 목록 → 믹서). 엔진도 목록 잠금을 쥔 채 번호를 찾고 시작하므로, 번호를 버린 것과
/// 그 번호의 시험 종료 사이에 다른 시작이 끼어들지 못한다.
fn apply_to_list(ctx: &ServerCtx, inner: &mut ServerInner, core: &mut ServerCore, now: Instant) {
    for (ip, old) in sync_rows(inner, core, now) {
        ctx.mixer.tally_number_changed(old);
        announce_number(&ctx.events, Event::TallyNumberForgotten { ip });
    }
}

/// 목록을 게시한다(소켓 루프 밖에서 쓴다).
fn publish(ctx: &ServerCtx, core: &mut ServerCore) {
    let mut inner = lock(&ctx.shared.inner);
    apply_to_list(ctx, &mut inner, core, Instant::now());
}

/// 번호 읽기 태스크가 돌려주는 것: (탈리 IP, 읽기 번호, 결과).
type ProbeDone = (Ipv4Addr, u64, ProbeOutcome);

/// 번호 읽기 하나를 한다. 그 탈리의 요청 잠금을 쥔 뒤와 TCP 연결 뒤 요청을 쓰기 직전에, 탈리 목록의 **지금**
/// 줄과 실제 프레임으로 다시 본다([`ServerInner::read_wanted`]): 그 사이 송출이 시작됐거나(확인한 번호·알던
/// 번호·앱이 알려 준 새 번호 중 어느 칸이든), 접속이 끊겼거나, 번호를 또 버렸으면 아무것도 보내지 않는다.
async fn read_number(
    locks: probe::TallyLocks,
    shared: Arc<ServerShared>,
    mixer: Arc<Mixer>,
    port: u16,
    request: ProbeRequest,
) -> ProbeOutcome {
    let wanted = || lock(&shared.inner).read_wanted(request, &mixer.frame());
    match probe::probe_tally_guarded(&locks, request.ip, port, PROBE_TIMEOUT, wanted).await {
        probe::GuardedProbe::Busy => ProbeOutcome::Busy,
        probe::GuardedProbe::Skipped => ProbeOutcome::NotSent,
        probe::GuardedProbe::Done(page) => ProbeOutcome::Read(page.tally_no),
    }
}

async fn serve(
    ctx: &mut ServerCtx,
    core: &mut ServerCore,
    socket: &UdpSocket,
    probe_tx: &mpsc::UnboundedSender<ProbeDone>,
    probe_rx: &mut mpsc::UnboundedReceiver<ProbeDone>,
) -> Stop {
    let mut tick = tokio::time::interval(ctx.timings.tally_tick);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = [0u8; 2048];
    let mut last_publish = Instant::now();
    let mut recv_errors = 0u32;
    // 읽어야 할 번호를 살필 때가 됐는지(유지 루프, 엔진이 깨움, 읽기가 끝남).
    let mut plan_due = true;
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
            // 앱이 번호를 바꿨다고 알렸다(엔진이 목록에서 번호를 이미 버렸다): 기다리지 않고 읽기를 살핀다.
            () = ctx.shared.wake.notified() => plan_due = true,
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
            Some((ip, read_id, outcome)) = probe_rx.recv() => {
                {
                    // 번호를 새로 알았다는 이벤트도 목록 잠금 안에서, 상태를 바꾼 직후에 낸다.
                    let mut inner = lock(&ctx.shared.inner);
                    if let Some(learned) = inner.finish_read(ip, read_id, outcome, Instant::now()) {
                        announce_number(&ctx.events, learned);
                    }
                }
                plan_due = true;
            }
            _ = tick.tick() => {
                core.on_tick(Instant::now());
                // 송출 중이라 미룬 읽기는 송출이 끝난 뒤의 tick에서 나간다.
                plan_due = true;
            }
        }

        // 목록 반영이 먼저다: Hello 수락 같은 패킷을 밖으로 내보내기 전에, 새 세션이 시작된 탈리의 옛 번호를
        // 목록에서 지우고 그 번호의 시험을 끝낸다. `take_out`은 반영 전에는 아무것도 내주지 않는다.
        let sync_due = !core.notes.is_empty()
            || !core.number_events.is_empty()
            || last_publish.elapsed() >= PUBLISH_INTERVAL;
        let mut requests = Vec::new();
        if sync_due || plan_due {
            let now = Instant::now();
            let mut inner = lock(&ctx.shared.inner);
            if sync_due {
                apply_to_list(ctx, &mut inner, core, now);
                last_publish = now;
            }
            if ctx.probe_port.is_some() {
                requests = inner.plan_reads(now, &ctx.mixer.frame(), |ip| core.connected(ip));
            }
            plan_due = false;
        }
        for (addr, packet) in core.take_out() {
            if let Err(e) = socket.send_to(&packet, addr).await {
                debug!(%addr, %e, "탈리로 송신 실패");
            }
        }
        // 접속·해제 이벤트는 목록을 고친 뒤에 낸다(이벤트를 본 쪽이 읽는 목록은 이미 새 상태다).
        flush_notes(ctx, core);
        if let Some(port) = ctx.probe_port {
            for request in requests {
                let tx = probe_tx.clone();
                let read = read_number(
                    ctx.locks.clone(),
                    ctx.shared.clone(),
                    ctx.mixer.clone(),
                    port,
                    request,
                );
                tokio::spawn(async move {
                    let _ = tx.send((request.ip, request.read_id, read.await));
                });
            }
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
        ServerCore::new(Timings::default(), max, true)
    }

    /// 같은 IP 세션 교체를 끈(펌웨어 서버와 같은) 상태 기계.
    fn core_keeping_old_sessions(max: usize) -> ServerCore {
        ServerCore::new(Timings::default(), max, false)
    }

    fn take(core: &mut ServerCore) -> Vec<Vec<u8>> {
        core.out.drain(..).map(|(_, p)| p).collect()
    }

    fn frame(values: &[u8]) -> Frame {
        let mut frame = [0u8; TALLY_SLOTS];
        frame[..values.len()].copy_from_slice(values);
        frame
    }

    /// 모두 꺼진 실제 프레임.
    const DARK: Frame = [0u8; TALLY_SLOTS];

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
        // 번호에 영향을 주는 일: Hello를 받아들인 때(새 세션 시작)와 초기화를 마친 때.
        assert_eq!(
            core.number_events,
            vec![
                NumberEvent::SessionStarted(*a.ip()),
                NumberEvent::Connected(*a.ip())
            ]
        );
        assert!(core.connected(*a.ip()));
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
        let mut core = ServerCore::new(timings, 40, true);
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

    // ── 탈리 번호 읽기(번호 상태는 탈리 목록의 줄에 있다) ──────────────────────────

    fn empty_inner() -> ServerInner {
        let shared = ServerShared::new(BindSpec {
            ip: Ipv4Addr::UNSPECIFIED,
            port: 9910,
            generation: 0,
        });
        let inner = lock(&shared.inner).clone();
        inner
    }

    /// 상태 기계가 본 것을 목록에 반영한다(소켓 루프가 목록 잠금 안에서 하는 일). 버린 번호를 돌려준다.
    fn sync(inner: &mut ServerInner, core: &mut ServerCore, now: Instant) -> Vec<(Ipv4Addr, u8)> {
        sync_rows(inner, core, now)
    }

    /// 지금 내보낼 읽기.
    fn planned(
        inner: &mut ServerInner,
        core: &ServerCore,
        now: Instant,
        real: &Frame,
    ) -> Vec<ProbeRequest> {
        inner.plan_reads(now, real, |ip| core.connected(ip))
    }

    /// 접속 → 번호 읽기까지 마친 탈리를 만든다. 번호를 읽은 시각을 돌려준다.
    fn connect_with_number(
        inner: &mut ServerInner,
        core: &mut ServerCore,
        a: SocketAddrV4,
        tally_no: u8,
        t0: Instant,
    ) -> Instant {
        connect(core, a, t0);
        sync(inner, core, t0);
        let t1 = t0 + PROBE_DELAY;
        let request = planned(inner, core, t1, &DARK).pop().unwrap();
        inner.finish_read(
            request.ip,
            request.read_id,
            ProbeOutcome::Read(Some(tally_no)),
            t1,
        );
        t1
    }

    fn number_of(inner: &ServerInner, ip: Ipv4Addr) -> Option<u8> {
        inner.device(ip).unwrap().number.tally_no
    }

    /// 세션이 무수신으로 끊기지 않게 한다.
    fn keep_alive(core: &mut ServerCore, a: SocketAddrV4, now: Instant) {
        core.on_datagram(a, &hex("80 0c 53 ab 00 00 00 00 00 00 00 00"), now);
        core.out.clear();
    }

    fn lit(slots: &[(u8, u8)]) -> Frame {
        let mut frame = DARK;
        for (tally_no, flags) in slots {
            frame[usize::from(*tally_no) - 1] = *flags;
        }
        frame
    }

    const PGM: u8 = atem_proto::tally::PROGRAM;
    const PVW: u8 = atem_proto::tally::PREVIEW;

    #[test]
    fn number_is_read_once_a_little_after_connect() {
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let a = addr(50, 51000);
        let ip = *a.ip();
        connect(&mut core, a, t0);
        assert!(
            sync(&mut inner, &mut core, t0).is_empty(),
            "알던 번호가 없다"
        );
        // 접속 직후에는 탈리가 바쁘므로 잠깐 기다렸다가 읽는다.
        assert!(planned(
            &mut inner,
            &core,
            t0 + PROBE_DELAY - Duration::from_millis(1),
            &DARK
        )
        .is_empty());
        let t1 = t0 + PROBE_DELAY;
        let request = planned(&mut inner, &core, t1, &DARK).pop().unwrap();
        assert_eq!(request.ip, ip);
        // 읽는 동안에는 같은 탈리로 또 내보내지 않는다.
        assert!(planned(&mut inner, &core, t1 + Duration::from_secs(1), &DARK).is_empty());
        let learned = inner.finish_read(ip, request.read_id, ProbeOutcome::Read(Some(7)), t1);
        assert_eq!(learned, Some(Event::TallyNumberLearned { ip, tally_no: 7 }));
        assert_eq!(number_of(&inner, ip), Some(7));
        // 읽었으면 더 읽지 않는다. 목록을 다시 게시해도 번호 상태는 이어진다.
        sync(&mut inner, &mut core, t1 + Duration::from_secs(1));
        assert_eq!(number_of(&inner, ip), Some(7));
        assert!(planned(&mut inner, &core, t1 + Duration::from_secs(600), &DARK).is_empty());
    }

    #[test]
    fn a_new_session_forgets_the_number_before_it_is_acknowledged() {
        // R1-03: 다시 붙기 시작한 순간(Hello)부터 옛 번호는 고를 수 없다. Ack가 늦어도 같다.
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let old = addr(50, 51000);
        let ip = *old.ip();
        let t1 = connect_with_number(&mut inner, &mut core, old, 3, t0);

        let t2 = t1 + Duration::from_secs(2);
        let new = addr(50, 52000);
        core.on_datagram(new, &hex(HELLO), t2);
        // 새 세션이 보이는 바로 그 목록에서 번호는 이미 '모름'이다.
        assert_eq!(sync(&mut inner, &mut core, t2), vec![(ip, 3)]);
        let row = inner.device(ip).unwrap();
        assert_eq!(row.active_sessions, 1, "아직 초기화 전인 새 세션");
        assert_eq!(row.number.tally_no, None);
        assert_eq!(row.number.hint, Some(3), "송출 판정용으로만 남긴다");
        // 초기화(Ack) 전에는 아무리 기다려도 읽기를 내보내지 않는다.
        assert!(planned(&mut inner, &core, t2 + Duration::from_secs(4), &DARK).is_empty());

        // Ack가 오면 잠깐 기다렸다가 읽는다. 번호를 읽은 지 얼마 안 됐어도 다시 읽는다.
        let t3 = t2 + Duration::from_millis(4500);
        core.on_datagram(new, &hex(HELLO_ACK), t3);
        assert!(
            sync(&mut inner, &mut core, t3).is_empty(),
            "이미 모름이라 다시 알리지 않는다"
        );
        assert!(planned(
            &mut inner,
            &core,
            t3 + PROBE_DELAY - Duration::from_millis(1),
            &DARK
        )
        .is_empty());
        let request = planned(&mut inner, &core, t3 + PROBE_DELAY, &DARK)
            .pop()
            .unwrap();
        inner.finish_read(
            ip,
            request.read_id,
            ProbeOutcome::Read(Some(8)),
            t3 + PROBE_DELAY,
        );
        assert_eq!(number_of(&inner, ip), Some(8), "새 번호");
    }

    #[test]
    fn r1_03_the_hello_accept_leaves_only_after_the_old_number_is_gone_from_the_list() {
        // 다시 붙는 탈리의 Hello를 받아들였다. 수락 패킷은, 목록에서 옛 번호를 지우기 전에는 꺼낼 수 없다.
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let old = addr(50, 51000);
        let ip = *old.ip();
        let t1 = connect_with_number(&mut inner, &mut core, old, 3, t0);
        assert!(core.take_out().is_empty());

        let new = addr(50, 52000);
        core.on_datagram(new, &hex(HELLO), t1);
        // 아직 목록에는 옛 번호가 있다. 이 상태에서는 수락을 내보내지 않는다.
        assert_eq!(number_of(&inner, ip), Some(3));
        assert!(
            core.take_out().is_empty(),
            "목록에 옛 번호가 남아 있는데 Hello 수락을 내보냈다"
        );
        // 목록에 반영한 뒤에야 나온다. 그때 목록의 번호는 이미 '모름'이다.
        assert_eq!(sync(&mut inner, &mut core, t1), vec![(ip, 3)]);
        assert_eq!(number_of(&inner, ip), None);
        let out = core.take_out();
        assert_eq!(
            out,
            vec![(
                new,
                hex("10 14 53 ab 00 00 00 00 00 00 00 00 02 00 00 00 00 00 00 00")
            )]
        );
        // 번호에 영향이 없는 패킷(탈리 변경)은 막지 않는다.
        core.on_datagram(new, &hex(HELLO_ACK), t1);
        sync(&mut inner, &mut core, t1);
        core.take_out();
        core.on_frame(frame(&[1]), t1);
        assert_eq!(core.take_out().len(), 1);
    }

    #[test]
    fn forgetting_returns_the_old_number_and_reads_at_once() {
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let a = addr(50, 51000);
        let ip = *a.ip();
        let t1 = connect_with_number(&mut inner, &mut core, a, 3, t0);
        // 앱이 번호를 바꿨다고 알린 경우: 그 자리에서 '모름'이 되고, 기다리지 않고 읽는다.
        assert_eq!(
            inner.forget_number(ip, t1, Duration::ZERO, Some(6)),
            Some(3)
        );
        assert_eq!(number_of(&inner, ip), None);
        assert_eq!(inner.device(ip).unwrap().number.expected, Some(6));
        assert_eq!(
            inner.forget_number(ip, t1, Duration::ZERO, None),
            None,
            "이미 모름"
        );
        assert_eq!(
            inner.device(ip).unwrap().number.expected,
            Some(6),
            "새 번호를 모르는 알림이 앞서 알려 준 새 번호를 지우지 않는다"
        );
        assert_eq!(planned(&mut inner, &core, t1, &DARK).len(), 1);
        // 목록에 없는 주소는 아무것도 하지 않는다.
        assert_eq!(
            inner.forget_number(Ipv4Addr::new(10, 9, 9, 9), t1, Duration::ZERO, Some(2)),
            None
        );
        assert_eq!(inner.devices.len(), 1);
    }

    #[test]
    fn reading_waits_while_the_known_or_the_announced_number_is_on_program() {
        // R1-01: 5번이 1번으로 바뀌었고 실제 송출이 1번이다. 옛 번호(5)만 봐서는 송출 중인 탈리에 요청이 간다.
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let a = addr(50, 51000);
        let ip = *a.ip();
        let t1 = connect_with_number(&mut inner, &mut core, a, 5, t0);
        inner.forget_number(ip, t1, Duration::ZERO, Some(1));

        // 알던 번호(5)든 앱이 알려 준 새 번호(1)든 어느 칸이 송출이면 내보내지 않는다.
        for (seconds, real) in [
            (0u64, lit(&[(1, PGM)])),
            (1, lit(&[(5, PGM)])),
            (2, lit(&[(1, PGM | PVW), (5, PVW)])),
            (3, lit(&[(1, PGM), (5, PGM)])),
        ] {
            let now = t1 + Duration::from_secs(seconds);
            keep_alive(&mut core, a, now);
            assert!(
                planned(&mut inner, &core, now, &real).is_empty(),
                "{seconds}초"
            );
            assert!(!inner.may_request(ip, &real));
        }
        assert_eq!(number_of(&inner, ip), None);
        // 프리뷰이거나 다른 번호가 송출인 것은 막지 않는다. 송출이 끝난 뒤의 호출에서 나간다.
        let other = lit(&[(1, PVW), (5, PVW), (7, PGM)]);
        assert!(inner.may_request(ip, &other));
        let t2 = t1 + Duration::from_secs(4);
        let request = planned(&mut inner, &core, t2, &other).pop().unwrap();

        // 요청 직전에 다시 송출이 되어 보내지 않았으면, 잠깐 뒤에 다시 살핀다.
        assert!(!inner.read_wanted(request, &lit(&[(1, PGM)])));
        assert!(inner.read_wanted(request, &other));
        inner.finish_read(ip, request.read_id, ProbeOutcome::NotSent, t2);
        assert!(planned(
            &mut inner,
            &core,
            t2 + PROBE_RECHECK - Duration::from_millis(1),
            &DARK
        )
        .is_empty());
        let request = planned(&mut inner, &core, t2 + PROBE_RECHECK, &DARK)
            .pop()
            .unwrap();
        inner.finish_read(
            ip,
            request.read_id,
            ProbeOutcome::Read(Some(1)),
            t2 + PROBE_RECHECK,
        );
        let number = &inner.device(ip).unwrap().number;
        assert_eq!(
            (number.tally_no, number.hint, number.expected),
            (Some(1), Some(1), None),
            "읽어서 확인하면 알려 준 번호·옛 번호는 더 보지 않는다"
        );
        // 확인한 번호가 송출 중이면 신호 세기 같은 다른 요청도 보내지 않는다.
        assert!(!inner.may_request(ip, &lit(&[(1, PGM)])));
        assert!(inner.may_request(ip, &lit(&[(5, PGM)])));
    }

    #[test]
    fn a_late_result_of_an_old_read_does_not_overwrite_the_new_state() {
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let a = addr(50, 51000);
        let ip = *a.ip();
        let t1 = connect_with_number(&mut inner, &mut core, a, 3, t0);
        inner.forget_number(ip, t1, Duration::ZERO, None);
        let old = planned(&mut inner, &core, t1, &DARK).pop().unwrap();
        // 그 읽기가 끝나기 전에 번호를 또 바꿨다고 알린다.
        let t2 = t1 + Duration::from_millis(100);
        inner.forget_number(ip, t2, Duration::ZERO, None);
        assert!(
            planned(&mut inner, &core, t2, &DARK).is_empty(),
            "나가 있는 읽기가 끝날 때까지 같은 탈리로 또 보내지 않는다"
        );
        assert!(
            !inner.read_wanted(old, &DARK),
            "아직 요청을 쓰기 전이면 옛 읽기는 보내지 않는다"
        );
        // 늦게 온 옛 결과(옛 번호 3)는 버린다.
        let t3 = t1 + Duration::from_millis(200);
        assert_eq!(
            inner.finish_read(ip, old.read_id, ProbeOutcome::Read(Some(3)), t3),
            None
        );
        assert_eq!(number_of(&inner, ip), None);
        // 바로 새로 읽는다.
        let new = planned(&mut inner, &core, t3, &DARK).pop().unwrap();
        assert_ne!(new.read_id, old.read_id);
        inner.finish_read(ip, new.read_id, ProbeOutcome::Read(Some(9)), t3);
        assert_eq!(number_of(&inner, ip), Some(9));
    }

    #[test]
    fn only_the_read_that_is_out_clears_the_in_flight_mark() {
        // R1-07: 장치 기록이 밀려났다 같은 IP로 다시 생긴 줄에, 예전 줄의 읽기 A가 늦게 끝난다. 새 줄의 읽기 B가
        // 나가 있는 동안 A가 진행 표시를 지우면 같은 번호의 세 번째 요청이 나간다.
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let a = addr(50, 51000);
        let ip = *a.ip();
        connect(&mut core, a, t0);
        sync(&mut inner, &mut core, t0);
        let t1 = t0 + PROBE_DELAY;
        let read_a = planned(&mut inner, &core, t1, &DARK).pop().unwrap();
        // 줄이 새로 생긴 것과 같은 상태로 만든다(번호 상태가 비고, 새 세션이 새 읽기를 받는다).
        inner.devices[0].number = NumberState::default();
        inner.forget_number(ip, t1, Duration::ZERO, None);
        let read_b = planned(&mut inner, &core, t1, &DARK).pop().unwrap();
        assert_ne!(read_a.read_id, read_b.read_id);

        assert_eq!(
            inner.finish_read(ip, read_a.read_id, ProbeOutcome::Read(Some(4)), t1),
            None
        );
        assert_eq!(number_of(&inner, ip), None, "옛 줄의 결과는 쓰지 않는다");
        assert!(
            planned(&mut inner, &core, t1 + Duration::from_secs(1), &DARK).is_empty(),
            "B가 나가 있는 동안 또 내보내지 않는다"
        );
        inner.finish_read(ip, read_b.read_id, ProbeOutcome::Read(Some(9)), t1);
        assert_eq!(number_of(&inner, ip), Some(9));
        // 이미 끝난 읽기의 결과가 또 와도 달라지지 않는다.
        inner.finish_read(ip, read_b.read_id, ProbeOutcome::Read(Some(2)), t1);
        assert_eq!(number_of(&inner, ip), Some(9));
    }

    #[test]
    fn failed_rereads_are_retried_with_growing_gaps_and_only_while_connected() {
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let a = addr(50, 51000);
        let ip = *a.ip();
        let mut now = connect_with_number(&mut inner, &mut core, a, 3, t0);
        inner.forget_number(ip, now, Duration::ZERO, None);
        for wait in [15u64, 30, 60, 60] {
            keep_alive(&mut core, a, now);
            let request = planned(&mut inner, &core, now, &DARK).pop().unwrap();
            let outcome = if wait == 30 {
                ProbeOutcome::Busy
            } else {
                ProbeOutcome::Read(None)
            };
            inner.finish_read(ip, request.read_id, outcome, now);
            assert_eq!(number_of(&inner, ip), None);
            // 세션이 살아 있게 중간에 한 번씩 받는다.
            let before = now + Duration::from_secs(wait) - Duration::from_millis(1);
            let mut step = now;
            while step + Duration::from_secs(4) < before {
                step += Duration::from_secs(4);
                keep_alive(&mut core, a, step);
                core.on_tick(step);
                core.out.clear();
            }
            assert!(
                planned(&mut inner, &core, before, &DARK).is_empty(),
                "{wait}초 전"
            );
            now += Duration::from_secs(wait);
        }
        // 접속이 끊긴 탈리에는 요청하지 않는다.
        core.on_tick(now + Duration::from_secs(10));
        assert_eq!(core.client_count(), 0);
        sync(&mut inner, &mut core, now + Duration::from_secs(10));
        assert!(planned(&mut inner, &core, now + Duration::from_secs(120), &DARK).is_empty());
        assert!(!inner.may_request(ip, &DARK));
    }

    #[test]
    fn a_tally_whose_number_was_never_known_is_read_only_once_per_connect() {
        // 한 번도 번호를 알지 못한 탈리는 송출 중인지 판정할 길이 없다. 접속할 때 한 번만 읽고(예전 동작 그대로)
        // 못 읽어도 되풀이하지 않는다.
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let a = addr(50, 51000);
        let ip = *a.ip();
        connect(&mut core, a, t0);
        sync(&mut inner, &mut core, t0);
        let t1 = t0 + PROBE_DELAY;
        // 무엇이 송출 중이든 첫 읽기는 나간다(알던 번호가 없다).
        let on_air: Frame = [PGM; TALLY_SLOTS];
        let request = planned(&mut inner, &core, t1, &on_air).pop().unwrap();
        inner.finish_read(ip, request.read_id, ProbeOutcome::Read(None), t1);
        keep_alive(&mut core, a, t1 + Duration::from_secs(4));
        assert!(planned(&mut inner, &core, t1 + Duration::from_secs(4), &DARK).is_empty());
        assert!(planned(&mut inner, &core, t1 + Duration::from_secs(600), &DARK).is_empty());
        // 다시 붙으면 다시 한 번 읽는다.
        let t2 = t1 + Duration::from_secs(5);
        let again = addr(50, 52000);
        connect(&mut core, again, t2);
        sync(&mut inner, &mut core, t2);
        assert_eq!(planned(&mut inner, &core, t2 + PROBE_DELAY, &DARK).len(), 1);
    }

    #[test]
    fn rows_of_dropped_devices_take_their_number_state_with_them() {
        let mut core = core(40);
        let mut inner = empty_inner();
        let t0 = Instant::now();
        let a = addr(50, 51000);
        connect_with_number(&mut inner, &mut core, a, 3, t0);
        assert_eq!(inner.devices.len(), 1);
        // 탈리 서버 태스크가 새로 뜨면(새 상태 기계) 예전 줄과 번호는 남지 않는다.
        let mut fresh = self::core(40);
        sync(&mut inner, &mut fresh, t0 + Duration::from_secs(1));
        assert!(inner.devices.is_empty());
        assert!(inner.clients.is_empty());
    }

    #[tokio::test]
    async fn a_read_is_not_sent_to_a_tally_that_went_on_air_or_disconnected() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 받은 요청 수를 세는 가짜 설정 페이지.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(Mutex::new(0u32));
        {
            let hits = hits.clone();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let mut buf = [0u8; 512];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        continue;
                    }
                    *lock(&hits) += 1;
                    let body = "<input name=\"tNo\"value=\"3\"/>";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                }
            });
        }
        let shared = Arc::new(ServerShared::new(BindSpec {
            ip: Ipv4Addr::UNSPECIFIED,
            port: 9910,
            generation: 0,
        }));
        let ip = Ipv4Addr::LOCALHOST;
        // 3번이던 탈리의 번호를 버리고(앱이 4번으로 바꿨다고 알림) 읽기를 하나 내보낸 상태.
        let request = {
            let mut inner = lock(&shared.inner);
            inner.devices = vec![DeviceRow {
                number: NumberState::known(3),
                active_sessions: 1,
                ..DeviceRow::new(ip)
            }];
            inner.forget_number(ip, Instant::now(), Duration::ZERO, Some(4));
            inner
                .plan_reads(Instant::now(), &DARK, |_| true)
                .pop()
                .unwrap()
        };
        let set_sessions =
            |sessions: u32| lock(&shared.inner).devices[0].active_sessions = sessions;
        let (events, _) = broadcast::channel(8);
        let (mixer, _frame_rx) = Mixer::new(crate::model::Mode::Tlin, events);
        let read = || {
            read_number(
                probe::TallyLocks::new(),
                shared.clone(),
                mixer.clone(),
                port,
                request,
            )
        };
        let set_tlin = |tlin: &[u8]| {
            mixer.update_upstream(|up| {
                up.ready = true;
                up.tlin = tlin.to_vec();
            })
        };

        // 마지막으로 알던 번호(3번)가 송출 중이면 보내지 않는다.
        set_tlin(&[0, 0, 1, 0]);
        assert_eq!(read().await, ProbeOutcome::NotSent);
        // 앱이 알려 준 새 번호(4번)가 송출 중이어도 보내지 않는다.
        set_tlin(&[0, 0, 0, 1]);
        assert_eq!(read().await, ProbeOutcome::NotSent);
        // '불 켜 보기'의 시험 신호(프리뷰)는 송출이 아니다. 판정은 실제 값으로 한다.
        set_tlin(&[0, 0, 0, 0]);
        mixer
            .identify_start(crate::overlay::Slot::new(3).unwrap())
            .unwrap();
        // 접속이 끊긴 탈리에는 보내지 않는다.
        set_sessions(0);
        assert_eq!(read().await, ProbeOutcome::NotSent);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*lock(&hits), 0, "보내지 말아야 할 요청이 갔다");
        // 접속해 있고 송출이 아니면 읽는다.
        set_sessions(1);
        assert_eq!(read().await, ProbeOutcome::Read(Some(3)));
        assert_eq!(*lock(&hits), 1);
        // 그 사이 번호를 또 버렸으면(새 읽기가 필요해졌으면) 옛 읽기는 보내지 않는다.
        lock(&shared.inner).forget_number(ip, Instant::now(), Duration::ZERO, None);
        assert_eq!(read().await, ProbeOutcome::NotSent);
        assert_eq!(*lock(&hits), 1);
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
