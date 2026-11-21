//! 유실·끊김을 넣는 UDP 중계기(시험용). 두 TallyBridge 사이 링크(Tailscale) 흉내.
//!
//! 앞쪽 주소로 들어온 패킷을 뒤쪽(보내는 쪽 연동 포트)으로 넘기고 답을 되돌린다. 보낸 쪽 주소마다
//! 뒤쪽 소켓을 따로 열어, 뒤쪽에서는 받는 PC마다 다른 포트로 보인다.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

use crate::lock;
use crate::lossy::Dice;

struct ProxyState {
    dice: Dice,
    blocked: bool,
    /// 켜면 뒤쪽(보내는 쪽)에서 오는 상태 패킷(`TBst`가 든 것)만 버린다. Ack 등은 그대로 넘긴다.
    drop_state: bool,
    forwarded: u64,
    dropped: u64,
    /// 뒤쪽에서 마지막으로 넘긴 Hello(수락) 사본과 받은 쪽 주소. 늦게 도착한 중복 사본을 흉내 낼 때 쓴다.
    last_hello: Option<(SocketAddr, Vec<u8>)>,
    /// 뒤쪽에서 마지막으로 넘긴 상태 패킷 사본.
    last_state: Option<(SocketAddr, Vec<u8>)>,
    /// [`UdpProxy::stash_state`]로 보관한 상태 사본(나중에 새 상태 뒤에 넣어 순번 역전을 흉내 낸다).
    stashed: Option<(SocketAddr, Vec<u8>)>,
    /// 뒤쪽(보내는 쪽)에서 온 끊음(`TBby`)·거절(`TBrj`) 패킷 수: (넘김, 버림). 시험이 통지를 실제로 잃었는지
    /// 직접 확인할 때 쓴다.
    byes: (u64, u64),
    rejects: (u64, u64),
    /// 뒤쪽에서 온 마지막 끊음(`TBby`) 패킷 사본(넘겼든 버렸든). 옛 세션의 통지가 새 연결에 늦게 도착하는
    /// 것을 흉내 낼 때 쓴다.
    last_bye: Option<Vec<u8>>,
    /// 앞쪽에서 마지막으로 새로 붙은 받는 쪽 주소.
    latest_front: Option<SocketAddr>,
    /// 켜면 받는 쪽이 새 소켓으로 다시 붙어도 뒤쪽 소켓을 새로 만들지 않는다: 보내는 쪽에는 같은 주소·포트로
    /// 다시 붙은 것처럼 보인다(NAT가 같은 바깥 포트를 다시 쓰는 경우). 답은 가장 최근 받는 쪽으로 보낸다.
    sticky: bool,
    /// 마지막으로 만든 뒤쪽 소켓(같은 주소·포트 재접속 흉내와 위쪽 사본 다시 넣기에 쓴다).
    last_back: Option<Arc<UdpSocket>>,
    /// 켜면 받는 쪽에서 오는 식별(`TBid`) 패킷을 버린다.
    drop_up_ident: bool,
    /// 받는 쪽에서 온 식별(`TBid`)·보고(`TBrp`) 패킷의 마지막 사본(넘긴 것).
    last_up_ident: Option<Vec<u8>>,
    last_up_report: Option<Vec<u8>>,
    /// 버린 받는 쪽 식별 패킷 수.
    dropped_up_idents: u64,
    /// 켜면 뒤쪽(보내는 쪽)에서 오는 식별(`TBid`) 패킷을 넘기지 않고 붙잡아 둔다([`UdpProxy::release_down_idents`]).
    drop_down_ident: bool,
    /// 붙잡아 둔 보내는 쪽 식별 패킷.
    held_down_idents: Vec<Vec<u8>>,
    /// 받는 쪽에서 넘긴 첫 식별(`TBid`) 패킷의 packet id와, 그것을 확인한 보내는 쪽 표준 Ack 사본(봉투 없음).
    /// 이전 연결의 Ack가 늦게 도착하는 것을 흉내 낼 때 쓴다.
    first_up_ident_id: Option<u16>,
    ack_of_first_up_ident: Option<Vec<u8>>,
    /// 버린 보내는 쪽 식별 패킷 수.
    dropped_down_idents: u64,
    /// 뒤쪽에서 온 첫 식별(`TBid`) 패킷 사본(넘긴 것, [`UdpProxy::forget_down_ident`]로 비운다).
    first_down_ident: Option<Vec<u8>>,
}

impl ProxyState {
    fn pass(&mut self) -> bool {
        if self.blocked || self.dice.drop_packet() {
            self.dropped += 1;
            false
        } else {
            self.forwarded += 1;
            true
        }
    }
}

