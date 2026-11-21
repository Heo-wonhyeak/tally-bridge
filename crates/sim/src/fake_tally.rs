//! 가짜 탈리.
//!
//! 탈리 펌웨어의 ATEM 클라이언트가 하는 일을 명세(`docs/protocol.md` §2)에 적힌 대로 흉내 낸다.
//! - 접속할 때마다 새 UDP 포트로 Hello를 보낸다.
//! - Hello 플래그 패킷을 받으면 접속된 것으로 보고(b12 = 3이면 거절 표시) Ack(b9 = 3)를 보낸다.
//! - AckRequest(재전송 표시 없음)마다 그 id로 Ack한다. 스스로 keepalive를 보내지 않는다.
//! - 길이 12바이트에 id > 1인 패킷을 초기 덤프의 끝으로 보고, 못 받은 id를 재전송 요청한다.
//! - `TlIn`은 개수 40 이하일 때만 받아들인다.
//! - 일정 시간(펌웨어 5초) 아무 패킷도 못 받으면 새 포트로 다시 접속한다.

use std::collections::{BTreeSet, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atem_proto::{flag, hello, Header};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::lock;
use crate::lossy::Dice;

/// 가짜 탈리 설정.
#[derive(Debug, Clone)]
pub struct FakeTallyConfig {
    /// 접속할 서버(중계 PC) 주소.
    pub server: SocketAddr,
    /// 탈리 번호(펌웨어 웹 UI 값, 1부터).
    pub tally_no: u8,
    /// 양방향 패킷 유실 확률.
    pub loss: f64,
    /// 난수 시드.
    pub seed: u64,
    /// 무수신 재접속 시간(펌웨어는 5000ms).
    pub timeout: Duration,
    /// 이 주소에서 보낸다(같은 PC에서 탈리마다 다른 출발 주소를 쓰고 싶을 때). `None`이면 OS가 고른다.
    pub bind_ip: Option<std::net::IpAddr>,
    /// 켜진 채로 시작할지. 거짓이면 [`FakeTally::set_power`]로 켤 때까지 접속하지 않는다.
    pub start_powered: bool,
}

impl FakeTallyConfig {
    /// 펌웨어 기본 동작으로 만든다.
    pub fn new(server: SocketAddr, tally_no: u8) -> FakeTallyConfig {
        FakeTallyConfig {
            server,
            tally_no,
            loss: 0.0,
            seed: u64::from(tally_no) + 100,
            timeout: Duration::from_millis(5000),
            bind_ip: None,
            start_powered: true,
        }
    }
}

/// 가짜 탈리가 보고 있는 상태.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TallyView {
    /// Hello 응답을 받았는지.
    pub connected: bool,
    /// 서버가 만원으로 거절했는지.
    pub rejected: bool,
    /// 초기 덤프의 끝(빈 AckRequest, id > 1)을 봤는지.
    pub initialized: bool,
    /// 마지막으로 받은 `TlIn` 플래그.
    pub flags: Vec<u8>,
    /// Hello 응답을 받은 횟수(접속 횟수).
    pub connects: u32,
    /// 지금 쓰는 로컬 포트.
    pub local_port: u16,
    /// 받은 `TlIn` 패킷 수.
    pub tlin_packets: u64,
    /// 보낸 재전송 요청 수.
    pub retransmit_requests: u64,
    /// 받은 명령 이름(중계 서버가 보낸 것 전부). 탈리에는 `TlIn`만 가야 한다.
    pub commands: BTreeSet<String>,
}

/// `TlIn` 내용이 바뀐 순간의 기록(지연 측정용).
#[derive(Debug, Clone)]
pub struct Observation {
    /// 탈리 식별 번호(만들 때 준 값).
    pub index: usize,
    /// 받은 시각.
    pub at: Instant,
    /// 받은 플래그 전체.
    pub flags: Vec<u8>,
}

enum Ctl {
    Restart,
    Power(bool),
}

/// 돌아가는 가짜 탈리. 버리면 멈춘다.
pub struct FakeTally {
    view: Arc<Mutex<TallyView>>,
    ctl: mpsc::UnboundedSender<Ctl>,
    task: JoinHandle<()>,
    tally_no: u8,
}

impl FakeTally {
    /// 가짜 탈리를 띄운다. `observations`를 주면 `TlIn`이 바뀔 때마다 기록을 보낸다.
    pub fn spawn(
        index: usize,
        cfg: FakeTallyConfig,
        observations: Option<mpsc::UnboundedSender<Observation>>,
    ) -> FakeTally {
        let view = Arc::new(Mutex::new(TallyView::default()));
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let tally_no = cfg.tally_no;
        let task = tokio::spawn(run(index, cfg, view.clone(), ctl_rx, observations));
        FakeTally {
            view,
            ctl,
            task,
            tally_no,
        }
    }

    /// 지금 보고 있는 상태.
    pub fn view(&self) -> TallyView {
        lock(&self.view).clone()
    }

    /// 탈리 번호.
    pub fn tally_no(&self) -> u8 {
        self.tally_no
    }

    /// 이 탈리의 불 상태. 접속돼 있고 번호가 범위 안일 때 `TlIn[번호 − 1]`, 아니면 0.
    pub fn light(&self) -> u8 {
        let view = lock(&self.view);
        if !view.connected || view.rejected {
            return 0;
        }
        view.flags
            .get(usize::from(self.tally_no).wrapping_sub(1))
            .copied()
            .unwrap_or(0)
    }

