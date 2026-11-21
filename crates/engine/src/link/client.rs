//! 받는 쪽: 보내는 PC의 연동 포트에 붙어 탈리 플래그를 받는다.
//!
//! - 보내는 PC 주소로 Hello(표준 20바이트, 끝 4바이트에 마법 값)를 보낸다. 9910(ATEM·탈리 포트)은
//!   주소 검증([`LinkTarget::validate`])에서 막혀 여기까지 오지 않는다.
//! - Hello 수락에는 표준 Hello Ack만 보낸다. 상대가 `TBid`(마법 값)로 TallyBridge라고 밝힌 뒤에만 우리
//!   `TBid`를 보낸다. 모든 `TB` 송신은 [`Sender::app`] → [`wire::app_packet`] 게이트를 거치고, 상대가
//!   밝히지 않았으면 게이트가 막는다(출처를 바꿀 때의 `TBby`도). Hello 수락만 하고 밝히지 않는 상대는
//!   5초 뒤 "TallyBridge가 아님"으로 알린다.
//! - 받은 플래그는 매핑 없이 그대로 탈리 서버로 보낸다([`Mixer::set_link_frame`]). 출처 세대를 함께
//!   넘겨, 출처가 바뀐 뒤 늦게 처리된 예전 출처의 플래그는 믹서가 같은 잠금 안에서 버린다. 보내는 쪽이
//!   ATEM 연결이 없다고 알리면 플래그와 상관없이 모두 끈다.
//! - 온전한 상태 패킷을 5초 동안 못 받으면(Ack만 오가도) 탈리를 모두 끄고 새 소켓으로 다시 붙는다.
//! - Hello에 답이 없으면 원인 단서를 모은다: "포트 닫힘" 응답(ICMP), 주소가 Tailscale인지·이 PC
//!   네트워크인지, 이 PC가 아는 ATEM 주소인지. 실제 장비에는 아무것도 더 보내지 않는다.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use atem_proto::{flag, hello, Header};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, watch};
use tracing::{debug, info, warn};

use super::wire::{self, Ident, NamesAssembler, Reason, Report, Role, State};
use super::{compatible, is_tailscale, LinkIdentity, LinkShared, LinkSpec, SourceRow};
use crate::defaults::{Timings, TALLY_SLOTS};
use crate::mixer::Mixer;
use crate::model::{Event, LinkProblem, LinkProblemCode, LinkState, LinkTarget};
use crate::netwatch::NetShared;
use crate::util::lock;

/// 응답이 없을 때 Hello를 다시 보내는 간격(처음 [`Timings::link_no_answer`]가 지난 뒤).
const SLOW_HELLO: Duration = Duration::from_secs(2);

/// 받는 쪽이 엔진에 알리는 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClientEvent {
    /// 이번 출처의 한 세션(자동 재연결 포함)에서 처음으로 상태를 받았다.
    Connected { generation: u64 },
    /// 멈췄다(사용자가 다시 받기를 누를 때까지). 재시작 뒤에도 지켜야 한다.
    Stopped {
        generation: u64,
        problem: LinkProblem,
    },
}

/// 받는 쪽 태스크가 쓰는 것들.
#[derive(Clone)]
pub(crate) struct ClientCtx {
    pub shared: Arc<LinkShared>,
    pub identity: LinkIdentity,
    pub mixer: Arc<Mixer>,
    pub events: broadcast::Sender<Event>,
    pub timings: Timings,
    pub net: Arc<NetShared>,
    /// 이 PC의 탈리 접속 정보(보내는 쪽에 알린다).
    pub report: Arc<dyn Fn() -> Report + Send + Sync>,
    /// 이 PC의 연동 포트(0 = 열지 않음)와 이름.
    pub own: Arc<dyn Fn() -> (u16, String) + Send + Sync>,
    /// 이 주소가 이 PC가 아는 ATEM이면 그 이름(검색 후보, 예전에 연결한 장비).
    pub known_atem: Arc<dyn Fn(Ipv4Addr) -> Option<String> + Send + Sync>,
    /// 시뮬레이터 전용: "이 PC 네트워크가 아님"으로 볼 주소(실제로는 이 PC 주소라 밖으로 나가지 않는다).
    pub foreign: Arc<Vec<Ipv4Addr>>,
    /// 엔진에 알린다.
    pub on_event: Arc<dyn Fn(ClientEvent) + Send + Sync>,
}

impl ClientCtx {
    fn update(&self, f: impl FnOnce(&mut SourceRow)) {
        {
            let mut inner = lock(&self.shared.inner);
            if let Some(row) = inner.source.as_mut() {
                f(row);
            }
        }
        let _ = self.events.send(Event::LinkChanged);
    }

    fn own_ident(&self, retry_token: u64) -> Ident {
        let (link_port, name) = (self.own)();
        let report = (self.report)();
        let mut flags = wire::ident_flag::RECEIVING;
        if report.sees_atem {
            flags |= wire::ident_flag::SEES_ATEM;
        }
        Ident {
            proto: self.identity.proto,
            min_proto: self.identity.min_proto,
            role: Role::Receiver,
            flags,
            node: self.identity.node,
            source_node: 0,
            link_port,
            install: self.identity.install,
            retry_token,
            app_version: self.identity.app_version.clone(),
            name,
            // 우리 접속 번호는 본문이 아니라 패킷 봉투(`TBcn`)로 나간다.
            conn: 0,
        }
    }

    /// 주소가 Tailscale도 아니고 이 PC가 있는 네트워크도 아닌지(다른 건물 랜 주소일 수 있다).
    fn not_reachable_kind(&self, ip: Ipv4Addr) -> bool {
        if self.foreign.contains(&ip) {
            return true;
        }
        if is_tailscale(ip) || ip.is_loopback() {
            return false;
        }
        let net = lock(&self.net.inner);
        !net.addrs
            .iter()
            .any(|addr| same_subnet(addr.ip, ip, addr.prefix_len))
    }

    /// 응답이 없을 때 보여 줄 문제.
    fn no_answer_problem(&self, ip: Ipv4Addr, refused: bool) -> LinkProblem {
        if let Some(name) = (self.known_atem)(ip) {
            let mut problem = LinkProblem::new(LinkProblemCode::LooksLikeAtem);
            problem.product_name = Some(name);
            problem.refused = refused;
            return problem;
        }
        let mut problem = LinkProblem::new(LinkProblemCode::NoAnswer);
        problem.refused = refused;
        problem.not_tailscale = self.not_reachable_kind(ip);
        problem
    }
}

fn same_subnet(a: Ipv4Addr, b: Ipv4Addr, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let mask = u32::MAX << (32 - u32::from(prefix.min(32)));
    (u32::from(a) & mask) == (u32::from(b) & mask)
}

