//! 앱 쪽 주소 확인: 장소 이동 직전 확인, "이 장소에서 주소 점검", 엔진 주소 감시에 쓸 확인 함수.
//!
//! 실제 확인(핑·ARP)은 엔진의 [`tallybridge_engine::netprobe`]가 한다. 여기서는 두 가지를 더한다.
//!
//! - **이 PC의 네트워크 안 주소만 확인한다.** 이 PC가 붙어 있지 않은 네트워크의 주소를 핑하면
//!   다른 경로(공유기 너머)의 엉뚱한 기기를 보거나 아무것도 알 수 없다. 그런 주소는 "확인하지 못함"이다.
//! - **시뮬레이터 모드에서는 핑을 보내지 않는다.** `TALLYBRIDGE_SIM_IN_USE`에 적힌 주소만 "사용 중"으로
//!   답한다. 시험 중에 실제 장비로 아무것도 나가지 않게 하려는 것이다.
//! - **확인하지 못한 것은 확인하지 못했다고 적는다.** 핑·ARP 명령이 실패했거나, 탈리 번호를 읽지
//!   못했으면 "비어 있음"이나 "정상"으로 바꾸지 않고 점검 결과(`checked`)에서도 뺀다.
//! - **주소를 쓰는 탈리의 번호가 그 자리 번호와 다르면 충돌이다.** 다른 장소에서 그 번호의 탈리를
//!   옮겨 오면 두 탈리가 같은 주소를 쓰게 된다.
//! - 탈리 설정 페이지를 읽을 때는 엔진·장소 이동과 같은 탈리 요청 잠금을 쓴다.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tallybridge_engine::netprobe::{self, AddressChecker, Presence};
use tallybridge_engine::probe::TallyLocks;
use tallybridge_engine::LocalAddr;
use tallybridge_tally_config::{
    AddressCheck, AddressInUse, AddressProbe, AddressProber, CheckedNetwork,
};

use crate::env::RuntimeEnv;

/// 탈리 웹 페이지 기본 포트.
const TALLY_WEB_PORT: u16 = 80;

/// `ip`가 이 PC의 IPv4 네트워크 중 하나에 들어 있는지.
pub fn on_local_network(ip: Ipv4Addr, addrs: &[LocalAddr]) -> bool {
    addrs.iter().any(|local| {
        if local.prefix_len == 0 || local.prefix_len > 32 {
            return false;
        }
        let mask = u32::MAX
            .checked_shl(32 - u32::from(local.prefix_len))
            .unwrap_or(0);
        (u32::from(ip) & mask) == (u32::from(local.ip) & mask)
    })
}

/// 주소 확인 방법.
#[derive(Clone)]
pub struct Probes {
    /// 시뮬레이터 모드면 가짜 답(목록에 없는 주소는 "비어 있음").
    sim: Option<Arc<HashMap<Ipv4Addr, Presence>>>,
    /// 탈리 웹 페이지 포트.
    web_port: u16,
    /// 탈리 요청 잠금(엔진·장소 이동과 같은 것).
    locks: TallyLocks,
}

/// 응답한 기기의 탈리 설정 페이지를 읽어 본 결과.
enum PageCheck {
    /// 탈리다(번호).
    Tally(u8),
    /// 탈리 페이지가 아니다.
    NotTally,
    /// 읽어 보지 못했다(다른 요청이 그 탈리를 오래 쓰고 있음).
    Unknown,
}

impl Probes {
    /// 실행 환경에 맞춰 만든다. `locks`는 엔진·장소 이동에 넘긴 것과 같은 탈리 요청 잠금이다.
    pub fn new(env: &RuntimeEnv, locks: TallyLocks) -> Probes {
        Probes {
            sim: env.simulated().then(|| {
                Arc::new(
                    env.sim_in_use
                        .iter()
                        .map(|(ip, mac)| (*ip, Presence::Replied { mac: mac.clone() }))
                        .collect(),
                )
            }),
            web_port: env.sim_probe_port.unwrap_or(TALLY_WEB_PORT),
            locks,
        }
    }

    /// 쓰고 있는 탈리 요청 잠금.
    #[cfg(test)]
    pub fn locks(&self) -> &TallyLocks {
        &self.locks
    }

    /// 시뮬레이터 모드인지.
    pub fn simulated(&self) -> bool {
        self.sim.is_some()
    }

    /// 주소 하나를 확인한다. 시뮬레이터면 가짜 답, 아니면 실제 핑·ARP.
    async fn presence(&self, ip: Ipv4Addr) -> Presence {
        match &self.sim {
            Some(list) => list.get(&ip).cloned().unwrap_or(Presence::Free),
            None => netprobe::check_address(ip, netprobe::DEFAULT_PING_TIMEOUT).await,
        }
    }

