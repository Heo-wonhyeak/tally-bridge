//! 두 대 연동 패킷의 명령(본문) 인코딩.
//!
//! 패킷 틀은 ATEM과 같다(12바이트 헤더, AckRequest/Ack, 15비트 packet id, 명령 프레임
//! `길이 2 + 0 2 + 이름 4 + 본문`). 명령 이름은 모두 `TB`로 시작하고 연동 포트(9911)에서만 쓴다.
//! ATEM이나 탈리에는 보내지 않는다.
//!
//! **송신 게이트**: `TB` 명령을 실은 패킷은 [`app_packet`] 하나로만 만든다. 이 함수는 상대가
//! TallyBridge라고 스스로 밝히지 않았으면 패킷을 만들지 않는다. 밝히는 방법은 쪽마다 하나다.
//! - 받는 쪽 → 보내는 쪽: Hello 끝 4바이트에 마법 값을 넣은 Hello([`tallybridge_hello`]). 명령이 아니라
//!   표준 Hello 그대로이고, 받는 쪽은 9910(ATEM·탈리 포트)으로는 보내지 않는다.
//! - 보내는 쪽 → 받는 쪽: `TBid`(마법 값). 받는 쪽은 이것을 받은 뒤에만 자기 `TBid`를 보낸다.
//!
//! | 명령 | 방향 | 뜻 |
//! |---|---|---|
//! | `TBid` | 양쪽 | 식별(마법 값, 프로토콜 버전, 역할, 상태 비트, 실행·설치 식별 번호, 이름(40글자까지 온전히), 접속 번호). **보내는 쪽이 먼저**(마법 Hello를 받은 뒤) 밝히고, 받는 쪽은 그 뒤에 밝힌다 |
//! | `TBst` | 보냄 → 받음 | 상태 순번, ATEM 상태, 탈리 플래그 40개(매핑 뒤), ATEM 입력별 플래그(매핑 전, 화면용) |
//! | `TBmt` | 보냄 → 받음 | 매핑 표, 제품명, 프로필 키, 카메라 이름 판 번호 |
//! | `TBnm` | 보냄 → 받음 | 카메라 이름 한 조각(판 번호, 조각 번호/수). 이름이 많으면 여러 조각으로 나눠 모두 보낸다 |
//! | `TBrp` | 받음 → 보냄 | 받는 PC의 탈리 접속 수·번호, ATEM이 보이는지 |
//! | `TBrj` | 보냄 → 받음 | 거절(이유 코드, 보내는 쪽 버전, 보낸 쪽·받을 쪽 접속 번호) |
//! | `TBby` | 양쪽 | 끊음(이유 코드, 보낸 쪽·받을 쪽 접속 번호) |
//!
//! | `TBcn` | 양쪽 | **접속 봉투**: 모든 `TB` 패킷의 첫 명령. 보낸 쪽 접속 번호(`from`)와 받을 쪽 접속 번호(`to`, 아직
//! 모르면 0) |
//!
//! **접속 번호**: 양쪽은 접속(받는 쪽은 받기 시도 한 번, 보내는 쪽은 받는 PC 자리 하나)마다 새 번호를 뽑는다.
//! 게이트([`app_packet`])가 모든 `TB` 패킷 맨 앞에 봉투(`TBcn`)를 붙이고, 받은 쪽은 순번 비교·점등·타이머·보고
//! 갱신·Ack 전에 [`conn_current`] 하나로 지금 접속의 패킷인지 대조해 아니면 통째로 버린다. 받는 쪽 `TBid`의 봉투는
//! 보내는 쪽이 방금 `TBid`로 준 자리 번호를 `to`로 되돌려 주고, 보내는 쪽은 그것이 맞을 때만 자리를 Live로 만든다.
//! 같은 주소·포트로 다시 붙은 뒤 옛 세션·옛 실행의 상태·식별·보고·끊음 사본이 늦게 도착해도 새 연결에 섞이지 않는다.
//!
//! **버전 진단**: 형식이 바뀌어도 읽을 수 있게 버전은 고정 위치에 둔다. `TBid` 본문 맨 앞은 늘 `TBLK`·프로토콜
//! 버전·받아 주는 하한·역할, `TBby`·`TBrj` 본문 맨 앞은 늘 이유·프로토콜 버전·앱 버전이다([`ident_version`],
//! [`decode_notice`]). 봉투가 맞지 않는(다른 형식의) 상대라도 이 앞부분으로 버전 안내만 남기고, 그것으로 지금
//! 세션을 끊거나 바꾸지는 않는다.

use atem_proto::flag;

use crate::defaults::TALLY_SLOTS;
use crate::mixer::{Frame, MapTable};
use crate::model::{AtemState, Mode};

/// `TBid` 본문 맨 앞의 마법 값.
pub(crate) const MAGIC: &[u8; 4] = b"TBLK";
pub(crate) const CMD_IDENT: &[u8; 4] = b"TBid";
pub(crate) const CMD_STATE: &[u8; 4] = b"TBst";
pub(crate) const CMD_META: &[u8; 4] = b"TBmt";
pub(crate) const CMD_NAMES: &[u8; 4] = b"TBnm";
pub(crate) const CMD_REPORT: &[u8; 4] = b"TBrp";
pub(crate) const CMD_REJECT: &[u8; 4] = b"TBrj";
pub(crate) const CMD_BYE: &[u8; 4] = b"TBby";
pub(crate) const CMD_CONN: &[u8; 4] = b"TBcn";
/// 봉투 명령 하나의 길이(명령 머리 8 + 번호 둘 16).
pub(crate) const ENVELOPE_LEN: usize = 8 + 16;

/// 문자열 하나의 최대 바이트 수(앱 버전·제품명 등).
const MAX_STR: usize = 64;
/// 식별 이름(PC 이름)의 최대 글자 수. 엔진이 받아 주는 PC 이름 한도(40글자)와 같아 온전히 전한다
/// (4바이트 글자 40개 = 160바이트, 길이 1바이트 안).
pub(crate) const MAX_NAME_CHARS: usize = 40;
/// 상태 패킷(헤더 포함)의 최대 크기. Tailscale(MTU 1280)에서 쪼개지지 않게 잡는다.
pub(crate) const MAX_STATE_PACKET: usize = 1200;

/// `TBid`의 상태 비트.
pub(crate) mod ident_flag {
    /// ATEM에 연결돼 있다.
    pub const ATEM_CONNECTED: u8 = 0x01;
    /// 다른 TallyBridge에서 받는 중이다.
    pub const RECEIVING: u8 = 0x02;
    /// ATEM 접속 대상이 정해져 있다(끊겨 다시 붙는 중일 수 있다).
    pub const HAS_ATEM_TARGET: u8 = 0x04;
    /// 이 PC의 네트워크에서 ATEM이 검색된다.
    pub const SEES_ATEM: u8 = 0x08;
}

