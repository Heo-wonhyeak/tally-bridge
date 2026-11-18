//! 탈리 와이파이 신호 세기(dBm) 주기 읽기.
//!
//! 탈리 펌웨어는 신호 세기를 설정 페이지의 상태표에만 보여 준다. 그래서 접속한 탈리의 설정
//! 페이지를 주기적으로 한 번씩 GET해서 읽는다(읽기만 한다).
//!
//! 탈리는 페이지를 만드는 동안 탈리 표시 처리가 잠깐 멈출 수 있으므로 부담을 줄인다.
//! - 한 번에 한 대씩, 탈리 사이에 간격을 두고 읽는다.
//! - **지금 송출(Program) 중인 탈리는 건너뛴다.** 다음 바퀴에 송출이 아니면 그때 읽는다.
//! - 주기는 기본 60초이고 설정에서 바꾸거나 끌 수 있다.
//! - 중계 경로(ATEM 수신 → 탈리 송신)와는 다른 태스크라 읽기가 느려도 중계는 밀리지 않는다.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tracing::debug;

use crate::mixer::Mixer;
use crate::probe;
use crate::tally_server::ServerShared;
use crate::util::lock;

/// 신호 세기 읽기 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reading {
    pub dbm: i32,
    pub at: Instant,
}

/// 탈리 IP별 마지막 읽기.
#[derive(Debug, Default)]
pub(crate) struct SignalShared {
    pub inner: Mutex<HashMap<Ipv4Addr, Reading>>,
}

/// 읽기 태스크가 쓰는 것들.
#[derive(Clone)]
pub(crate) struct SignalCtx {
    pub shared: Arc<SignalShared>,
    pub server: Arc<ServerShared>,
    pub mixer: Arc<Mixer>,
    /// 읽는 주기(초). 0이면 끈다.
    pub interval_rx: watch::Receiver<u32>,
    /// 탈리 설정 페이지 포트.
    pub port: u16,
    /// 시작한 뒤 첫 바퀴까지 기다리는 시간(탈리가 붙을 시간을 준다).
    pub first_delay: Duration,
    /// 탈리 사이 간격.
    pub gap: Duration,
    /// 페이지 하나를 읽는 제한 시간.
    pub timeout: Duration,
    /// 탈리 요청 잠금(장소 이동과 함께 쓴다).
    pub locks: crate::probe::TallyLocks,
}

/// 이 번호의 탈리가 지금 송출(Program) 중인지.
fn on_air(mixer: &Mixer, tally_no: Option<u8>) -> bool {
    let frame = mixer.frame();
    tally_no
        .and_then(|no| usize::from(no).checked_sub(1))
        .and_then(|index| frame.get(index).copied())
        .is_some_and(|flags| flags & 1 != 0)
}

/// 접속 중인 탈리를 한 바퀴 읽는다. 주기가 바뀌면 도중에 멈춘다.
async fn round(ctx: &SignalCtx) {
    let targets: Vec<(Ipv4Addr, Option<u8>)> = lock(&ctx.server.inner)
        .devices
        .iter()
        .filter(|device| device.active_sessions > 0)
        .map(|device| (device.ip, device.tally_no))
        .collect();
    for (index, (ip, tally_no)) in targets.iter().copied().enumerate() {
        if ctx.interval_rx.has_changed().unwrap_or(true) {
            return;
        }
        if index > 0 {
            tokio::time::sleep(ctx.gap).await;
        }
        if on_air(&ctx.mixer, tally_no) {
            debug!(%ip, "송출 중인 탈리라 신호 세기 읽기를 건너뜀");
            continue;
        }
        let Some(result) = probe::probe_tally(&ctx.locks, ip, ctx.port, ctx.timeout).await else {
            debug!(%ip, "다른 요청이 탈리를 쓰고 있어 이번 신호 세기 읽기를 건너뜀");
            continue;
        };
        if let Some(dbm) = result.signal_dbm {
            lock(&ctx.shared.inner).insert(
                ip,
                Reading {
                    dbm,
                    at: Instant::now(),
                },
            );
        } else {
            debug!(%ip, "신호 세기를 읽지 못함");
        }
    }
    // 더는 접속해 있지 않은 탈리의 기록은 지운다.
    let alive: Vec<Ipv4Addr> = targets.iter().map(|(ip, _)| *ip).collect();
    lock(&ctx.shared.inner).retain(|ip, _| alive.contains(ip));
}

