//! 보내는 쪽: 연동 포트(UDP 9911)에서 받는 PC를 받는다.
//!
//! 상태 기계([`ServerCore`])는 소켓 없이 돌아 단위 시험을 한다. 흐름:
//!
//! ```text
//! 받는 쪽 → Hello(표준 20바이트, 끝 4바이트에 마법 값)   보내는 쪽 → Hello 수락(표준)
//! 받는 쪽 → Hello Ack(표준)                            보내는 쪽 → TBid(마법 값 Hello를 보낸 상대에게만)
//! 받는 쪽 → TBid(보내는 쪽 TBid를 받은 뒤에만)           보내는 쪽 → 판정: 맞으면 TBst/TBmt/TBnm, 아니면 TBrj
//! 이후: 상태 변경 즉시 · 확인 없으면 100ms마다 · 변경 없어도 1초마다 TBst+TBmt(+이름 조각)
//!       받는 쪽은 1초마다 TBrp(탈리 접속 수). 5초 무수신이면 그 받는 PC를 뺀다.
//! ```
//!
//! 표준 Hello(마법 값 없음)만 보낸 상대에게는 표준 Hello 수락 말고는 아무것도 보내지 않는다. 모든 `TB`
//! 명령은 [`push_packet`] → [`wire::app_packet`] 게이트를 거치고, 게이트는 그 자리가 밝혀지지
//! 않았으면 패킷을 만들지 않는다. 그런 자리는 보내기 끄기·받는 쪽 전환 때도 통지 없이 정리한다.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use atem_proto::{flag, hello, Header};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, watch};
use tracing::{debug, error, info, warn};

use super::wire::{self, Ident, Reason, Report, Role, State};
use super::{
    compatible, DepartedRow, KickResult, LinkCmd, LinkIdentity, LinkShared, ReceiverRow, RefusalRow,
};
use crate::config::KickedReceiver;
use crate::defaults::{Timings, MAX_LINK_PEERS, TALLY_SLOTS};
use crate::mixer::{Frame, MapTable};
use crate::model::{AtemState, BindErrorKind, Event, LinkProblemCode, Mode, ServerState};
use crate::util::lock;

/// 확인받지 못한 상태 패킷 id를 기억하는 개수.
const UNACKED_KEEP: usize = 16;
/// 끊은 받는 PC를 기억하는 개수(넘으면 오래된 것부터 잊는다).
const MAX_KICKED: usize = 32;
/// 받는 PC의 탈리 보고를 지금 접속으로 믿는 시간(보고 주기 1초의 3배). 넘으면 '확인 중'으로 본다.
const REPORT_FRESH: Duration = Duration::from_secs(3);
/// 표식 없는 Hello(일반 ATEM 클라이언트) 자리 수 상한. 받는 PC 자리([`MAX_LINK_PEERS`])와 따로 센다.
const MAX_UNMARKED: usize = 16;
/// 거절·끊음 패킷을 몇 번 보낼지(유실 대비).
const FAREWELL_COPIES: usize = 3;
/// 화면용 받는 PC 목록(마지막 수신·재송신 횟수)을 갱신하는 최대 간격.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(200);

/// 보내는 쪽이 받는 PC에게 알릴 이 PC의 상태(받는 PC 수는 상태 기계가 채운다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SenderMeta {
    pub atem_connected: bool,
    pub has_atem_target: bool,
    pub atem_state: Option<AtemState>,
    pub mode: Mode,
    pub input_count: Option<u8>,
    pub sender_tallies: u32,
    pub table: MapTable,
    pub product_name: Option<String>,
    pub profile_key: Option<String>,
    pub aliases: Vec<(u8, String)>,
    /// 이 PC가 다른 TallyBridge에서 받는 중이면 `Some(출처 식별 번호, 모르면 0)`.
    pub receiving: Option<u64>,
    /// 이 PC의 네트워크에서 ATEM이 검색되는지.
    pub sees_atem: bool,
    /// 이 PC 이름.
    pub name: String,
    /// '이 PC에서 보내기'가 켜져 있는지. 꺼져 있으면 받기 요청을 모두 거절한다.
    pub send_enabled: bool,
    /// 매핑 전 ATEM 입력별 플래그(입력 1부터). 받는 쪽 화면용.
    pub inputs: Vec<u8>,
    /// 지금 장비의 카메라 이름을 아직 모른다(받는 쪽은 이름을 "확인 중"으로 둔다).
    pub names_pending: bool,
}

impl Default for SenderMeta {
    fn default() -> Self {
        SenderMeta {
            atem_connected: false,
            has_atem_target: false,
            atem_state: None,
            mode: crate::defaults::DEFAULT_MODE,
            input_count: None,
            sender_tallies: 0,
            table: crate::mixer::identity_table(),
            product_name: None,
            profile_key: None,
            aliases: Vec::new(),
            receiving: None,
            sees_atem: false,
            name: String::new(),
            send_enabled: false,
            inputs: Vec::new(),
            names_pending: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Hello 수락을 보냈고 Hello Ack를 기다린다.
    Hello,
    /// (마법 값 Hello를 보낸 자리만) 우리 TBid를 보냈고 받는 쪽 TBid를 기다린다.
    Ident,
    /// 받아 주었고 상태를 보내는 중.
    Live,
}

#[derive(Debug)]
struct Peer {
    phase: Phase,
    /// 이 자리(접속)의 번호. 자리를 만들 때마다 새로 뽑고 우리 `TBid`로 알린다. 세션을 바꾸는 통지에 실어, 같은
    /// 주소·포트로 다시 붙은 뒤 옛 세션의 통지가 늦게 와도 가린다.
    conn: u64,
    /// 형식이 다른 버전이라는 진단을 이미 남겼는지(사본마다 거절 기록을 늘리지 않게).
    diagnosed: bool,
    /// 받는 PC의 이 접속 번호: 이 자리에서 처음 받은 지금 접속의 패킷 봉투 `from`. 이 자리로 보내는 모든 패킷
    /// (상태·거절·끊음)의 봉투 `to`로 돌려준다.
    peer_conn: Option<u64>,
    /// 상대가 마법 값 Hello로 TallyBridge라고 밝혔는지. 거짓이면 게이트가 TB 명령을 막는다.
    marked: bool,
    /// 표식 Hello로 받은 게이트 증거(`marked`일 때만 있다). TB 패킷은 이것으로만 나간다.
    proof: Option<wire::PeerProof>,
    session: u16,
    local_id: u16,
    unacked: Vec<u16>,
    ident_id: Option<u16>,
    ident_acked: bool,
    ident: Option<Ident>,
    report: Report,
    /// 마지막으로 반영한 유효한 탈리 접속 보고(TBrp)의 시각(없으면 아직 보고 전 = '모름').
    report_at: Option<Instant>,
    /// 반영한 마지막 보고의 packet id. 순서가 바뀌어 늦게 온 예전 보고로 되돌아가지 않게 한다.
    report_id: Option<u16>,
    last_recv: Instant,
    last_handshake: Instant,
    last_state: Instant,
    connected_at: Instant,
    resends: u32,
    /// 다음에 실을 이름 조각 번호(조각이 여럿일 때 돌아가며 싣는다).
    next_chunk: usize,
}

/// 상태 기계가 알리는 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Note {
    /// 받는 PC가 붙었다.
    Joined(SocketAddrV4, Ident),
    /// 받는 PC가 빠졌다(의도한 끊김: 받는 쪽이 끝냄, 이 PC에서 끊음 등).
    Left(SocketAddrV4, String),
    /// 받는 PC가 응답 없이 사라졌다(문제로 알린다).
    Lost(SocketAddrV4, Ident),
    /// 받기 요청을 거절했다.
    Refused {
        ip: Ipv4Addr,
        name: Option<String>,
        code: LinkProblemCode,
        peer_version: Option<String>,
        /// 그 PC의 연동 프로토콜 번호(TBid·거절 앞부분에서 읽은 것, 모르면 없음).
        peer_proto: Option<u16>,
        /// 그 PC가 스스로 밝힌 설치 번호(밝히기 전 거절이면 없음).
        install: Option<u64>,
    },
}

pub(crate) struct ServerCore {
    timings: Timings,
    identity: LinkIdentity,
    link_port: u16,
    meta: SenderMeta,
    frame: Frame,
    seq: u32,
    names_version: u32,
    base: Vec<u8>,
    chunks: Vec<Vec<u8>>,
    peers: HashMap<SocketAddrV4, Peer>,
    /// 이 PC에서 끊은 받는 PC(설치 번호). 그 PC가 사용자가 누른 '다시 받기'로 올 때까지 거절한다.
    kicked: Vec<KickedReceiver>,
    /// 끊은 목록이 바뀌었다(설정에 저장한다).
    pub kicked_changed: bool,
    pub out: Vec<(SocketAddrV4, Vec<u8>)>,
    pub notes: Vec<Note>,
    /// 받는 PC 목록이나 보고가 바뀌었다(스냅샷을 바로 갱신한다).
    pub dirty: bool,
}

fn code_of(reason: Reason) -> LinkProblemCode {
    match reason {
        Reason::VersionIncompatible => LinkProblemCode::VersionIncompatible,
        Reason::SelfAddress => LinkProblemCode::SelfAddress,
        Reason::Chain | Reason::NowReceiving | Reason::Leaving | Reason::Declined => {
            LinkProblemCode::PeerReceiving
        }
        Reason::Loop => LinkProblemCode::Loop,
        Reason::Full => LinkProblemCode::Full,
        Reason::Kicked => LinkProblemCode::Kicked,
        Reason::SendDisabled => LinkProblemCode::SendDisabled,
    }
}

/// 받는 PC의 식별 정보를 보고 받아 줄지 정한다.
pub(crate) fn judge_receiver(
    identity: &LinkIdentity,
    meta: &SenderMeta,
    peer: &Ident,
) -> Result<(), Reason> {
    if peer.role != Role::Receiver {
        return Err(Reason::Declined);
    }
    if !compatible(identity.proto, peer.proto) {
        return Err(Reason::VersionIncompatible);
    }
    if peer.node == identity.node {
        return Err(Reason::SelfAddress);
    }
    if let Some(source) = meta.receiving {
        // 받는 중인 TallyBridge는 출처가 될 수 없다(연쇄·순환 금지).
        return Err(if source != 0 && source == peer.node {
            Reason::Loop
        } else {
            Reason::Chain
        });
    }
    if !meta.send_enabled {
        return Err(Reason::SendDisabled);
    }
    Ok(())
}

/// TB 명령 패킷 하나를 내보낸다. 이 파일의 모든 TB 송신은 여기를 거치고, 여기서 게이트
/// ([`wire::app_packet`])가 밝혀지지 않은 자리를 막는다. 보냈으면 그 packet id.
fn push_packet(
    out: &mut Vec<(SocketAddrV4, Vec<u8>)>,
    addr: SocketAddrV4,
    peer: &mut Peer,
    payload: &[u8],
) -> Option<u16> {
    let id = atem_proto::next_server_id(peer.local_id);
    // 봉투: 이 자리 번호(from)와, 받는 PC가 지금 접속의 패킷으로 알린 번호(to, 받은 봉투의 from).
    let to = peer.peer_conn.unwrap_or(0);
    let bytes = wire::app_packet(peer.proof, peer.session, id, peer.conn, to, payload)?;
    peer.local_id = id;
    out.push((addr, bytes));
    Some(id)
}

/// 상태 패킷 하나(기본 + 이름 조각 하나)를 보낸다.
fn push_state(
    out: &mut Vec<(SocketAddrV4, Vec<u8>)>,
    addr: SocketAddrV4,
    peer: &mut Peer,
    base: &[u8],
    chunk: &[u8],
    now: Instant,
) {
    let mut payload = Vec::with_capacity(base.len() + chunk.len());
    payload.extend_from_slice(base);
    payload.extend_from_slice(chunk);
    let Some(id) = push_packet(out, addr, peer, &payload) else {
        return;
    };
    if peer.unacked.len() >= UNACKED_KEEP {
        peer.unacked.remove(0);
    }
    peer.unacked.push(id);
    peer.last_state = now;
}

impl ServerCore {
    pub(crate) fn new(
        timings: Timings,
        identity: LinkIdentity,
        link_port: u16,
        kicked: Vec<KickedReceiver>,
    ) -> ServerCore {
        let mut core = ServerCore {
            timings,
            identity,
            link_port,
            meta: SenderMeta::default(),
            frame: [0u8; TALLY_SLOTS],
            seq: 0,
            names_version: 0,
            base: Vec::new(),
            chunks: Vec::new(),
            peers: HashMap::new(),
            kicked,
            kicked_changed: false,
            out: Vec::new(),
            notes: Vec::new(),
            dirty: false,
        };
        core.rebuild(true);
        core
    }