/// 받는 쪽이 TallyBridge임을 밝히는 Hello. 표준 Hello 20바이트와 같고 끝 4바이트(늘 0)에만 마법 값을
/// 넣는다. 보내는 쪽은 이 Hello를 보낸 상대에게만 `TB` 명령을 보낸다.
pub(crate) fn tallybridge_hello() -> [u8; atem_proto::HELLO_LEN] {
    let mut out = atem_proto::hello_request();
    out[atem_proto::HELLO_LEN - 4..].copy_from_slice(MAGIC);
    out
}

/// 상대가 TallyBridge라고 스스로 밝혔다는 증거. 이 모듈의 [`prove_hello`]·[`prove_ident`]만 만들 수 있고(필드가
/// 이 모듈 밖에서는 보이지 않는다), 게이트 [`app_packet`]은 이것 없이는 TB 패킷을 만들지 않는다.
/// - 보내는 쪽: 받는 PC의 표식 Hello(마법 값)로.
/// - 받는 쪽: 보내는 쪽 `TBid`(마법 값과 보내는 역할)로. 버전 거절·끊음 통지만으로는 생기지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PeerProof {
    _minted_in_wire: (),
}

/// 표식 Hello면 증거.
pub(crate) fn prove_hello(datagram: &[u8]) -> Option<PeerProof> {
    hello_is_tallybridge(datagram).then_some(PeerProof {
        _minted_in_wire: (),
    })
}

/// `TBid` 본문의 마법 값과 역할(`role`)이 맞으면 증거(형식이 다른 버전의 `TBid`도 앞부분이 맞으면 증거).
pub(crate) fn prove_ident(ident_body: &[u8], role: Role) -> Option<PeerProof> {
    let (_, _, seen) = ident_version(ident_body)?;
    (seen == role).then_some(PeerProof {
        _minted_in_wire: (),
    })
}

/// Hello가 [`tallybridge_hello`]인지(상대가 TallyBridge라고 밝혔는지).
pub(crate) fn hello_is_tallybridge(datagram: &[u8]) -> bool {
    datagram.len() == atem_proto::HELLO_LEN && &datagram[atem_proto::HELLO_LEN - 4..] == MAGIC
}

/// 앱 전용 명령(`TB…`)을 실은 패킷을 만드는 **유일한** 곳. 상대가 TallyBridge라고 스스로 밝히지
/// 않았으면(`peer_identified` 거짓) 만들지 않는다. 연동 코드는 `atem_proto::packet`을 직접 부르지
/// 않는다(시험 `only_the_gate_builds_app_packets`이 지킨다).
pub(crate) fn app_packet(
    proof: Option<PeerProof>,
    session: u16,
    packet_id: u16,
    from: u64,
    to: u64,
    payload: &[u8],
) -> Option<Vec<u8>> {
    // 공통 게이트: 상대가 TallyBridge라고 스스로 밝힌 증거([`PeerProof`], wire 안에서만 만든다)가 없으면 TB 명령을
    // 한 바이트도 내보내지 않는다.
    proof?;
    debug_assert!(
        atem_proto::commands(payload).all(|c| c.name.starts_with(b"TB")),
        "연동 포트로는 TB 명령만 보낸다"
    );
    // 모든 TB 패킷 맨 앞에 접속 봉투를 붙인다(받는 쪽이 지금 접속의 패킷인지 먼저 가린다).
    let mut body = Vec::with_capacity(ENVELOPE_LEN + payload.len());
    let mut numbers = [0u8; 16];
    numbers[..8].copy_from_slice(&from.to_be_bytes());
    numbers[8..].copy_from_slice(&to.to_be_bytes());
    body.extend_from_slice(&atem_proto::encode_command(CMD_CONN, &numbers));
    body.extend_from_slice(payload);
    atem_proto::packet(flag::ACK_REQUEST, session, packet_id, &body)
}

/// 접속 봉투(`TBcn`): 보낸 쪽 번호와 받을 쪽 번호.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Envelope {
    pub from: u64,
    pub to: u64,
}

/// 패킷 본문(헤더 뒤)에 `TB` 명령이 하나라도 있는지(연동 패킷인지). 없으면 표준 ATEM 패킷(Ack 등)이다.
pub(crate) fn carries_app_commands(body: &[u8]) -> bool {
    atem_proto::commands(body).any(|c| c.name.starts_with(b"TB"))
}

/// 패킷 본문의 첫 명령이 접속 봉투면 읽는다.
pub(crate) fn envelope_of(body: &[u8]) -> Option<Envelope> {
    let first = atem_proto::commands(body).next()?;
    if &first.name != CMD_CONN || first.body.len() < 16 {
        return None;
    }
    let mut from = [0u8; 8];
    let mut to = [0u8; 8];
    from.copy_from_slice(&first.body[..8]);
    to.copy_from_slice(&first.body[8..16]);
    Some(Envelope {
        from: u64::from_be_bytes(from),
        to: u64::from_be_bytes(to),
    })
}

/// 패킷이 도착했을 때 봉투로 가른 결과. 양쪽(받는 쪽·보내는 쪽) 수신 경로는 늘 이 순서로 처리한다:
/// (1) 봉투 대조([`arrival`]: 다른 접속을 명시한 봉투면 버전 판독 전에 버린다) → (2) 버전 앞부분([`version_seen`]:
/// 식별 중일 때) → (3) 본문 해석.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrival {
    /// `TB` 명령이 없는 표준 ATEM 패킷(Hello Ack·Ack 등).
    Standard,
    /// `TB` 명령이 있지만 봉투가 없다(형식이 다른 옛·미래 버전). 식별 중 버전 진단에만 쓰고 그 밖에는 버린다.
    Unenveloped,
    /// 봉투가 있는데 지금 접속이 아니라고 명시한다(옛 세션·옛 실행의 사본). 버전을 읽기 전에 버린다.
    Stale,
    /// 지금 접속의 연동 패킷.
    Current(Envelope),
}

/// (1) 봉투 대조. [`conn_current`] 규칙으로 가른다.
pub(crate) fn arrival(
    body: &[u8],
    own_conn: u64,
    peer_conn: Option<u64>,
    allow_unaddressed: bool,
) -> Arrival {
    if !carries_app_commands(body) {
        return Arrival::Standard;
    }
    match envelope_of(body) {
        None => Arrival::Unenveloped,
        Some(envelope) if conn_current(Some(envelope), own_conn, peer_conn, allow_unaddressed) => {
            Arrival::Current(envelope)
        }
        Some(_) => Arrival::Stale,
    }
}

/// 버전 앞부분에서 본, 우리와 다른 연동 프로토콜.
#[derive(Debug, Clone)]
pub(crate) struct VersionSeen {
    /// 상대 연동 프로토콜 번호(앞부분에서 읽었으면).
    pub proto: Option<u16>,
    /// 상대 앱 버전(알 때. 번호와 따로 보존한다).
    pub app_version: Option<String>,
    /// 지금 형식으로 끝까지 해석된 상대 식별(뒤쪽 형식이 다르면 없음).
    pub ident: Option<Ident>,
    /// 상대 식별(`TBid`, 마법 값·역할 확인)에서 읽었으면 그 증거. 버전 거절·끊음 통지에서 읽었으면 없음(그때는
    /// 안내만 하고 전용 응답을 보내지 않는다).
    pub proof: Option<PeerProof>,
}