pub(crate) async fn run(mut ctx: SignalCtx) {
    let mut first = true;
    loop {
        let seconds = *ctx.interval_rx.borrow_and_update();
        if seconds == 0 {
            // 꺼 둔 동안에는 옛 값을 보여 주지 않는다.
            lock(&ctx.shared.inner).clear();
            if ctx.interval_rx.changed().await.is_err() {
                return;
            }
            first = true;
            continue;
        }
        let wait = if first {
            ctx.first_delay
        } else {
            Duration::from_secs(u64::from(seconds))
        };
        first = false;
        tokio::select! {
            changed = ctx.interval_rx.changed() => {
                if changed.is_err() {
                    return;
                }
                continue;
            }
            _ = tokio::time::sleep(wait) => {}
        }
        round(&ctx).await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::model::{Mode, ServerState};
    use crate::tally_server::{BindSpec, DeviceRow};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::broadcast;

    const PAGE: &str = "<html><tr><td>Signal strength:</td><td>-67 dBm</td></tr><input name=\"tNo\"value=\"2\"/></html>";

    /// 요청 수를 세는 가짜 탈리 페이지 서버.
    async fn page_server() -> (u16, Arc<Mutex<u32>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(Mutex::new(0u32));
        let counter = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                *counter.lock().unwrap() += 1;
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{PAGE}",
                    PAGE.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        (port, hits)
    }

    fn context(port: u16, tally_no: Option<u8>) -> (SignalCtx, watch::Sender<u32>) {
        let (events, _) = broadcast::channel(8);
        let (mixer, _frame_rx) = Mixer::new(Mode::Tlin, events);
        let server = Arc::new(ServerShared::new(BindSpec {
            ip: Ipv4Addr::UNSPECIFIED,
            port: 9910,
            generation: 0,
        }));
        {
            let mut inner = lock(&server.inner);
            inner.socket = ServerState::Listening;
            inner.devices = vec![
                DeviceRow {
                    ip: Ipv4Addr::LOCALHOST,
                    tally_no,
                    active_sessions: 1,
                    connects: 1,
                    disconnects: 0,
                    last_recv: Some(Instant::now()),
                },
                // 접속이 끊긴 장치는 읽지 않는다.
                DeviceRow {
                    ip: Ipv4Addr::new(127, 0, 0, 9),
                    tally_no: Some(9),
                    active_sessions: 0,
                    connects: 1,
                    disconnects: 1,
                    last_recv: None,
                },
            ];
        }
        let (interval_tx, interval_rx) = watch::channel(1);
        (
            SignalCtx {
                shared: Arc::new(SignalShared::default()),
                server,
                mixer,
                interval_rx,
                port,
                first_delay: Duration::from_millis(10),
                gap: Duration::from_millis(1),
                timeout: Duration::from_secs(2),
                locks: crate::probe::TallyLocks::new(),
            },
            interval_tx,
        )
    }

    #[tokio::test]
    async fn reads_signal_of_connected_tallies() {
        let (port, hits) = page_server().await;
        let (ctx, _interval) = context(port, Some(2));
        round(&ctx).await;
        let readings = lock(&ctx.shared.inner).clone();
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[&Ipv4Addr::LOCALHOST].dbm, -67);
        assert_eq!(*hits.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn skips_tally_that_is_on_air() {
        let (port, hits) = page_server().await;
        let (ctx, _interval) = context(port, Some(2));
        // 입력 2가 송출 중이면 2번 탈리가 켜진다(항등 매핑, tlin).
        ctx.mixer.update_upstream(|up| {
            up.ready = true;
            up.tlin = vec![0, 1, 0, 0];
        });
        assert!(on_air(&ctx.mixer, Some(2)));
        assert!(!on_air(&ctx.mixer, Some(1)));
        assert!(!on_air(&ctx.mixer, None));
        round(&ctx).await;
        assert!(lock(&ctx.shared.inner).is_empty());
        assert_eq!(*hits.lock().unwrap(), 0, "송출 중인 탈리에 요청이 갔다");
    }

    #[tokio::test]
    async fn turning_it_off_clears_readings_and_stops_requests() {
        let (port, hits) = page_server().await;
        let (ctx, interval) = context(port, Some(2));
        let shared = ctx.shared.clone();
        let task = tokio::spawn(run(ctx));
        // 첫 바퀴가 돌 때까지 기다린다.
        for _ in 0..200 {
            if !lock(&shared.inner).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(lock(&shared.inner)[&Ipv4Addr::LOCALHOST].dbm, -67);

        interval.send(0).unwrap();
        for _ in 0..200 {
            if lock(&shared.inner).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(lock(&shared.inner).is_empty());
        let seen = *hits.lock().unwrap();
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!(*hits.lock().unwrap(), seen, "꺼 둔 동안 요청이 나갔다");
        task.abort();
    }
}