/// 돌아가는 중계기. 버리면 멈춘다.
pub struct UdpProxy {
    addr: SocketAddr,
    front: Arc<UdpSocket>,
    state: Arc<Mutex<ProxyState>>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl UdpProxy {
    /// `upstream`으로 넘기는 중계기를 127.0.0.1의 빈 포트에 띄운다.
    pub async fn start(upstream: SocketAddr, loss: f64, seed: u64) -> io::Result<UdpProxy> {
        let front = Arc::new(UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?);
        let addr = front.local_addr()?;
        let state = Arc::new(Mutex::new(ProxyState {
            dice: Dice::new(seed, loss),
            blocked: false,
            drop_state: false,
            forwarded: 0,
            dropped: 0,
            last_hello: None,
            last_state: None,
            stashed: None,
            byes: (0, 0),
            rejects: (0, 0),
            last_bye: None,
            latest_front: None,
            sticky: false,
            last_back: None,
            drop_up_ident: false,
            last_up_ident: None,
            last_up_report: None,
            dropped_up_idents: 0,
            drop_down_ident: false,
            held_down_idents: Vec::new(),
            first_up_ident_id: None,
            ack_of_first_up_ident: None,
            dropped_down_idents: 0,
            first_down_ident: None,
        }));
        let tasks: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let main = {
            let front = front.clone();
            let state = state.clone();
            let tasks = tasks.clone();
            tokio::spawn(async move {
                let mut backs: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();
                let mut buf = [0u8; 2048];
                loop {
                    let Ok((n, from)) = front.recv_from(&mut buf).await else {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                        continue;
                    };
                    let reuse = {
                        let state = lock(&state);
                        if state.sticky && !backs.contains_key(&from) {
                            state.last_back.clone()
                        } else {
                            None
                        }
                    };
                    if let Some(back) = reuse {
                        // 같은 주소·포트로 다시 붙은 것처럼: 뒤쪽 소켓을 그대로 쓰고 답은 새 받는 쪽으로 보낸다.
                        backs.insert(from, back);
                        lock(&state).latest_front = Some(from);
                    }
                    let back = match backs.get(&from) {
                        Some(back) => back.clone(),
                        None => {
                            let Ok(back) =
                                UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await
                            else {
                                continue;
                            };
                            if back.connect(upstream).await.is_err() {
                                continue;
                            }
                            let back = Arc::new(back);
                            backs.insert(from, back.clone());
                            {
                                let mut state = lock(&state);
                                state.latest_front = Some(from);
                                state.last_back = Some(back.clone());
                            }
                            let reply = {
                                let back = back.clone();
                                let front = front.clone();
                                let state = state.clone();
                                tokio::spawn(async move {
                                    let mut buf = [0u8; 2048];
                                    loop {
                                        let Ok(n) = back.recv(&mut buf).await else {
                                            tokio::time::sleep(Duration::from_millis(2)).await;
                                            continue;
                                        };
                                        let carries_state =
                                            buf[..n].windows(4).any(|w| w == b"TBst");
                                        let bye = buf[..n].windows(4).any(|w| w == b"TBby");
                                        let reject = buf[..n].windows(4).any(|w| w == b"TBrj");
                                        let down_ident = buf[..n].windows(4).any(|w| w == b"TBid");
                                        let pass = {
                                            let mut state = lock(&state);
                                            let pass = if state.drop_state && carries_state {
                                                state.dropped += 1;
                                                false
                                            } else if state.drop_down_ident && down_ident {
                                                state.dropped_down_idents += 1;
                                                state.held_down_idents.push(buf[..n].to_vec());
                                                false
                                            } else {
                                                state.pass()
                                            };
                                            if pass
                                                && down_ident
                                                && state.first_down_ident.is_none()
                                            {
                                                state.first_down_ident = Some(buf[..n].to_vec());
                                            }
                                            if pass && state.ack_of_first_up_ident.is_none() {
                                                let first = state.first_up_ident_id;
                                                let acks_first = atem_proto::Header::parse(
                                                    &buf[..n],
                                                )
                                                .is_ok_and(|h| {
                                                    h.has(atem_proto::flag::ACK)
                                                        && n == atem_proto::HEADER_LEN
                                                        && Some(h.acked_id) == first
                                                });
                                                if acks_first {
                                                    state.ack_of_first_up_ident =
                                                        Some(buf[..n].to_vec());
                                                }
                                            }
                                            let count = |c: &mut (u64, u64)| {
                                                if pass {
                                                    c.0 += 1;
                                                } else {
                                                    c.1 += 1;
                                                }
                                            };
                                            if bye {
                                                count(&mut state.byes);
                                                state.last_bye = Some(buf[..n].to_vec());
                                            }
                                            if reject {
                                                count(&mut state.rejects);
                                            }
                                            pass
                                        };
                                        if pass {
                                            let to = {
                                                let state = lock(&state);
                                                if state.sticky {
                                                    state.latest_front.unwrap_or(from)
                                                } else {
                                                    from
                                                }
                                            };
                                            {
                                                let mut state = lock(&state);
                                                let copy = Some((to, buf[..n].to_vec()));
                                                let hello = atem_proto::Header::parse(&buf[..n])
                                                    .is_ok_and(|h| h.has(atem_proto::flag::HELLO));
                                                if hello {
                                                    state.last_hello = copy;
                                                } else if carries_state {
                                                    state.last_state = copy;
                                                }
                                            }
                                            let _ = front.send_to(&buf[..n], to).await;
                                        }
                                    }
                                })
                            };
                            lock(&tasks).push(reply);
                            back
                        }
                    };
                    let ident = buf[..n].windows(4).any(|w| w == b"TBid");
                    let report = buf[..n].windows(4).any(|w| w == b"TBrp");
                    let pass = {
                        let mut state = lock(&state);
                        if ident && state.drop_up_ident {
                            state.dropped_up_idents += 1;
                            false
                        } else {
                            let pass = state.pass();
                            if pass && ident {
                                state.last_up_ident = Some(buf[..n].to_vec());
                                if state.first_up_ident_id.is_none() {
                                    state.first_up_ident_id = atem_proto::Header::parse(&buf[..n])
                                        .ok()
                                        .map(|h| h.packet_id);
                                }
                            }
                            if pass && report {
                                state.last_up_report = Some(buf[..n].to_vec());
                            }
                            pass
                        }
                    };
                    if pass {
                        let _ = back.send(&buf[..n]).await;
                    }
                }
            })
        };
        lock(&tasks).push(main);
        Ok(UdpProxy {
            addr,
            front,
            state,
            tasks,
        })
    }

    /// 켜면 보내는 쪽에서 오는 식별(`TBid`) 패킷을 붙잡아 둔다(받는 쪽은 식별 대기에 머문다).
    pub fn set_drop_down_ident(&self, drop: bool) {
        lock(&self.state).drop_down_ident = drop;
    }

    /// 붙잡기를 끄고, 붙잡아 둔 보내는 쪽 식별 패킷을 가장 최근 받는 쪽 주소로 늦게 넘긴다. 넘긴 수.
    pub async fn release_down_idents(&self) -> usize {
        let (held, to) = {
            let mut state = lock(&self.state);
            state.drop_down_ident = false;
            (
                std::mem::take(&mut state.held_down_idents),
                state.latest_front,
            )
        };
        let Some(to) = to else { return 0 };
        let mut sent = 0;
        for packet in held {
            if self.front.send_to(&packet, to).await.is_ok() {
                sent += 1;
            }
        }
        sent
    }

    /// 붙잡은(넘기지 않은) 보내는 쪽 식별 패킷 수.
    pub fn dropped_down_idents(&self) -> u64 {
        lock(&self.state).dropped_down_idents
    }

    /// 넘긴 첫 보내는 쪽 식별 사본을 꺼낸다(다음 식별을 새로 보관한다).
    pub fn take_first_down_ident(&self) -> Option<Vec<u8>> {
        lock(&self.state).first_down_ident.take()
    }

    /// 보내는 쪽 패킷 사본을 가장 최근 받는 쪽 주소로 넣는다(옛 자리의 늦은 사본 흉내).
    pub async fn replay_down_to_latest(&self, packet: &[u8]) -> bool {
        let to = lock(&self.state).latest_front;
        match to {
            Some(to) => self.front.send_to(packet, to).await.is_ok(),
            None => false,
        }
    }

    /// 앞쪽 주소(받는 쪽이 붙을 주소).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 양방향 유실 확률을 바꾼다.
    pub fn set_loss(&self, loss: f64) {
        lock(&self.state).dice.set_loss(loss);
    }

    /// 켜면 모든 패킷을 버린다(링크 끊김).
    pub fn set_blocked(&self, blocked: bool) {
        lock(&self.state).blocked = blocked;
    }

    /// 켜면 보내는 쪽의 상태 패킷만 버린다(Ack·보고 확인은 오간다).
    pub fn set_drop_state(&self, drop: bool) {
        lock(&self.state).drop_state = drop;
    }

    /// 뒤쪽이 마지막으로 보낸 Hello 수락을 한 번 더 받는 쪽에 보낸다(UDP 중복·늦은 도착 흉내). 보낸 적이
    /// 없으면 `false`.
    pub async fn replay_hello(&self) -> bool {
        let copy = lock(&self.state).last_hello.clone();
        match copy {
            Some((to, bytes)) => self.front.send_to(&bytes, to).await.is_ok(),
            None => false,
        }
    }

    /// 지금까지 넘긴 마지막 상태 패킷 사본을 따로 보관한다(이후 상태가 바뀌어도 이 사본은 그대로다).
    /// 보관할 사본이 없으면 `false`.
    pub fn stash_state(&self) -> bool {
        let mut state = lock(&self.state);
        state.stashed = state.last_state.clone();
        state.stashed.is_some()
    }

    /// 보관한 옛 상태 사본을 받는 쪽에 보낸다(새 상태 뒤에 늦게 도착한 옛 상태: 순번 역전). 없으면 `false`.
    pub async fn replay_stashed(&self) -> bool {
        let copy = lock(&self.state).stashed.clone();
        match copy {
            Some((to, bytes)) => self.front.send_to(&bytes, to).await.is_ok(),
            None => false,
        }
    }

    /// 켜면 받는 쪽이 새 소켓으로 다시 붙어도 같은 뒤쪽 소켓을 쓴다(보내는 쪽에는 같은 주소·포트 재접속으로 보인다).
    pub fn set_sticky(&self, sticky: bool) {
        lock(&self.state).sticky = sticky;
    }

    /// 켜면 받는 쪽에서 오는 식별(`TBid`) 패킷을 버린다.
    pub fn set_drop_up_ident(&self, drop: bool) {
        lock(&self.state).drop_up_ident = drop;
    }

    /// 버린 받는 쪽 식별 패킷 수.
    pub fn dropped_up_idents(&self) -> u64 {
        lock(&self.state).dropped_up_idents
    }

    /// 지금까지 넘긴 받는 쪽 식별(`TBid`)·보고(`TBrp`)의 마지막 사본을 보관한다(옛 세션 사본).
    pub fn stash_up(&self) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        let state = lock(&self.state);
        (state.last_up_ident.clone(), state.last_up_report.clone())
    }

