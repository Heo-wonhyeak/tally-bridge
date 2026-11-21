//! TallyBridge 두 대 연동(보내는 쪽 ↔ 받는 쪽).
//!
//! 한 PC(보내는 쪽)가 ATEM에서 받아 매핑까지 적용한 탈리 플래그 40개를 다른 PC(받는 쪽)로
//! 보낸다. 받는 쪽은 받은 플래그를 매핑 없이 그대로 자기 탈리에게 전한다. 망이 다르면 Tailscale
//! 주소(100.x)로 붙는다.
//!
//! - 포트: 보내는 쪽이 UDP [`LINK_PORT`](crate::defaults::LINK_PORT)(9911)에서 받는다. 탈리용 9910과
//!   따로 둔다. 그래서 받는 PC는 보내는 쪽의 탈리 목록·40대 제한·번호 읽기·신호 세기 읽기에 들어가지
//!   않고, 받는 쪽에 실제 ATEM 주소를 넣어도 ATEM 제어 포트에는 새 명령이 가지 않는다.
//! - 패킷: ATEM 틀(헤더, Hello, AckRequest/Ack, 15비트 id)을 그대로 쓴다. 상태 패킷은 매번 전체
//!   상태를 담고(순번이 더 큰 것만 반영), 확인이 없으면 [`Timings::link_resend`]마다, 변경이 없어도
//!   [`Timings::link_refresh`]마다 다시 보낸다. 5초 무수신이면 끊긴 것으로 본다.
//! - 식별: `TB` 명령은 상대가 TallyBridge라고 스스로 밝힌 뒤에만, 송신 게이트
//!   [`wire::app_packet`] 하나를 거쳐 나간다. 받는 쪽은 Hello 끝에 마법 값을 넣어 밝히고(표준 Hello
//!   틀 그대로, 9910으로는 보내지 않음), 보내는 쪽은 그 Hello를 받은 상대에게만 자기 `TBid`를 먼저
//!   보낸다. 받는 쪽은 보내는 쪽 `TBid`(마법 값)를 받은 뒤에만 자기 `TBid`를 보낸다. 표준 Hello만 보낸
//!   상대(탈리·ATEM 클라이언트)와 표준 Hello 수락만 하는 상대는 `TB` 명령을 하나도 받지 않고, 그
//!   자리는 통지 없이 정리한다.
//! - 끊기: 보내는 쪽에서 끊은 받는 PC(설치 식별 번호)는 저장해 두고, 그 PC가 사용자가 누른
//!   '다시 받기'로 붙을 때까지 자동 재연결을 거절한다(끊는 순간 망이 끊겨 통지를 놓쳐도 지킨다).
//! - 보내기는 설정이다: '이 PC에서 보내기'를 켜지 않으면 받기 요청을 모두 거절한다.
//!
//! [`Timings::link_resend`]: crate::defaults::Timings::link_resend
//! [`Timings::link_refresh`]: crate::defaults::Timings::link_refresh

pub(crate) mod client;
pub(crate) mod server;
pub(crate) mod wire;

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Mutex;
use std::time::Instant;

use crate::model::{
    LinkDeparted, LinkPeerInfo, LinkProblem, LinkProblemCode, LinkReceiverStatus, LinkRefusal,
    LinkSourceStatus, LinkState, LinkTarget, ServerState,
};
use crate::util::{age_ms, lock, Clock};
use wire::Ident;

/// 거절 기록을 남겨 두는 시간.
const REFUSAL_KEEP: std::time::Duration = std::time::Duration::from_secs(60);
/// 거절 기록 수 상한.
const REFUSAL_MAX: usize = 8;
/// 사라진 받는 PC·되돌림 기록을 남겨 두는 시간.
const DEPARTED_KEEP: std::time::Duration = std::time::Duration::from_secs(600);