    fn live_count(&self) -> u32 {
        self.peers
            .values()
            .filter(|p| p.phase == Phase::Live)
            .count() as u32
    }

    /// 보낼 상태를 다시 만든다. ATEM이 연결돼 있지 않으면 플래그는 모두 0으로 싣는다(끊김 비트와
    /// 켜진 불이 한 패킷에 같이 나가지 않게).
    fn rebuild(&mut self, names_changed: bool) {
        self.seq = self.seq.wrapping_add(1);
        if names_changed {
            self.names_version = self.names_version.wrapping_add(1);
        }
        let frame = if self.meta.atem_connected {
            self.frame
        } else {
            [0u8; TALLY_SLOTS]
        };
        let state = State {
            seq: self.seq,
            atem_connected: self.meta.atem_connected,
            has_atem_target: self.meta.has_atem_target,
            atem_state: self.meta.atem_state,
            mode: self.meta.mode,
            input_count: self.meta.input_count,
            sender_tallies: self.meta.sender_tallies,
            receivers: self.live_count(),
            frame,
            table: self.meta.table,
            product_name: self.meta.product_name.clone(),
            profile_key: self.meta.profile_key.clone(),
            names_version: self.names_version,
            inputs: if self.meta.atem_connected {
                self.meta.inputs.clone()
            } else {
                Vec::new()
            },
            names_pending: self.meta.names_pending,
        };
        self.base = wire::encode_state(&state);
        if names_changed || self.chunks.is_empty() {
            // 지금 기본 본문이 아니라 가능한 최대 길이로 나눈다(상태가 커져도 패킷이 상한을 넘지 않게).
            self.chunks = wire::encode_names(
                self.names_version,
                &self.meta.aliases,
                wire::max_state_len(),
            );
        }
    }

    /// 새 상태를 모든 받는 PC에 바로 보낸다. 이름 조각이 여럿이면 모두 보낸다.
    fn broadcast(&mut self, names_changed: bool, now: Instant) {
        self.rebuild(names_changed);
        let (base, chunks) = (&self.base, &self.chunks);
        for (addr, peer) in self.peers.iter_mut() {
            if peer.phase == Phase::Live {
                peer.unacked.clear();
                for chunk in chunks {
                    push_state(&mut self.out, *addr, peer, base, chunk, now);
                }
                peer.next_chunk = 0;
            }
        }
    }

    fn own_ident(&self, conn: u64) -> Ident {
        let mut flags = 0u8;
        if self.meta.atem_connected {
            flags |= wire::ident_flag::ATEM_CONNECTED;
        }
        if self.meta.has_atem_target {
            flags |= wire::ident_flag::HAS_ATEM_TARGET;
        }
        if self.meta.receiving.is_some() {
            flags |= wire::ident_flag::RECEIVING;
        }
        if self.meta.sees_atem {
            flags |= wire::ident_flag::SEES_ATEM;
        }
        Ident {
            proto: self.identity.proto,
            min_proto: self.identity.min_proto,
            role: Role::Sender,
            flags,
            node: self.identity.node,
            source_node: self.meta.receiving.unwrap_or(0),
            link_port: self.link_port,
            install: self.identity.install,
            retry_token: 0,
            app_version: self.identity.app_version.clone(),
            name: self.meta.name.clone(),
            conn,
        }
    }

    /// 이 PC의 상태와 탈리 플래그를 함께 반영한다. 바뀌었으면 한 번에(한 패킷으로) 보낸다.
    pub(crate) fn update(&mut self, meta: SenderMeta, frame: Frame, now: Instant) {
        let meta_changed = meta != self.meta;
        let frame_changed = frame != self.frame;
        if !meta_changed && !frame_changed {
            return;
        }
        let names_changed = meta.aliases != self.meta.aliases;
        let started_receiving = meta.receiving.is_some() && self.meta.receiving.is_none();
        let stopped_sending = !meta.send_enabled && self.meta.send_enabled;
        self.meta = meta;
        self.frame = frame;
        if started_receiving || stopped_sending {
            // 받는 쪽으로 바뀌었거나 '보내기'를 껐다. 모두 끊는다. 끊음 통지(TBby)도 게이트를 거치므로
            // 밝혀지지 않은 자리(표준 Hello만 보낸 상대)는 통지 없이 정리된다.
            let reason = if started_receiving {
                Reason::NowReceiving
            } else {
                Reason::SendDisabled
            };
            let addrs: Vec<SocketAddrV4> = self.peers.keys().copied().collect();
            for addr in addrs {
                self.farewell(addr, wire::CMD_BYE, reason);
                self.remove(addr, "이 PC가 보내지 않게 바뀜");
            }
        }
        self.broadcast(names_changed, now);
    }

    /// 그 주소에 붙어 스스로 밝힌 받는 PC의 설치 번호.
    pub(crate) fn peer_install(&self, addr: SocketAddrV4) -> Option<u64> {
        self.peers
            .get(&addr)
            .and_then(|peer| peer.ident.as_ref())
            .map(|ident| ident.install)
    }

    /// 받는 PC 하나를 끊는다. 없으면 `false`. 그 PC는 사용자가 '다시 받기'를 누를 때까지 거절한다
    /// (끊기 통지를 놓쳐 자동으로 다시 붙으려 해도).
    pub(crate) fn kick(&mut self, addr: SocketAddrV4, now: Instant) -> bool {
        let Some(peer) = self.peers.get(&addr) else {
            return false;
        };
        if let Some(ident) = &peer.ident {
            let (install, name, token) = (ident.install, ident.name.clone(), ident.retry_token);
            self.kicked.retain(|k| k.install != install);
            // 그 세션의 '다시 받기' 번호도 기억한다. 받는 쪽 자동 재시도가 같은 번호를 다시 실어 와도 풀지 않는다.
            self.kicked.push(KickedReceiver {
                install,
                name,
                token,
            });
            let extra = self.kicked.len().saturating_sub(MAX_KICKED);
            self.kicked.drain(..extra);
            self.kicked_changed = true;
        }
        self.farewell(addr, wire::CMD_BYE, Reason::Kicked);
        self.remove(addr, "이 PC에서 끊음");
        self.broadcast(false, now);
        true
    }

    fn farewell(&mut self, addr: SocketAddrV4, name: &[u8; 4], reason: Reason) {
        // 지금 접속의 통지인지는 패킷 봉투(이 자리 번호·받는 PC 번호)가 알린다.
        let payload = wire::encode_notice(
            name,
            reason,
            self.identity.proto,
            &self.identity.app_version,
        );
        let Some(peer) = self.peers.get_mut(&addr) else {
            return;
        };
        for _ in 0..FAREWELL_COPIES {
            push_packet(&mut self.out, addr, peer, &payload);
        }
    }

    /// (2) 버전 앞부분. 식별 중인 자리에서 받는 PC의 `TBid` 앞부분이나 버전 거절의 앞부분이 우리와 다른
    /// 프로토콜이라고 말하면 처리하고 `true`([`wire::version_seen`], 번호와 앱 버전을 따로 보존).
    /// - 지금 접속의 패킷(`current`에 그 봉투): 거절 기록 + 지금 형식의 거절(`TBrj`, 받는 PC가 식별을 보냈을 때,
    ///   봉투 `to`는 받은 봉투의 `from`) + 자리 정리.
    /// - 봉투 없는(형식이 다른) 패킷: 자리마다 거절 기록 한 번만(자리는 지우거나 바꾸지 않는다).
    fn handle_version(
        &mut self,
        addr: SocketAddrV4,
        body: &[u8],
        current: Option<wire::Envelope>,
    ) -> bool {
        let own_proto = self.identity.proto;
        if !self
            .peers
            .get(&addr)
            .is_some_and(|peer| peer.phase == Phase::Ident)
        {
            return false;
        }
        let Some(seen) = wire::version_seen(body, own_proto, Role::Receiver) else {
            return false;
        };
        info!(%addr, peer_proto = ?seen.proto, peer_version = ?seen.app_version, current = current.is_some(), "연동 프로토콜이 다른 받는 PC");
        if let Some(envelope) = current {
            self.notes.push(Note::Refused {
                ip: *addr.ip(),
                name: seen.ident.as_ref().map(|i| i.name.clone()),
                code: LinkProblemCode::VersionIncompatible,
                peer_version: seen.app_version,
                peer_proto: seen.proto,
                install: seen.ident.as_ref().map(|i| i.install),
            });
            if seen.proof.is_some() {
                // 받는 PC가 식별을 보냈다(뒤쪽 형식을 몰라도): 지금 형식으로 거절해 그 화면에도 우리 버전을 알린다.
                let payload = wire::encode_notice(
                    wire::CMD_REJECT,
                    Reason::VersionIncompatible,
                    own_proto,
                    &self.identity.app_version,
                );
                if let Some(peer) = self.peers.get_mut(&addr) {
                    peer.peer_conn.get_or_insert(envelope.from);
                    for _ in 0..FAREWELL_COPIES {
                        push_packet(&mut self.out, addr, peer, &payload);
                    }
                }
            }
            self.remove(addr, "연동 프로토콜이 다름");
            return true;
        }
        let Some(peer) = self.peers.get_mut(&addr) else {
            return true;
        };
        if !peer.diagnosed {
            peer.diagnosed = true;
            self.notes.push(Note::Refused {
                ip: *addr.ip(),
                name: None,
                code: LinkProblemCode::VersionIncompatible,
                peer_version: seen.app_version,
                peer_proto: seen.proto,
                install: None,
            });
        }
        true
    }

