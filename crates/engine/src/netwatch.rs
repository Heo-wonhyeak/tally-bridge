//! PC의 로컬 IPv4 목록 감시.
//!
//! 탈리의 "ATEM switcher IP"에는 이 PC의 IP가 들어가므로, PC IP가 바뀌면 탈리가 모두
//! 끊긴다. UI가 경고와 고정 IP 안내를 띄울 수 있게 목록과 변경 이벤트를 낸다.
//! OS 알림 대신 주기적으로 목록을 읽어 비교한다(유선·와이파이, 맥·윈도우 공통).

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::broadcast;
use tracing::{info, warn};

use crate::model::{Event, LocalAddr};
use crate::util::lock;

#[derive(Debug, Default)]
pub(crate) struct NetInner {
    pub addrs: Vec<LocalAddr>,
    pub changed_since_start: bool,
}

#[derive(Debug, Default)]
pub(crate) struct NetShared {
    pub inner: Mutex<NetInner>,
}

/// 루프백을 뺀 IPv4 주소 목록(정렬됨). 읽기에 실패하면 `None`.
pub fn list_ipv4() -> Option<Vec<LocalAddr>> {
    let interfaces = if_addrs::get_if_addrs().ok()?;
    let mut addrs: Vec<LocalAddr> = interfaces
        .into_iter()
        .filter_map(|iface| match iface.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() => Some(LocalAddr {
                name: iface.name,
                ip: v4.ip,
                prefix_len: v4.prefixlen,
                link_local: v4.ip.is_link_local(),
            }),
            _ => None,
        })
        .collect();
    addrs.sort();
    addrs.dedup();
    Some(addrs)
}

/// 두 목록의 차이(추가, 삭제).
pub(crate) fn diff(old: &[LocalAddr], new: &[LocalAddr]) -> (Vec<Ipv4Addr>, Vec<Ipv4Addr>) {
    let old_ips: BTreeSet<Ipv4Addr> = old.iter().map(|a| a.ip).collect();
    let new_ips: BTreeSet<Ipv4Addr> = new.iter().map(|a| a.ip).collect();
    (
        new_ips.difference(&old_ips).copied().collect(),
        old_ips.difference(&new_ips).copied().collect(),
    )
}

pub(crate) async fn run(
    shared: Arc<NetShared>,
    events: broadcast::Sender<Event>,
    interval: Duration,
    on_change: impl Fn(&[LocalAddr], &[Ipv4Addr], &[Ipv4Addr]) + Send + 'static,
) {
    let mut first = true;
    loop {
        let listed = tokio::task::spawn_blocking(list_ipv4).await.ok().flatten();
        match listed {
            Some(addrs) => {
                let change = {
                    let mut inner = lock(&shared.inner);
                    if inner.addrs == addrs {
                        None
                    } else {
                        let (added, removed) = diff(&inner.addrs, &addrs);
                        inner.addrs = addrs.clone();
                        if !first {
                            inner.changed_since_start = true;
                        }
                        Some((added, removed))
                    }
                };
                if let Some((added, removed)) = change {
                    if first {
                        info!(?addrs, "로컬 IPv4 목록");
                    } else {
                        warn!(?added, ?removed, "PC의 IPv4 주소가 바뀜");
                        on_change(&addrs, &added, &removed);
                        let _ = events.send(Event::LocalAddrsChanged {
                            addrs,
                            added,
                            removed,
                        });
                    }
                }
                first = false;
            }
            None => warn!("로컬 IPv4 목록을 읽지 못함"),
        }
        tokio::time::sleep(interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(name: &str, ip: [u8; 4]) -> LocalAddr {
        let ip = Ipv4Addr::from(ip);
        LocalAddr {
            name: name.into(),
            ip,
            prefix_len: 24,
            link_local: ip.is_link_local(),
        }
    }

    #[test]
    fn diff_reports_added_and_removed() {
        let old = vec![addr("en0", [192, 168, 0, 10]), addr("en1", [10, 0, 0, 2])];
        let new = vec![addr("en0", [192, 168, 0, 11]), addr("en1", [10, 0, 0, 2])];
        let (added, removed) = diff(&old, &new);
        assert_eq!(added, vec![Ipv4Addr::new(192, 168, 0, 11)]);
        assert_eq!(removed, vec![Ipv4Addr::new(192, 168, 0, 10)]);
        assert_eq!(diff(&new, &new), (vec![], vec![]));
    }

    #[test]
    fn lists_without_loopback() {
        // 인터페이스가 없는 환경에서도 실패하지 않는다.
        if let Some(addrs) = list_ipv4() {
            assert!(addrs.iter().all(|a| !a.ip.is_loopback()));
        }
    }
}