/// (2) 버전 앞부분 판독. 상대 역할(`peer_role`)의 `TBid` 앞부분이 우리와 다른 프로토콜이거나, 끊음·거절이 버전
/// 때문이라고 말하면 그것을 돌려준다. 호환 판정은 [`super::compatible`] 하나(같은 번호만).
pub(crate) fn version_seen(body: &[u8], own_proto: u16, peer_role: Role) -> Option<VersionSeen> {
    let mut found = None;
    for cmd in atem_proto::commands(body) {
        if &cmd.name == CMD_IDENT {
            if let Some((proto, _min, role)) = ident_version(cmd.body) {
                if role == peer_role && !super::compatible(own_proto, proto) {
                    let ident = decode_ident(cmd.body);
                    found = Some(VersionSeen {
                        proto: Some(proto),
                        app_version: ident.as_ref().map(|i| i.app_version.clone()),
                        ident,
                        proof: prove_ident(cmd.body, peer_role),
                    });
                }
            }
        } else if &cmd.name == CMD_BYE || &cmd.name == CMD_REJECT {
            let notice = decode_notice(cmd.body);
            if notice.reason == Reason::VersionIncompatible {
                found = Some(VersionSeen {
                    proto: notice.proto,
                    app_version: notice.app_version,
                    ident: None,
                    proof: None,
                });
            }
        }
    }
    found
}

/// 연동 패킷이 지금 접속의 것인지 가리는 **유일한** 판정. 봉투가 없으면(다른 형식) 아니다.
/// - `to`: 0이 아니면 내 지금 번호여야 한다. 0(상대가 아직 내 번호를 모름)은 `allow_unaddressed`일 때만 받는다
///   (받는 쪽: 보내는 쪽은 받는 쪽 `TBid`를 받기 전까지 받는 쪽 번호를 모른다. 보내는 쪽은 받지 않는다: 받는 쪽은
///   보내는 쪽 `TBid`를 받은 뒤에만 `TB` 패킷을 보내 늘 자리 번호를 안다).
/// - `from`: 상대 번호를 이미 알면(이 접속에서 상대가 밝힘) 그것과 같아야 한다.
pub(crate) fn conn_current(
    envelope: Option<Envelope>,
    own_conn: u64,
    peer_conn: Option<u64>,
    allow_unaddressed: bool,
) -> bool {
    let Some(envelope) = envelope else {
        return false;
    };
    if envelope.from == 0 {
        return false;
    }
    let addressed = if envelope.to == 0 {
        allow_unaddressed
    } else {
        envelope.to == own_conn
    };
    addressed && peer_conn.is_none_or(|peer| peer == envelope.from)
}

/// 역할.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Receiver = 0,
    Sender = 1,
}

/// 식별 정보(`TBid`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ident {
    pub proto: u16,
    pub min_proto: u16,
    pub role: Role,
    pub flags: u8,
    pub node: u64,
    /// 받는 중이면 출처의 식별 번호(모르면 0).
    pub source_node: u64,
    /// 이 PC의 연동 포트(0 = 열지 않음).
    pub link_port: u16,
    /// 설치 식별 번호(설정에 저장, 재시작해도 같다). 같은 PC의 재시작을 알아보고 끊은 PC를 기억하는 데 쓴다.
    pub install: u64,
    /// 받는 쪽: 사용자가 누른 '받기 시작'·'다시 받기' 한 번마다 새로 뽑는 1회용 번호(0 = 없음, 자동 재연결·
    /// 저장값 복원·되돌림). 보내는 쪽은 끊을 때 그 세션의 번호를 기억해, 같은 번호로는 끊은 기록을 풀지 않는다.
    pub retry_token: u64,
    pub app_version: String,
    pub name: String,
    /// 상대의 이 접속 번호(본문에 싣지 않는다: 그 `TBid` 패킷의 봉투 `from`). 받은 쪽이 채운다.
    pub conn: u64,
}

impl Ident {
    pub(crate) fn has(&self, bit: u8) -> bool {
        self.flags & bit != 0
    }
}

/// 상태(`TBst` + `TBmt`). 카메라 이름은 `TBnm` 조각으로 따로 온다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct State {
    pub seq: u32,
    pub atem_connected: bool,
    pub has_atem_target: bool,
    pub atem_state: Option<AtemState>,
    pub mode: Mode,
    pub input_count: Option<u8>,
    pub sender_tallies: u32,
    pub receivers: u32,
    pub frame: Frame,
    pub table: MapTable,
    pub product_name: Option<String>,
    pub profile_key: Option<String>,
    /// 카메라 이름 판 번호. 이름이 바뀔 때마다 늘어난다.
    pub names_version: u32,
    /// 매핑 전 ATEM 입력별 플래그(입력 1부터, 최대 40개). 받는 쪽 화면의 'ATEM 입력 전체'용이고
    /// 탈리 출력에는 쓰지 않는다.
    pub inputs: Vec<u8>,
    /// 보내는 쪽이 지금 장비의 카메라 이름을 아직 모른다(장비가 막 바뀜). 받는 쪽은 이름을 "확인 중"으로 둔다.
    pub names_pending: bool,
}

impl State {
    /// 빈 상태(받기 시작 전).
    pub(crate) fn blank() -> State {
        State {
            seq: 0,
            atem_connected: false,
            has_atem_target: false,
            atem_state: None,
            mode: Mode::Tlin,
            input_count: None,
            sender_tallies: 0,
            receivers: 0,
            frame: [0u8; TALLY_SLOTS],
            table: [0u16; TALLY_SLOTS],
            product_name: None,
            profile_key: None,
            names_version: 0,
            inputs: Vec::new(),
            names_pending: false,
        }
    }
}

/// 카메라 이름 한 조각(`TBnm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamesChunk {
    pub version: u32,
    pub index: u8,
    pub count: u8,
    pub entries: Vec<(u8, String)>,
}

/// 받는 PC의 보고(`TBrp`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Report {
    pub tally_count: u32,
    pub sees_atem: bool,
    pub numbers: Vec<u8>,
    /// 접속했지만 번호를 아직 읽지 못한 탈리 수(번호를 모르는 것과 그 번호가 없는 것을 구분한다).
    pub unknown: u32,
}

/// 거절·끊음 이유 코드.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    /// 그냥 끊음(받는 쪽이 다른 출처로 바꿈 등).
    Leaving = 0,
    VersionIncompatible = 1,
    SelfAddress = 2,
    /// 보내는 쪽이 받는 중(연쇄).
    Chain = 3,
    /// 보내는 쪽이 요청한 PC에서 받는 중(순환).
    Loop = 4,
    Full = 5,
    Kicked = 6,
    /// 보내는 쪽이 받는 쪽으로 바뀜.
    NowReceiving = 7,
    /// 받는 쪽이 상대를 출처로 쓰지 않기로 함(받는 쪽 판단).
    Declined = 8,
    /// 보내는 쪽에서 '이 PC에서 보내기'가 꺼져 있다.
    SendDisabled = 9,
}