/// 보내는 PC의 식별 정보를 보고 받을지 정한다. 받으면 처음부터 띄울 경고를 돌려준다.
pub(crate) fn judge_sender(
    identity: &LinkIdentity,
    peer: &Ident,
) -> Result<Vec<LinkProblem>, LinkProblem> {
    if !compatible(identity.proto, peer.proto) {
        let mut problem = LinkProblem::new(LinkProblemCode::VersionIncompatible);
        problem.peer_version = Some(peer.app_version.clone());
        problem.peer_proto = Some(peer.proto);
        return Err(problem);
    }
    if peer.node == identity.node {
        return Err(LinkProblem::new(LinkProblemCode::SelfAddress));
    }
    if peer.has(wire::ident_flag::RECEIVING) {
        let code = if peer.source_node == identity.node {
            LinkProblemCode::Loop
        } else {
            LinkProblemCode::PeerReceiving
        };
        return Err(LinkProblem::new(code));
    }
    let mut warnings = Vec::new();
    if peer.app_version != identity.app_version {
        let mut warning = LinkProblem::new(LinkProblemCode::VersionMismatch);
        warning.peer_version = Some(peer.app_version.clone());
        warning.peer_proto = Some(peer.proto);
        warnings.push(warning);
    }
    Ok(warnings)
}

/// 보내는 쪽의 버전 앞부분([`wire::version_seen`])이 우리와 다른 프로토콜이면 안내할 문제를 돌려준다. 번호와 앱
/// 버전은 따로 싣는다(앱 버전을 몰라도 번호는 남긴다).
/// 상대가 보내는 쪽 `TBid`로 밝혔으면 그 증거도 함께 돌려준다(버전 거절 통지만이면 없음: 안내만 하고 응답하지 않는다).
fn foreign_version(
    identity: &LinkIdentity,
    body: &[u8],
) -> Option<(LinkProblem, Option<wire::PeerProof>)> {
    let seen = wire::version_seen(body, identity.proto, Role::Sender)?;
    let mut problem = LinkProblem::new(LinkProblemCode::VersionIncompatible);
    problem.peer_proto = seen.proto;
    problem.peer_version = seen.app_version;
    Some((problem, seen.proof))
}

/// 패킷에 보내는 쪽 `TBid`(마법 값·역할)가 있는지.
fn carries_sender_ident(body: &[u8]) -> bool {
    atem_proto::commands(body)
        .any(|c| &c.name == wire::CMD_IDENT && wire::prove_ident(c.body, Role::Sender).is_some())
}

/// 확정 전 보내는 쪽 자리 후보 수 상한(같은 주소의 옛 자리 사본은 많아야 한두 개).
const MAX_CANDIDATES: usize = 4;
/// 기억하는 우리 TBid 송신 기록 수(늦은 Ack를 맞춰 보기 위해).
const MAX_IDENT_SENT: usize = 32;

/// 확정 전에 `TBid`로 밝힌 보내는 쪽 자리 하나.
struct Candidate {
    conn: u64,
    ident: Ident,
}

/// 보내는 쪽 자리 번호를 확정한다(그 자리가 지금 접속임이 증명됨). 그 자리가 밝힌 식별로 상대 정보를 맞춘다.
fn confirm(
    out: &mut Sender<'_>,
    candidates: &mut Vec<Candidate>,
    peer: &mut Option<Ident>,
    conn: u64,
    ctx: &ClientCtx,
    base_warnings: &mut Vec<LinkProblem>,
) {
    out.peer_conn = Some(conn);
    out.peer_confirmed = true;
    if let Some(found) = candidates.iter().position(|c| c.conn == conn) {
        let ident = candidates.swap_remove(found).ident;
        if peer.as_ref().is_none_or(|p| p.conn != ident.conn) {
            if let Ok(warnings) = judge_sender(&ctx.identity, &ident) {
                *base_warnings = warnings;
            }
            let (shown, early) = (ident.clone(), base_warnings.clone());
            ctx.update(|row| {
                row.peer = Some(shown);
                row.warnings = early;
            });
            *peer = Some(ident);
        }
    }
    candidates.clear();
}

/// 받은 상태로 띄울 경고를 만든다(버전 경고는 앞에서 정해 둔다).
pub(crate) fn state_warnings(base: &[LinkProblem], state: &State) -> Vec<LinkProblem> {
    let mut warnings: Vec<LinkProblem> = base.to_vec();
    if !state.has_atem_target {
        warnings.push(LinkProblem::new(LinkProblemCode::PeerNoAtem));
    } else if !state.atem_connected {
        warnings.push(LinkProblem::new(LinkProblemCode::PeerAtemLost));
    }
    if state.sender_tallies > 0 {
        let mut warning = LinkProblem::new(LinkProblemCode::PeerHasTallies);
        warning.count = Some(state.sender_tallies);
        warnings.push(warning);
    }
    if state.receivers > 1 {
        let mut warning = LinkProblem::new(LinkProblemCode::ManyReceivers);
        warning.count = Some(state.receivers);
        warnings.push(warning);
    }
    warnings
}

/// 탈리에 보낼 플래그. 보내는 쪽이 ATEM에 연결돼 있지 않다고 알리면 모두 끈다.
pub(crate) fn frame_to_apply(state: &State) -> [u8; TALLY_SLOTS] {
    if state.atem_connected {
        state.frame
    } else {
        [0u8; TALLY_SLOTS]
    }
}

fn problem_for(reason: Reason) -> LinkProblem {
    LinkProblem::new(match reason {
        Reason::VersionIncompatible => LinkProblemCode::VersionIncompatible,
        Reason::SelfAddress => LinkProblemCode::SelfAddress,
        Reason::Chain | Reason::Declined => LinkProblemCode::PeerReceiving,
        Reason::Loop => LinkProblemCode::Loop,
        Reason::Full => LinkProblemCode::Full,
        Reason::Kicked => LinkProblemCode::Kicked,
        Reason::NowReceiving => LinkProblemCode::SourceNowReceiving,
        Reason::SendDisabled => LinkProblemCode::SendDisabled,
        Reason::Leaving => LinkProblemCode::LinkLost,
    })
}

/// 한 번의 접속 시도가 끝난 이유.
enum End {
    Changed,
    Closed,
    /// 받다가(또는 확인 중에) 끊겼다. 바로 다시 붙는다.
    Lost,
    /// 거절당했거나 거절했다. 잠시 뒤 다시 시도한다.
    Refused(LinkProblem),
    /// 멈춘다. 사용자가 다시 받기를 누를 때까지 붙지 않는다.
    Stopped(LinkProblem),
}