    fn remove(&mut self, addr: SocketAddrV4, reason: &str) {
        if let Some(peer) = self.peers.remove(&addr) {
            self.dirty = true;
            if peer.phase == Phase::Live {
                self.notes.push(Note::Left(addr, reason.to_string()));
            }
        }
    }

    /// 우리 TBid를 보낸다(게이트: 마법 값 Hello를 보낸 자리만).
    fn send_ident(&mut self, addr: SocketAddrV4, now: Instant) {
        let Some(conn) = self.peers.get(&addr).map(|peer| peer.conn) else {
            return;
        };
        let payload = wire::encode_ident(&self.own_ident(conn));
        let Some(peer) = self.peers.get_mut(&addr) else {
            return;
        };
        if let Some(id) = push_packet(&mut self.out, addr, peer, &payload) {
            peer.ident_id = Some(id);
        }
        peer.last_handshake = now;
    }

    pub(crate) fn kicked(&self) -> Vec<KickedReceiver> {
        self.kicked.clone()
    }

    /// 새 Hello에 자리를 만들어 수락한다. 받는 PC 자리(표식 Hello)와 일반 클라이언트 자리(표식 없음)는
    /// 따로 센다: 표식 없는 자리가 많아도 받는 PC가 '가득 참'을 받지 않는다.
    fn accept(
        &mut self,
        addr: SocketAddrV4,
        session: u16,
        proof: Option<wire::PeerProof>,
        now: Instant,
    ) {
        let marked = proof.is_some();
        let in_use = self.peers.values().filter(|p| p.marked == marked).count();
        let limit = if marked { MAX_LINK_PEERS } else { MAX_UNMARKED };
        if in_use >= limit {
            self.out.push((
                addr,
                atem_proto::hello_response(session, hello::FULL).to_vec(),
            ));
            if marked {
                self.notes.push(Note::Refused {
                    ip: *addr.ip(),
                    name: None,
                    code: LinkProblemCode::Full,
                    peer_version: None,
                    peer_proto: None,
                    install: None,
                });
            }
            return;
        }
        self.peers.insert(
            addr,
            Peer {
                phase: Phase::Hello,
                conn: super::random_node(),
                diagnosed: false,
                peer_conn: None,
                marked,
                proof,
                session,
                local_id: 0,
                unacked: Vec::new(),
                ident_id: None,
                ident_acked: false,
                ident: None,
                report: Report::default(),
                report_at: None,
                report_id: None,
                last_recv: now,
                last_handshake: now,
                last_state: now,
                connected_at: now,
                resends: 0,
                next_chunk: 0,
            },
        );
        self.out.push((
            addr,
            atem_proto::hello_response(session, hello::ACCEPT).to_vec(),
        ));
    }

    /// 데이터그램 하나를 처리한다.
    pub(crate) fn on_datagram(&mut self, addr: SocketAddrV4, data: &[u8], now: Instant) {
        let Ok(header) = Header::parse(data) else {
            return;
        };
        if header.has(flag::HELLO) {
            let proof = wire::prove_hello(data);
            let marked = proof.is_some();
            if let Some(peer) = self.peers.get_mut(&addr) {
                if peer.marked && marked && peer.phase != Phase::Hello {
                    // 확인 중이거나 받는 중인 자리로 온 표식 Hello는 같은 핸드셰이크의 늦거나 중복된 사본이다
                    // (받는 쪽은 수락이 올 때까지 500ms마다 다시 보내고, 새로 붙을 때는 새 포트를 쓴다). 무시하고
                    // 무수신 시계도 되돌리지 않는다. 자리를 처음부터 다시 시작하면 이미 받은 TBid가 버려진다.
                    return;
                }
                if peer.phase == Phase::Hello && peer.marked == marked {
                    // 우리 수락이 유실돼 다시 온 같은 종류의 Hello. 수락을 다시 보낸다.
                    peer.last_handshake = now;
                    self.out.push((
                        addr,
                        atem_proto::hello_response(header.session, hello::ACCEPT).to_vec(),
                    ));
                    return;
                }
                // 같은 주소에서 다른 상대가 새로 시작했다(표식 없는 Hello가 TallyBridge 자리에 오거나, 확인
                // 중인 자리에 새 Hello). 예전 식별·Live·TB 송신 자격을 모두 버리고 새 자리로 받는다(통지 없음).
                self.remove(addr, "같은 주소에서 새 연결이 시작됨");
                self.broadcast(false, now);
            }
            self.accept(addr, header.session, proof, now);
            return;
        }
        if !self.peers.contains_key(&addr) {
            return;
        }
        // 연동 패킷은 지금 자리의 것인지 먼저 가린다: 봉투의 to가 이 자리 번호이고(받는 PC는 우리 TBid를 받은 뒤에만
        // TB 패킷을 보낸다), 받는 PC가 이미 밝혔으면 from이 그 번호여야 한다. 아니면(옛 세션·옛 실행의 식별·보고·
        // 끊음 사본, 형식이 다른 버전) Ack·수신 시각·보고·식별을 건드리기 전에 통째로 버린다. 형식이 다른 버전이면
        // 고정 위치의 버전만 읽어 거절 기록(진단)을 남긴다(자리를 지우거나 바꾸지는 않는다).
        let body = &data[atem_proto::HEADER_LEN..];
        // (1) 봉투 대조: 받는 PC는 우리 TBid를 받은 뒤에만 TB 패킷을 보내므로 늘 자리 번호(to)를 싣는다. 다른 접속을
        // 명시한 봉투(옛 세션·옛 실행의 식별·보고·끊음 사본)는 버전을 읽기 전에 버린다.
        let Some(arrival) = self
            .peers
            .get(&addr)
            .map(|peer| wire::arrival(body, peer.conn, peer.peer_conn, false))
        else {
            return;
        };
        let envelope = match arrival {
            wire::Arrival::Stale => return,
            wire::Arrival::Unenveloped => {
                // (2) 형식이 다른 상대: 버전 진단만(자리·Ack·수신 시각은 건드리지 않는다).
                self.handle_version(addr, body, None);
                return;
            }
            wire::Arrival::Current(envelope) => {
                // (2) 버전 앞부분을 본문 해석보다 먼저.
                if self.handle_version(addr, body, Some(envelope)) {
                    return;
                }
                // 받는 PC의 접속 번호는 지금 접속의 첫 패킷 봉투 from(이후 이 자리로 보내는 모든 패킷의 to).
                if let Some(peer) = self.peers.get_mut(&addr) {
                    peer.peer_conn.get_or_insert(envelope.from);
                }
                Some(envelope)
            }
            wire::Arrival::Standard => None,
        };

        let mut identify: Option<Ident> = None;
        let mut leave: Option<wire::Notice> = None;
        let mut introduce = false;
        {
            let Some(peer) = self.peers.get_mut(&addr) else {
                return;
            };
            peer.last_recv = now;
            peer.session = header.session;
            if peer.phase == Phase::Hello && peer.marked {
                // Hello Ack가 왔다. 상대가 마법 값 Hello로 밝혔으니 이제 우리를 밝힌다.
                peer.phase = Phase::Ident;
                introduce = true;
            }
            if header.has(flag::ACK) {
                if peer.ident_id == Some(header.acked_id) {
                    peer.ident_acked = true;
                }
                if peer.unacked.contains(&header.acked_id) {
                    peer.unacked.clear();
                }
            }
            if header.has(flag::ACK_REQUEST) {
                self.out.push((
                    addr,
                    atem_proto::ack(peer.session, header.packet_id).to_vec(),
                ));
                for cmd in atem_proto::commands(&data[atem_proto::HEADER_LEN..]) {
                    match &cmd.name {
                        name if name == wire::CMD_IDENT => {
                            if peer.phase == Phase::Ident && !introduce {
                                // 받는 PC의 접속 번호는 봉투 from(본문에 싣지 않는다).
                                identify = wire::decode_ident(cmd.body).map(|mut ident| {
                                    ident.conn = envelope.map_or(0, |e| e.from);
                                    ident
                                });
                            }
                        }
                        name if name == wire::CMD_REPORT => {
                            let newer = peer.report_id.is_none_or(|last| {
                                let ahead = atem_proto::id_ahead_by(last, header.packet_id);
                                ahead != 0 && ahead < 0x4000
                            });
                            if !newer {
                                continue;
                            }
                            peer.report_id = Some(header.packet_id);
                            if let Some(report) = wire::decode_report(cmd.body) {
                                if report != peer.report || peer.report_at.is_none() {
                                    self.dirty = true;
                                }
                                peer.report = report;
                                peer.report_at = Some(now);
                            }
                        }
                        name if name == wire::CMD_BYE => {
                            // 지금 자리의 끊음이다(패킷 봉투로 이미 가렸다).
                            leave = Some(wire::decode_notice(cmd.body));
                        }
                        _ => {}
                    }
                }
            }
        }
        if introduce {
            self.send_ident(addr, now);
        }
        if let Some(notice) = leave {
            let reason = notice.reason;
            let identifying = self
                .peers
                .get(&addr)
                .is_some_and(|p| p.phase == Phase::Ident);
            if identifying && reason != Reason::Leaving {
                // 받는 PC가 우리를 보고 받지 않기로 했다(버전·순환·연쇄 등). 거절 기록에 남긴다(그 PC의 버전과 함께).
                self.notes.push(Note::Refused {
                    ip: *addr.ip(),
                    name: None,
                    code: code_of(reason),
                    peer_proto: notice.proto,
                    peer_version: notice.app_version,
                    install: None,
                });
            }
            self.remove(addr, "받는 PC가 연결을 끊음");
            self.broadcast(false, now);
            return;
        }
        if let Some(ident) = identify {
            self.identified(addr, ident, now);
        }
    }