/// 받는 쪽 지시. `generation`이 바뀌면 같은 주소라도 처음부터 다시 붙는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinkSpec {
    pub target: Option<LinkTarget>,
    pub generation: u64,
    /// 멈춘 채로 시작한다(보내는 쪽이 끊어 사용자가 다시 받기를 눌러야 하는 상태를 재시작 뒤에도 지킨다).
    pub stopped: Option<LinkProblemCode>,
    /// 사용자가 누른 '받기 시작'·'다시 받기'의 1회용 번호(0 = 없음: 자동 재연결·저장값 복원·되돌림). 이
    /// 세대에서 처음 받아질 때까지 TBid에 실어, 보내는 쪽이 이 번호를 처음 볼 때만 끊은 기록을 풀게 한다.
    pub retry_token: u64,
}

/// 실행 동안 바뀌지 않는 이 PC의 연동 정보.
#[derive(Debug, Clone)]
pub(crate) struct LinkIdentity {
    /// 실행마다 새로 정하는 번호(자기 자신 판단).
    pub node: u64,
    /// 설치 식별 번호(설정에 저장, 재시작해도 같다).
    pub install: u64,
    pub proto: u16,
    pub min_proto: u16,
    pub app_version: String,
}

impl LinkIdentity {
    pub(crate) fn node_hex(&self) -> String {
        format!("{:016x}", self.node)
    }
}

/// 두 쪽의 연동 프로토콜이 맞는지. 지금 버전 하나만 받는다: 상대 프로토콜 번호가 우리 번호와 정확히 같을 때만
/// 참이다(상대가 알린 하한은 판정에 쓰지 않고 진단 표시에만 쓴다).
pub(crate) fn compatible(own_proto: u16, peer_proto: u16) -> bool {
    own_proto == peer_proto
}

/// 실행마다 바뀌는 식별 번호(0이 아님). 난수 크레이트 없이 표준 해시의 무작위 키를 쓴다.
pub(crate) fn random_node() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    hasher.write_u32(std::process::id());
    hasher.finish().max(1)
}

/// 보내는 쪽: 붙어 있는 받는 PC.
#[derive(Debug, Clone)]
pub(crate) struct ReceiverRow {
    pub addr: SocketAddrV4,
    pub ident: Ident,
    pub report: wire::Report,
    /// 그 PC의 탈리 접속 보고가 최근 3초 안에 왔는지(아니면 탈리 수는 '모름').
    pub reported: bool,
    pub connected_at: Instant,
    pub last_recv: Instant,
    pub resends: u32,
}

/// 보내는 쪽: 거절 기록.
#[derive(Debug, Clone)]
pub(crate) struct RefusalRow {
    pub ip: Ipv4Addr,
    pub name: Option<String>,
    pub code: LinkProblemCode,
    pub peer_version: Option<String>,
    /// 그 PC의 연동 프로토콜 번호(앱 버전을 모를 때도 버전 안내에 쓴다).
    pub peer_proto: Option<u16>,
    pub at: Instant,
    /// 같은 PC가 같은 이유로 거절된 횟수(기록을 합칠 때 1씩). 2 이상이면 그 PC가 다시 요청한 것이다.
    pub count: u32,
    /// 요청한 PC의 설치 식별 번호(그 PC가 스스로 밝힌 뒤의 거절만). 같은 PC인지 이것으로 본다.
    pub install: Option<u64>,
}

/// 보내는 쪽: 응답 없이 사라진 받는 PC.
#[derive(Debug, Clone)]
pub(crate) struct DepartedRow {
    pub ip: Ipv4Addr,
    pub name: String,
    /// 그 PC의 설치 식별 번호(재시작·재부팅 뒤 다시 붙어도 같다).
    pub install: u64,
    pub at: Instant,
}

/// 보내는 쪽: 받는 PC 끊기 처리 결과(서버가 확정).
#[derive(Debug, Clone)]
pub(crate) struct KickRow {
    pub addr: SocketAddrV4,
    pub install: u64,
    /// 엔진이 끊기 요청에 붙인 번호(화면은 이 번호로 결과를 찾는다).
    pub request: u64,
    pub result: KickResult,
    pub at: Instant,
}

