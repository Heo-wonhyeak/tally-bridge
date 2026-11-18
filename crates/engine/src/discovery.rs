//! ATEM 자동 검색(mDNS).
//!
//! `_switcher_ctrl._udp`와 `_blackmagic._tcp`(TXT `class=AtemSwitcher`)를 함께 찾는다
//! (명세 §7). 모든 ATEM이 광고하는 것은 아니므로 못 찾는 것은 오류가 아니다.
//! mDNS 자체를 못 쓰는 환경(권한, 멀티캐스트 차단)에서도 엔진은 그대로 돌고 수동 IP를 쓴다.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};

use crate::model::{AtemCandidate, Event};
use crate::util::lock;

/// 스위처 제어 서비스. 포트 9910으로 광고된다.
pub const SERVICE_SWITCHER: &str = "_switcher_ctrl._udp.local.";
/// Blackmagic 공통 서비스. TXT `class`로 스위처를 가린다.
pub const SERVICE_BLACKMAGIC: &str = "_blackmagic._tcp.local.";

/// mDNS를 못 열었을 때 다시 시도하는 간격.
const RETRY: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(crate) struct DiscoveryInner {
    pub available: bool,
    pub note: Option<String>,
    pub candidates: Vec<AtemCandidate>,
    /// 후보 목록이 마지막으로 바뀐 때.
    pub changed_at: Instant,
}

#[derive(Debug)]
pub(crate) struct DiscoveryShared {
    pub inner: Mutex<DiscoveryInner>,
}

impl DiscoveryShared {
    pub(crate) fn new(note: Option<String>) -> DiscoveryShared {
        DiscoveryShared {
            inner: Mutex::new(DiscoveryInner {
                available: false,
                note,
                candidates: Vec::new(),
                changed_at: Instant::now(),
            }),
        }
    }
}

/// 서비스 인스턴스 하나에서 읽은 것.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    service: &'static str,
    name: String,
    host: String,
    ips: Vec<Ipv4Addr>,
}

/// 전체 이름에서 인스턴스 이름만 떼어 낸다.
fn instance_name(fullname: &str, service: &str) -> String {
    let name = fullname
        .strip_suffix(service)
        .map(|s| s.trim_end_matches('.'))
        .unwrap_or(fullname);
    name.replace("\\.", ".").replace("\\\\", "\\")
}

/// 이 서비스가 ATEM 스위처인지 보고 필요한 값만 꺼낸다.
fn to_found(service: &'static str, info: &ResolvedService) -> Option<Found> {
    if service == SERVICE_BLACKMAGIC {
        let class = info.get_property_val_str("class")?;
        if !class.eq_ignore_ascii_case("AtemSwitcher") {
            return None;
        }
    }
    let mut ips: Vec<Ipv4Addr> = info.get_addresses_v4().into_iter().collect();
    ips.sort();
    if ips.is_empty() {
        return None;
    }
    let name = info
        .get_property_val_str("name")
        .map(str::to_string)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| instance_name(&info.fullname, service));
    Some(Found {
        service,
        name,
        host: info.host.trim_end_matches('.').to_string(),
        ips,
    })
}

/// 찾은 인스턴스들을 IP 기준으로 합친다.
fn build_candidates(found: &BTreeMap<String, Found>) -> Vec<AtemCandidate> {
    let mut by_ip: BTreeMap<Ipv4Addr, AtemCandidate> = BTreeMap::new();
    for item in found.values() {
        for ip in &item.ips {
            let entry = by_ip.entry(*ip).or_insert_with(|| AtemCandidate {
                name: item.name.clone(),
                ip: *ip,
                port: atem_proto::ATEM_PORT,
                services: Vec::new(),
                host: Some(item.host.clone()).filter(|h| !h.is_empty()),
            });
            let service = item.service.trim_end_matches(".local.").to_string();
            if !entry.services.contains(&service) {
                entry.services.push(service);
                entry.services.sort();
            }
        }
    }
    by_ip.into_values().collect()
}

/// 끝날 때 mDNS 스레드를 내린다.
struct DaemonGuard(ServiceDaemon);

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