impl Reason {
    pub(crate) fn from_u8(value: u8) -> Reason {
        match value {
            1 => Reason::VersionIncompatible,
            2 => Reason::SelfAddress,
            3 => Reason::Chain,
            4 => Reason::Loop,
            5 => Reason::Full,
            6 => Reason::Kicked,
            7 => Reason::NowReceiving,
            8 => Reason::Declined,
            9 => Reason::SendDisabled,
            _ => Reason::Leaving,
        }
    }
}

/// PC 이름을 글자 단위로 [`MAX_NAME_CHARS`]까지 온전히 싣는다(바이트로 자르지 않는다).
fn put_name(out: &mut Vec<u8>, text: &str) {
    let name: String = text.chars().take(MAX_NAME_CHARS).collect();
    let bytes = name.as_bytes();
    out.push(bytes.len().min(255) as u8);
    out.extend_from_slice(&bytes[..bytes.len().min(255)]);
}

fn put_str(out: &mut Vec<u8>, text: &str) {
    let mut end = text.len().min(MAX_STR);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    out.push(end as u8);
    out.extend_from_slice(&text.as_bytes()[..end]);
}

/// 본문을 앞에서부터 읽는 도구. 모자라면 `None`.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.rest.len() < n {
            return None;
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Option<u64> {
        let b = self.take(8)?;
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(b);
        Some(u64::from_be_bytes(bytes))
    }
    fn string(&mut self) -> Option<String> {
        let len = usize::from(self.u8()?);
        let bytes = self.take(len)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn state_code(state: Option<AtemState>) -> u8 {
    match state {
        None => 0,
        Some(AtemState::Idle) => 1,
        Some(AtemState::Connecting) => 2,
        Some(AtemState::Syncing) => 3,
        Some(AtemState::Connected) => 4,
        Some(AtemState::Reconnecting) => 5,
        Some(AtemState::Full) => 6,
    }
}

fn state_from(code: u8) -> Option<AtemState> {
    match code {
        1 => Some(AtemState::Idle),
        2 => Some(AtemState::Connecting),
        3 => Some(AtemState::Syncing),
        4 => Some(AtemState::Connected),
        5 => Some(AtemState::Reconnecting),
        6 => Some(AtemState::Full),
        _ => None,
    }
}

pub(crate) fn encode_ident(ident: &Ident) -> Vec<u8> {
    let mut body = Vec::with_capacity(96);
    body.extend_from_slice(MAGIC);
    body.extend_from_slice(&ident.proto.to_be_bytes());
    body.extend_from_slice(&ident.min_proto.to_be_bytes());
    body.push(ident.role as u8);
    body.push(ident.flags);
    body.extend_from_slice(&ident.node.to_be_bytes());
    body.extend_from_slice(&ident.source_node.to_be_bytes());
    body.extend_from_slice(&ident.link_port.to_be_bytes());
    body.extend_from_slice(&ident.install.to_be_bytes());
    body.extend_from_slice(&ident.retry_token.to_be_bytes());
    put_str(&mut body, &ident.app_version);
    put_name(&mut body, &ident.name);
    atem_proto::encode_command(CMD_IDENT, &body)
}

/// `TBid` 본문을 읽는다. 마법 값이 다르면 `None`(TallyBridge가 아니다).
pub(crate) fn decode_ident(body: &[u8]) -> Option<Ident> {
    let mut r = Reader { rest: body };
    if r.take(4)? != MAGIC {
        return None;
    }
    let proto = r.u16()?;
    let min_proto = r.u16()?;
    let role = if r.u8()? == 1 {
        Role::Sender
    } else {
        Role::Receiver
    };
    let flags = r.u8()?;
    let node = r.u64()?;
    let source_node = r.u64()?;
    let link_port = r.u16()?;
    let install = r.u64()?;
    let retry_token = r.u64()?;
    let app_version = r.string()?;
    let name = r.string()?;
    Some(Ident {
        proto,
        min_proto,
        role,
        flags,
        node,
        source_node,
        link_port,
        install,
        retry_token,
        app_version,
        name,
        conn: 0,
    })
}

/// `TBid` 본문의 고정 앞부분(마법 값 뒤 프로토콜 버전·받아 주는 하한·역할)만 읽는다. 형식이 다른 버전의
/// `TBid`도 이 앞부분은 같으므로 버전 안내에 쓴다. 마법 값이 다르면 `None`.
pub(crate) fn ident_version(body: &[u8]) -> Option<(u16, u16, Role)> {
    let mut r = Reader { rest: body };
    if r.take(4)? != MAGIC {
        return None;
    }
    let proto = r.u16()?;
    let min_proto = r.u16()?;
    let role = if r.u8()? == 1 {
        Role::Sender
    } else {
        Role::Receiver
    };
    Some((proto, min_proto, role))
}

/// 상태 패킷의 기본 페이로드(`TBst` + `TBmt`). 크기는 고정에 가깝다(약 260바이트 이하).
pub(crate) fn encode_state(state: &State) -> Vec<u8> {
    let mut st = Vec::with_capacity(12 + TALLY_SLOTS);
    st.extend_from_slice(&state.seq.to_be_bytes());
    let mut flags = 0u8;
    if state.atem_connected {
        flags |= 0x01;
    }
    if state.has_atem_target {
        flags |= 0x02;
    }
    if state.names_pending {
        flags |= 0x04;
    }
    st.push(flags);
    st.push(state_code(state.atem_state));
    st.push(match state.mode {
        Mode::Tlin => 0,
        Mode::Me1 => 1,
    });
    st.push(state.input_count.unwrap_or(0));
    st.push(state.sender_tallies.min(255) as u8);
    st.push(state.receivers.min(255) as u8);
    st.extend_from_slice(&state.frame);
    let inputs: Vec<u8> = state.inputs.iter().take(TALLY_SLOTS).copied().collect();
    st.push(inputs.len() as u8);
    st.extend_from_slice(&inputs);
    let mut payload = atem_proto::encode_command(CMD_STATE, &st);

    let mut mt = Vec::with_capacity(256);
    for input in state.table {
        mt.extend_from_slice(&input.to_be_bytes());
    }
    put_str(&mut mt, state.product_name.as_deref().unwrap_or(""));
    put_str(&mut mt, state.profile_key.as_deref().unwrap_or(""));
    mt.extend_from_slice(&state.names_version.to_be_bytes());
    payload.extend(atem_proto::encode_command(CMD_META, &mt));
    payload
}

/// 상태 패킷 기본 페이로드(`TBst` + `TBmt`)가 가질 수 있는 최대 길이(문자열 최대·입력별 상태 40개). 이름 조각은
/// 이 길이를 기준으로 나눠, 상태가 바뀌어 기본 페이로드가 커져도(ATEM 재연결로 입력별 상태가 붙는 등) 패킷이 늘
/// [`MAX_STATE_PACKET`] 안에 들어간다.
pub(crate) fn max_state_len() -> usize {
    static LEN: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LEN.get_or_init(|| {
        let longest = "a".repeat(MAX_STR);
        let state = State {
            seq: u32::MAX,
            atem_connected: true,
            has_atem_target: true,
            atem_state: Some(AtemState::Connected),
            mode: Mode::Tlin,
            input_count: Some(u8::MAX),
            sender_tallies: u32::MAX,
            receivers: u32::MAX,
            frame: [0xFF; TALLY_SLOTS],
            table: [u16::MAX; TALLY_SLOTS],
            product_name: Some(longest.clone()),
            profile_key: Some(longest),
            names_version: u32::MAX,
            inputs: vec![0xFF; TALLY_SLOTS],
            names_pending: true,
        };
        encode_state(&state).len()
    })
}

/// 카메라 이름 전체를 `TBnm` 조각들로 나눈다. 조각 하나는 기본 페이로드(`base_len`)와 함께
/// 패킷 하나([`MAX_STATE_PACKET`])에 들어간다. 이름이 없어도 빈 조각 하나를 만든다(빈 판도 알린다).
pub(crate) fn encode_names(version: u32, names: &[(u8, String)], base_len: usize) -> Vec<Vec<u8>> {
    // 헤더 12 + 접속 봉투 24 + 기본 + 명령 머리 8 + 판·조각 머리 7 + 패딩 3.
    let budget = MAX_STATE_PACKET
        .saturating_sub(atem_proto::HEADER_LEN + ENVELOPE_LEN + base_len + 8 + 7 + 3)
        .max(MAX_STR + 2);
    let mut groups: Vec<Vec<u8>> = vec![Vec::new()];
    let mut counts: Vec<u8> = vec![0];
    for (slot, name) in names {
        let mut entry = vec![*slot];
        put_str(&mut entry, name);
        let last = groups.len() - 1;
        if !groups[last].is_empty() && groups[last].len() + entry.len() > budget {
            groups.push(Vec::new());
            counts.push(0);
        }
        let last = groups.len() - 1;
        groups[last].extend_from_slice(&entry);
        counts[last] += 1;
    }
    let total = groups.len().min(255) as u8;
    groups
        .iter()
        .zip(&counts)
        .take(255)
        .enumerate()
        .map(|(index, (entries, count))| {
            let mut body = Vec::with_capacity(entries.len() + 7);
            body.extend_from_slice(&version.to_be_bytes());
            body.push(index as u8);
            body.push(total);
            body.push(*count);
            body.extend_from_slice(entries);
            atem_proto::encode_command(CMD_NAMES, &body)
        })
        .collect()
}

/// `TBnm` 본문을 읽는다.
pub(crate) fn decode_names(body: &[u8]) -> Option<NamesChunk> {
    let mut r = Reader { rest: body };
    let version = r.u32()?;
    let index = r.u8()?;
    let count = r.u8()?;
    let entries_count = r.u8()?;
    if count == 0 || index >= count {
        return None;
    }
    let mut entries = Vec::with_capacity(usize::from(entries_count));
    for _ in 0..entries_count {
        let slot = r.u8()?;
        let name = r.string()?;
        entries.push((slot, name));
    }
    Some(NamesChunk {
        version,
        index,
        count,
        entries,
    })
}

/// `TBst` 본문을 읽어 `state`에 넣는다.
pub(crate) fn decode_state_into(body: &[u8], state: &mut State) -> Option<()> {
    let mut r = Reader { rest: body };
    state.seq = r.u32()?;
    let flags = r.u8()?;
    state.atem_connected = flags & 0x01 != 0;
    state.has_atem_target = flags & 0x02 != 0;
    state.names_pending = flags & 0x04 != 0;
    state.atem_state = state_from(r.u8()?);
    state.mode = if r.u8()? == 1 { Mode::Me1 } else { Mode::Tlin };
    state.input_count = Some(r.u8()?).filter(|n| *n != 0);
    state.sender_tallies = u32::from(r.u8()?);
    state.receivers = u32::from(r.u8()?);
    state.frame.copy_from_slice(r.take(TALLY_SLOTS)?);
    let count = usize::from(r.u8()?).min(TALLY_SLOTS);
    state.inputs = r.take(count)?.to_vec();
    Some(())
}

/// `TBmt` 본문을 읽어 `state`에 넣는다.
pub(crate) fn decode_meta_into(body: &[u8], state: &mut State) -> Option<()> {
    let mut r = Reader { rest: body };
    for slot in state.table.iter_mut() {
        *slot = r.u16()?;
    }
    state.product_name = Some(r.string()?).filter(|s| !s.is_empty());
    state.profile_key = Some(r.string()?).filter(|s| !s.is_empty());
    state.names_version = r.u32()?;
    Some(())
}

pub(crate) fn encode_report(report: &Report) -> Vec<u8> {
    let mut body = Vec::with_capacity(48);
    body.push(report.tally_count.min(255) as u8);
    body.push(u8::from(report.sees_atem));
    let numbers: Vec<u8> = report.numbers.iter().copied().take(TALLY_SLOTS).collect();
    body.push(numbers.len() as u8);
    body.extend_from_slice(&numbers);
    body.push(report.unknown.min(255) as u8);
    atem_proto::encode_command(CMD_REPORT, &body)
}

pub(crate) fn decode_report(body: &[u8]) -> Option<Report> {
    let mut r = Reader { rest: body };
    let tally_count = u32::from(r.u8()?);
    let sees_atem = r.u8()? != 0;
    let count = usize::from(r.u8()?);
    let numbers = r.take(count)?.to_vec();
    let unknown = u32::from(r.u8()?);
    Some(Report {
        tally_count,
        sees_atem,
        numbers,
        unknown,
    })
}

/// 끊음(`TBby`)·거절(`TBrj`): 이유, 보낸 쪽 연동 프로토콜 버전·앱 버전. 이 앞부분은 버전이 바뀌어도 같은 자리에
/// 둔다(다른 버전의 상대도 이유와 버전을 읽어 진단한다). 지금 접속의 통지인지는 패킷 봉투로 가린다.
pub(crate) fn encode_notice(
    name: &[u8; 4],
    reason: Reason,
    proto: u16,
    app_version: &str,
) -> Vec<u8> {
    let mut body = vec![reason as u8];
    body.extend_from_slice(&proto.to_be_bytes());
    put_str(&mut body, app_version);
    atem_proto::encode_command(name, &body)
}

/// `TBby`·`TBrj` 본문을 읽은 것. 프로토콜 번호와 앱 버전은 따로 보존한다(앱 버전이 비어도 번호는 남긴다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    pub reason: Reason,
    /// 보낸 쪽 연동 프로토콜 번호(있으면).
    pub proto: Option<u16>,
    /// 보낸 쪽 앱 버전(비어 있지 않으면).
    pub app_version: Option<String>,
}

