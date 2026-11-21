//! 표준 Hello에만 답하는 UDP 서비스 흉내(ATEM 방식만 아는 프로그램이 다른 포트에 떠 있는 경우).
//!
//! 어떤 Hello(20바이트)에도 표준 Hello 수락으로 답하고, Hello Ack가 오면 ATEM처럼 명령 없는
//! AckRequest를 주기적으로 보낸다. 받은 패킷을 모두 기록해, TallyBridge가 밝히지 않은 상대에게
//! `TB` 명령을 보내지 않는지 확인하는 데 쓴다.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use atem_proto::{flag, hello, Header};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

use crate::lock;

/// 돌아가는 서비스.
pub struct HelloOnlyService {
    addr: SocketAddr,
    received: Arc<Mutex<Vec<Vec<u8>>>>,
    task: JoinHandle<()>,
}

impl HelloOnlyService {
    /// 루프백 빈 포트에 띄운다.
    pub async fn start() -> io::Result<HelloOnlyService> {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = socket.local_addr()?;
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = received.clone();
        let task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            let mut peer: Option<(SocketAddr, u16)> = None;
            let mut id: u16 = 0;
            let mut tick = tokio::time::interval(Duration::from_millis(300));
            loop {
                tokio::select! {
                    got = socket.recv_from(&mut buf) => {
                        let Ok((n, from)) = got else { continue };
                        let data = buf[..n].to_vec();
                        {
                            let mut log = lock(&log);
                            if log.len() < 4096 {
                                log.push(data.clone());
                            }
                        }
                        let Ok(header) = Header::parse(&data) else { continue };
                        if header.has(flag::HELLO) {
                            let reply = atem_proto::hello_response(header.session, hello::ACCEPT);
                            let _ = socket.send_to(&reply, from).await;
                        } else {
                            peer = Some((from, 0x8123));
                        }
                    }
                    _ = tick.tick() => {
                        // ATEM처럼 명령 없는 AckRequest(keepalive)를 보낸다.
                        if let Some((to, session)) = peer {
                            id = atem_proto::next_server_id(id);
                            let ping = atem_proto::ack_request_empty(session, id);
                            let _ = socket.send_to(&ping, to).await;
                        }
                    }
                }
            }
        });
        Ok(HelloOnlyService {
            addr,
            received,
            task,
        })
    }

    /// 서비스 주소.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 받은 패킷 전체.
    pub fn received(&self) -> Vec<Vec<u8>> {
        lock(&self.received).clone()
    }

    /// 받은 명령 이름(명령이 실린 패킷만).
    pub fn commands(&self) -> Vec<String> {
        self.received()
            .iter()
            .filter(|p| p.len() > atem_proto::HEADER_LEN)
            .filter(|p| Header::parse(p).is_ok_and(|h| !h.has(flag::HELLO)))
            .flat_map(|p| {
                atem_proto::commands(&p[atem_proto::HEADER_LEN..])
                    .map(|c| String::from_utf8_lossy(&c.name).into_owned())
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

impl Drop for HelloOnlyService {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 패킷이 Hello(20바이트)이거나 명령 없는 12바이트 헤더인지(어느 쪽도 `TB` 명령이 아니다).
pub fn carries_no_command(packet: &[u8]) -> bool {
    let hello = packet.len() == atem_proto::HELLO_LEN
        && Header::parse(packet).is_ok_and(|h| h.has(flag::HELLO));
    hello || packet.len() == atem_proto::HEADER_LEN
}