pub(crate) async fn run(
    shared: Arc<DiscoveryShared>,
    events: broadcast::Sender<Event>,
    on_tick: impl Fn() + Send + 'static,
) {
    loop {
        match browse(&shared, &events, &on_tick).await {
            Ok(()) => debug!("mDNS 검색이 끝나 다시 시작함"),
            Err(note) => {
                info!(%note, "mDNS 검색을 쓸 수 없음(수동 IP는 그대로 쓸 수 있음)");
                let mut inner = lock(&shared.inner);
                inner.available = false;
                inner.note = Some(note);
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn browse(
    shared: &Arc<DiscoveryShared>,
    events: &broadcast::Sender<Event>,
    on_tick: &(impl Fn() + Send + 'static),
) -> Result<(), String> {
    let daemon = DaemonGuard(ServiceDaemon::new().map_err(|e| format!("mDNS 시작 실패: {e}"))?);
    let switcher = daemon
        .0
        .browse(SERVICE_SWITCHER)
        .map_err(|e| format!("mDNS 질의 실패({SERVICE_SWITCHER}): {e}"))?;
    let blackmagic = daemon
        .0
        .browse(SERVICE_BLACKMAGIC)
        .map_err(|e| format!("mDNS 질의 실패({SERVICE_BLACKMAGIC}): {e}"))?;
    {
        let mut inner = lock(&shared.inner);
        inner.available = true;
        inner.note = None;
    }
    info!("mDNS로 ATEM 검색을 시작함");

    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let (service, event) = tokio::select! {
            ev = switcher.recv_async() => (SERVICE_SWITCHER, ev),
            ev = blackmagic.recv_async() => (SERVICE_BLACKMAGIC, ev),
            _ = tick.tick() => {
                on_tick();
                continue;
            }
        };
        let event = event.map_err(|e| format!("mDNS 수신이 끊김: {e}"))?;
        let changed = match event {
            ServiceEvent::ServiceResolved(info) => match to_found(service, &info) {
                Some(item) => found.insert(info.fullname.clone(), item.clone()) != Some(item),
                None => found.remove(&info.fullname).is_some(),
            },
            ServiceEvent::ServiceRemoved(_, fullname) => found.remove(&fullname).is_some(),
            _ => false,
        };
        if !changed {
            continue;
        }
        let candidates = build_candidates(&found);
        let publish = {
            let mut inner = lock(&shared.inner);
            if inner.candidates == candidates {
                false
            } else {
                inner.candidates = candidates.clone();
                inner.changed_at = Instant::now();
                true
            }
        };
        if publish {
            if candidates.is_empty() {
                warn!("검색된 ATEM 후보가 없어짐");
            } else {
                info!(?candidates, "ATEM 후보 목록이 바뀜");
            }
            let _ = events.send(Event::DiscoveryChanged { candidates });
            on_tick();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(service: &'static str, name: &str, ips: &[[u8; 4]]) -> Found {
        Found {
            service,
            name: name.to_string(),
            host: "atem.local".to_string(),
            ips: ips.iter().map(|ip| Ipv4Addr::from(*ip)).collect(),
        }
    }

    #[test]
    fn instance_names_are_unescaped() {
        assert_eq!(
            instance_name("ATEM Mini Pro._switcher_ctrl._udp.local.", SERVICE_SWITCHER),
            "ATEM Mini Pro"
        );
        assert_eq!(
            instance_name("Studio\\.A._blackmagic._tcp.local.", SERVICE_BLACKMAGIC),
            "Studio.A"
        );
        assert_eq!(instance_name("weird", SERVICE_SWITCHER), "weird");
    }

    #[test]
    fn same_ip_from_two_services_is_one_candidate() {
        let mut map = BTreeMap::new();
        map.insert(
            "a".to_string(),
            found(SERVICE_BLACKMAGIC, "ATEM HD8", &[[192, 168, 0, 240]]),
        );
        map.insert(
            "b".to_string(),
            found(SERVICE_SWITCHER, "ATEM HD8", &[[192, 168, 0, 240]]),
        );
        map.insert(
            "c".to_string(),
            found(SERVICE_SWITCHER, "ATEM Mini", &[[192, 168, 0, 241]]),
        );
        let candidates = build_candidates(&map);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].ip, Ipv4Addr::new(192, 168, 0, 240));
        assert_eq!(
            candidates[0].services,
            vec!["_blackmagic._tcp", "_switcher_ctrl._udp"]
        );
        // mDNS가 알려 준 포트와 무관하게 제어 포트는 9910이다.
        assert!(candidates.iter().all(|c| c.port == 9910));
        assert_eq!(candidates[1].name, "ATEM Mini");
    }

    #[test]
    fn empty_map_gives_no_candidates() {
        assert!(build_candidates(&BTreeMap::new()).is_empty());
    }
}