pub(crate) async fn run(ctx: ClientCtx, mut spec_rx: watch::Receiver<LinkSpec>) {
    loop {
        let spec = *spec_rx.borrow_and_update();
        ctx.mixer.set_link_frame(spec.generation, None);
        let Some(target) = spec.target else {
            let had = lock(&ctx.shared.inner).source.take().is_some();
            if had {
                let _ = ctx.events.send(Event::LinkChanged);
            }
            if spec_rx.changed().await.is_err() {
                return;
            }
            continue;
        };
        lock(&ctx.shared.inner).source = Some(SourceRow::new(target));
        let _ = ctx.events.send(Event::LinkChanged);
        if let Some(code) = spec.stopped {
            // 보내는 쪽이 끊은 채로 저장돼 있었다. 사용자가 다시 받기를 누를 때까지 기다린다.
            info!(?target, ?code, "멈춘 상태로 시작(다시 받기를 기다림)");
            ctx.update(|row| {
                row.state = LinkState::Stopped;
                row.problem = Some(LinkProblem::new(code));
            });
            if spec_rx.changed().await.is_err() {
                return;
            }
            continue;
        }
        info!(?target, "다른 TallyBridge에서 받기 시작");
        let mut ever_connected = false;
        loop {
            // 사용자가 누른 '받기 시작'·'다시 받기'는 이 출처에서 처음 받아질 때까지만 알린다.
            let retry_token = if ever_connected { 0 } else { spec.retry_token };
            let end = attempt(
                &ctx,
                target,
                spec.generation,
                retry_token,
                &mut spec_rx,
                &mut ever_connected,
            )
            .await;
            ctx.mixer.set_link_frame(spec.generation, None);
            let wait = match end {
                End::Changed => break,
                End::Closed => return,
                End::Lost => {
                    ctx.update(|row| {
                        if row.connected_since.take().is_some() {
                            row.reconnects = row.reconnects.saturating_add(1);
                        }
                        row.data = None;
                        // 경고는 직전 상태에 근거한 것이라 끊기면 더 이상 지금 사실이 아니다.
                        row.warnings.clear();
                        row.state = LinkState::Reconnecting;
                        row.problem = Some(LinkProblem::new(LinkProblemCode::LinkLost));
                    });
                    Some(Duration::from_millis(300))
                }
                End::Refused(problem) | End::Stopped(problem)
                    if !ever_connected && problem.code != LinkProblemCode::Full =>
                {
                    // 한 번도 받지 못한 새 출처가 거절됐다. 저절로 되돌리지 않는다(화면이 이유와 '이전 출처로 다시 연결'을 보인다).
                    warn!(?target, code = ?problem.code, "새 출처에서 받기가 거절됨");
                    let stop = matches!(
                        problem.code,
                        LinkProblemCode::SelfAddress | LinkProblemCode::Kicked
                    );
                    let shown = problem.clone();
                    ctx.update(|row| {
                        row.connected_since = None;
                        row.data = None;
                        row.state = if stop {
                            LinkState::Stopped
                        } else {
                            LinkState::Refused
                        };
                        row.problem = Some(shown);
                        row.warnings.clear();
                    });
                    if stop {
                        (ctx.on_event)(ClientEvent::Stopped {
                            generation: spec.generation,
                            problem,
                        });
                        None
                    } else {
                        Some(ctx.timings.link_refused_retry)
                    }
                }
                End::Refused(problem) => {
                    warn!(?target, code = ?problem.code, "받기가 거절됨(잠시 뒤 다시 시도)");
                    ctx.update(|row| {
                        row.connected_since = None;
                        row.data = None;
                        row.state = LinkState::Refused;
                        row.problem = Some(problem);
                        row.warnings.clear();
                    });
                    Some(ctx.timings.link_refused_retry)
                }
                End::Stopped(problem) => {
                    warn!(?target, code = ?problem.code, "받기를 멈춤");
                    let shown = problem.clone();
                    ctx.update(|row| {
                        row.connected_since = None;
                        row.data = None;
                        row.state = LinkState::Stopped;
                        row.problem = Some(shown);
                        row.warnings.clear();
                    });
                    (ctx.on_event)(ClientEvent::Stopped {
                        generation: spec.generation,
                        problem,
                    });
                    None
                }
            };
            let changed = match wait {
                Some(wait) => {
                    tokio::select! {
                        changed = spec_rx.changed() => Some(changed),
                        _ = tokio::time::sleep(wait) => None,
                    }
                }
                None => Some(spec_rx.changed().await),
            };
            match changed {
                Some(Ok(())) => break,
                Some(Err(_)) => return,
                None => {}
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// 마법 값 Hello를 보냈고 수락을 기다린다.
    Hello,
    /// 수락을 받았고 보내는 쪽 `TBid`를 기다린다(우리는 아직 아무 TB 명령도 보내지 않았다).
    AwaitIdent,
    /// 보내는 쪽이 밝혔고 우리 `TBid`를 보냈다. 상태를 기다린다.
    Handshake,
    Live,
}

/// 보내는 PC로 나가는 패킷. TB 명령은 [`Sender::app`] 하나로만 보낸다.
struct Sender<'a> {
    socket: &'a UdpSocket,
    session: u16,
    local_id: u16,
    /// 상대가 보내는 쪽 `TBid`(마법 값·역할)로 TallyBridge라고 밝힌 증거([`wire::prove_ident`]로만 생긴다).
    /// 없으면 공통 게이트가 TB 명령을 막는다(버전 거절·끊음 통지만 받은 때도 막힌다).
    peer_proof: Option<wire::PeerProof>,
    /// 이 접속(받기 시도 한 번)의 번호. 모든 TB 패킷의 봉투 `from`으로 나간다.
    own_conn: u64,
    /// 보내는 쪽 자리 번호(봉투 `to`로 되돌려 준다): 그 자리의 `TBid` 봉투 `from`. 확정 전([`Self::peer_confirmed`]
    /// 거짓)에는 잠정이라, 다른 자리의 `TBid`가 오면 그 번호로 바꾼다.
    peer_conn: Option<u64>,
    /// 보내는 쪽 자리 번호가 확정됐는지: 그 자리가 봉투 `to`에 우리 접속 번호를 실어 보냈을 때(우리 TBid를 받아
    /// 지금 접속임이 증명됨, 보통 첫 상태). 확정 뒤에는 다른 `from`을 모두 버린다.
    peer_confirmed: bool,
}

impl Sender<'_> {
    /// 상대가 밝혔다(게이트를 연다). 증거는 wire에서만 만든다.
    fn identified(&mut self, proof: wire::PeerProof) {
        self.peer_proof = Some(proof);
    }

    fn peer_identified(&self) -> bool {
        self.peer_proof.is_some()
    }
}

impl Sender<'_> {
    async fn raw(&self, bytes: &[u8]) {
        if let Err(e) = self.socket.send(bytes).await {
            debug!(%e, "보내는 PC로 송신 실패");
        }
    }

    /// TB 명령을 보낸다. 게이트를 통과해 보냈으면 그 packet id.
    async fn app(&mut self, payload: &[u8]) -> Option<u16> {
        let id = atem_proto::next_server_id(self.local_id);
        let bytes = wire::app_packet(
            self.peer_proof,
            self.session,
            id,
            self.own_conn,
            self.peer_conn.unwrap_or(0),
            payload,
        )?;
        self.local_id = id;
        self.raw(&bytes).await;
        Some(id)
    }
}