    /// 바로 새 포트로 다시 접속한다(재부팅·와이파이 재연결 흉내).
    pub fn restart(&self) {
        let _ = self.ctl.send(Ctl::Restart);
    }

    /// 전원을 끄거나 켠다.
    pub fn set_power(&self, on: bool) {
        let _ = self.ctl.send(Ctl::Power(on));
    }
}

impl Drop for FakeTally {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(
    index: usize,
    cfg: FakeTallyConfig,
    view: Arc<Mutex<TallyView>>,
    mut ctl: mpsc::UnboundedReceiver<Ctl>,
    observations: Option<mpsc::UnboundedSender<Observation>>,
) {
    let mut dice = Dice::new(cfg.seed, cfg.loss);
    let mut powered = cfg.start_powered;
    loop {
        {
            let mut v = lock(&view);
            v.connected = false;
            v.rejected = false;
            v.initialized = false;
            v.flags.clear();
        }
        if !powered {
            match ctl.recv().await {
                Some(Ctl::Power(on)) => powered = on,
                Some(Ctl::Restart) => {}
                None => return,
            }
            continue;
        }
        let bind: SocketAddr = match cfg.bind_ip {
            Some(ip) => SocketAddr::new(ip, 0),
            None if cfg.server.is_ipv4() => SocketAddr::from(([0, 0, 0, 0], 0)),
            None => SocketAddr::from(([0u16; 8], 0)),
        };
        let socket = match UdpSocket::bind(bind).await {
            Ok(socket) => socket,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        lock(&view).local_port = socket.local_addr().map(|a| a.port()).unwrap_or(0);

        let mut session = atem_proto::HELLO_SESSION;
        let mut connected = false;
        let mut init_done = false;
        let mut seen_ids: HashSet<u16> = HashSet::new();
        send(&socket, &cfg, &mut dice, &atem_proto::hello_request()).await;
        let mut last_recv = tokio::time::Instant::now();
        let mut buf = [0u8; 2048];

        loop {
            tokio::select! {
                message = ctl.recv() => match message {
                    Some(Ctl::Restart) => break,
                    Some(Ctl::Power(on)) => {
                        powered = on;
                        if !on {
                            break;
                        }
                    }
                    None => return,
                },
                _ = tokio::time::sleep_until(last_recv + cfg.timeout) => break,
                received = socket.recv_from(&mut buf) => {
                    let Ok((n, from)) = received else {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        continue;
                    };
                    if from != cfg.server || dice.drop_packet() {
                        continue;
                    }
                    let datagram = &buf[..n];
                    let Ok(header) = Header::parse(datagram) else { continue };
                    last_recv = tokio::time::Instant::now();

                    if header.has(flag::HELLO) {
                        connected = true;
                        {
                            let mut v = lock(&view);
                            if !v.connected {
                                v.connects += 1;
                            }
                            v.connected = true;
                            v.rejected = atem_proto::hello_code(datagram) == Some(hello::FULL);
                        }
                        send(&socket, &cfg, &mut dice, &atem_proto::hello_ack(session)).await;
                        continue;
                    }
                    if !connected {
                        continue;
                    }
                    session = header.session;

                    if header.has(flag::ACK_REQUEST) && !header.has(flag::RETRANSMIT) {
                        let reply = atem_proto::ack(session, header.packet_id);
                        send(&socket, &cfg, &mut dice, &reply).await;
                    }
                    if !init_done && header.has(flag::ACK_REQUEST) {
                        seen_ids.insert(header.packet_id);
                        if n == atem_proto::HEADER_LEN && header.packet_id > 1 {
                            init_done = true;
                            lock(&view).initialized = true;
                            for id in 1..header.packet_id.min(40) {
                                if !seen_ids.contains(&id) {
                                    let request = atem_proto::retransmit_request(session, id - 1);
                                    send(&socket, &cfg, &mut dice, &request).await;
                                    lock(&view).retransmit_requests += 1;
                                }
                            }
                        }
                    }
                    if header.has(flag::RETRANSMIT_REQUEST) {
                        let reply = atem_proto::ack_request_empty(session, header.retransmit_from);
                        send(&socket, &cfg, &mut dice, &reply).await;
                    }
                    if n > atem_proto::HEADER_LEN {
                        for cmd in atem_proto::commands(&datagram[atem_proto::HEADER_LEN..]) {
                            {
                                let mut v = lock(&view);
                                if v.commands.len() < 32 {
                                    v.commands.insert(String::from_utf8_lossy(&cmd.name).into_owned());
                                }
                            }
                            if &cmd.name != b"TlIn" {
                                continue;
                            }
                            let Some(flags) = atem_proto::parse_tally_by_index(cmd.body) else {
                                continue;
                            };
                            if flags.len() > atem_proto::MAX_TALLY {
                                continue; // 40개를 넘으면 명령 전체를 무시한다.
                            }
                            let changed = {
                                let mut v = lock(&view);
                                v.tlin_packets += 1;
                                let changed = v.flags != flags;
                                if changed {
                                    v.flags = flags.to_vec();
                                }
                                changed
                            };
                            if changed {
                                if let Some(tx) = &observations {
                                    let _ = tx.send(Observation {
                                        index,
                                        at: Instant::now(),
                                        flags: flags.to_vec(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn send(socket: &UdpSocket, cfg: &FakeTallyConfig, dice: &mut Dice, bytes: &[u8]) {
    if dice.drop_packet() {
        return;
    }
    let _ = socket.send_to(bytes, cfg.server).await;
}