    /// 받는 쪽 첫 식별 패킷을 확인한 보내는 쪽 표준 Ack 사본을 꺼낸다(다음 식별부터 새로 기록한다).
    pub fn take_ack_of_first_up_ident(&self) -> Option<Vec<u8>> {
        let mut state = lock(&self.state);
        state.first_up_ident_id = None;
        state.ack_of_first_up_ident.take()
    }

    /// 보관해 둔 받는 쪽 패킷 사본을 지금 뒤쪽 소켓으로 보내는 쪽에 넣는다(같은 주소·포트에 늦게 도착한 사본).
    pub async fn replay_up(&self, packet: &[u8]) -> bool {
        let back = lock(&self.state).last_back.clone();
        match back {
            Some(back) => back.send(packet).await.is_ok(),
            None => false,
        }
    }

    /// 보관한 상태 사본([`UdpProxy::stash_state`])을 가장 최근에 새로 붙은 받는 쪽으로 보낸다(옛 실행의 상태 사본이
    /// 새 연결에 늦게 도착한 것처럼).
    pub async fn replay_stashed_to_latest(&self) -> bool {
        let (copy, to) = {
            let state = lock(&self.state);
            (state.stashed.clone(), state.latest_front)
        };
        match (copy, to) {
            (Some((_, bytes)), Some(to)) => self.front.send_to(&bytes, to).await.is_ok(),
            _ => false,
        }
    }