/// 받는 쪽: 출처 상태.
#[derive(Debug, Clone)]
pub(crate) struct SourceRow {
    pub target: LinkTarget,
    pub state: LinkState,
    pub peer: Option<Ident>,
    pub problem: Option<LinkProblem>,
    pub warnings: Vec<LinkProblem>,
    pub data: Option<wire::State>,
    /// 다 모인 카메라 이름과 그 판 번호. 화면에는 지금 상태의 판 번호와 같을 때만 보인다.
    pub aliases: Vec<(u8, String)>,
    pub aliases_version: Option<u32>,
    pub last_recv: Option<Instant>,
    pub connected_since: Option<Instant>,
    pub reconnects: u32,
    pub rtt: Option<std::time::Duration>,
}

impl SourceRow {
    pub(crate) fn new(target: LinkTarget) -> SourceRow {
        SourceRow {
            target,
            state: LinkState::Connecting,
            peer: None,
            problem: None,
            warnings: Vec::new(),
            data: None,
            aliases: Vec::new(),
            aliases_version: None,
            last_recv: None,
            connected_since: None,
            reconnects: 0,
            rtt: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct LinkInner {
    pub socket: ServerState,
    pub port: u16,
    pub name: String,
    pub labels: BTreeMap<u8, String>,
    /// `labels`가 어느 장비(장비 키)의 이름인지. 지금 장비와 다르면 보내지 않고 "확인 중"으로 알린다.
    pub labels_key: Option<String>,
    pub receivers: Vec<ReceiverRow>,
    pub refusals: Vec<RefusalRow>,
    pub departed: Vec<DepartedRow>,
    /// 받는 PC 끊기 처리 결과(최근 것).
    pub kicks: Vec<KickRow>,
    pub source: Option<SourceRow>,
}

/// 보내는 쪽에 들어온 조작.
#[derive(Debug)]
pub(crate) enum LinkCmd {
    /// 받는 PC 하나를 끊는다. 그 주소의 세션이 `install`(설치 번호)일 때만 끊는다(세션을 가진 서버가 처리 시점에
    /// 확인하고 결과를 요청 번호 `request`와 함께 [`LinkInner::kicks`]에 남긴다). 설치 번호 없는 끊기는 없다.
    Kick {
        addr: SocketAddrV4,
        install: u64,
        request: u64,
    },
}

/// 끊기 처리 결과(서버가 확정).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KickResult {
    /// 끊었다.
    Kicked,
    /// 그 주소에 붙은 받는 PC가 없다(이미 떠났다).
    Gone,
    /// 그 주소에 다른 PC(다른 설치 번호)가 붙어 있어 끊지 않았다.
    Other,
}

pub(crate) struct LinkShared {
    pub inner: Mutex<LinkInner>,
    pub cmds: Mutex<Vec<LinkCmd>>,
    pub wake: tokio::sync::Notify,
    /// 다음 끊기 요청 번호.
    pub next_kick: std::sync::atomic::AtomicU64,
}

impl LinkShared {
    pub(crate) fn new(name: String, port: u16) -> LinkShared {
        LinkShared {
            inner: Mutex::new(LinkInner {
                socket: ServerState::Starting,
                port,
                name,
                labels: BTreeMap::new(),
                labels_key: None,
                receivers: Vec::new(),
                refusals: Vec::new(),
                departed: Vec::new(),
                kicks: Vec::new(),
                source: None,
            }),
            cmds: Mutex::new(Vec::new()),
            wake: tokio::sync::Notify::new(),
            next_kick: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// 끊기를 서버에 맡기고 요청 번호를 돌려준다.
    pub(crate) fn request_kick(&self, addr: SocketAddrV4, install: u64) -> u64 {
        let request = self
            .next_kick
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        self.push_cmd(LinkCmd::Kick {
            addr,
            install,
            request,
        });
        request
    }

    pub(crate) fn push_cmd(&self, cmd: LinkCmd) {
        lock(&self.cmds).push(cmd);
        self.wake.notify_one();
    }

    pub(crate) fn take_cmds(&self) -> Vec<LinkCmd> {
        std::mem::take(&mut *lock(&self.cmds))
    }

    /// 거절 기록을 남긴다(오래된 것과 넘치는 것은 지운다).
    pub(crate) fn record_refusal(&self, mut row: RefusalRow) {
        let mut inner = lock(&self.inner);
        // 같은 PC가 다시 시도해 같은 이유로 거절되면 새 기록 하나만 남기고 횟수를 이어 센다.
        // 같은 PC: 설치 번호를 알면 그것으로(경로·주소가 바뀌어도 같은 PC), 모르면 주소·이름으로.
        let same = |r: &RefusalRow| {
            r.code == row.code
                && match (r.install, row.install) {
                    (Some(a), Some(b)) => a == b,
                    _ => r.ip == row.ip && r.name == row.name,
                }
        };
        if let Some(earlier) = inner
            .refusals
            .iter()
            .find(|r| r.at.elapsed() < REFUSAL_KEEP && same(r))
        {
            row.count = earlier.count.saturating_add(1).max(row.count);
        }
        inner
            .refusals
            .retain(|r| r.at.elapsed() < REFUSAL_KEEP && !same(r));
        inner.refusals.push(row);
        let extra = inner.refusals.len().saturating_sub(REFUSAL_MAX);
        inner.refusals.drain(..extra);
    }

    /// 응답 없이 사라진 받는 PC를 남긴다.
    pub(crate) fn record_departed(&self, row: DepartedRow) {
        let mut inner = lock(&self.inner);
        inner
            .departed
            .retain(|r| r.install != row.install && r.at.elapsed() < DEPARTED_KEEP);
        inner.departed.push(row);
        let extra = inner.departed.len().saturating_sub(REFUSAL_MAX);
        inner.departed.drain(..extra);
    }

    /// 다시 붙은 받는 PC(재시작해 실행 번호가 바뀌어도 설치 번호는 같다)의 사라짐 기록을 지운다.
    /// 붙은 받는 PC의 거절 기록을 지운다(그 PC는 이제 받고 있다). 설치 번호로 같은 PC를 찾는다: 다른 경로(주소)로
    /// 붙어도 지우고, 주소·이름이 같은 다른 PC의 기록은 남긴다. 설치 번호를 모르는 기록은 같은 PC인지 알 수 없어 남긴다.
    pub(crate) fn forget_refusals(&self, install: u64) {
        lock(&self.inner)
            .refusals
            .retain(|r| r.install != Some(install));
    }

    pub(crate) fn forget_departed(&self, install: u64) {
        lock(&self.inner).departed.retain(|r| r.install != install);
    }

    /// 연동 상대의 주소(주소 감시가 건너뛸 것).
    pub(crate) fn peer_ips(&self) -> Vec<Ipv4Addr> {
        let inner = lock(&self.inner);
        let mut ips: Vec<Ipv4Addr> = inner.receivers.iter().map(|r| *r.addr.ip()).collect();
        if let Some(source) = &inner.source {
            ips.push(source.target.ip);
        }
        ips
    }
}

pub(crate) fn peer_info(ident: &Ident) -> LinkPeerInfo {
    LinkPeerInfo {
        name: ident.name.clone(),
        app_version: ident.app_version.clone(),
        proto_version: ident.proto,
        node_id: format!("{:016x}", ident.node),
    }
}

pub(crate) fn receiver_views(
    rows: &[ReceiverRow],
    own_version: &str,
    clock: Clock,
    now: Instant,
) -> Vec<LinkReceiverStatus> {
    rows.iter()
        .map(|row| LinkReceiverStatus {
            ip: *row.addr.ip(),
            port: row.addr.port(),
            name: row.ident.name.clone(),
            app_version: row.ident.app_version.clone(),
            proto_version: row.ident.proto,
            version_mismatch: row.ident.app_version != own_version,
            tally_count: row.report.tally_count,
            tally_numbers: row.report.numbers.clone(),
            tally_unknown: row.report.unknown,
            reported: row.reported,
            sees_atem: row.report.sees_atem,
            connected_unix_ms: clock.unix_ms(row.connected_at),
            last_recv_age_ms: age_ms(now, row.last_recv),
            resend_count: row.resends,
            install: format!("{:016x}", row.ident.install),
        })
        .collect()
}

pub(crate) fn refusal_views(rows: &[RefusalRow], clock: Clock) -> Vec<LinkRefusal> {
    rows.iter()
        .filter(|row| row.at.elapsed() < REFUSAL_KEEP)
        .map(|row| LinkRefusal {
            ip: row.ip,
            name: row.name.clone(),
            code: row.code,
            peer_version: row.peer_version.clone(),
            peer_proto: row.peer_proto,
            at_unix_ms: clock.unix_ms(row.at),
            age_ms: u64::try_from(row.at.elapsed().as_millis()).unwrap_or(u64::MAX),
            count: row.count,
            install: row.install.map(|install| format!("{install:016x}")),
        })
        .collect()
}

pub(crate) fn departed_views(rows: &[DepartedRow], clock: Clock) -> Vec<LinkDeparted> {
    rows.iter()
        .filter(|row| row.at.elapsed() < DEPARTED_KEEP)
        .map(|row| LinkDeparted {
            ip: row.ip,
            name: row.name.clone(),
            at_unix_ms: clock.unix_ms(row.at),
        })
        .collect()
}

/// 받는 PC 끊기 결과(최근 1분).
pub(crate) fn kick_views(rows: &[KickRow], clock: Clock) -> Vec<crate::model::KickView> {
    rows.iter()
        .filter(|row| row.at.elapsed() < std::time::Duration::from_secs(60))
        .map(|row| crate::model::KickView {
            ip: *row.addr.ip(),
            port: row.addr.port(),
            install: format!("{:016x}", row.install),
            request: row.request,
            result: match row.result {
                KickResult::Kicked => crate::model::KickOutcome::Kicked,
                KickResult::Gone => crate::model::KickOutcome::Gone,
                KickResult::Other => crate::model::KickOutcome::Other,
            },
            at_unix_ms: clock.unix_ms(row.at),
        })
        .collect()
}

pub(crate) fn source_view(row: &SourceRow, clock: Clock, now: Instant) -> LinkSourceStatus {
    let data = row.data.as_ref();
    let names_ready =
        data.is_some_and(|d| !d.names_pending && row.aliases_version == Some(d.names_version));
    LinkSourceStatus {
        target: row.target,
        state: row.state,
        peer: row.peer.as_ref().map(peer_info),
        problem: row.problem.clone(),
        warnings: row.warnings.clone(),
        atem_connected: data.is_some_and(|d| d.atem_connected),
        atem_state: data.and_then(|d| d.atem_state),
        product_name: data.and_then(|d| d.product_name.clone()),
        profile_key: data.and_then(|d| d.profile_key.clone()),
        input_count: data.and_then(|d| d.input_count),
        mode: data.map(|d| d.mode),
        table: data.map(|d| d.table.to_vec()).unwrap_or_default(),
        // 카메라 이름은 지금 상태의 판과 같은 판일 때만 함께 보인다(아니면 "확인 중").
        aliases: if names_ready {
            row.aliases.iter().cloned().collect()
        } else {
            Default::default()
        },
        names_pending: data.is_some() && !names_ready,
        inputs: data.map(|d| d.inputs.clone()).unwrap_or_default(),
        sender_tally_count: data.map_or(0, |d| d.sender_tallies),
        receiver_count: data.map_or(0, |d| d.receivers),
        last_recv_age_ms: row.last_recv.map(|at| age_ms(now, at)),
        connected_since_unix_ms: row.connected_since.map(|at| clock.unix_ms(at)),
        reconnect_count: row.reconnects,
        rtt_ms: row.rtt.map(|d| d.as_secs_f64() * 1000.0),
    }
}

/// OS의 컴퓨터 이름(상대 화면에 보일 이름의 기본값). 모르면 "TallyBridge PC".
pub fn default_pc_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .map(|name| name.trim().trim_end_matches(".local").to_string())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "TallyBridge PC".to_string())
}

/// 주소가 Tailscale(100.64.0.0/10)인지.
pub fn is_tailscale(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (o[1] & 0xC0) == 64
}

#[cfg(test)]
mod tests {
    #[test]
    fn r4_05_names_of_another_version_are_not_shown_with_a_new_state() {
        let mut row = SourceRow::new(LinkTarget {
            ip: Ipv4Addr::new(100, 64, 0, 1),
            port: 9911,
        });
        row.aliases = vec![(1, "옛 이름".into())];
        let mut state = wire::State::blank();
        state.names_version = 2;
        row.data = Some(state);
        // 이름판 1을 보이던 중에 판 2 상태가 왔다(판 2 이름은 아직 다 모이지 않음).
        let view = source_view(&row, Clock::new(), Instant::now());
        assert!(
            view.aliases.is_empty(),
            "새 상태에 옛 이름을 붙이면 안 된다: {:?}",
            view.aliases
        );
    }

    use super::*;

    #[test]
    fn version_range() {
        // 지금 버전 하나만 받는다: 번호가 정확히 같을 때만 호환.
        assert!(compatible(3, 3));
        assert!(
            !compatible(3, 4),
            "상대가 하한 3을 알려도 버전 4는 받지 않는다(R27-01)"
        );
        assert!(!compatible(3, 2));
        assert!(!compatible(4, 3));
    }

    #[test]
    fn tailscale_range() {
        assert!(is_tailscale(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_tailscale(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_tailscale(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!is_tailscale(Ipv4Addr::new(100, 63, 0, 1)));
        assert!(!is_tailscale(Ipv4Addr::new(192, 168, 0, 10)));
    }

    #[test]
    fn r15_04_refusals_are_settled_by_install_number() {
        // 같은 PC(설치 번호)가 다른 경로(주소)로 붙으면 그 PC의 거절은 지우고, 주소·이름이 같은 다른 PC의 거절은 남긴다.
        let shared = LinkShared::new("PC".into(), 9911);
        let row = |ip: Ipv4Addr, name: &str, install: Option<u64>| RefusalRow {
            ip,
            name: Some(name.into()),
            code: LinkProblemCode::SendDisabled,
            peer_version: None,
            at: Instant::now(),
            count: 1,
            peer_proto: None,
            install,
        };
        shared.record_refusal(row(Ipv4Addr::new(100, 64, 0, 7), "비전홀", Some(11)));
        shared.record_refusal(row(Ipv4Addr::new(192, 168, 0, 7), "비전홀", Some(22)));
        shared.forget_refusals(11);
        let left = lock(&shared.inner).refusals.clone();
        assert_eq!(left.len(), 1);
        assert_eq!(
            left[0].install,
            Some(22),
            "같은 이름이어도 다른 PC의 거절은 남는다"
        );
    }

    #[test]
    fn repeated_refusals_are_kept_once() {
        let shared = LinkShared::new("PC".into(), 9911);
        for _ in 0..3 {
            shared.record_refusal(RefusalRow {
                ip: Ipv4Addr::new(100, 64, 0, 9),
                name: Some("새 버전 PC".into()),
                code: LinkProblemCode::VersionIncompatible,
                peer_version: Some("0.2.0".into()),
                at: Instant::now(),
                count: 1,
                peer_proto: None,
                install: None,
            });
        }
        assert_eq!(lock(&shared.inner).refusals.len(), 1);
        assert_eq!(
            lock(&shared.inner).refusals[0].count,
            3,
            "같은 PC의 다시 요청을 센다"
        );
    }

    #[test]
    fn nodes_are_nonzero_and_differ() {
        let a = random_node();
        let b = random_node();
        assert_ne!(a, 0);
        assert_ne!(a, b);
    }
}
