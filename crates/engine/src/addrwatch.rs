//! 주소 감시: 탈리가 쓰기로 한 주소를 탈리가 아닌 기기가 쓰고 있는지 주기적으로 확인한다.
//!
//! 감시할 주소 목록은 화면 쪽(장소 프로필)에서 준다. 한 바퀴에 주소마다 다음을 한다.
//!
//! 1. 지금 접속해 있는 탈리의 주소, 이 PC의 주소는 건너뛴다(정상).
//! 2. [`crate::netprobe`]로 핑을 보낸다. 응답이 없으면 비어 있는 것으로 본다.
//! 3. 응답이 있으면 탈리의 설정 페이지를 한 번 읽어 본다. 탈리 페이지가 나오면 "아직 이 PC에
//!    접속하지 않은 탈리"이므로 충돌이 아니다(재시작 중이거나 다른 중계 PC를 보고 있다).
//! 4. 탈리가 아니면 충돌이다. 스냅샷과 이벤트로 알린다.
//!
//! 핑·ARP 명령이 실패해 확인하지 못한 주소는 충돌로도 정상으로도 보지 않고, "확인 못 함" 목록으로
//! 스냅샷에 따로 알린다(화면이 "충돌 없음"으로 오해하지 않게).
//!
//! 중계 경로와는 다른 태스크이고, 주소 하나씩 차례로 확인한다. 한계는 `netprobe`와 같다
//! (꺼진 기기·핑을 막은 기기는 못 찾는다).

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{broadcast, watch};
use tracing::{info, warn};

use crate::model::{AddressConflict, Event};
use crate::netwatch::NetShared;
use crate::probe;
use crate::tally_server::ServerShared;
use crate::util::{lock, unix_ms_now};

/// 감시할 수 있는 주소 수의 상한(탈리 슬롯 수의 두 배면 충분하다).
pub const MAX_WATCHED: usize = 80;

/// 주소 하나를 확인하는 함수.
pub(crate) type Checker = crate::netprobe::AddressChecker;

/// 충돌 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConflictRow {
    pub ip: Ipv4Addr,
    pub mac: Option<String>,
    pub since: Instant,
}

#[derive(Debug, Default)]
pub(crate) struct WatchInner {
    pub watching: usize,
    pub conflicts: Vec<ConflictRow>,
    pub last_run: Option<Instant>,
    /// 마지막 바퀴에서 확인하지 못한 주소와 이유 하나.
    pub unchecked: Vec<Ipv4Addr>,
    pub unchecked_reason: Option<String>,
}

/// 한 바퀴의 결과.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RoundResult {
    /// 충돌(주소, 기기 번호).
    pub conflicts: Vec<(Ipv4Addr, Option<String>)>,
    /// 확인하지 못한 주소.
    pub unchecked: Vec<Ipv4Addr>,
    /// 확인하지 못한 이유 하나.
    pub unchecked_reason: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct WatchShared {
    pub inner: Mutex<WatchInner>,
}

/// 감시에서 건너뛸 주소(두 대 연동 상대 PC)를 돌려주는 함수.
pub(crate) type SkipFn = Arc<dyn Fn() -> Vec<Ipv4Addr> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct WatchCtx {
    /// 두 대 연동 상대 PC 주소. 탈리가 아니므로 핑·탈리 페이지 확인을 하지 않는다.
    pub skip: SkipFn,
    pub shared: Arc<WatchShared>,
    pub server: Arc<ServerShared>,
    pub net: Arc<NetShared>,
    /// 감시할 주소 목록.
    pub list_rx: watch::Receiver<Arc<Vec<Ipv4Addr>>>,
    pub events: broadcast::Sender<Event>,
    /// 한 바퀴 사이 간격.
    pub interval: Duration,
    /// 목록을 받은 뒤 첫 바퀴까지 기다리는 시간.
    pub first_delay: Duration,
    /// 탈리 설정 페이지 포트(응답한 기기가 탈리인지 가릴 때 쓴다). `None`이면 가리지 않는다.
    pub probe_port: Option<u16>,
    pub checker: Checker,
    /// 탈리 요청 잠금(장소 이동과 함께 쓴다).
    pub locks: probe::TallyLocks,
}