    /// 마지막으로 본 끊음(`TBby`) 사본을 가장 최근에 새로 붙은 받는 쪽 주소로 보낸다(옛 세션의 통지가 새
    /// 연결에 늦게 도착한 것처럼). 보낸 곳을 돌려준다.
    pub async fn replay_bye_to_latest(&self) -> Option<SocketAddr> {
        let (copy, to) = {
            let state = lock(&self.state);
            (state.last_bye.clone(), state.latest_front)
        };
        let (copy, to) = (copy?, to?);
        self.front.send_to(&copy, to).await.ok()?;
        Some(to)
    }

    /// 뒤쪽에서 온 끊음(`TBby`) 패킷 수: (넘김, 버림).
    pub fn bye_counts(&self) -> (u64, u64) {
        lock(&self.state).byes
    }

    /// 뒤쪽에서 온 거절(`TBrj`) 패킷 수: (넘김, 버림).
    pub fn reject_counts(&self) -> (u64, u64) {
        lock(&self.state).rejects
    }

    /// (넘긴 패킷 수, 버린 패킷 수).
    pub fn counts(&self) -> (u64, u64) {
        let state = lock(&self.state);
        (state.forwarded, state.dropped)
    }
}

impl Drop for UdpProxy {
    fn drop(&mut self) {
        for task in lock(&self.tasks).iter() {
            task.abort();
        }
    }
}