/// 카메라 이름을 판 번호대로 모아, 지금 받은 상태의 판 번호와 같은 완성본만 내보낸다(늦게 온 옛 판으로
/// 되돌아가지 않는다).
#[derive(Debug, Default)]
pub(crate) struct Names {
    assembler: NamesAssembler,
    complete: Option<(u32, Vec<(u8, String)>)>,
    shown: Option<u32>,
}

impl Names {
    pub(crate) fn add(&mut self, chunk: wire::NamesChunk) {
        if let Some((version, all)) = self.assembler.add(chunk) {
            let newer = self
                .complete
                .as_ref()
                .is_none_or(|(current, _)| !wire::version_older(version, *current));
            if newer {
                self.complete = Some((version, all));
            }
        }
    }

    /// 상태의 판 번호(`version`)에 맞는 완성본이 있고 아직 보이지 않았으면 돌려준다.
    pub(crate) fn ready_for(&mut self, version: u32) -> Option<Vec<(u8, String)>> {
        match &self.complete {
            Some((complete, all)) if *complete == version && self.shown != Some(version) => {
                self.shown = Some(version);
                Some(all.clone())
            }
            _ => None,
        }
    }
}

fn reason_for(problem: &LinkProblem) -> Reason {
    match problem.code {
        LinkProblemCode::VersionIncompatible => Reason::VersionIncompatible,
        LinkProblemCode::SelfAddress => Reason::SelfAddress,
        LinkProblemCode::Loop => Reason::Loop,
        LinkProblemCode::PeerReceiving => Reason::Chain,
        _ => Reason::Declined,
    }
}