/// 목록을 한 바퀴 확인한다. 목록이 바뀌면 도중에 멈추고 `None`을 돌려준다.
async fn round(ctx: &WatchCtx, addresses: &[Ipv4Addr]) -> Option<RoundResult> {
    let mut result = RoundResult::default();
    for &ip in addresses {
        if ctx.list_rx.has_changed().unwrap_or(true) {
            return None;
        }
        let is_tally = lock(&ctx.server.inner)
            .devices
            .iter()
            .any(|device| device.ip == ip && device.active_sessions > 0);
        let is_local = lock(&ctx.net.inner).addrs.iter().any(|addr| addr.ip == ip);
        // 연동 상대는 한 바퀴 도는 사이에도 붙을 수 있으니 주소마다 지금 목록을 본다.
        if is_tally || is_local || (ctx.skip)().contains(&ip) {
            continue;
        }
        let presence = (ctx.checker)(ip).await;
        if let Some(reason) = presence.unknown_reason() {
            // 확인하지 못했다. 충돌도 정상도 아니다. "확인 못 함"으로 따로 알린다.
            warn!(%ip, reason, "주소 감시: 주소를 확인하지 못함");
            result.unchecked.push(ip);
            result
                .unchecked_reason
                .get_or_insert_with(|| reason.to_string());
            continue;
        }
        if !presence.replied() {
            continue;
        }
        if (ctx.skip)().contains(&ip) {
            // 핑을 기다리는 사이에 연동 상대로 붙었다. 탈리 페이지를 읽으러 가지 않는다.
            continue;
        }
        if let Some(port) = ctx.probe_port {
            // 탈리 페이지가 나오면 아직 접속하지 않은 탈리다. 충돌로 보지 않는다.
            // 잠금을 기다리는 동안(최대 25초) 연동 상대로 붙을 수 있으니, 잠금을 얻은 뒤 요청 직전에 다시 본다.
            let skip = ctx.skip.clone();
            let still_wanted = move || !skip().contains(&ip);
            match probe::probe_tally_guarded(
                &ctx.locks,
                ip,
                port,
                Duration::from_secs(2),
                still_wanted,
            )
            .await
            {
                probe::GuardedProbe::Done(page) if page.tally_no.is_some() => continue,
                probe::GuardedProbe::Done(_) => {}
                probe::GuardedProbe::Skipped => continue,
                // 다른 요청(장소 이동)이 그 주소를 쓰는 중이다. 이번 바퀴에서는 판단하지 않는다.
                probe::GuardedProbe::Busy => {
                    result.unchecked.push(ip);
                    result.unchecked_reason.get_or_insert_with(|| {
                        "다른 작업이 그 탈리를 쓰고 있어 확인하지 못했습니다".to_string()
                    });
                    continue;
                }
            }
        }
        // 확인하는 사이에 탈리로 접속했거나 연동 상대로 붙었을 수 있다.
        let joined = lock(&ctx.server.inner)
            .devices
            .iter()
            .any(|device| device.ip == ip && device.active_sessions > 0);
        if !joined && !(ctx.skip)().contains(&ip) {
            result
                .conflicts
                .push((ip, presence.mac().map(str::to_string)));
        }
    }
    Some(result)
}

/// 지금의 충돌 목록을 공개 자료형으로 바꾼다.
pub(crate) fn views(shared: &WatchShared) -> Vec<AddressConflict> {
    let now_unix = unix_ms_now();
    lock(&shared.inner)
        .conflicts
        .iter()
        .map(|row| AddressConflict {
            ip: row.ip,
            mac: row.mac.clone(),
            since_unix_ms: now_unix
                .saturating_sub(u64::try_from(row.since.elapsed().as_millis()).unwrap_or(u64::MAX)),
        })
        .collect()
}