    /// 엔진 주소 감시에 넘길 확인 함수. 시뮬레이터가 아니면 `None`(엔진이 실제 핑을 쓴다).
    pub fn engine_checker(&self) -> Option<AddressChecker> {
        let probes = self.clone();
        self.sim.as_ref().map(|_| {
            let checker: AddressChecker = Arc::new(move |ip| {
                let probes = probes.clone();
                Box::pin(async move { probes.presence(ip).await })
            });
            checker
        })
    }

    /// 탈리 장소 이동(`tally-config`)에 넘길 확인 함수.
    pub fn tally_prober(&self) -> AddressProber {
        let probes = self.clone();
        Arc::new(move |ip| {
            let probes = probes.clone();
            Box::pin(async move {
                if !probes.simulated() {
                    let local = tallybridge_engine::list_ipv4().unwrap_or_default();
                    if !on_local_network(ip, &local) {
                        return AddressProbe::NotChecked {
                            reason: "이 PC가 그 주소의 네트워크에 연결돼 있지 않습니다.".into(),
                        };
                    }
                }
                match probes.presence(ip).await {
                    Presence::Free => AddressProbe::Free,
                    Presence::Replied { mac } => AddressProbe::InUse { mac },
                    Presence::ArpOnly { mac } => AddressProbe::Recorded { mac },
                    Presence::Unknown { reason } => AddressProbe::NotChecked { reason },
                }
            })
        })
    }

    /// 응답한 기기가 탈리인지(탈리 설정 페이지가 나오는지), 탈리면 몇 번인지 본다. 시뮬레이터
    /// 모드에서는 실제 주소로 연결하지 않고 "탈리 아님"으로 본다.
    async fn read_page(&self, ip: Ipv4Addr) -> PageCheck {
        if self.simulated() {
            return PageCheck::NotTally;
        }
        match tallybridge_engine::probe::probe_tally(
            &self.locks,
            ip,
            self.web_port,
            Duration::from_secs(2),
        )
        .await
        {
            Some(page) => page.tally_no.map_or(PageCheck::NotTally, PageCheck::Tally),
            None => PageCheck::Unknown,
        }
    }
}

/// 그 자리(`number`번)의 주소를 `tally_no`번 탈리가 쓰고 있을 때의 판정.
fn tally_row(
    number: u16,
    ip: Ipv4Addr,
    tally_no: u8,
    joined: bool,
    in_use: &mut Vec<AddressInUse>,
) -> CheckRow {
    if u16::from(tally_no) == number {
        if joined {
            CheckRow::Tally {
                tally_no: Some(tally_no),
            }
        } else {
            CheckRow::TallyNotJoined
        }
    } else {
        in_use.push(AddressInUse {
            ip,
            mac: None,
            tally_no: Some(tally_no),
        });
        CheckRow::OtherTally { tally_no }
    }
}

/// 주소 점검 한 줄의 결과(화면용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CheckRow {
    /// 이 PC에 접속한 그 번호의 탈리가 쓰고 있다(정상).
    Tally {
        /// 그 탈리의 번호.
        tally_no: Option<u8>,
    },
    /// 그 번호의 탈리가 응답했지만 이 PC에는 접속하지 않았다(정상, 다른 중계 PC를 보고 있거나 재시작 중).
    TallyNotJoined,
    /// 번호가 다른 탈리가 쓰고 있다(충돌: 그 번호의 탈리를 옮겨 오면 주소가 겹친다).
    OtherTally {
        /// 그 주소를 쓰는 탈리의 번호.
        tally_no: u8,
    },
    /// 확인하지 못했다(점검 결과에 넣지 않는다).
    NotChecked {
        /// 이유.
        reason: String,
    },
    /// 응답하는 기기가 없다.
    Free,
    /// 탈리가 아닌 기기가 쓰고 있다.
    InUse {
        /// 그 기기의 기기 번호.
        mac: Option<String>,
    },
    /// 응답은 없지만 최근 기록이 있다(참고).
    Recorded {
        /// 기록의 기기 번호.
        mac: String,
    },
}

/// 주소 점검 결과(화면용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    /// 탈리 번호, 주소, 결과.
    pub rows: Vec<(u16, Ipv4Addr, CheckRow)>,
    /// 저장한 점검 결과.
    pub check: AddressCheck,
}