    fn identified(&mut self, addr: SocketAddrV4, ident: Ident, now: Instant) {
        let kicked = self.kicked.iter().find(|k| k.install == ident.install);
        // 끊은 PC는 사용자가 그 PC에서 새로 누른 '다시 받기'(처음 보는 1회용 번호)로만 풀린다.
        let fresh_retry =
            kicked.is_some_and(|k| ident.retry_token != 0 && ident.retry_token != k.token);
        let kicked = kicked.is_some();
        let verdict = if kicked && !fresh_retry {
            // 이 PC에서 끊은 PC가 자동으로 다시 붙으려 한다(끊기 통지를 놓쳤을 수 있다).
            Err(Reason::Kicked)
        } else {
            judge_receiver(&self.identity, &self.meta, &ident)
        };
        if kicked && verdict.is_ok() {
            // 그 PC에서 사용자가 '다시 받기'를 눌렀다. 끊은 기록을 푼다.
            self.kicked.retain(|k| k.install != ident.install);
            self.kicked_changed = true;
        }
        if let Err(reason) = verdict {
            info!(%addr, name = %ident.name, ?reason, "받기 요청을 거절함");
            self.notes.push(Note::Refused {
                ip: *addr.ip(),
                name: Some(ident.name.clone()),
                code: code_of(reason),
                peer_version: Some(ident.app_version.clone()),
                peer_proto: Some(ident.proto),
                install: Some(ident.install),
            });
            let payload = wire::encode_notice(
                wire::CMD_REJECT,
                reason,
                self.identity.proto,
                &self.identity.app_version,
            );
            if let Some(peer) = self.peers.get_mut(&addr) {
                // 거절의 봉투 to는 그 PC가 이 접속에서 보낸 봉투의 from(peer_conn, 식별 패킷에서 이미 정함).
                for _ in 0..FAREWELL_COPIES {
                    push_packet(&mut self.out, addr, peer, &payload);
                }
            }
            self.remove(addr, "거절");
            return;
        }
        // 같은 PC가 새 포트로 다시 붙었으면 옛 자리를 바로 비운다.
        let stale: Vec<SocketAddrV4> = self
            .peers
            .iter()
            .filter(|(other, p)| {
                **other != addr
                    && p.ident
                        .as_ref()
                        .is_some_and(|i| i.node == ident.node || i.install == ident.install)
            })
            .map(|(other, _)| *other)
            .collect();
        for old in stale {
            self.remove(old, "같은 PC가 다시 붙음");
        }
        if let Some(peer) = self.peers.get_mut(&addr) {
            peer.phase = Phase::Live;
            peer.ident = Some(ident.clone());
            peer.connected_at = now;
        }
        self.dirty = true;
        self.notes.push(Note::Joined(addr, ident));
        // 받아 주었으니 상태를 보낸다(우리 TBid는 이미 보냈다).
        self.broadcast(false, now);
    }

    /// 유지 루프.
    pub(crate) fn on_tick(&mut self, now: Instant) {
        let timings = self.timings.clone();
        let mut expired = Vec::new();
        let mut idents = Vec::new();
        let (base, chunks) = (&self.base, &self.chunks);
        for (addr, peer) in self.peers.iter_mut() {
            let since = |at: Instant| now.saturating_duration_since(at);
            // 받는 중인 자리는 마지막 수신으로, 아직 받아 주지 않은 자리는 만든 때부터 5초로 정리한다
            // (재수락에 Ack만 하며 버티는 일반 클라이언트가 자리를 붙잡지 못하게).
            let silent = since(peer.last_recv) >= timings.link_timeout;
            let unfinished =
                peer.phase != Phase::Live && since(peer.connected_at) >= timings.link_timeout;
            if silent || unfinished {
                expired.push(*addr);
                continue;
            }
            match peer.phase {
                Phase::Hello => {
                    if since(peer.last_handshake) >= timings.link_handshake_resend {
                        self.out.push((
                            *addr,
                            atem_proto::hello_response(peer.session, hello::ACCEPT).to_vec(),
                        ));
                        peer.last_handshake = now;
                    }
                }
                Phase::Ident => {
                    if !peer.ident_acked
                        && since(peer.last_handshake) >= timings.link_handshake_resend
                    {
                        idents.push(*addr);
                    }
                }
                Phase::Live => {
                    let due = if !peer.unacked.is_empty() {
                        since(peer.last_state) >= timings.link_resend
                    } else {
                        since(peer.last_state) >= timings.link_refresh
                    };
                    if due {
                        if !peer.unacked.is_empty() {
                            peer.resends = peer.resends.saturating_add(1);
                        }
                        let chunk = &chunks[peer.next_chunk % chunks.len().max(1)];
                        peer.next_chunk = (peer.next_chunk + 1) % chunks.len().max(1);
                        push_state(&mut self.out, *addr, peer, base, chunk, now);
                    }
                }
            }
        }
        for addr in idents {
            self.send_ident(addr, now);
        }
        let any_expired = !expired.is_empty();
        for addr in expired {
            if let Some(peer) = self.peers.remove(&addr) {
                self.dirty = true;
                if let (Phase::Live, Some(ident)) = (peer.phase, peer.ident) {
                    self.notes.push(Note::Lost(addr, ident));
                }
            }
        }
        if any_expired {
            self.broadcast(false, now);
        }
    }

    pub(crate) fn rows(&self) -> Vec<ReceiverRow> {
        self.rows_at(Instant::now())
    }

    /// 화면용 받는 PC 목록. 탈리 보고는 [`REPORT_FRESH`] 안에 받은 것만 '보고 있음'으로 둔다(오래된 보고를 지금
    /// 접속으로 확정하지 않는다).
    pub(crate) fn rows_at(&self, now: Instant) -> Vec<ReceiverRow> {
        let mut rows: Vec<ReceiverRow> = self
            .peers
            .iter()
            .filter(|(_, p)| p.phase == Phase::Live)
            .filter_map(|(addr, p)| {
                Some(ReceiverRow {
                    addr: *addr,
                    ident: p.ident.clone()?,
                    report: p.report.clone(),
                    reported: p
                        .report_at
                        .is_some_and(|at| now.saturating_duration_since(at) < REPORT_FRESH),
                    connected_at: p.connected_at,
                    last_recv: p.last_recv,
                    resends: p.resends,
                })
            })
            .collect();
        rows.sort_by_key(|r| r.addr);
        rows
    }

    #[cfg(test)]
    fn peer_count(&self) -> usize {
        self.peers.len()
    }
}

/// 보내는 쪽 태스크가 쓰는 것들.
#[derive(Clone)]
pub(crate) struct ServerCtx {
    pub shared: Arc<LinkShared>,
    pub identity: LinkIdentity,
    pub port: u16,
    pub frame_rx: watch::Receiver<Frame>,
    pub events: broadcast::Sender<Event>,
    pub timings: Timings,
    /// 이 PC의 지금 상태와 탈리 출력 플래그를 같은 순간의 값으로 만든다(ATEM 상태, 매핑, 입력별 상태,
    /// 카메라 이름, 탈리 수 등). `frame_rx`는 바뀐 때를 알려 주는 데만 쓴다.
    pub state: Arc<dyn Fn() -> (SenderMeta, Frame) + Send + Sync>,
    /// 저장돼 있던 끊은 받는 PC 목록.
    pub kicked: Vec<KickedReceiver>,
    /// 끊은 받는 PC 목록이 바뀌면 부른다(설정에 저장).
    pub on_kicked: Arc<dyn Fn(Vec<KickedReceiver>) + Send + Sync>,
}

fn describe_bind_error(port: u16, error: &std::io::Error) -> (BindErrorKind, String) {
    match error.kind() {
        std::io::ErrorKind::AddrInUse => (
            BindErrorKind::AddrInUse,
            format!(
                "UDP {port}(두 대 연결용)를 다른 프로그램이 쓰고 있어 다른 TallyBridge에 보낼 수 없습니다. \
                 TallyBridge가 이미 실행 중인지 확인하세요. 이 PC의 탈리 중계는 그대로 됩니다."
            ),
        ),
        std::io::ErrorKind::PermissionDenied => (
            BindErrorKind::PermissionDenied,
            format!(
                "권한이 없어 UDP {port}(두 대 연결용)를 열 수 없습니다. 방화벽·보안 프로그램 설정을 확인하세요."
            ),
        ),
        _ => (
            BindErrorKind::Other,
            format!("UDP {port}(두 대 연결용)를 열지 못했습니다: {error}"),
        ),
    }
}

fn set_socket(ctx: &ServerCtx, state: ServerState, port: u16) {
    let changed = {
        let mut inner = lock(&ctx.shared.inner);
        let changed = inner.socket != state || inner.port != port;
        inner.socket = state.clone();
        inner.port = port;
        changed
    };
    if changed {
        match &state {
            ServerState::Listening => info!(port, "두 대 연결 포트 수신 시작"),
            ServerState::BindFailed { message, .. } => {
                error!(port, %message, "두 대 연결 포트 바인드 실패")
            }
            ServerState::Starting => {}
        }
        let _ = ctx.events.send(Event::LinkChanged);
    }
}

fn publish(ctx: &ServerCtx, core: &mut ServerCore, last: &mut Instant) {
    let noted = !core.notes.is_empty();
    for note in core.notes.drain(..) {
        match note {
            Note::Joined(addr, ident) => {
                info!(%addr, name = %ident.name, "받는 PC가 붙음");
                ctx.shared.forget_departed(ident.install);
                ctx.shared.forget_refusals(ident.install);
            }
            Note::Left(addr, reason) => info!(%addr, %reason, "받는 PC가 빠짐"),
            Note::Lost(addr, ident) => {
                warn!(%addr, name = %ident.name, "받는 PC가 5초 동안 응답하지 않아 목록에서 뺌");
                ctx.shared.record_departed(DepartedRow {
                    ip: *addr.ip(),
                    name: ident.name,
                    install: ident.install,
                    at: Instant::now(),
                });
            }
            Note::Refused {
                ip,
                name,
                code,
                peer_version,
                peer_proto,
                install,
            } => ctx.shared.record_refusal(RefusalRow {
                ip,
                name,
                code,
                peer_version,
                at: Instant::now(),
                count: 1,
                peer_proto,
                install,
            }),
        }
    }
    if std::mem::take(&mut core.kicked_changed) {
        (ctx.on_kicked)(core.kicked());
    }
    let dirty = std::mem::take(&mut core.dirty) || noted;
    // 받는 PC의 마지막 수신·재송신 횟수가 흐르도록 바뀐 것이 없어도 주기적으로 반영한다.
    if dirty || last.elapsed() >= PUBLISH_INTERVAL {
        let rows = core.rows();
        let mut inner = lock(&ctx.shared.inner);
        inner.receivers = rows;
        drop(inner);
        *last = Instant::now();
    }
    if dirty {
        let _ = ctx.events.send(Event::LinkChanged);
    }
}

pub(crate) async fn run(mut ctx: ServerCtx) {
    let mut core = ServerCore::new(
        ctx.timings.clone(),
        ctx.identity.clone(),
        ctx.port,
        ctx.kicked.clone(),
    );
    loop {
        let socket =
            match std::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, ctx.port))
                .and_then(|s| s.set_nonblocking(true).map(|_| s))
                .and_then(UdpSocket::from_std)
            {
                Ok(socket) => socket,
                Err(e) => {
                    let (kind, message) = describe_bind_error(ctx.port, &e);
                    set_socket(&ctx, ServerState::BindFailed { kind, message }, ctx.port);
                    tokio::time::sleep(ctx.timings.bind_retry).await;
                    continue;
                }
            };
        let port = socket.local_addr().map(|a| a.port()).unwrap_or(ctx.port);
        core.link_port = port;
        set_socket(&ctx, ServerState::Listening, port);
        serve(&mut ctx, &mut core, &socket).await;
        return;
    }
}