/// `TBby`·`TBrj` 본문: 이유, (있으면) 보낸 쪽 프로토콜 번호, (비어 있지 않으면) 앱 버전.
pub(crate) fn decode_notice(body: &[u8]) -> Notice {
    let mut r = Reader { rest: body };
    let reason = Reason::from_u8(r.u8().unwrap_or(0));
    let proto = r.u16();
    let app_version = proto.and_then(|_| r.string()).filter(|v| !v.is_empty());
    Notice {
        reason,
        proto,
        app_version,
    }
}

/// `a`가 `b`보다 옛 판 번호인지(번호는 돌아 넘친다).
pub(crate) fn version_older(a: u32, b: u32) -> bool {
    let behind = b.wrapping_sub(a);
    behind != 0 && behind < 0x8000_0000
}

/// 조각으로 온 카메라 이름을 모은다. 한 판의 조각이 모두 모이면 그 판을 돌려준다. 늦게 도착한
/// 옛 판의 조각은 버린다(모으던 새 판을 지우지 않는다).
#[derive(Debug, Default)]
pub(crate) struct NamesAssembler {
    version: Option<u32>,
    parts: Vec<Option<Vec<(u8, String)>>>,
}

impl NamesAssembler {
    /// 조각 하나를 넣는다. 그 판이 다 모였으면 전체 이름(번호 순)을 돌려준다.
    pub(crate) fn add(&mut self, chunk: NamesChunk) -> Option<(u32, Vec<(u8, String)>)> {
        if let Some(current) = self.version {
            if version_older(chunk.version, current) {
                return None;
            }
        }
        if self.version != Some(chunk.version) || self.parts.len() != usize::from(chunk.count) {
            self.version = Some(chunk.version);
            self.parts = vec![None; usize::from(chunk.count)];
        }
        let slot = self.parts.get_mut(usize::from(chunk.index))?;
        *slot = Some(chunk.entries);
        if self.parts.iter().all(Option::is_some) {
            let mut all: Vec<(u8, String)> =
                self.parts.iter().flatten().flatten().cloned().collect();
            all.sort_by_key(|(slot, _)| *slot);
            return Some((chunk.version, all));
        }
        None
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;
    use crate::mixer::identity_table;

    /// 시험용 게이트 증거(표식 Hello로 만든다).
    pub(crate) fn test_proof() -> Option<PeerProof> {
        prove_hello(&tallybridge_hello())
    }

    fn ident() -> Ident {
        Ident {
            proto: 1,
            min_proto: 1,
            role: Role::Sender,
            flags: ident_flag::ATEM_CONNECTED | ident_flag::HAS_ATEM_TARGET,
            node: 0x0102_0304_0506_0708,
            source_node: 0,
            link_port: 9911,
            install: 0xAABB_CCDD_0011_2233,
            retry_token: 0x55,
            app_version: "0.1.0".into(),
            name: "청년부 맥미니".into(),
            conn: 0,
        }
    }

    #[test]
    fn tallybridge_hello_is_a_standard_hello_with_a_mark() {
        let hello = tallybridge_hello();
        let plain = atem_proto::hello_request();
        assert_eq!(
            hello[..atem_proto::HELLO_LEN - 4],
            plain[..atem_proto::HELLO_LEN - 4]
        );
        assert!(hello_is_tallybridge(&hello));
        assert!(
            !hello_is_tallybridge(&plain),
            "표준 Hello는 TallyBridge가 아니다"
        );
        let header = atem_proto::Header::parse(&hello).unwrap();
        assert!(header.has(flag::HELLO));
    }

    #[test]
    fn gate_builds_nothing_for_an_unidentified_peer() {
        let payload = encode_notice(CMD_BYE, Reason::Leaving, 3, "0.1.0");
        assert!(app_packet(None, 0x53AB, 1, 7, 9, &payload).is_none());
        assert!(app_packet(test_proof(), 0x53AB, 1, 7, 9, &payload).is_some());
    }

    #[test]
    fn only_the_gate_builds_app_packets() {
        // 연동 코드가 게이트를 거치지 않고 패킷을 만들면 미식별 상대에게 TB 명령이 나갈 수 있다.
        for (file, source) in [
            ("server.rs", include_str!("server.rs")),
            ("client.rs", include_str!("client.rs")),
            ("mod.rs", include_str!("mod.rs")),
        ] {
            let source = source.replace("\r\n", "\n");
            let direct = ["atem_proto", "::packet("].concat();
            assert!(
                !source.contains(&direct),
                "{file}: TB 명령 패킷은 wire::app_packet으로만 만든다"
            );
        }
    }

    #[test]
    fn ident_round_trip() {
        let bytes = encode_ident(&ident());
        let cmd = atem_proto::commands(&bytes).next().unwrap();
        assert_eq!(&cmd.name, CMD_IDENT);
        assert_eq!(decode_ident(cmd.body).unwrap(), ident());
    }

    #[test]
    fn foreign_ident_is_not_tallybridge() {
        let mut bytes = encode_ident(&ident());
        bytes[8] = b'X';
        let cmd = atem_proto::commands(&bytes).next().unwrap();
        assert!(decode_ident(cmd.body).is_none());
        assert!(decode_ident(&[1, 2, 3]).is_none());
    }

    fn state() -> State {
        let mut frame = [0u8; TALLY_SLOTS];
        frame[0] = 1;
        frame[2] = 2;
        let mut table = identity_table();
        table[0] = 3;
        State {
            seq: 77,
            atem_connected: true,
            has_atem_target: true,
            atem_state: Some(AtemState::Connected),
            mode: Mode::Tlin,
            input_count: Some(8),
            sender_tallies: 0,
            receivers: 2,
            frame,
            table,
            product_name: Some("ATEM Television Studio HD8 ISO".into()),
            profile_key: Some("ATEM Television Studio HD8 ISO@192.168.10.240".into()),
            names_version: 5,
            inputs: vec![0, 1, 2, 0, 0, 0, 0, 0],
            names_pending: true,
        }
    }

    fn decode(payload: &[u8]) -> State {
        let mut out = State::blank();
        out.frame = [9; TALLY_SLOTS];
        for cmd in atem_proto::commands(payload) {
            match &cmd.name {
                b"TBst" => decode_state_into(cmd.body, &mut out).unwrap(),
                b"TBmt" => decode_meta_into(cmd.body, &mut out).unwrap(),
                other => unreachable!("모르는 명령 {other:?}"),
            }
        }
        out
    }

    #[test]
    fn state_round_trip() {
        let original = state();
        assert_eq!(decode(&encode_state(&original)), original);
    }

    #[test]
    fn all_long_names_arrive_in_chunks_that_fit_one_packet() {
        // 화면이 받는 최대치: 한글 16자 이름 40개.
        let names: Vec<(u8, String)> = (1..=40u8)
            .map(|n| (n, "가나다라마바사아자차카타파하가나".to_string()))
            .collect();
        let base = encode_state(&state());
        let chunks = encode_names(9, &names, base.len());
        assert!(chunks.len() >= 2, "한 패킷에 다 들어가지 않으니 나뉜다");
        let mut assembler = NamesAssembler::default();
        let mut done = None;
        for chunk in &chunks {
            assert!(atem_proto::HEADER_LEN + base.len() + chunk.len() <= MAX_STATE_PACKET);
            let mut payload = base.clone();
            payload.extend_from_slice(chunk);
            assert!(atem_proto::packet(atem_proto::flag::ACK_REQUEST, 1, 1, &payload).is_some());
            let cmd = atem_proto::commands(chunk).next().unwrap();
            done = assembler.add(decode_names(cmd.body).unwrap());
        }
        let (version, all) = done.unwrap();
        assert_eq!(version, 9);
        assert_eq!(all, names, "40개 모두, 번호 순");
    }

    #[test]
    fn chunks_cut_for_the_longest_state_fit_with_any_state() {
        let names: Vec<(u8, String)> = (1..=40u8).map(|n| (n, "가".repeat(21))).collect();
        let chunks = encode_names(1, &names, max_state_len());
        let mut biggest = state();
        biggest.product_name = Some("a".repeat(200));
        biggest.profile_key = Some("b".repeat(200));
        biggest.inputs = vec![3; 60];
        for base in [encode_state(&state()), encode_state(&biggest)] {
            assert!(base.len() <= max_state_len());
            for chunk in &chunks {
                assert!(atem_proto::HEADER_LEN + base.len() + chunk.len() <= MAX_STATE_PACKET);
            }
        }
    }

    #[test]
    fn names_assembler_waits_for_every_chunk_of_one_version() {
        let names: Vec<(u8, String)> = (1..=40u8).map(|n| (n, "가".repeat(16))).collect();
        let chunks = encode_names(1, &names, 300);
        let parts: Vec<NamesChunk> = chunks
            .iter()
            .map(|c| decode_names(atem_proto::commands(c).next().unwrap().body).unwrap())
            .collect();
        let mut assembler = NamesAssembler::default();
        assert!(assembler.add(parts[0].clone()).is_none());
        // 늦게 도착한 옛 판(0)의 조각은 모으던 판을 지우지 않는다.
        let old = encode_names(0, &[(1, "옛 이름".into())], 300);
        let old = decode_names(atem_proto::commands(&old[0]).next().unwrap().body).unwrap();
        assert!(assembler.add(old).is_none());
        let mut finished = None;
        for part in &parts[1..] {
            finished = assembler.add(part.clone()).or(finished);
        }
        let (version, all) = finished.unwrap();
        assert_eq!(version, 1);
        assert_eq!(
            all.len(),
            40,
            "옛 판 조각이 끼어도 새 판 40개가 모두 모인다"
        );
        // 새 판의 조각이 끼면 새 판으로 다시 모은다.
        let other = encode_names(2, &[(1, "와이드".into())], 300);
        let other = decode_names(atem_proto::commands(&other[0]).next().unwrap().body).unwrap();
        assert_eq!(
            assembler.add(other).unwrap().1,
            vec![(1, "와이드".to_string())]
        );
        // 빈 이름도 한 판으로 알린다.
        let empty = encode_names(3, &[], 300);
        assert_eq!(empty.len(), 1);
        let empty = decode_names(atem_proto::commands(&empty[0]).next().unwrap().body).unwrap();
        assert_eq!(assembler.add(empty).unwrap(), (3, Vec::new()));
    }

    #[test]
    fn notices_keep_reason_and_version_at_a_fixed_place() {
        let bytes = encode_notice(CMD_REJECT, Reason::VersionIncompatible, 3, "0.3.0");
        let cmd = atem_proto::commands(&bytes).next().unwrap();
        assert_eq!(
            decode_notice(cmd.body),
            Notice {
                reason: Reason::VersionIncompatible,
                proto: Some(3),
                app_version: Some("0.3.0".into())
            }
        );
        // 이유 하나뿐인 짧은 통지(다른 형식)도 이유는 읽는다.
        assert_eq!(
            decode_notice(&[6]),
            Notice {
                reason: Reason::Kicked,
                proto: None,
                app_version: None
            }
        );
        // R28-02: 앱 버전이 비어 있어도 프로토콜 번호는 남긴다.
        let bytes = encode_notice(CMD_REJECT, Reason::VersionIncompatible, 9, "");
        let cmd = atem_proto::commands(&bytes).next().unwrap();
        assert_eq!(
            decode_notice(cmd.body),
            Notice {
                reason: Reason::VersionIncompatible,
                proto: Some(9),
                app_version: None
            }
        );
    }

    #[test]
    fn r26_every_app_packet_carries_the_connection_envelope_first() {
        let payload = encode_report(&Report::default());
        let packet = app_packet(test_proof(), 0x53AB, 4, 0xA1, 0xB2, &payload).unwrap();
        let body = &packet[atem_proto::HEADER_LEN..];
        let names: Vec<[u8; 4]> = atem_proto::commands(body).map(|c| c.name).collect();
        assert_eq!(names, vec![*CMD_CONN, *CMD_REPORT], "봉투가 맨 앞");
        assert!(carries_app_commands(body));
        assert_eq!(
            envelope_of(body),
            Some(Envelope {
                from: 0xA1,
                to: 0xB2
            })
        );
        // 봉투 없는 패킷(다른 형식)은 봉투가 없다.
        assert_eq!(envelope_of(&payload), None);
        assert!(
            !carries_app_commands(&[]),
            "표준 Ack(본문 없음)는 연동 패킷이 아니다"
        );
    }

    #[test]
    fn r29_01_only_a_marked_hello_or_a_peer_ident_mints_the_gate_proof() {
        assert!(prove_hello(&tallybridge_hello()).is_some());
        assert!(
            prove_hello(&atem_proto::hello_request()).is_none(),
            "표준 Hello(ATEM·탈리)는 증거 아님"
        );
        let sender = encode_ident(&ident());
        let body = atem_proto::commands(&sender).next().unwrap().body.to_vec();
        assert!(prove_ident(&body, ident().role).is_some());
        let other = if ident().role == Role::Sender {
            Role::Receiver
        } else {
            Role::Sender
        };
        assert!(prove_ident(&body, other).is_none(), "역할이 다르면 아님");
        let mut wrong = body.clone();
        wrong[0] ^= 0xFF;
        assert!(
            prove_ident(&wrong, ident().role).is_none(),
            "마법 값이 다르면 아님"
        );
        // 버전 거절·끊음 본문은 증거가 될 수 없다.
        let notice = encode_notice(CMD_BYE, Reason::VersionIncompatible, 9, "9.0.0");
        let notice_body = atem_proto::commands(&notice).next().unwrap().body.to_vec();
        assert!(prove_ident(&notice_body, Role::Sender).is_none());
        assert!(prove_ident(&notice_body, Role::Receiver).is_none());
    }

    #[test]
    fn r28_arrival_sorts_by_envelope_before_any_version_reading() {
        let future = encode_ident(&Ident {
            proto: 9,
            ..ident()
        });
        let with = |from, to| {
            let packet = app_packet(test_proof(), 0x53AB, 1, from, to, &future).unwrap();
            packet[atem_proto::HEADER_LEN..].to_vec()
        };
        // 식별 대기(받는 쪽, 상대 번호 모름): 주소 없음(0)이나 내 번호면 지금 접속, 다른 번호를 명시하면 옛 접속.
        assert!(matches!(
            arrival(&with(0xA1, 0), 0xB2, None, true),
            Arrival::Current(_)
        ));
        assert!(matches!(
            arrival(&with(0xA1, 0xB2), 0xB2, None, true),
            Arrival::Current(_)
        ));
        assert_eq!(
            arrival(&with(0xA1, 0xB9), 0xB2, None, true),
            Arrival::Stale,
            "다른 접속 명시: 버전 전에 버림"
        );
        assert_eq!(
            arrival(&future, 0xB2, None, true),
            Arrival::Unenveloped,
            "봉투 없음: 진단 대상"
        );
        assert_eq!(arrival(&[], 0xB2, None, true), Arrival::Standard);
        // 버전 판독은 지금 접속이나 봉투 없는 패킷에만 한다(호출 쪽 순서). 앞부분은 역할을 본다.
        let seen = version_seen(&future, 3, Role::Sender).unwrap();
        assert_eq!(seen.proto, Some(9));
        assert!(seen.proof.is_some(), "TBid에서 읽으면 증거가 있다");
        assert!(
            version_seen(&future, 3, Role::Receiver).is_none(),
            "역할이 다르면 아님"
        );
        assert!(version_seen(
            &encode_ident(&Ident {
                proto: 3,
                ..ident()
            }),
            3,
            Role::Sender
        )
        .is_none());
        let notice = encode_notice(CMD_REJECT, Reason::VersionIncompatible, 9, "");
        let seen = version_seen(&notice, 3, Role::Sender).unwrap();
        assert_eq!((seen.proto, seen.app_version.as_deref()), (Some(9), None));
        assert!(
            seen.proof.is_none(),
            "R29-01: 거절 통지만으로는 증거가 없다"
        );
    }

    #[test]
    fn r26_conn_current_is_the_one_rule() {
        let env = |from, to| Some(Envelope { from, to });
        // 받는 쪽(보내는 쪽이 아직 우리 번호를 모를 수 있다).
        assert!(
            conn_current(env(0xA1, 0), 0xB2, None, true),
            "식별 전 보내는 쪽 TBid"
        );
        assert!(conn_current(env(0xA1, 0xB2), 0xB2, Some(0xA1), true));
        assert!(
            conn_current(env(0xA1, 0), 0xB2, Some(0xA1), true),
            "우리 TBid 받기 전 보낸 것"
        );
        assert!(
            !conn_current(env(0xA9, 0xB2), 0xB2, Some(0xA1), true),
            "옛 실행의 보내는 쪽"
        );
        assert!(
            !conn_current(env(0xA1, 0xB9), 0xB2, Some(0xA1), true),
            "옛 접속의 우리 번호"
        );
        assert!(
            !conn_current(None, 0xB2, Some(0xA1), true),
            "봉투 없음(다른 형식)"
        );
        // 보내는 쪽(받는 쪽은 늘 자리 번호를 안다).
        assert!(
            conn_current(env(0xB2, 0xA1), 0xA1, None, false),
            "받는 쪽 TBid가 자리 번호를 되돌려 줌"
        );
        assert!(
            !conn_current(env(0xB2, 0), 0xA1, None, false),
            "자리 번호가 없는 받는 쪽 패킷"
        );
        assert!(
            !conn_current(env(0xB2, 0xA9), 0xA1, None, false),
            "옛 자리 번호"
        );
        assert!(
            !conn_current(env(0xB9, 0xA1), 0xA1, Some(0xB2), false),
            "옛 접속의 받는 쪽"
        );
        assert!(
            !conn_current(env(0, 0xA1), 0xA1, None, false),
            "보낸 쪽 번호 0"
        );
    }

    #[test]
    fn r26_04_the_version_prefix_reads_even_a_different_format() {
        // 미래 버전의 TBid: 앞부분(마법 값·버전·하한·역할) 뒤는 알 수 없는 형식이어도 버전은 읽는다.
        let mut body = MAGIC.to_vec();
        body.extend_from_slice(&9u16.to_be_bytes());
        body.extend_from_slice(&9u16.to_be_bytes());
        body.push(1);
        body.extend_from_slice(&[0xEE; 5]);
        assert_eq!(ident_version(&body), Some((9, 9, Role::Sender)));
        assert_eq!(
            decode_ident(&body),
            None,
            "나머지는 지금 형식으로 읽을 수 없다"
        );
        assert_eq!(
            ident_version(b"XXXX\0\x03\0\x03\x01"),
            None,
            "마법 값이 다르면 아니다"
        );
    }

    #[test]
    fn r25_04_ident_name_keeps_all_forty_characters() {
        // 한글 40글자(120바이트)도 잘리지 않는다. 엔진 한도(40글자)를 넘는 부분만 글자 단위로 자른다.
        let long: String = "청년부맥미니방송실".chars().cycle().take(40).collect();
        let mut sent = ident();
        sent.name = long.clone();
        let bytes = encode_ident(&sent);
        let back = decode_ident(atem_proto::commands(&bytes).next().unwrap().body).unwrap();
        assert_eq!(back.name, long);
        assert_eq!(back.name.chars().count(), 40);
        sent.name = format!("{long}넘침");
        let bytes = encode_ident(&sent);
        let back = decode_ident(atem_proto::commands(&bytes).next().unwrap().body).unwrap();
        assert_eq!(back.name, long, "41번째 글자부터 글자 단위로 자른다");
        // 4바이트 글자 40개도 길이 1바이트 안에 들어간다.
        sent.name = "🎥".repeat(45);
        let bytes = encode_ident(&sent);
        let back = decode_ident(atem_proto::commands(&bytes).next().unwrap().body).unwrap();
        assert_eq!(back.name.chars().count(), 40);
    }

    #[test]
    fn report_round_trip() {
        let report = Report {
            tally_count: 3,
            sees_atem: true,
            numbers: vec![1, 2, 5],
            unknown: 2,
        };
        let bytes = encode_report(&report);
        let cmd = atem_proto::commands(&bytes).next().unwrap();
        assert_eq!(decode_report(cmd.body).unwrap(), report);
    }

    #[test]
    fn long_strings_are_cut_on_char_boundary() {
        let mut out = Vec::new();
        put_str(&mut out, &"가".repeat(40));
        assert_eq!(usize::from(out[0]), 63);
        assert!(std::str::from_utf8(&out[1..]).is_ok());
    }
}