/// 한 장소의 탈리 주소를 점검한다.
///
/// `connected`는 지금 이 PC에 접속한 탈리(주소, 번호)다. 그 주소는 핑을 보내지 않고 번호만 맞춰
/// 본다. 이 PC가 그 장소의 네트워크에 없으면(점검할 주소가 하나도 이 PC의 네트워크 안에 없으면)
/// 오류다. 확인하지 못한 주소는 결과(`checked`)에 넣지 않고, 하나도 확인하지 못했으면 오류다.
/// `network`는 점검을 시작할 때 프로필의 네트워크로, 결과에 함께 저장된다.
pub async fn check_site(
    probes: &Probes,
    site_name: &str,
    network: CheckedNetwork,
    addresses: &[(u16, Ipv4Addr)],
    connected: &[(Ipv4Addr, Option<u8>)],
    local: &[LocalAddr],
    now_unix_ms: u64,
) -> Result<CheckReport, String> {
    if addresses.is_empty() {
        return Err(format!(
            "'{site_name}'은(는) 공유기가 주소를 정해 주는 방식(DHCP)이라 점검할 탈리 주소가 없습니다."
        ));
    }
    if !probes.simulated() && !addresses.iter().any(|(_, ip)| on_local_network(*ip, local)) {
        return Err(format!(
            "이 PC는 '{site_name}'의 네트워크에 연결돼 있지 않아 점검할 수 없습니다. 그 장소에 있는 PC에서 점검하세요."
        ));
    }
    let mut rows = Vec::with_capacity(addresses.len());
    let mut in_use = Vec::new();
    for &(number, ip) in addresses {
        if let Some((_, tally_no)) = connected.iter().find(|(addr, _)| *addr == ip) {
            // 접속한 탈리: 번호를 모르면 페이지를 한 번 읽어 본다.
            let known = match tally_no {
                Some(no) => Some(*no),
                None => match probes.read_page(ip).await {
                    PageCheck::Tally(no) => Some(no),
                    PageCheck::NotTally | PageCheck::Unknown => None,
                },
            };
            let row = match known {
                Some(no) => tally_row(number, ip, no, true, &mut in_use),
                None => CheckRow::NotChecked {
                    reason: "이 PC에 접속한 탈리지만 번호를 읽지 못해 그 자리의 탈리인지 모릅니다."
                        .into(),
                },
            };
            rows.push((number, ip, row));
            continue;
        }
        if !probes.simulated() && !on_local_network(ip, local) {
            // 이 PC의 네트워크 밖 주소는 확인할 수 없다. 비어 있다고 적지 않고 결과에서 뺀다.
            continue;
        }
        let row = match probes.presence(ip).await {
            Presence::Free => CheckRow::Free,
            Presence::ArpOnly { mac } => CheckRow::Recorded { mac },
            Presence::Unknown { reason } => CheckRow::NotChecked { reason },
            Presence::Replied { mac } => match probes.read_page(ip).await {
                PageCheck::Tally(no) => tally_row(number, ip, no, false, &mut in_use),
                PageCheck::NotTally => {
                    in_use.push(AddressInUse {
                        ip,
                        mac: mac.clone(),
                        tally_no: None,
                    });
                    CheckRow::InUse { mac }
                }
                PageCheck::Unknown => CheckRow::NotChecked {
                    reason: "기기가 응답했지만 다른 작업이 그 탈리를 쓰고 있어 탈리인지 확인하지 못했습니다."
                        .into(),
                },
            },
        };
        rows.push((number, ip, row));
    }
    let checked: Vec<Ipv4Addr> = rows
        .iter()
        .filter(|(_, _, row)| !matches!(row, CheckRow::NotChecked { .. }))
        .map(|(_, ip, _)| *ip)
        .collect();
    if checked.is_empty() {
        let reason = rows
            .iter()
            .find_map(|(_, _, row)| match row {
                CheckRow::NotChecked { reason } => Some(reason.clone()),
                _ => None,
            })
            .unwrap_or_default();
        return Err(format!(
            "'{site_name}'의 탈리 주소를 하나도 확인하지 못해 점검 결과를 저장하지 않았습니다. {reason}"
        ));
    }
    Ok(CheckReport {
        rows,
        check: AddressCheck {
            checked_unix_ms: now_unix_ms,
            checked,
            in_use,
            network: Some(network),
        },
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn local(text: &str, prefix_len: u8) -> LocalAddr {
        LocalAddr {
            name: "en0".into(),
            ip: ip(text),
            prefix_len,
            link_local: false,
        }
    }

    fn sim(in_use: &[(&str, Option<&str>)]) -> Probes {
        Probes {
            sim: Some(Arc::new(
                in_use
                    .iter()
                    .map(|(addr, mac)| {
                        (
                            ip(addr),
                            Presence::Replied {
                                mac: mac.map(str::to_string),
                            },
                        )
                    })
                    .collect(),
            )),
            // 닫힌 포트: 응답한 기기는 탈리 페이지가 없다.
            web_port: 9,
            locks: TallyLocks::new(),
        }
    }

    fn real(web_port: u16) -> Probes {
        Probes {
            sim: None,
            web_port,
            locks: TallyLocks::new(),
        }
    }

    fn network() -> CheckedNetwork {
        CheckedNetwork {
            wifi_ssid: "RackCase-AP".into(),
            relay_ip: ip("192.168.50.10"),
            addressing: tallybridge_tally_config::Addressing::Dhcp,
        }
    }

    /// 루프백에 `tNo`번 탈리 설정 페이지를 띄운다.
    async fn tally_page(number: u8) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf).await;
                let body = format!("<input name=\"tNo\"value=\"{number}\"/>");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        port
    }

    #[test]
    fn local_network_membership() {
        let addrs = [local("192.168.10.20", 24), local("10.0.0.5", 8)];
        assert!(on_local_network(ip("192.168.10.200"), &addrs));
        assert!(on_local_network(ip("10.200.1.1"), &addrs));
        assert!(!on_local_network(ip("192.168.50.53"), &addrs));
        assert!(!on_local_network(ip("192.168.50.53"), &[]));
        // /32 는 그 주소 하나뿐이다.
        assert!(on_local_network(
            ip("100.87.1.2"),
            &[local("100.87.1.2", 32)]
        ));
        assert!(!on_local_network(
            ip("100.87.1.3"),
            &[local("100.87.1.2", 32)]
        ));
        // 말이 안 되는 접두 길이는 무시한다.
        assert!(!on_local_network(ip("1.2.3.4"), &[local("1.2.3.4", 0)]));
    }

    #[tokio::test]
    async fn simulated_prober_never_pings_and_answers_from_the_list() {
        let probes = sim(&[("192.168.50.53", Some("a4:83:e7:2c:10:9f"))]);
        let prober = probes.tally_prober();
        assert_eq!(
            prober(ip("192.168.50.53")).await,
            AddressProbe::InUse {
                mac: Some("a4:83:e7:2c:10:9f".into())
            }
        );
        assert_eq!(prober(ip("8.8.8.8")).await, AddressProbe::Free);
        let checker = probes.engine_checker().unwrap();
        assert!(checker(ip("192.168.50.53")).await.replied());
        assert!(!checker(ip("192.168.50.54")).await.replied());
    }

    #[tokio::test]
    async fn real_prober_does_not_probe_outside_this_pc_networks() {
        let probes = real(80);
        assert!(probes.engine_checker().is_none());
        // TEST-NET-3(문서용 대역): 이 PC의 네트워크일 리 없다. 핑을 보내지 않고 "확인 못 함"이다.
        match (probes.tally_prober())(ip("203.0.113.7")).await {
            AddressProbe::NotChecked { reason } => assert!(reason.contains("연결돼 있지 않습니다")),
            other => panic!("확인하지 않아야 한다: {other:?}"),
        }
    }

    #[tokio::test]
    async fn site_check_marks_connected_tallies_and_other_devices() {
        let probes = sim(&[("192.168.50.53", Some("a4:83:e7:2c:10:9f"))]);
        let addresses = vec![
            (1, ip("192.168.50.51")),
            (2, ip("192.168.50.52")),
            (3, ip("192.168.50.53")),
        ];
        let connected = vec![(ip("192.168.50.51"), Some(1))];
        let report = check_site(
            &probes,
            "렉케이스",
            network(),
            &addresses,
            &connected,
            &[],
            77,
        )
        .await
        .unwrap();
        assert_eq!(report.rows[0].2, CheckRow::Tally { tally_no: Some(1) });
        assert_eq!(report.rows[1].2, CheckRow::Free);
        assert_eq!(
            report.rows[2].2,
            CheckRow::InUse {
                mac: Some("a4:83:e7:2c:10:9f".into())
            }
        );
        assert_eq!(report.check.checked_unix_ms, 77);
        assert_eq!(report.check.checked.len(), 3);
        assert_eq!(report.check.in_use.len(), 1);
        assert_eq!(report.check.in_use[0].ip, ip("192.168.50.53"));
        assert_eq!(report.check.network, Some(network()));
    }

    #[tokio::test]
    async fn address_used_by_a_tally_with_another_number_is_a_conflict() {
        let probes = sim(&[]);
        let addresses = vec![(1, ip("192.168.50.51")), (2, ip("192.168.50.52"))];
        // 1번 자리 주소를 2번 탈리가, 2번 자리 주소를 번호 모르는 탈리가 쓰고 있다.
        let connected = vec![(ip("192.168.50.51"), Some(2)), (ip("192.168.50.52"), None)];
        let report = check_site(
            &probes,
            "렉케이스",
            network(),
            &addresses,
            &connected,
            &[],
            5,
        )
        .await
        .unwrap();
        assert_eq!(report.rows[0].2, CheckRow::OtherTally { tally_no: 2 });
        assert!(matches!(report.rows[1].2, CheckRow::NotChecked { .. }));
        assert_eq!(report.check.in_use.len(), 1);
        assert_eq!(report.check.in_use[0].tally_no, Some(2));
        // 번호를 모르는 탈리의 주소는 점검한 것으로 적지 않는다.
        assert_eq!(report.check.checked, vec![ip("192.168.50.51")]);
    }

    #[tokio::test]
    async fn addresses_that_could_not_be_checked_are_not_saved_as_checked() {
        let mut probes = sim(&[]);
        probes.sim = Some(Arc::new(HashMap::from([(
            ip("192.168.50.52"),
            Presence::Unknown {
                reason: "'ping' 명령을 실행하지 못했습니다".into(),
            },
        )])));
        let addresses = vec![(1, ip("192.168.50.51")), (2, ip("192.168.50.52"))];
        let report = check_site(&probes, "렉케이스", network(), &addresses, &[], &[], 5)
            .await
            .unwrap();
        assert_eq!(report.rows[0].2, CheckRow::Free);
        assert!(
            matches!(&report.rows[1].2, CheckRow::NotChecked { reason } if reason.contains("ping"))
        );
        assert_eq!(report.check.checked, vec![ip("192.168.50.51")]);

        // 하나도 확인하지 못했으면 결과를 저장하지 않는다(오류).
        let only = vec![(2, ip("192.168.50.52"))];
        let error = check_site(&probes, "렉케이스", network(), &only, &[], &[], 5)
            .await
            .unwrap_err();
        assert!(error.contains("하나도 확인하지 못해"), "{error}");
        // 이동 직전 확인에서도 "확인 못 함"이다(비어 있음이 아니다).
        assert!(matches!(
            (probes.tally_prober())(ip("192.168.50.52")).await,
            AddressProbe::NotChecked { .. }
        ));
    }

    /// 응답한 기기의 탈리 페이지 번호를 자리 번호와 비교한다(실제 핑을 루프백에만 보낸다).
    #[tokio::test]
    async fn responding_tally_page_number_is_compared_with_the_slot() {
        if !netprobe::tools_available().await {
            eprintln!("ping 명령을 쓸 수 없어 건너뜀");
            return;
        }
        let probes = real(tally_page(2).await);
        let loopback = [LocalAddr {
            name: "lo0".into(),
            ip: Ipv4Addr::LOCALHOST,
            prefix_len: 8,
            link_local: false,
        }];
        let report = check_site(
            &probes,
            "렉케이스",
            network(),
            &[(1, Ipv4Addr::LOCALHOST)],
            &[],
            &loopback,
            5,
        )
        .await
        .unwrap();
        assert_eq!(report.rows[0].2, CheckRow::OtherTally { tally_no: 2 });
        assert_eq!(report.check.in_use[0].tally_no, Some(2));
        let report = check_site(
            &probes,
            "렉케이스",
            network(),
            &[(2, Ipv4Addr::LOCALHOST)],
            &[],
            &loopback,
            5,
        )
        .await
        .unwrap();
        assert_eq!(report.rows[0].2, CheckRow::TallyNotJoined);
        assert!(report.check.in_use.is_empty());
    }

    #[tokio::test]
    async fn site_check_refuses_a_network_this_pc_is_not_on() {
        let probes = real(80);
        let addresses = vec![(1, ip("203.0.113.51"))];
        let error = check_site(
            &probes,
            "렉케이스",
            network(),
            &addresses,
            &[],
            &[local("192.168.10.20", 24)],
            1,
        )
        .await
        .unwrap_err();
        assert!(error.contains("연결돼 있지 않아"));
        let dhcp = check_site(&probes, "렉케이스", network(), &[], &[], &[], 1)
            .await
            .unwrap_err();
        assert!(dhcp.contains("DHCP"));
    }
}