async fn serve(ctx: &mut ServerCtx, core: &mut ServerCore, socket: &UdpSocket) {
    let mut tick = tokio::time::interval(ctx.timings.tally_tick);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = [0u8; 2048];
    let mut last_publish = Instant::now();
    ctx.frame_rx.borrow_and_update();
    let (meta, frame) = (ctx.state)();
    core.update(meta, frame, Instant::now());
    loop {
        tokio::select! {
            biased;
            changed = ctx.frame_rx.changed() => {
                if changed.is_err() {
                    return;
                }
                ctx.frame_rx.borrow_and_update();
                // ATEM 상태·입력별 상태·매핑과 플래그를 같은 순간의 값으로 함께 반영해 한 패킷으로 보낸다.
                let (meta, frame) = (ctx.state)();
                core.update(meta, frame, Instant::now());
            }
            () = ctx.shared.wake.notified() => {
                let now = Instant::now();
                for cmd in ctx.shared.take_cmds() {
                    match cmd {
                        LinkCmd::Kick {
                            addr,
                            install,
                            request,
                        } => {
                            // 세션을 가진 이 서버가 처리 시점에 대상을 확인한다(그 사이 주소가 다른 PC로 쓰였으면 끊지 않는다).
                            let result = match core.peer_install(addr) {
                                None => KickResult::Gone,
                                Some(found) if found != install => KickResult::Other,
                                Some(_) => {
                                    if core.kick(addr, now) {
                                        info!(%addr, "받는 PC를 끊음");
                                        KickResult::Kicked
                                    } else {
                                        KickResult::Gone
                                    }
                                }
                            };
                            // 결과를 남긴다(화면은 이 결과가 올 때까지 '끊는 중'으로 보인다).
                            let mut inner = lock(&ctx.shared.inner);
                            inner.kicks.retain(|row| row.at.elapsed() < Duration::from_secs(60));
                            inner.kicks.push(super::KickRow {
                                addr,
                                install,
                                request,
                                result,
                                at: Instant::now(),
                            });
                            drop(inner);
                            ctx.shared.wake.notify_one();
                        }
                    }
                }
                let (meta, frame) = (ctx.state)();
                core.update(meta, frame, now);
            }
            received = socket.recv_from(&mut buf) => match received {
                Ok((n, SocketAddr::V4(addr))) => core.on_datagram(addr, &buf[..n], Instant::now()),
                Ok(_) => {}
                Err(e) => {
                    debug!(%e, "두 대 연결 수신 오류");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            },
            _ = tick.tick() => {
                let now = Instant::now();
                let (meta, frame) = (ctx.state)();
                core.update(meta, frame, now);
                core.on_tick(now);
            }
        }
        for (addr, packet) in core.out.drain(..) {
            if let Err(e) = socket.send_to(&packet, addr).await {
                debug!(%addr, %e, "받는 PC로 송신 실패");
            }
        }
        publish(ctx, core, &mut last_publish);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn identity(node: u64) -> LinkIdentity {
        LinkIdentity {
            node,
            install: node + 1000,
            proto: 1,
            min_proto: 1,
            app_version: "0.1.0".into(),
        }
    }

    fn receiver_ident(node: u64) -> Ident {
        Ident {
            proto: 1,
            min_proto: 1,
            role: Role::Receiver,
            flags: wire::ident_flag::RECEIVING,
            node,
            source_node: 0,
            link_port: 9911,
            install: node + 1000,
            retry_token: 0,
            app_version: "0.1.0".into(),
            name: "비전홀 PC".into(),
            conn: node + 7000,
        }
    }

    /// 사용자가 '다시 받기'를 누른 받는 쪽 식별(1회용 번호 `token`).
    fn retry_ident(node: u64, token: u64) -> Ident {
        Ident {
            retry_token: token,
            ..receiver_ident(node)
        }
    }

    fn core(node: u64) -> ServerCore {
        ServerCore::new(Timings::default(), identity(node), 9911, Vec::new())
    }

    fn sending() -> SenderMeta {
        SenderMeta {
            atem_connected: true,
            has_atem_target: true,
            send_enabled: true,
            name: "청년부 맥미니".into(),
            ..SenderMeta::default()
        }
    }

    fn addr(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::new(100, 64, 0, 2), port)
    }

    /// 패킷의 명령 이름들(맨 앞 접속 봉투는 빼고).
    fn names_of(packet: &[u8]) -> Vec<[u8; 4]> {
        atem_proto::commands(&packet[atem_proto::HEADER_LEN..])
            .map(|c| c.name)
            .filter(|name| name != wire::CMD_CONN)
            .collect()
    }

    fn take(core: &mut ServerCore) -> Vec<Vec<u8>> {
        core.out.drain(..).map(|(_, p)| p).collect()
    }

    /// 시험용 받는 PC의 접속 번호.
    const RX_CONN: u64 = 0x5151_0000_0000_0001;

    /// 받는 PC가 보내는 연동 패킷(봉투: from = 받는 PC 번호, to = 그 자리 번호).
    fn rx(core: &ServerCore, a: SocketAddrV4, id: u16, payload: &[u8]) -> Vec<u8> {
        let to = core.peers.get(&a).map_or(0, |peer| peer.conn);
        wire::app_packet(wire::tests::test_proof(), 0x53AB, id, RX_CONN, to, payload).unwrap()
    }

    /// 보낸 패킷의 봉투와 끊음·거절 통지들.
    fn notices_of(packet: &[u8], name: &[u8; 4]) -> (Option<wire::Envelope>, Vec<Reason>) {
        let body = &packet[atem_proto::HEADER_LEN..];
        let reasons = atem_proto::commands(body)
            .filter(|c| &c.name == name)
            .map(|c| wire::decode_notice(c.body).reason)
            .collect();
        (wire::envelope_of(body), reasons)
    }

    /// 마법 값 Hello → Hello Ack(→ 우리 TBid) → 받는 쪽 TBid까지 보내고, 마지막 단계에서 나간 패킷을
    /// 돌려준다.
    fn handshake(
        core: &mut ServerCore,
        a: SocketAddrV4,
        ident: &Ident,
        now: Instant,
    ) -> Vec<Vec<u8>> {
        core.on_datagram(a, &wire::tallybridge_hello(), now);
        let out = take(core);
        assert_eq!(out.len(), 1);
        assert_eq!(atem_proto::hello_code(&out[0]), Some(hello::ACCEPT));
        // Hello Ack가 오면 우리가 먼저 밝힌다(상대가 마법 값 Hello로 밝혔으니).
        core.on_datagram(a, &atem_proto::hello_ack_for(0x53AB, 0), now);
        let out = take(core);
        assert_eq!(out.len(), 1);
        assert_eq!(names_of(&out[0]), vec![*wire::CMD_IDENT]);
        let packet = rx(core, a, 1, &wire::encode_ident(ident));
        core.on_datagram(a, &packet, now);
        take(core)
    }

    /// 표준 Hello만 보낸 자리에 나간 것이 표준 패킷(Hello 수락, 명령 없는 Ack)뿐인지.
    fn only_hello_accepts(out: &[(SocketAddrV4, Vec<u8>)], who: SocketAddrV4) {
        for (to, packet) in out {
            if *to != who {
                continue;
            }
            let header = Header::parse(packet).unwrap();
            if header.has(flag::HELLO) {
                assert_eq!(atem_proto::hello_code(packet), Some(hello::ACCEPT));
                continue;
            }
            assert_eq!(
                packet.len(),
                atem_proto::HEADER_LEN,
                "표준 Hello 수락·Ack 말고는 없어야 한다: {:?}",
                names_of(packet)
            );
            assert!(header.has(flag::ACK) && !header.has(flag::ACK_REQUEST));
        }
    }

    #[test]
    fn standard_hello_and_ack_get_no_app_commands() {
        // 표준 ATEM 클라이언트(탈리 등)가 9911로 붙어도 표준 Hello 수락 말고는 아무것도 나가지 않는다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50000);
        core.on_datagram(a, &atem_proto::hello_request(), now);
        core.on_datagram(a, &atem_proto::hello_ack_for(0x53AB, 0), now);
        core.on_datagram(a, &atem_proto::ack(0x53AB, 1), now);
        // 받는 쪽인 척 TBid를 보내도(마법 값 Hello 없이) 밝힌 것으로 치지 않는다.
        let ident = rx(&core, a, 2, &wire::encode_ident(&receiver_ident(2)));
        core.on_datagram(a, &ident, now);
        for ms in (0..6000).step_by(25) {
            let at = now + Duration::from_millis(ms);
            // 버티는 동안 상태가 바뀌고, 보내기를 끄고, 받는 쪽으로 바뀌어도 아무 TB 명령이 나가지 않는다.
            if ms == 1000 {
                let mut frame = [0u8; TALLY_SLOTS];
                frame[0] = 1;
                core.update(sending(), frame, at);
            }
            if ms == 2000 {
                core.update(
                    SenderMeta {
                        send_enabled: false,
                        ..sending()
                    },
                    [0u8; TALLY_SLOTS],
                    at,
                );
            }
            if ms == 3000 {
                core.update(sending(), [0u8; TALLY_SLOTS], at);
                core.on_datagram(a, &atem_proto::hello_request(), at);
            }
            if ms == 4000 {
                core.update(
                    SenderMeta {
                        receiving: Some(5),
                        ..sending()
                    },
                    [0u8; TALLY_SLOTS],
                    at,
                );
            }
            core.on_tick(at);
        }
        let out: Vec<(SocketAddrV4, Vec<u8>)> = std::mem::take(&mut core.out);
        only_hello_accepts(&out, a);
        assert!(
            core.notes.is_empty(),
            "밝히지 않은 자리는 목록·기록에 남지 않는다"
        );
        assert_eq!(core.peer_count(), 0, "자리는 통지 없이 정리한다");
    }

    #[test]
    fn accepts_receiver_then_identifies_and_sends_state() {
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let out = handshake(&mut core, addr(50000), &receiver_ident(2), now);
        // Ack, 상태 패킷 순서(우리 TBid는 앞 단계에서 먼저 나갔다).
        assert_eq!(out[0].len(), atem_proto::HEADER_LEN);
        assert_eq!(
            names_of(&out[1]),
            vec![*wire::CMD_STATE, *wire::CMD_META, *wire::CMD_NAMES]
        );
        assert_eq!(core.rows().len(), 1);
        assert!(matches!(core.notes.as_slice(), [Note::Joined(..)]));

        // 플래그가 바뀌면 바로 보낸다.
        let mut frame = [0u8; TALLY_SLOTS];
        frame[0] = 1;
        core.update(sending(), frame, now);
        assert_eq!(take(&mut core).len(), 1);
        // 확인이 없으면 100ms 뒤 다시 보낸다(TBid도 250ms에 다시).
        core.on_tick(now + Duration::from_millis(99));
        assert!(core.out.is_empty());
        core.on_tick(now + Duration::from_millis(100));
        assert_eq!(take(&mut core).len(), 1);
    }

    #[test]
    fn r25_01_a_late_leave_from_an_old_session_does_not_drop_the_new_one() {
        // 같은 주소·포트로 다시 붙은 받는 PC의 자리에 옛 세션의 끊음(TBby)이 늦게 와도 새 자리를 지우지 않는다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50000);
        handshake(&mut core, a, &receiver_ident(2), now);
        assert_eq!(core.rows().len(), 1);
        let current = core.peers[&a].conn;
        let bye = wire::encode_notice(wire::CMD_BYE, Reason::Leaving, 3, "0.1.0");
        // 옛 자리 번호로 온 끊음: 무시.
        let stale = wire::app_packet(
            wire::tests::test_proof(),
            0x53AB,
            2,
            RX_CONN,
            current ^ 1,
            &bye,
        )
        .unwrap();
        core.on_datagram(a, &stale, now);
        assert_eq!(
            core.rows().len(),
            1,
            "옛 세션의 끊음으로 새 자리를 지우면 안 된다"
        );
        // 옛 접속의 받는 PC(다른 from)가 보낸 끊음: 무시.
        let other = wire::app_packet(
            wire::tests::test_proof(),
            0x53AB,
            3,
            RX_CONN ^ 1,
            current,
            &bye,
        )
        .unwrap();
        core.on_datagram(a, &other, now);
        assert_eq!(core.rows().len(), 1);
        // 지금 자리의 끊음: 따른다.
        let fresh = rx(&core, a, 4, &bye);
        core.on_datagram(a, &fresh, now);
        assert!(core.rows().is_empty());
    }

    #[test]
    fn r26_02_a_receiver_ident_must_return_the_slot_number_to_go_live() {
        // 받는 PC의 TBid 봉투가 방금 우리가 준 자리 번호를 되돌려 줄 때만 Live로 만든다. 옛 세션의 식별 사본(옛
        // 자리 번호)은 Ack도 하지 않고 버린다. 진짜가 오면 그 PC의 접속 번호로 끊기 통지가 나간다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50002);
        core.on_datagram(a, &wire::tallybridge_hello(), now);
        core.on_datagram(a, &atem_proto::hello_ack_for(0x53AB, 0), now);
        take(&mut core);
        let current = core.peers[&a].conn;
        let ident = wire::encode_ident(&receiver_ident(2));
        let stale = wire::app_packet(
            wire::tests::test_proof(),
            0x53AB,
            1,
            RX_CONN ^ 7,
            current ^ 1,
            &ident,
        )
        .unwrap();
        core.on_datagram(a, &stale, now);
        assert!(
            core.rows().is_empty(),
            "옛 식별 사본으로 Live가 되면 안 된다"
        );
        assert!(core.out.is_empty(), "옛 사본에는 Ack도 하지 않는다");
        let real = rx(&core, a, 1, &ident);
        core.on_datagram(a, &real, now);
        assert_eq!(core.rows().len(), 1);
        take(&mut core);
        assert!(core.kick(a, now));
        let out = take(&mut core);
        assert_eq!(out.len(), 3);
        for packet in out {
            let (envelope, reasons) = notices_of(&packet, wire::CMD_BYE);
            assert_eq!(reasons, vec![Reason::Kicked]);
            assert_eq!(
                envelope,
                Some(wire::Envelope {
                    from: current,
                    to: RX_CONN
                }),
                "진짜 받는 PC 번호로"
            );
        }
    }

    #[test]
    fn r26_03_a_report_from_an_old_connection_does_not_move_the_report_clock() {
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50003);
        handshake(&mut core, a, &receiver_ident(2), now);
        let current = core.peers[&a].conn;
        let report = |count: u32| {
            wire::encode_report(&Report {
                tally_count: count,
                sees_atem: false,
                numbers: (1..=count as u8).collect(),
                unknown: 0,
            })
        };
        let fresh = rx(&core, a, 3, &report(1));
        core.on_datagram(a, &fresh, now);
        // 이전 접속의 보고(packet id가 크게 앞섬, 옛 자리 번호): 반영하지 않고 순서 기준도 옮기지 않는다.
        let stale = wire::app_packet(
            wire::tests::test_proof(),
            0x53AB,
            300,
            RX_CONN ^ 1,
            current ^ 1,
            &report(2),
        )
        .unwrap();
        core.on_datagram(a, &stale, now);
        assert_eq!(core.rows()[0].report.tally_count, 1);
        assert_eq!(core.peers[&a].report_id, Some(3));
        // 지금 접속의 다음 보고는 그대로 반영된다.
        let next = rx(&core, a, 4, &report(1));
        core.on_datagram(a, &next, now + Duration::from_millis(500));
        assert_eq!(core.peers[&a].report_id, Some(4));
    }

    #[test]
    fn r26_04_a_different_format_peer_is_diagnosed_without_touching_the_slot() {
        // 형식이 다른 버전의 받는 PC가 봉투 없이 버전 거절(이유·버전 앞부분)을 보내면 거절 기록만 한 번 남기고
        // 자리는 지우지 않는다(그 패킷이 지금 접속의 것인지 알 수 없다).
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50004);
        core.on_datagram(a, &wire::tallybridge_hello(), now);
        core.on_datagram(a, &atem_proto::hello_ack_for(0x53AB, 0), now);
        take(&mut core);
        let foreign = wire::encode_notice(wire::CMD_BYE, Reason::VersionIncompatible, 9, "9.0.0");
        for id in 1..=3u16 {
            // 게이트로 만든 뒤 봉투를 떼어 봉투 없는(다른 형식의) 패킷을 흉내 낸다.
            let gated =
                wire::app_packet(wire::tests::test_proof(), 0x53AB, id, 1, 2, &foreign).unwrap();
            let mut header = Header::parse(&gated).unwrap();
            header.length -= wire::ENVELOPE_LEN as u16;
            let mut packet = header.encode().to_vec();
            packet.extend_from_slice(&gated[atem_proto::HEADER_LEN + wire::ENVELOPE_LEN..]);
            assert_eq!(wire::envelope_of(&packet[atem_proto::HEADER_LEN..]), None);
            core.on_datagram(a, &packet, now);
        }
        let refused: Vec<&Note> = core
            .notes
            .iter()
            .filter(|n| {
                matches!(
                    n,
                    Note::Refused {
                        code: LinkProblemCode::VersionIncompatible,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(refused.len(), 1, "사본마다 늘리지 않는다");
        assert!(matches!(refused[0], Note::Refused { peer_version: Some(v), .. } if v == "9.0.0"));
        assert!(
            core.peers.contains_key(&a),
            "자리는 그대로(식별 시간이 지나면 정리)"
        );
    }

    #[test]
    fn r27_02_a_future_format_ident_with_a_valid_envelope_is_refused_by_its_version() {
        // 봉투는 지금 형식(자리 번호를 되돌려 줌)인데 TBid 뒤쪽 형식이 다른 미래 버전(9). 전체 해석보다 먼저 고정
        // 앞부분의 버전을 보고 거절한다: 거절 기록(연동 방식 9), 지금 형식의 거절(TBrj), 자리 정리.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50005);
        core.on_datagram(a, &wire::tallybridge_hello(), now);
        core.on_datagram(a, &atem_proto::hello_ack_for(0x53AB, 0), now);
        take(&mut core);
        let mut body = wire::MAGIC.to_vec();
        body.extend_from_slice(&9u16.to_be_bytes());
        body.extend_from_slice(&3u16.to_be_bytes());
        body.push(0);
        body.extend_from_slice(&[0xEE; 9]);
        let future = atem_proto::encode_command(wire::CMD_IDENT, &body);
        let packet = rx(&core, a, 1, &future);
        core.on_datagram(a, &packet, now);
        assert!(
            matches!(
                core.notes.as_slice(),
                [Note::Refused {
                    code: LinkProblemCode::VersionIncompatible,
                    peer_proto: Some(9),
                    peer_version: None,
                    ..
                }]
            ),
            "{:?}",
            core.notes
        );
        let rejects: Vec<Reason> = take(&mut core)
            .iter()
            .flat_map(|p| notices_of(p, wire::CMD_REJECT).1)
            .collect();
        assert!(rejects.iter().all(|r| *r == Reason::VersionIncompatible) && !rejects.is_empty());
        assert!(!core.peers.contains_key(&a), "자리를 정리한다");
    }

    #[test]
    fn r27_01_a_receiver_with_version_four_and_minimum_three_is_refused() {
        // 상대가 하한 3을 알려도 프로토콜 4는 받지 않는다(지금 버전 하나만).
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50006);
        let newer = Ident {
            proto: 4,
            min_proto: 1,
            ..receiver_ident(2)
        };
        handshake(&mut core, a, &newer, now);
        assert!(core.rows().is_empty());
        assert!(
            core.notes.iter().any(|n| matches!(
                n,
                Note::Refused {
                    code: LinkProblemCode::VersionIncompatible,
                    peer_proto: Some(4),
                    ..
                }
            )),
            "{:?}",
            core.notes
        );
    }

    /// 식별 대기 자리를 만든다(마법 Hello → Hello Ack → 우리 TBid). 자리 번호를 돌려준다.
    fn identifying(core: &mut ServerCore, a: SocketAddrV4, now: Instant) -> u64 {
        core.on_datagram(a, &wire::tallybridge_hello(), now);
        core.on_datagram(a, &atem_proto::hello_ack_for(0x53AB, 0), now);
        take(core);
        core.peers[&a].conn
    }

    /// 형식이 다른(미래) 버전 9의 받는 쪽 TBid.
    fn future_receiver_ident() -> Vec<u8> {
        let mut body = wire::MAGIC.to_vec();
        body.extend_from_slice(&9u16.to_be_bytes());
        body.extend_from_slice(&9u16.to_be_bytes());
        body.push(0);
        body.extend_from_slice(&[0xEE; 9]);
        atem_proto::encode_command(wire::CMD_IDENT, &body)
    }

    #[test]
    fn r28_01_an_envelope_naming_another_connection_is_dropped_before_the_version() {
        // 봉투가 다른 접속(옛 자리 번호)을 명시하면 버전 앞부분을 읽기 전에 버린다: 거절 기록도 자리 정리도 없다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50007);
        let slot = identifying(&mut core, a, now);
        let stale = wire::app_packet(
            wire::tests::test_proof(),
            0x53AB,
            1,
            RX_CONN,
            slot ^ 1,
            &future_receiver_ident(),
        )
        .unwrap();
        core.on_datagram(a, &stale, now);
        assert!(core.notes.is_empty(), "{:?}", core.notes);
        assert!(core.out.is_empty(), "Ack도 거절도 없다");
        assert!(core.peers.contains_key(&a));
    }

    #[test]
    fn r28_02_a_version_refusal_without_an_app_version_keeps_the_protocol_number() {
        // 받는 PC의 버전 거절(지금 접속, 앱 버전 빈 문자열): 거절 기록에 프로토콜 번호 9는 남는다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50008);
        identifying(&mut core, a, now);
        let refusal = wire::encode_notice(wire::CMD_BYE, Reason::VersionIncompatible, 9, "");
        let packet = rx(&core, a, 1, &refusal);
        core.on_datagram(a, &packet, now);
        assert!(
            matches!(
                core.notes.as_slice(),
                [Note::Refused {
                    code: LinkProblemCode::VersionIncompatible,
                    peer_proto: Some(9),
                    peer_version: None,
                    ..
                }]
            ),
            "{:?}",
            core.notes
        );
        assert!(!core.peers.contains_key(&a));
    }

    #[test]
    fn r28_03_every_reply_is_addressed_to_the_envelope_it_answers() {
        // 버전 거절(TBrj)도 받은 봉투의 from(받는 PC 접속 번호)을 목적지 번호로 돌려준다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50009);
        let slot = identifying(&mut core, a, now);
        let packet = rx(&core, a, 1, &future_receiver_ident());
        core.on_datagram(a, &packet, now);
        let out = take(&mut core);
        let rejects: Vec<_> = out
            .iter()
            .map(|p| notices_of(p, wire::CMD_REJECT))
            .filter(|(_, reasons)| !reasons.is_empty())
            .collect();
        assert_eq!(rejects.len(), 3);
        for (envelope, reasons) in rejects {
            assert_eq!(reasons, vec![Reason::VersionIncompatible]);
            assert_eq!(
                envelope,
                Some(wire::Envelope {
                    from: slot,
                    to: RX_CONN
                })
            );
        }
        // 일반 식별 거절(가득 참 외 다른 이유)도 같다: 받는 쪽으로 바뀐 보내는 쪽이 받는 PC를 거절.
        let mut core2 = super::tests::core(1);
        core2.update(
            SenderMeta {
                send_enabled: false,
                ..sending()
            },
            [0u8; TALLY_SLOTS],
            now,
        );
        let b = addr(50010);
        let slot2 = identifying(&mut core2, b, now);
        let packet = rx(&core2, b, 1, &wire::encode_ident(&receiver_ident(2)));
        core2.on_datagram(b, &packet, now);
        let rejects: Vec<_> = take(&mut core2)
            .iter()
            .map(|p| notices_of(p, wire::CMD_REJECT))
            .filter(|(_, reasons)| !reasons.is_empty())
            .collect();
        assert!(!rejects.is_empty());
        for (envelope, _) in rejects {
            assert_eq!(
                envelope,
                Some(wire::Envelope {
                    from: slot2,
                    to: RX_CONN
                })
            );
        }
    }

    #[test]
    fn atem_loss_and_dark_frame_go_out_in_one_packet() {
        let mut core = core(1);
        let now = Instant::now();
        let mut lit = [0u8; TALLY_SLOTS];
        lit[0] = 1;
        core.update(sending(), lit, now);
        handshake(&mut core, addr(50001), &receiver_ident(2), now);
        // ATEM 끊김 비트는 먼저 바뀌고 플래그는 아직 켜진 채로 들어와도, 나가는 패킷은 끊김 + 소등이다.
        let lost = SenderMeta {
            atem_connected: false,
            atem_state: Some(AtemState::Reconnecting),
            ..sending()
        };
        core.update(lost, lit, now);
        let out = take(&mut core);
        assert_eq!(out.len(), 1);
        let mut state = State::blank();
        for cmd in atem_proto::commands(&out[0][atem_proto::HEADER_LEN..]) {
            if &cmd.name == wire::CMD_STATE {
                wire::decode_state_into(cmd.body, &mut state).unwrap();
            }
        }
        assert!(!state.atem_connected);
        assert!(state.frame.iter().all(|f| *f == 0));
    }

    #[test]
    fn refuses_self_chain_loop_version_and_disabled_sending() {
        let now = Instant::now();
        let cases: [(u64, SenderMeta, Ident, LinkProblemCode); 5] = [
            (
                7,
                sending(),
                receiver_ident(7),
                LinkProblemCode::SelfAddress,
            ),
            (
                1,
                SenderMeta {
                    receiving: Some(0),
                    ..sending()
                },
                receiver_ident(9),
                LinkProblemCode::PeerReceiving,
            ),
            (
                1,
                SenderMeta {
                    receiving: Some(9),
                    ..sending()
                },
                receiver_ident(9),
                LinkProblemCode::Loop,
            ),
            (
                1,
                sending(),
                Ident {
                    proto: 0,
                    min_proto: 0,
                    ..receiver_ident(3)
                },
                LinkProblemCode::VersionIncompatible,
            ),
            (
                1,
                SenderMeta {
                    send_enabled: false,
                    ..sending()
                },
                receiver_ident(3),
                LinkProblemCode::SendDisabled,
            ),
        ];
        for (node, meta, peer, code) in cases {
            let mut core = core(node);
            core.update(meta, [0u8; TALLY_SLOTS], now);
            let out = handshake(&mut core, addr(50002), &peer, now);
            assert!(out.iter().any(|p| names_of(p).contains(wire::CMD_REJECT)));
            assert!(
                !out.iter().any(|p| names_of(p).contains(wire::CMD_STATE)),
                "거절한 PC에는 상태를 보내지 않는다"
            );
            assert_eq!(core.peer_count(), 0);
            assert!(
                matches!(core.notes.as_slice(), [Note::Refused { code: c, .. }] if *c == code),
                "{code:?}: {:?}",
                core.notes
            );
        }
    }

    #[test]
    fn switching_to_receive_or_turning_sending_off_drops_everyone() {
        for meta in [
            SenderMeta {
                receiving: Some(5),
                ..sending()
            },
            SenderMeta {
                send_enabled: false,
                ..sending()
            },
        ] {
            let mut core = core(1);
            let now = Instant::now();
            core.update(sending(), [0u8; TALLY_SLOTS], now);
            handshake(&mut core, addr(50004), &receiver_ident(2), now);
            // 표준 Hello만 보낸 자리(9911에 잘못 붙은 탈리 등)도 하나 있다.
            let plain = addr(50014);
            core.on_datagram(plain, &atem_proto::hello_request(), now);
            core.on_datagram(plain, &atem_proto::hello_ack_for(0x53AB, 0), now);
            core.out.clear();
            core.update(meta, [0u8; TALLY_SLOTS], now);
            assert_eq!(core.peer_count(), 0);
            let out: Vec<(SocketAddrV4, Vec<u8>)> = std::mem::take(&mut core.out);
            let byes = out
                .iter()
                .filter(|(to, p)| *to == addr(50004) && names_of(p).contains(wire::CMD_BYE))
                .count();
            assert_eq!(byes, FAREWELL_COPIES);
            assert!(
                out.iter().all(|(to, _)| *to != plain),
                "밝히지 않은 자리에는 끊음 통지도 보내지 않는다"
            );
        }
    }

    #[test]
    fn late_duplicate_hello_does_not_reset_a_live_receiver() {
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50009);
        handshake(&mut core, a, &receiver_ident(2), now);
        core.out.clear();
        core.on_datagram(
            a,
            &wire::tallybridge_hello(),
            now + Duration::from_millis(500),
        );
        assert!(core.out.is_empty(), "중복 Hello에는 답하지 않는다");
        assert_eq!(core.rows().len(), 1, "받는 중인 자리는 그대로");
        // 상태는 계속 나간다.
        core.on_tick(now + Duration::from_millis(1100));
        assert!(core
            .out
            .iter()
            .any(|(_, p)| names_of(p).contains(wire::CMD_STATE)));
    }

    #[test]
    fn kicked_receiver_stays_refused_until_its_user_retries() {
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        handshake(&mut core, addr(50005), &receiver_ident(2), now);
        assert!(core.kick(addr(50005), now));
        assert_eq!(core.peer_count(), 0);
        assert!(core.kicked_changed);
        assert_eq!(core.kicked()[0].install, 1002);
        let byes = core
            .out
            .drain(..)
            .filter(|(_, p)| names_of(p).contains(wire::CMD_BYE))
            .count();
        assert_eq!(byes, FAREWELL_COPIES);
        // 끊기 통지를 놓친 받는 PC가 한참 뒤(재시작해 실행 번호가 바뀌어도) 자동으로 다시 붙으려 하면 거절한다.
        for (i, later) in [1u64, 60, 3600].into_iter().enumerate() {
            core.notes.clear();
            let mut again = receiver_ident(2);
            again.node = 77 + i as u64;
            again.install = 1002;
            handshake(
                &mut core,
                addr(50006 + i as u16),
                &again,
                now + Duration::from_secs(later),
            );
            assert!(
                matches!(
                    core.notes.as_slice(),
                    [Note::Refused {
                        code: LinkProblemCode::Kicked,
                        ..
                    }]
                ),
                "{later}초 뒤: {:?}",
                core.notes
            );
        }
        // 그 PC에서 사용자가 '다시 받기'를 누르면 받아 주고 끊은 기록을 푼다.
        core.notes.clear();
        core.kicked_changed = false;
        let retry = retry_ident(2, 0x77);
        handshake(
            &mut core,
            addr(50010),
            &retry,
            now + Duration::from_secs(4000),
        );
        assert_eq!(core.rows().len(), 1);
        assert!(core.kicked().is_empty());
        assert!(core.kicked_changed);
    }

    #[test]
    fn r4_01_unmarked_hello_on_the_same_address_revokes_tb_rights() {
        // 받는 PC가 사라진 뒤 같은 IP·포트에서 표식 없는 Hello(일반 ATEM 클라이언트)가 오면, 그 자리에 남은
        // 예전 식별·Live로 TB 명령을 보내면 안 된다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50020);
        handshake(&mut core, a, &receiver_ident(2), now);
        core.out.clear();
        let later = now + Duration::from_millis(300);
        core.on_datagram(a, &atem_proto::hello_request(), later);
        core.on_datagram(a, &atem_proto::hello_ack_for(0x53AB, 0), later);
        let mut frame = [0u8; TALLY_SLOTS];
        frame[0] = 1;
        core.update(sending(), frame, later);
        for ms in (300..1500).step_by(50) {
            core.on_tick(now + Duration::from_millis(ms));
        }
        let out: Vec<(SocketAddrV4, Vec<u8>)> = std::mem::take(&mut core.out);
        only_hello_accepts(&out, a);
        assert!(core.rows().is_empty(), "예전 받는 PC 자리는 남지 않는다");

        // 확인 중(표식 Hello 뒤 우리 TBid를 보낸 자리)에 표식 없는 Hello가 와도 자격을 버린다.
        let b = addr(50021);
        core.on_datagram(b, &wire::tallybridge_hello(), now);
        core.on_datagram(b, &atem_proto::hello_request(), now);
        core.on_datagram(b, &atem_proto::hello_ack_for(0x53AB, 0), now);
        for ms in (0..1500).step_by(50) {
            core.on_tick(now + Duration::from_millis(ms));
        }
        let out: Vec<(SocketAddrV4, Vec<u8>)> = std::mem::take(&mut core.out);
        only_hello_accepts(&out, b);
    }

    #[test]
    fn r4_03_a_retry_already_seen_does_not_lift_a_new_kick() {
        // 사용자가 다시 받기를 눌러 받아졌지만 첫 상태를 받기 전에 보내는 쪽이 끊었다(통지도 유실). 받는 쪽의
        // 자동 재시도가 같은 '다시 받기' 표시를 다시 실어 와도 새 끊기를 풀면 안 된다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let retry = retry_ident(2, 0xABCD);
        handshake(&mut core, addr(50030), &retry, now);
        assert_eq!(core.rows().len(), 1);
        assert!(core.kick(addr(50030), now));
        core.notes.clear();
        core.out.clear();
        handshake(&mut core, addr(50031), &retry, now + Duration::from_secs(1));
        assert!(
            matches!(
                core.notes.as_slice(),
                [Note::Refused {
                    code: LinkProblemCode::Kicked,
                    ..
                }]
            ),
            "{:?}",
            core.notes
        );
        assert!(core.rows().is_empty());
    }

    #[test]
    fn r4_04_unidentified_slots_do_not_use_up_receiver_places() {
        // 표식 없는 클라이언트 여러 대가 재수락에 Ack하며 버텨도 받는 PC 자리를 막지 않고, 5초 안에 정리된다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        for i in 0..(MAX_LINK_PEERS as u16 + 4) {
            core.on_datagram(addr(51100 + i), &atem_proto::hello_request(), now);
        }
        for ms in (0..6000).step_by(250) {
            let at = now + Duration::from_millis(ms);
            for i in 0..(MAX_LINK_PEERS as u16 + 4) {
                core.on_datagram(addr(51100 + i), &atem_proto::hello_ack_for(0x53AB, 0), at);
            }
            core.on_tick(at);
        }
        core.out.clear();
        let at = now + Duration::from_millis(6000);
        core.on_datagram(addr(52100), &wire::tallybridge_hello(), at);
        assert_eq!(
            atem_proto::hello_code(&core.out[0].1),
            Some(hello::ACCEPT),
            "받는 PC는 받아 준다"
        );
        assert!(
            core.peer_count() <= 2,
            "표식 없는 자리는 5초 안에 정리: {}",
            core.peer_count()
        );
    }

    #[test]
    fn r5_duplicate_marked_hello_during_identification_does_not_restart_it() {
        // 받는 쪽은 수락이 올 때까지 표시 Hello를 500ms마다 다시 보낸다. 늦게 온 그 사본이 확인 중인 자리를
        // 처음부터 다시 시작시키면, 이미 보낸 받는 쪽 TBid가 버려져 붙지 못한다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50040);
        core.on_datagram(a, &wire::tallybridge_hello(), now);
        core.on_datagram(a, &atem_proto::hello_ack_for(0x53AB, 0), now);
        core.on_datagram(a, &wire::tallybridge_hello(), now);
        let packet = rx(&core, a, 1, &wire::encode_ident(&receiver_ident(2)));
        core.on_datagram(a, &packet, now);
        assert_eq!(core.rows().len(), 1, "중복 Hello가 확인을 되돌리면 안 된다");
    }

    #[test]
    fn r5_a_late_older_report_does_not_revert_the_tally_count() {
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50041);
        handshake(&mut core, a, &receiver_ident(2), now);
        let report = |count: u32| {
            wire::encode_report(&Report {
                tally_count: count,
                sees_atem: false,
                numbers: (1..=count as u8).collect(),
                unknown: 0,
            })
        };
        core.on_datagram(a, &rx(&core, a, 5, &report(3)), now);
        // 순서가 바뀌어 늦게 온 예전 보고(packet id가 더 작다).
        core.on_datagram(a, &rx(&core, a, 4, &report(0)), now);
        assert_eq!(
            core.rows()[0].report.tally_count,
            3,
            "옛 보고로 되돌아가면 안 된다"
        );
    }

    #[test]
    fn r5_a_late_ack_of_an_older_state_does_not_stop_resending_the_newest() {
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50042);
        handshake(&mut core, a, &receiver_ident(2), now);
        let mut frame = [0u8; TALLY_SLOTS];
        frame[0] = 1;
        core.update(sending(), frame, now);
        let first = core
            .out
            .last()
            .map(|(_, p)| Header::parse(p).unwrap().packet_id)
            .unwrap();
        frame[0] = 2;
        core.update(sending(), frame, now);
        core.out.clear();
        // 첫 상태에 대한 Ack가 늦게 왔다. 최신 상태는 아직 확인되지 않았다.
        core.on_datagram(a, &atem_proto::ack(0x53AB, first), now);
        core.on_tick(now + Duration::from_millis(100));
        assert!(
            core.out
                .iter()
                .any(|(_, p)| names_of(p).contains(wire::CMD_STATE)),
            "최신 상태는 100ms 뒤 다시 보내야 한다"
        );
    }

    #[test]
    fn r7_05_an_old_report_is_not_shown_as_current() {
        // 받는 PC의 탈리 보고(1초마다)만 계속 유실되고 Ack로 세션은 유지된다. 마지막 보고가 오래되면 그 대수·번호를
        // 지금 접속으로 확정하지 않는다.
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        let a = addr(50043);
        handshake(&mut core, a, &receiver_ident(2), now);
        let report = wire::encode_report(&Report {
            tally_count: 3,
            sees_atem: false,
            numbers: vec![1, 2, 3],
            unknown: 0,
        });
        let packet = rx(&core, a, 5, &report);
        core.on_datagram(a, &packet, now);
        assert!(core.rows_at(now)[0].reported);
        // 4초 동안 Ack만 온다.
        for ms in (500..=4000).step_by(500) {
            let at = now + Duration::from_millis(ms);
            core.on_datagram(a, &atem_proto::ack(0x53AB, 1), at);
            core.on_tick(at);
        }
        let rows = core.rows_at(now + Duration::from_millis(4000));
        assert_eq!(rows.len(), 1, "세션은 유지된다");
        assert!(
            !rows[0].reported,
            "4초 지난 보고는 지금 접속으로 확정하지 않는다"
        );
    }

    #[test]
    fn r10_06_name_chunks_fit_even_when_the_state_body_grows() {
        // ATEM 끊김 중(입력별 상태 없음) 이름을 나눈 뒤, 재접속으로 입력별 상태 20개가 붙어 기본 본문이 커져도
        // (이름은 그대로라 조각을 다시 나누지 않는 경우) 모든 상태 패킷이 1200바이트 안이어야 한다.
        let mut core = core(1);
        let now = Instant::now();
        let names: Vec<(u8, String)> = (1..=20u8)
            .map(|n| (n, "가".repeat(if n == 1 { 14 } else { 15 })))
            .collect();
        let product = "ATEM 2 M/E Production Studio 4K".to_string();
        let meta = |connected: bool| SenderMeta {
            atem_connected: connected,
            has_atem_target: true,
            send_enabled: true,
            name: "청년부 맥미니".into(),
            product_name: Some(product.clone()),
            profile_key: Some(format!("{product}@192.168.100.200")),
            input_count: Some(20),
            aliases: names.clone(),
            inputs: if connected { vec![0u8; 20] } else { Vec::new() },
            ..SenderMeta::default()
        };
        core.update(meta(false), [0u8; TALLY_SLOTS], now);
        handshake(&mut core, addr(50044), &receiver_ident(2), now);
        core.update(meta(true), [0u8; TALLY_SLOTS], now);
        for ms in (0..3000).step_by(50) {
            core.on_tick(now + Duration::from_millis(ms));
        }
        let biggest = core.out.iter().map(|(_, p)| p.len()).max().unwrap();
        assert!(
            biggest <= wire::MAX_STATE_PACKET,
            "상태 패킷 {biggest}바이트 > {}",
            wire::MAX_STATE_PACKET
        );
    }

    #[test]
    fn saved_kicks_are_kept_across_restart() {
        let saved = vec![KickedReceiver {
            install: 1002,
            name: "비전홀 PC".into(),
            token: 0,
        }];
        let mut core = ServerCore::new(Timings::default(), identity(1), 9911, saved);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        handshake(&mut core, addr(50011), &receiver_ident(2), now);
        assert!(matches!(
            core.notes.as_slice(),
            [Note::Refused {
                code: LinkProblemCode::Kicked,
                ..
            }]
        ));
    }

    #[test]
    fn silent_receiver_is_dropped_and_reported_as_lost() {
        let mut core = core(1);
        let now = Instant::now();
        core.update(sending(), [0u8; TALLY_SLOTS], now);
        handshake(&mut core, addr(50008), &receiver_ident(2), now);
        core.notes.clear();
        core.on_tick(now + Duration::from_millis(4999));
        assert_eq!(core.rows().len(), 1);
        core.on_tick(now + Duration::from_millis(5000));
        assert_eq!(core.rows().len(), 0);
        assert!(matches!(core.notes.as_slice(), [Note::Lost(..)]));
    }

    #[test]
    fn many_names_are_all_sent() {
        let mut core = core(1);
        let now = Instant::now();
        let names: Vec<(u8, String)> = (1..=40u8).map(|n| (n, "가".repeat(16))).collect();
        core.update(
            SenderMeta {
                aliases: names.clone(),
                ..sending()
            },
            [0u8; TALLY_SLOTS],
            now,
        );
        let out = handshake(&mut core, addr(50010), &receiver_ident(2), now);
        let mut assembler = wire::NamesAssembler::default();
        let mut done = None;
        for packet in &out {
            assert!(packet.len() <= wire::MAX_STATE_PACKET);
            for cmd in atem_proto::commands(&packet[atem_proto::HEADER_LEN..]) {
                if &cmd.name == wire::CMD_NAMES {
                    done = done.or(assembler.add(wire::decode_names(cmd.body).unwrap()));
                }
            }
        }
        assert_eq!(done.unwrap().1, names);
    }

    #[test]
    fn full_when_too_many_receivers() {
        let mut core = core(1);
        let now = Instant::now();
        for i in 0..MAX_LINK_PEERS as u16 {
            core.on_datagram(addr(51000 + i), &wire::tallybridge_hello(), now);
        }
        core.out.clear();
        core.on_datagram(addr(52000), &wire::tallybridge_hello(), now);
        assert_eq!(atem_proto::hello_code(&core.out[0].1), Some(hello::FULL));
    }
}