async fn attempt(
    ctx: &ClientCtx,
    target: LinkTarget,
    generation: u64,
    retry_token: u64,
    spec_rx: &mut watch::Receiver<LinkSpec>,
    ever_connected: &mut bool,
) -> End {
    // 9910 등 받기에 쓸 수 없는 주소는 저장값에서 왔어도 여기서 한 번 더 막는다.
    if let Err(message) = target.validate() {
        warn!(?target, %message, "받기에 쓸 수 없는 주소");
        return End::Stopped(LinkProblem::new(LinkProblemCode::NoAnswer));
    }
    let socket = match UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await {
        Ok(socket) => socket,
        Err(e) => {
            warn!(%e, "받기 소켓을 열지 못함");
            return End::Refused(LinkProblem::new(LinkProblemCode::NoAnswer));
        }
    };
    if socket.connect(target.socket_addr()).await.is_err() {
        return End::Refused(LinkProblem::new(LinkProblemCode::NoAnswer));
    }
    let reconnecting = *ever_connected;
    ctx.update(|row| {
        row.peer = None;
        // 새 세션의 판 번호는 처음부터 다시 셀 수 있다(보내는 쪽 재시작). 예전 세션의 이름이 같은 번호로
        // 맞아떨어져 보이지 않게 비운다.
        row.aliases.clear();
        row.aliases_version = None;
        if row.state != LinkState::NoAnswer {
            row.state = if reconnecting {
                LinkState::Reconnecting
            } else {
                LinkState::Connecting
            };
        }
    });

    let mut out = Sender {
        socket: &socket,
        session: atem_proto::HELLO_SESSION,
        local_id: 0,
        peer_proof: None,
        // 이 접속의 번호. 같은 주소·포트로 다시 붙은 뒤 옛 세션·옛 실행의 패킷이 늦게 와도 가린다.
        own_conn: super::random_node(),
        peer_conn: None,
        peer_confirmed: false,
    };
    let started = Instant::now();
    let started_tokio = tokio::time::Instant::now();
    out.raw(&wire::tallybridge_hello()).await;
    let mut next_hello = started_tokio + ctx.timings.link_hello_retry;
    let no_answer_at = started_tokio + ctx.timings.link_no_answer;
    let mut no_answer_shown = false;
    let mut refused = false;

    let mut phase = Phase::Hello;
    let mut accepted_at = started_tokio;
    // 보낸 우리 TBid의 packet id와 그 봉투 to(어느 자리 후보로 보냈는지). 확정된 자리로 보낸 것의 Ack만 재송신을
    // 멈춘다(표준 Ack에는 봉투가 없어 확정 근거가 되지 못한다).
    let mut ident_sent: Vec<(u16, u64)> = Vec::new();
    // 확정 전에 TBid로 밝힌 보내는 쪽 자리 후보(같은 주소의 옛 자리 사본이 먼저 올 수 있다).
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut ident_acked = false;
    let mut next_ident = started_tokio;
    let mut next_report = started_tokio;
    // 확인 중에는 아무 패킷이나, 받는 중에는 온전한 상태 패킷만 끊김 시계를 되돌린다.
    let mut last_recv = started_tokio;
    let mut last_state = started_tokio;
    let mut peer: Option<Ident> = None;
    let mut base_warnings: Vec<LinkProblem> = Vec::new();
    let mut last_seq: Option<u32> = None;
    // 끊김 시계를 마지막으로 되돌린 상태 패킷의 packet id(이 접속 안에서 전진해야 새 수신이다).
    let mut last_state_id: Option<u16> = None;
    let mut names_version: Option<u32> = None;
    let mut names = Names::default();
    let mut buf = [0u8; 2048];

    loop {
        let timeout_at = match phase {
            Phase::Live => last_state + ctx.timings.link_timeout,
            // 수락만 하고 밝히지 않는 상대(표준 ATEM 방식만 아는 서비스)는 패킷을 계속 보내도 5초에 끝낸다.
            Phase::AwaitIdent => accepted_at + ctx.timings.link_timeout,
            _ => last_recv + ctx.timings.link_timeout,
        };
        tokio::select! {
            changed = spec_rx.changed() => {
                // 보내는 쪽이 5초를 기다리지 않고 바로 목록에서 빼게 알린다(상대가 밝힌 경우에만 나간다).
                out.app(&wire::encode_notice(wire::CMD_BYE, Reason::Leaving, ctx.identity.proto, &ctx.identity.app_version)).await;
                return if changed.is_err() { End::Closed } else { End::Changed };
            }
            _ = tokio::time::sleep_until(next_hello), if phase == Phase::Hello => {
                out.raw(&wire::tallybridge_hello()).await;
                let now = tokio::time::Instant::now();
                if now >= no_answer_at && reconnecting {
                    // 이 출처에서 이미 받다가 끊겨 다시 붙는 중이다. 그 주소는 TallyBridge였으므로 무응답을
                    // 'ATEM으로 보임'·주소 문제로 바꾸지 않고 링크 끊김 진단을 그대로 둔다.
                    next_hello = now + SLOW_HELLO;
                } else if now >= no_answer_at {
                    let problem = ctx.no_answer_problem(target.ip, refused);
                    if !no_answer_shown {
                        no_answer_shown = true;
                        warn!(?target, refused, code = ?problem.code, "보내는 PC가 응답하지 않음");
                    }
                    ctx.update(|row| {
                        row.state = LinkState::NoAnswer;
                        row.problem = Some(problem);
                    });
                    next_hello = now + SLOW_HELLO;
                } else {
                    next_hello = now + ctx.timings.link_hello_retry;
                }
            }
            _ = tokio::time::sleep_until(next_ident), if phase == Phase::Handshake && !ident_acked => {
                let payload = wire::encode_ident(&ctx.own_ident(retry_token));
                // 확정 전에는 TBid를 보낸 자리 후보마다 한 통씩(봉투 to만 다르다). 보내는 쪽은 지금 자리로 온 것만
                // 받아 주므로 옛 자리 사본을 먼저 받았어도 지금 자리와 이어진다.
                let targets: Vec<u64> = if out.peer_confirmed || candidates.is_empty() {
                    out.peer_conn.into_iter().collect()
                } else {
                    candidates.iter().map(|c| c.conn).collect()
                };
                let latest = out.peer_conn;
                for to in targets {
                    out.peer_conn = Some(to);
                    if let Some(id) = out.app(&payload).await {
                        ident_sent.push((id, to));
                        if ident_sent.len() > MAX_IDENT_SENT {
                            ident_sent.remove(0);
                        }
                    }
                }
                out.peer_conn = latest;
                next_ident = tokio::time::Instant::now() + ctx.timings.link_handshake_resend;
            }
            _ = tokio::time::sleep_until(next_report), if phase == Phase::Live => {
                out.app(&wire::encode_report(&(ctx.report)())).await;
                next_report = tokio::time::Instant::now() + ctx.timings.link_report;
            }
            _ = tokio::time::sleep_until(timeout_at), if phase != Phase::Hello => {
                if phase == Phase::AwaitIdent {
                    warn!(?target, "Hello에는 답했지만 TallyBridge라고 밝히지 않음");
                    return End::Refused(LinkProblem::new(LinkProblemCode::NotTallyBridge));
                }
                warn!(?target, "보내는 PC에서 5초 동안 상태를 받지 못해 탈리를 끄고 다시 붙음");
                return End::Lost;
            }
            received = socket.recv(&mut buf) => {
                let n = match received {
                    Ok(n) => n,
                    Err(e) => {
                        if e.kind() == std::io::ErrorKind::ConnectionRefused
                            || e.kind() == std::io::ErrorKind::ConnectionReset
                        {
                            refused = true;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        continue;
                    }
                };
                let datagram = &buf[..n];
                let Ok(header) = Header::parse(datagram) else { continue };
                if header.has(flag::HELLO) {
                    if phase != Phase::Hello {
                        // 받는 쪽은 Hello를 이 접속의 Hello 단계에서만 보낸다. 그 뒤에 오는 수락·가득 참은 같은
                        // 핸드셰이크의 늦거나 중복된 사본이다(보내는 쪽은 Hello Ack를 받을 때까지 수락을 250ms마다
                        // 다시 보낸다). 받는 중이면 아무것도 바꾸지 않는다(끊거나 소등하지 않는다). 보내는 쪽의 진짜
                        // 재시작은 상태가 끊겨 5초 무수신으로, 또는 다른 식별 번호의 TBid로 알아본다.
                        if phase != Phase::Live {
                            out.raw(&atem_proto::hello_ack_for(out.session, header.packet_id)).await;
                        }
                        continue;
                    }
                    if atem_proto::hello_code(datagram) == Some(hello::FULL) {
                        return End::Refused(LinkProblem::new(LinkProblemCode::Full));
                    }
                    match phase {
                        Phase::Hello => {
                            // Hello 수락이 왔다. 표준 Hello Ack만 보내고 상대가 밝히기를 기다린다.
                            phase = Phase::AwaitIdent;
                            accepted_at = tokio::time::Instant::now();
                            let rtt = started.elapsed();
                            ctx.update(|row| {
                                row.rtt = Some(rtt);
                                row.state = LinkState::Handshaking;
                                if row.problem.as_ref().is_some_and(|p| matches!(p.code, LinkProblemCode::NoAnswer | LinkProblemCode::LooksLikeAtem)) {
                                    row.problem = None;
                                }
                            });
                        }
                        Phase::AwaitIdent | Phase::Handshake | Phase::Live => {}
                    }
                    last_recv = tokio::time::Instant::now();
                    out.session = header.session;
                    out.raw(&atem_proto::hello_ack_for(out.session, header.packet_id)).await;
                    continue;
                }
                if phase == Phase::Hello {
                    continue;
                }
                let body = &datagram[atem_proto::HEADER_LEN..];
                // (1) 봉투 대조: 다른 접속을 명시한 봉투(옛 세션·옛 실행의 사본)는 버전을 읽기 전에 버린다. 보내는 쪽
                // 자리 번호는 확정된 뒤에만 from 대조에 쓴다(확정 전에는 잠정 후보).
                let confirmed_peer = if out.peer_confirmed { out.peer_conn } else { None };
                let arrival = wire::arrival(body, out.own_conn, confirmed_peer, true);
                let envelope = match arrival {
                    wire::Arrival::Stale => continue,
                    wire::Arrival::Current(envelope) => Some(envelope),
                    wire::Arrival::Unenveloped | wire::Arrival::Standard => None,
                };
                if let Some(envelope) = envelope {
                    if !out.peer_confirmed && !candidates.is_empty() {
                        if envelope.to == out.own_conn && candidates.iter().any(|c| c.conn == envelope.from) {
                            // 그 자리가 우리 접속 번호를 실어 보냈다: 우리 TBid를 받은 지금 자리임이 증명됐다.
                            confirm(&mut out, &mut candidates, &mut peer, envelope.from, ctx, &mut base_warnings);
                        } else if !candidates.iter().any(|c| c.conn == envelope.from)
                            && !carries_sender_ident(body)
                        {
                            // 확정 전, 어느 후보도 아닌 자리의 식별 아닌 패킷(옛 자리의 늦은 사본)은 버린다.
                            continue;
                        }
                    }
                }
                // (2) 버전 앞부분: 식별 대기 중이면 지금 접속의 패킷이나 봉투 없는(형식이 다른) 패킷의 앞부분을 전체
                // 해석보다 먼저 본다. 프로토콜이 다르면 버전 안내를 한다. 상대가 보내는 쪽 TBid(마법 값·역할)로 밝혔을
                // 때만 그 PC에도 지금 형식의 버전 거절을 보낸다(받은 봉투의 from으로 주소를 맞춘다). 버전 거절 통지만
                // 받았으면 안내만 남기고 어떤 TB 명령도 보내지 않는다(게이트가 증거 없이는 막는다).
                if phase == Phase::AwaitIdent && arrival != wire::Arrival::Standard {
                    if let Some((problem, proof)) = foreign_version(&ctx.identity, body) {
                        warn!(?target, peer_proto = ?problem.peer_proto, peer_version = ?problem.peer_version, identified = proof.is_some(), "연동 프로토콜이 다른 TallyBridge");
                        if let Some(proof) = proof {
                            out.identified(proof);
                            if let Some(envelope) = envelope {
                                out.peer_conn = Some(envelope.from);
                            }
                            out.app(&wire::encode_notice(wire::CMD_BYE, Reason::VersionIncompatible, ctx.identity.proto, &ctx.identity.app_version)).await;
                        }
                        return End::Refused(problem);
                    }
                }
                // 봉투 없는 연동 패킷은 진단 말고는 쓰지 않는다(Ack·수신 시각·순번·점등·타이머를 건드리지 않는다).
                if arrival == wire::Arrival::Unenveloped {
                    continue;
                }
                last_recv = tokio::time::Instant::now();
                out.session = header.session;
                if header.has(flag::ACK) {
                    // 표준 Ack에는 봉투가 없어 어느 접속의 확인인지 알 수 없다(이전 연결의 늦은 Ack가 같은 번호일 수
                    // 있다). 자리 번호를 확정하거나 다른 후보로의 식별 송신을 멈추는 데 쓰지 않는다. 확정된 자리로 보낸
                    // 우리 TBid의 Ack만 재송신을 멈춘다.
                    let acked_confirmed = ident_sent.iter().any(|&(id, to)| {
                        id == header.acked_id && out.peer_confirmed && out.peer_conn == Some(to)
                    });
                    if acked_confirmed {
                        ident_acked = true;
                    }
                }
                if !header.has(flag::ACK_REQUEST) {
                    continue;
                }
                // 표준 Ack(명령 아님).
                out.raw(&atem_proto::ack(out.session, header.packet_id)).await;
                let mut incoming = State::blank();
                let mut got_state = false;
                let mut got_meta = false;
                for cmd in atem_proto::commands(&datagram[atem_proto::HEADER_LEN..]) {
                    match &cmd.name {
                        name if name == wire::CMD_IDENT => {
                            let from = envelope.map_or(0, |e| e.from);
                            // 확정 전 다른 자리의 TBid(같은 주소·포트 재접속에서 옛 자리 사본이 먼저 왔을 수 있다):
                            // 후보로 더해 그 자리에도 우리를 밝힌다. 지금 자리만 받아 주고, 그 답으로 확정된다.
                            let another_slot = phase == Phase::Handshake
                                && !out.peer_confirmed
                                && !candidates.iter().any(|c| c.conn == from);
                            if phase != Phase::AwaitIdent && !another_slot {
                                // 확인 뒤에 온 TBid: 같은 상대의 재송신 사본이면 무시한다. 다른 식별 번호면 보내는
                                // 쪽이 바뀌었거나 다시 시작한 것이다(받던 상태를 믿을 수 없어 끄고 새로 붙는다).
                                let restarted = wire::decode_ident(cmd.body).is_some_and(|ident| {
                                    ident.role == Role::Sender
                                        && peer.as_ref().is_some_and(|p| p.node != ident.node)
                                });
                                if restarted && out.peer_confirmed {
                                    warn!(?target, "보내는 PC의 식별 번호가 바뀌어 새로 붙음");
                                    return End::Lost;
                                }
                                continue;
                            }
                            // 마법 값과 보내는 역할이 맞는 TBid만 "TallyBridge라고 밝힘"으로 친다(게이트 증거).
                            let Some(proof) = wire::prove_ident(cmd.body, Role::Sender) else { continue };
                            let Some(mut ident) = wire::decode_ident(cmd.body) else { continue };
                            out.identified(proof);
                            // 보내는 쪽 자리 번호(봉투 from). 우리 TBid 봉투의 to로 되돌려 준다(확정 전에는 후보).
                            ident.conn = from;
                            out.peer_conn = Some(from);
                            if another_slot {
                                info!(?target, "확정 전 다른 자리의 식별: 그 자리에도 밝힘");
                            }
                            let shown = ident.clone();
                            match judge_sender(&ctx.identity, &ident) {
                                Ok(warnings) => {
                                    info!(?target, name = %ident.name, version = %ident.app_version, "보내는 PC 확인");
                                    base_warnings = warnings;
                                    let early = base_warnings.clone();
                                    ctx.update(|row| {
                                        row.peer = Some(shown);
                                        row.warnings = early;
                                    });
                                    candidates.push(Candidate { conn: from, ident: ident.clone() });
                                    if candidates.len() > MAX_CANDIDATES {
                                        candidates.remove(0);
                                    }
                                    peer = Some(ident);
                                    // 이제 우리를 밝힌다(확인 올 때까지 다시 보냄. 확정 전에는 후보 자리마다 한 통씩).
                                    phase = Phase::Handshake;
                                    ident_acked = false;
                                    next_ident = tokio::time::Instant::now();
                                }
                                Err(problem) => {
                                    ctx.update(|row| row.peer = Some(shown));
                                    // 왜 받지 않는지 보내는 쪽에도 알린다(보내는 쪽 화면의 거절 기록).
                                    let reason = reason_for(&problem);
                                    out.app(&wire::encode_notice(wire::CMD_BYE, reason, ctx.identity.proto, &ctx.identity.app_version)).await;
                                    return if problem.code == LinkProblemCode::SelfAddress {
                                        End::Stopped(problem)
                                    } else {
                                        End::Refused(problem)
                                    };
                                }
                            }
                        }
                        name if name == wire::CMD_STATE => {
                            if peer.is_some() && wire::decode_state_into(cmd.body, &mut incoming).is_some() {
                                got_state = true;
                            }
                        }
                        name if name == wire::CMD_META => {
                            if peer.is_some() && wire::decode_meta_into(cmd.body, &mut incoming).is_some() {
                                got_meta = true;
                            }
                        }
                        name if name == wire::CMD_NAMES => {
                            if peer.is_some() {
                                if let Some(chunk) = wire::decode_names(cmd.body) {
                                    names.add(chunk);
                                }
                            }
                        }
                        name if name == wire::CMD_REJECT => {
                            if !out.peer_identified() {
                                continue;
                            }
                            // 이 접속의 거절이다(패킷 봉투로 이미 가렸다).
                            let notice = wire::decode_notice(cmd.body);
                            let reason = notice.reason;
                            let mut problem = problem_for(reason);
                            // 번호와 앱 버전은 따로 남긴다(앱 버전이 비어도 번호는 보인다).
                            problem.peer_proto = notice.proto;
                            problem.peer_version = notice.app_version;
                            return if matches!(reason, Reason::Kicked | Reason::SelfAddress) {
                                End::Stopped(problem)
                            } else {
                                End::Refused(problem)
                            };
                        }
                        name if name == wire::CMD_BYE => {
                            if !out.peer_identified() {
                                continue;
                            }
                            // 이 접속의 끊음이다(패킷 봉투로 이미 가렸다: 옛 세션의 끊음은 새 연결을 멈추지 않는다).
                            let reason = wire::decode_notice(cmd.body).reason;
                            return match reason {
                                Reason::Kicked => End::Stopped(problem_for(reason)),
                                Reason::Leaving => End::Lost,
                                _ => End::Refused(problem_for(reason)),
                            };
                        }
                        _ => {}
                    }
                }
                if got_state && got_meta {
                    let newer = last_seq.is_none_or(|last| {
                        let ahead = incoming.seq.wrapping_sub(last);
                        ahead != 0 && ahead < 0x8000_0000
                    });
                    // 끊김 시계는 새 순번이나 지금 순번의 **주기 갱신**만 되돌린다. 보내는 쪽은 갱신·재전송마다 새
                    // packet id를 쓰므로, 같은 순번이면 packet id가 이 접속 안에서 앞으로 나간 것만 갱신으로 본다.
                    // 옛 순번의 사본과 이미 받은 패킷의 중복 사본(늦게 도착)은 수신으로 치지 않는다(그래야 마지막
                    // 유효 상태 뒤 5초에 꺼진다).
                    let advanced = last_state_id.is_none_or(|last| {
                        let ahead = atem_proto::id_ahead_by(last, header.packet_id);
                        ahead != 0 && ahead < 0x4000
                    });
                    if newer || (last_seq == Some(incoming.seq) && advanced) {
                        last_state_id = Some(header.packet_id);
                        last_state = tokio::time::Instant::now();
                        // 화면의 '마지막 수신'도 끊김 판정과 같은 기준(유효한 상태)으로 둔다.
                        if let Some(row) = lock(&ctx.shared.inner).source.as_mut() {
                            row.last_recv = Some(Instant::now());
                        }
                    }
                    if newer {
                        last_seq = Some(incoming.seq);
                        names_version = Some(incoming.names_version);
                        // 출처 세대와 함께 넘긴다. 그사이 출처가 바뀌었으면 믹서가 버린다.
                        ctx.mixer
                            .set_link_frame(generation, Some(frame_to_apply(&incoming)));
                        let first = phase != Phase::Live;
                        phase = Phase::Live;
                        if first {
                            info!(?target, "보내는 PC에서 상태를 받기 시작");
                            next_report = tokio::time::Instant::now();
                            // 자동 재시도 토큰은 처음 한 번만 소진한다(ever_connected). 복구용 이전 출처(이름 포함)는 세션마다
                            // 첫 유효 상태에서 갱신한다: 보내는 PC가 이름을 바꾸고 다시 켜져 자동으로 다시 붙으면 새 이름이 남는다.
                            *ever_connected = true;
                            (ctx.on_event)(ClientEvent::Connected { generation });
                        }
                        let warnings = state_warnings(&base_warnings, &incoming);
                        // 이 상태의 판과 같은 이름이 다 모였으면 상태와 같은 잠금 안에서 함께 바꾼다.
                        let fresh = names.ready_for(incoming.names_version);
                        let version = incoming.names_version;
                        ctx.update(|row| {
                            if first {
                                row.connected_since = Some(Instant::now());
                            }
                            row.state = LinkState::Connected;
                            row.problem = None;
                            row.warnings = warnings;
                            row.data = Some(incoming);
                            if let Some(all) = fresh {
                                row.aliases = all;
                                row.aliases_version = Some(version);
                            }
                        });
                    }
                }
                // 지금 상태의 판 번호와 같은 완성본만 보인다(옛 판 조각이 늦게 와도 되돌아가지 않는다).
                if let Some(version) = names_version {
                    if let Some(all) = names.ready_for(version) {
                        ctx.update(|row| {
                            row.aliases = all;
                            row.aliases_version = Some(version);
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::model::{AtemState, Mode};

    fn identity(node: u64, version: &str) -> LinkIdentity {
        LinkIdentity {
            node,
            install: node + 1000,
            proto: 1,
            min_proto: 1,
            app_version: version.into(),
        }
    }

    fn sender(node: u64) -> Ident {
        Ident {
            proto: 1,
            min_proto: 1,
            role: Role::Sender,
            flags: wire::ident_flag::ATEM_CONNECTED | wire::ident_flag::HAS_ATEM_TARGET,
            node,
            source_node: 0,
            link_port: 9911,
            install: node + 1000,
            retry_token: 0,
            app_version: "0.1.0".into(),
            name: "청년부 맥미니".into(),
            conn: node + 5000,
        }
    }

    #[test]
    fn r27_01_02_the_version_prefix_decides_before_anything_else() {
        let me = identity(1, "0.1.0");
        // 지금 형식의 TBid라도 프로토콜이 다르면(하한을 우리 버전으로 알려도) 버전 안내.
        let newer = Ident {
            proto: me.proto + 1,
            min_proto: me.proto,
            ..sender(5)
        };
        let body = wire::encode_ident(&newer);
        let found = foreign_version(&me, &body);
        assert!(found.is_some(), "버전이 다르면 안내");
        let (problem, proof) =
            found.unwrap_or_else(|| (LinkProblem::new(LinkProblemCode::NoAnswer), None));
        assert!(proof.is_some(), "보내는 쪽 TBid로 밝혔다");
        assert_eq!(problem.code, LinkProblemCode::VersionIncompatible);
        assert_eq!(problem.peer_proto, Some(me.proto + 1));
        assert_eq!(problem.peer_version.as_deref(), Some("0.1.0"));
        // 같은 프로토콜이면 버전 안내 없음(나머지 판정으로 넘어간다).
        assert!(foreign_version(&me, &wire::encode_ident(&sender(5))).is_none());
        // 뒤쪽 형식이 다른 미래 TBid도 앞부분으로 판정한다(앱 버전은 모름).
        let mut future = wire::MAGIC.to_vec();
        future.extend_from_slice(&9u16.to_be_bytes());
        future.extend_from_slice(&9u16.to_be_bytes());
        future.push(1);
        future.extend_from_slice(&[0xEE; 3]);
        let (problem, proof) =
            foreign_version(&me, &atem_proto::encode_command(wire::CMD_IDENT, &future)).unwrap();
        assert_eq!((problem.peer_proto, problem.peer_version), (Some(9), None));
        assert!(proof.is_some());
        // R29-01: 버전 거절 통지만이면 안내는 하되 증거가 없다(전용 응답을 보내지 않는다).
        let notice = wire::encode_notice(wire::CMD_REJECT, Reason::VersionIncompatible, 9, "");
        let (problem, proof) = foreign_version(&me, &notice).unwrap();
        assert_eq!(
            (problem.code, problem.peer_proto),
            (LinkProblemCode::VersionIncompatible, Some(9))
        );
        assert!(proof.is_none());
    }

    #[test]
    fn judges_sender() {
        let me = identity(5, "0.1.0");
        assert_eq!(judge_sender(&me, &sender(6)), Ok(Vec::new()));
        assert_eq!(
            judge_sender(&me, &sender(5)).unwrap_err().code,
            LinkProblemCode::SelfAddress
        );
        let mut chain = sender(6);
        chain.flags |= wire::ident_flag::RECEIVING;
        chain.source_node = 9;
        assert_eq!(
            judge_sender(&me, &chain).unwrap_err().code,
            LinkProblemCode::PeerReceiving
        );
        chain.source_node = 5;
        assert_eq!(
            judge_sender(&me, &chain).unwrap_err().code,
            LinkProblemCode::Loop
        );
        let mut newer = sender(6);
        newer.proto = 3;
        newer.min_proto = 2;
        newer.app_version = "0.3.0".into();
        let problem = judge_sender(&me, &newer).unwrap_err();
        assert_eq!(problem.code, LinkProblemCode::VersionIncompatible);
        assert_eq!(problem.peer_version.as_deref(), Some("0.3.0"));
        let mut patch = sender(6);
        patch.app_version = "0.1.1".into();
        let warnings = judge_sender(&me, &patch).unwrap();
        assert_eq!(warnings[0].code, LinkProblemCode::VersionMismatch);
    }

    fn state() -> State {
        State {
            seq: 1,
            atem_connected: true,
            has_atem_target: true,
            atem_state: Some(AtemState::Connected),
            mode: Mode::Tlin,
            input_count: Some(8),
            sender_tallies: 0,
            receivers: 1,
            ..State::blank()
        }
    }

    #[test]
    fn warnings_follow_sender_state() {
        let mut state = state();
        assert!(state_warnings(&[], &state).is_empty());
        state.atem_connected = false;
        assert_eq!(
            state_warnings(&[], &state)[0].code,
            LinkProblemCode::PeerAtemLost
        );
        state.has_atem_target = false;
        assert_eq!(
            state_warnings(&[], &state)[0].code,
            LinkProblemCode::PeerNoAtem
        );
        state.sender_tallies = 2;
        state.receivers = 3;
        let codes: Vec<LinkProblemCode> =
            state_warnings(&[], &state).iter().map(|w| w.code).collect();
        assert_eq!(
            codes,
            vec![
                LinkProblemCode::PeerNoAtem,
                LinkProblemCode::PeerHasTallies,
                LinkProblemCode::ManyReceivers
            ]
        );
    }

    #[test]
    fn lights_are_dark_whenever_the_sender_has_no_atem() {
        let mut state = state();
        state.frame[0] = 1;
        assert_eq!(frame_to_apply(&state)[0], 1);
        state.atem_connected = false;
        assert!(
            frame_to_apply(&state).iter().all(|f| *f == 0),
            "끊김 통지와 함께 온 불은 켜지 않는다"
        );
    }

    fn chunks(version: u32, names: &[(u8, String)]) -> Vec<wire::NamesChunk> {
        wire::encode_names(version, names, 300)
            .iter()
            .map(|c| wire::decode_names(atem_proto::commands(c).next().unwrap().body).unwrap())
            .collect()
    }

    #[test]
    fn names_never_go_back_to_an_older_version() {
        let old: Vec<(u8, String)> = (1..=40u8)
            .map(|n| (n, format!("옛 이름 {n} {}", "가".repeat(12))))
            .collect();
        let new: Vec<(u8, String)> = (1..=40u8)
            .map(|n| (n, format!("새 이름 {n} {}", "가".repeat(12))))
            .collect();
        let (old, new) = (chunks(1, &old), chunks(2, &new));
        assert!(old.len() > 1 && new.len() > 1);
        let mut names = Names::default();
        // 새 판 조각 사이에 옛 판 조각이 늦게 끼어도 새 판은 모인다.
        names.add(new[0].clone());
        for part in &old {
            names.add(part.clone());
        }
        for part in &new[1..] {
            names.add(part.clone());
        }
        assert!(names.ready_for(1).is_none(), "옛 판은 내보내지 않는다");
        let shown = names.ready_for(2).unwrap();
        assert!(shown[0].1.starts_with("새 이름 1 "));
        assert!(names.ready_for(2).is_none(), "한 번만 내보낸다");
        // 새 판이 다 모인 뒤 옛 판 전체가 늦게 와도 되돌아가지 않는다.
        for part in &old {
            names.add(part.clone());
        }
        assert!(names.ready_for(1).is_none());
        // 상태가 아직 옛 판을 가리키면 새 판 완성본도 기다린다.
        let mut waiting = Names::default();
        for part in &new {
            waiting.add(part.clone());
        }
        assert!(waiting.ready_for(1).is_none());
        assert!(waiting.ready_for(2).is_some());
    }

    #[test]
    fn subnet_check() {
        let a = Ipv4Addr::new(192, 168, 10, 20);
        assert!(same_subnet(a, Ipv4Addr::new(192, 168, 10, 240), 24));
        assert!(!same_subnet(a, Ipv4Addr::new(192, 168, 11, 240), 24));
        assert!(same_subnet(a, Ipv4Addr::new(10, 0, 0, 1), 0));
    }
}