/// 한 바퀴 결과를 반영한다. 충돌 목록이 바뀌었으면 `true`.
fn apply(shared: &WatchShared, watching: usize, round: RoundResult) -> bool {
    let RoundResult {
        conflicts: found,
        unchecked,
        unchecked_reason,
    } = round;
    let now = Instant::now();
    let mut inner = lock(&shared.inner);
    inner.unchecked = unchecked;
    inner.unchecked_reason = unchecked_reason;
    let next: Vec<ConflictRow> = found
        .into_iter()
        .map(|(ip, mac)| {
            // 이어지는 충돌은 처음 본 시각을 유지한다.
            let since = inner
                .conflicts
                .iter()
                .find(|old| old.ip == ip)
                .map_or(now, |old| old.since);
            ConflictRow { ip, mac, since }
        })
        .collect();
    let changed = next.len() != inner.conflicts.len()
        || next
            .iter()
            .zip(&inner.conflicts)
            .any(|(a, b)| a.ip != b.ip || a.mac != b.mac);
    inner.conflicts = next;
    inner.watching = watching;
    inner.last_run = Some(now);
    changed
}

pub(crate) async fn run(mut ctx: WatchCtx) {
    let mut first = true;
    loop {
        let addresses = ctx.list_rx.borrow_and_update().clone();
        if addresses.is_empty() {
            let had = {
                let mut inner = lock(&ctx.shared.inner);
                let had = !inner.conflicts.is_empty();
                *inner = WatchInner::default();
                had
            };
            if had {
                let _ = ctx.events.send(Event::AddressConflictsChanged {
                    conflicts: Vec::new(),
                });
            }
            if ctx.list_rx.changed().await.is_err() {
                return;
            }
            first = true;
            continue;
        }
        lock(&ctx.shared.inner).watching = addresses.len();
        let wait = if first { ctx.first_delay } else { ctx.interval };
        first = false;
        tokio::select! {
            changed = ctx.list_rx.changed() => {
                if changed.is_err() {
                    return;
                }
                first = true;
                continue;
            }
            _ = tokio::time::sleep(wait) => {}
        }
        let Some(found) = round(&ctx, &addresses).await else {
            first = true;
            continue;
        };
        for (ip, mac) in &found.conflicts {
            warn!(%ip, mac = mac.as_deref().unwrap_or("-"), "탈리 주소를 다른 기기가 쓰고 있음");
        }
        if apply(&ctx.shared, addresses.len(), found) {
            let conflicts = views(&ctx.shared);
            if conflicts.is_empty() {
                info!("탈리 주소 충돌이 없어짐");
            }
            let _ = ctx
                .events
                .send(Event::AddressConflictsChanged { conflicts });
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::model::{LocalAddr, ServerState};
    use crate::netprobe::Presence;
    use crate::tally_server::{BindSpec, DeviceRow};
    use std::collections::HashMap;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    /// 정해 둔 답을 돌려주고 확인한 주소를 기록하는 가짜 확인 함수.
    fn fake_checker(answers: HashMap<Ipv4Addr, Presence>) -> (Checker, Arc<Mutex<Vec<Ipv4Addr>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let checker: Checker = Arc::new(move |ip| {
            log.lock().unwrap().push(ip);
            let answer = answers.get(&ip).cloned().unwrap_or(Presence::Free);
            Box::pin(async move { answer })
        });
        (checker, asked)
    }

    struct Rig {
        ctx: WatchCtx,
        list: watch::Sender<Arc<Vec<Ipv4Addr>>>,
        events: broadcast::Receiver<Event>,
        asked: Arc<Mutex<Vec<Ipv4Addr>>>,
    }

    fn rig(answers: HashMap<Ipv4Addr, Presence>, addresses: Vec<Ipv4Addr>) -> Rig {
        let (checker, asked) = fake_checker(answers);
        let server = Arc::new(ServerShared::new(BindSpec {
            ip: Ipv4Addr::UNSPECIFIED,
            port: 9910,
            generation: 0,
        }));
        {
            let mut inner = lock(&server.inner);
            inner.socket = ServerState::Listening;
            inner.devices = vec![DeviceRow {
                number: crate::tally_server::NumberState::known(1),
                active_sessions: 1,
                connects: 1,
                last_recv: Some(Instant::now()),
                ..DeviceRow::new(ip("192.168.10.51"))
            }];
        }
        let net = Arc::new(NetShared::default());
        lock(&net.inner).addrs = vec![LocalAddr {
            name: "en0".into(),
            ip: ip("192.168.10.20"),
            prefix_len: 24,
            link_local: false,
        }];
        let (list, list_rx) = watch::channel(Arc::new(addresses));
        let (events_tx, events) = broadcast::channel(16);
        Rig {
            ctx: WatchCtx {
                skip: Arc::new(Vec::new),
                shared: Arc::new(WatchShared::default()),
                server,
                net,
                list_rx,
                events: events_tx,
                interval: Duration::from_millis(30),
                first_delay: Duration::from_millis(5),
                probe_port: None,
                checker,
                locks: probe::TallyLocks::new(),
            },
            list,
            events,
            asked,
        }
    }

    fn replied(mac: &str) -> Presence {
        Presence::Replied {
            mac: Some(mac.to_string()),
        }
    }

    #[tokio::test]
    async fn reports_non_tally_device_on_a_tally_address() {
        let answers = HashMap::from([
            (ip("192.168.10.51"), replied("aa:aa:aa:aa:aa:01")), // 접속한 탈리(건너뜀)
            (ip("192.168.10.53"), replied("a4:83:e7:2c:10:9f")), // 다른 기기
            (ip("192.168.10.20"), replied("aa:aa:aa:aa:aa:20")), // 이 PC(건너뜀)
            (
                ip("192.168.10.54"),
                Presence::ArpOnly {
                    mac: "aa:aa:aa:aa:aa:54".into(),
                },
            ), // 기록만 있음: 충돌 아님
        ]);
        let addresses = vec![
            ip("192.168.10.51"),
            ip("192.168.10.52"),
            ip("192.168.10.53"),
            ip("192.168.10.54"),
            ip("192.168.10.20"),
        ];
        let r = rig(answers, addresses.clone());
        let found = round(&r.ctx, &addresses).await.unwrap().conflicts;
        assert_eq!(
            found,
            vec![(ip("192.168.10.53"), Some("a4:83:e7:2c:10:9f".to_string()))]
        );
        // 접속한 탈리와 이 PC의 주소에는 핑조차 보내지 않는다.
        let asked = r.asked.lock().unwrap().clone();
        assert_eq!(
            asked,
            vec![
                ip("192.168.10.52"),
                ip("192.168.10.53"),
                ip("192.168.10.54")
            ]
        );
    }

    #[tokio::test]
    async fn link_peer_addresses_are_not_checked() {
        // 두 대 연동 상대 PC(받는 PC·보내는 PC)는 탈리가 아니다. 그 주소가 감시 목록에 있어도
        // 핑·탈리 페이지 확인을 하지 않고 충돌로도 보지 않는다.
        let answers = HashMap::from([
            (ip("100.64.0.9"), replied("aa:aa:aa:aa:aa:09")),
            (ip("192.168.10.53"), replied("a4:83:e7:2c:10:9f")),
        ]);
        let addresses = vec![ip("100.64.0.9"), ip("192.168.10.53")];
        let mut r = rig(answers, addresses.clone());
        r.ctx.skip = Arc::new(|| vec![ip("100.64.0.9")]);
        let found = round(&r.ctx, &addresses).await.unwrap().conflicts;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, ip("192.168.10.53"));
        assert_eq!(*r.asked.lock().unwrap(), vec![ip("192.168.10.53")]);
    }

    #[tokio::test]
    async fn peer_that_links_during_a_round_is_not_checked() {
        // 앞 주소를 확인하는 사이에 뒤 주소의 PC가 연동 상대로 붙었다. 그 PC에는 핑도 보내지 않는다.
        let answers = HashMap::from([
            (ip("192.168.10.53"), replied("a4:83:e7:2c:10:9f")),
            (ip("100.64.0.9"), replied("aa:aa:aa:aa:aa:09")),
        ]);
        let addresses = vec![ip("192.168.10.53"), ip("100.64.0.9")];
        let mut r = rig(answers, addresses.clone());
        let asked = r.asked.clone();
        r.ctx.skip = Arc::new(move || {
            if asked.lock().unwrap().contains(&ip("192.168.10.53")) {
                vec![ip("100.64.0.9")]
            } else {
                Vec::new()
            }
        });
        let found = round(&r.ctx, &addresses).await.unwrap().conflicts;
        assert_eq!(found.len(), 1);
        assert_eq!(*r.asked.lock().unwrap(), vec![ip("192.168.10.53")]);
    }

    #[tokio::test]
    async fn peer_that_links_while_waiting_for_the_tally_lock_gets_no_page_request() {
        // 장소 이동이 그 주소의 잠금을 쥔 동안 기다리다가, 그 사이 연동 상대로 붙은 PC에는 탈리 페이지
        // 요청을 보내지 않는다(잠금을 얻은 뒤 요청 직전에 다시 확인).
        let page = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = page.local_addr().unwrap().port();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        {
            let hits = hits.clone();
            tokio::spawn(async move {
                while let Ok((_stream, _)) = page.accept().await {
                    hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
        let peer = Ipv4Addr::LOCALHOST;
        let answers = HashMap::from([(peer, replied("aa:aa:aa:aa:aa:09"))]);
        let mut r = rig(answers, vec![peer]);
        r.ctx.probe_port = Some(port);
        let linked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let linked = linked.clone();
            r.ctx.skip = Arc::new(move || {
                if linked.load(std::sync::atomic::Ordering::SeqCst) {
                    vec![peer]
                } else {
                    Vec::new()
                }
            });
        }
        let held = r.ctx.locks.lock(peer).await;
        let ctx = r.ctx.clone();
        let round_task = tokio::spawn(async move { round(&ctx, &[peer]).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        // 잠금을 기다리는 사이에 연동 상대로 붙었다.
        linked.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(held);
        let result = round_task.await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "페이지 요청 없음"
        );
        assert!(result.conflicts.is_empty());
        assert!(result.unchecked.is_empty());
    }

    #[tokio::test]
    async fn task_publishes_conflicts_and_clears_them() {
        let answers = HashMap::from([(ip("192.168.10.53"), replied("a4:83:e7:2c:10:9f"))]);
        let mut r = rig(answers, vec![ip("192.168.10.52"), ip("192.168.10.53")]);
        let shared = r.ctx.shared.clone();
        let task = tokio::spawn(run(r.ctx.clone()));

        let event = tokio::time::timeout(Duration::from_secs(2), r.events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::AddressConflictsChanged { conflicts } => {
                assert_eq!(conflicts.len(), 1);
                assert_eq!(conflicts[0].ip, ip("192.168.10.53"));
                assert_eq!(conflicts[0].mac.as_deref(), Some("a4:83:e7:2c:10:9f"));
            }
            other => panic_event(&other),
        }
        {
            let inner = lock(&shared.inner);
            assert_eq!(inner.watching, 2);
            assert!(inner.last_run.is_some());
        }
        // 같은 충돌이 이어지는 동안에는 이벤트를 다시 내지 않는다.
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(r.events.try_recv().is_err());

        // 목록을 비우면 충돌도 지워지고 한 번 알린다.
        r.list.send(Arc::new(Vec::new())).unwrap();
        let event = tokio::time::timeout(Duration::from_secs(2), r.events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            event,
            Event::AddressConflictsChanged {
                conflicts: Vec::new()
            }
        );
        assert!(lock(&shared.inner).conflicts.is_empty());
        task.abort();
    }

    #[allow(clippy::panic)]
    fn panic_event(event: &Event) -> ! {
        panic!("예상하지 못한 이벤트: {event:?}")
    }

    #[tokio::test]
    async fn responder_that_serves_a_tally_page_is_not_a_conflict() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // 루프백에 탈리 설정 페이지를 띄운다(아직 접속하지 않은 탈리 흉내).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf).await;
                let body = "<input name=\"tNo\"value=\"4\"/>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        let answers = HashMap::from([(Ipv4Addr::LOCALHOST, replied("aa:aa:aa:aa:aa:04"))]);
        let mut r = rig(answers, vec![Ipv4Addr::LOCALHOST]);
        r.ctx.probe_port = Some(port);
        let found = round(&r.ctx, &[Ipv4Addr::LOCALHOST])
            .await
            .unwrap()
            .conflicts;
        assert!(
            found.is_empty(),
            "접속하지 않은 탈리를 충돌로 봤다: {found:?}"
        );

        // 탈리 페이지가 없는 기기라면 충돌이다(닫힌 포트).
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        r.ctx.probe_port = Some(closed.local_addr().unwrap().port());
        drop(closed);
        let found = round(&r.ctx, &[Ipv4Addr::LOCALHOST])
            .await
            .unwrap()
            .conflicts;
        assert_eq!(found.len(), 1);
    }

    #[tokio::test]
    async fn address_that_could_not_be_checked_is_neither_conflict_nor_page_request() {
        let unknown = Presence::Unknown {
            reason: "'ping' 명령을 실행하지 못했습니다".into(),
        };
        let answers = HashMap::from([(Ipv4Addr::LOCALHOST, unknown)]);
        let mut r = rig(answers, vec![Ipv4Addr::LOCALHOST]);
        // 페이지 확인 포트가 열려 있어도(닫힌 포트라 요청하면 충돌로 나올 상황) 요청하지 않는다.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        r.ctx.probe_port = Some(closed.local_addr().unwrap().port());
        drop(closed);
        let result = round(&r.ctx, &[Ipv4Addr::LOCALHOST]).await.unwrap();
        assert!(
            result.conflicts.is_empty(),
            "확인 못 한 주소를 충돌로 봤다: {result:?}"
        );
        // "충돌 없음"이 아니라 "확인 못 함"으로 따로 알린다.
        assert_eq!(result.unchecked, vec![Ipv4Addr::LOCALHOST]);
        assert!(result.unchecked_reason.unwrap().contains("ping"));
    }

    #[tokio::test]
    async fn page_check_waits_for_the_shared_tally_lock() {
        let answers = HashMap::from([(Ipv4Addr::LOCALHOST, replied("aa:aa:aa:aa:aa:04"))]);
        let mut r = rig(answers, vec![Ipv4Addr::LOCALHOST]);
        // 닫힌 포트: 요청이 나가면 "탈리 아님" → 충돌로 나온다.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        r.ctx.probe_port = Some(closed.local_addr().unwrap().port());
        drop(closed);
        // 장소 이동이 그 탈리의 잠금을 쥐고 있다.
        let held = r.ctx.locks.lock(Ipv4Addr::LOCALHOST).await;
        let ctx = r.ctx.clone();
        let task = tokio::spawn(async move { round(&ctx, &[Ipv4Addr::LOCALHOST]).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!task.is_finished(), "잠금을 기다리지 않고 요청했다");
        // 잠금이 풀리면 그때 확인한다.
        drop(held);
        let found = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .conflicts;
        assert_eq!(found.len(), 1);
    }
}
