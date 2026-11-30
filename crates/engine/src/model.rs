//! UI와 주고받는 공개 자료형(상태 스냅샷, 이벤트, 명령). 모두 serde로 직렬화된다.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4};

use serde::{Deserialize, Serialize};

/// 송출 기준 모드.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// (옵션) M/E 1의 Program/Preview 버스로 탈리를 합성한다.
    Me1,
    /// (기본) ATEM이 계산한 `TlIn`을 그대로 전달한다.
    Tlin,
}

/// 접속할 ATEM 주소.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AtemTarget {
    /// IPv4 주소.
    pub ip: Ipv4Addr,
    /// UDP 포트(보통 9910).
    pub port: u16,
}

impl AtemTarget {
    /// `"192.168.10.240"` 또는 `"192.168.10.240:9910"`을 해석한다.
    pub fn parse(text: &str) -> Option<AtemTarget> {
        let text = text.trim();
        if let Ok(addr) = text.parse::<SocketAddrV4>() {
            if addr.port() == 0 {
                return None;
            }
            return Some(AtemTarget {
                ip: *addr.ip(),
                port: addr.port(),
            });
        }
        text.parse::<Ipv4Addr>().ok().map(|ip| AtemTarget {
            ip,
            port: atem_proto::ATEM_PORT,
        })
    }

    /// 소켓 주소.
    pub fn socket_addr(&self) -> SocketAddrV4 {
        SocketAddrV4::new(self.ip, self.port)
    }
}

/// 다른 TallyBridge(보내는 쪽)의 연동 주소.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LinkTarget {
    /// 보내는 PC의 IPv4 주소(Tailscale 100.x 등).
    pub ip: Ipv4Addr,
    /// 연동 포트(보통 9911).
    pub port: u16,
}

impl LinkTarget {
    /// `"100.101.102.103"` 또는 `"100.101.102.103:9911"`을 해석한다.
    ///
    /// 9910(ATEM·탈리 포트)은 받지 않는다. 연동은 9910으로 하지 않는다.
    pub fn parse(text: &str) -> Result<LinkTarget, String> {
        let text = text.trim();
        let target = if let Ok(addr) = text.parse::<SocketAddrV4>() {
            LinkTarget {
                ip: *addr.ip(),
                port: addr.port(),
            }
        } else if let Ok(ip) = text.parse::<Ipv4Addr>() {
            LinkTarget {
                ip,
                port: crate::defaults::LINK_PORT,
            }
        } else {
            return Err(format!(
                "보내는 PC 주소를 해석할 수 없습니다: \"{text}\" (예: 100.101.102.103)"
            ));
        };
        target.validate()?;
        Ok(target)
    }

    /// 받기 주소로 쓸 수 있는지. 사용자가 넣은 값과 설정 파일에서 되살린 값 모두 이 함수로 검사한다.
    pub fn validate(&self) -> Result<(), String> {
        if self.port == 0 {
            return Err("포트 0은 쓸 수 없습니다. 주소만 넣으세요(예: 100.101.102.103).".into());
        }
        if self.port == atem_proto::ATEM_PORT {
            return Err(format!(
                "{}은(는) ATEM·탈리가 쓰는 포트라 받기 주소로 쓸 수 없습니다. {}이(가) ATEM이면 메인의 'IP 주소로 직접 연결'에 넣어 ATEM에 직접 연결하세요. 보내는 TallyBridge PC라면 그 PC의 'PC 두 대 연결' 화면에 보이는 주소를 그대로 넣으세요(포트를 빼면 연동 포트 {}).",
                atem_proto::ATEM_PORT,
                self.ip,
                crate::defaults::LINK_PORT
            ));
        }
        if self.ip.is_unspecified() || self.ip.is_broadcast() || self.ip.is_multicast() {
            return Err(format!("{}은(는) 한 PC의 주소가 아닙니다.", self.ip));
        }
        Ok(())
    }

    /// 소켓 주소.
    pub fn socket_addr(&self) -> SocketAddrV4 {
        SocketAddrV4::new(self.ip, self.port)
    }
}

/// 접속 대상이 어떻게 정해졌는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetOrigin {
    /// 사용자가 직접 입력하거나 후보를 골랐다.
    Manual,
    /// 검색 후보가 하나라서 자동으로 골랐다.
    Auto,
}

/// ATEM 연결 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AtemState {
    /// 접속 대상이 없다.
    Idle,
    /// 처음 접속을 시도하는 중.
    Connecting,
    /// 핸드셰이크는 끝났고 초기 상태 덤프를 받는 중.
    Syncing,
    /// 초기 덤프까지 끝나 중계 중.
    Connected,
    /// 끊겨서 다시 접속하는 중.
    Reconnecting,
    /// ATEM이 접속 수 초과로 거절했다(계속 재시도한다).
    Full,
}

/// ATEM 쪽 상태.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AtemStatus {
    /// 연결 상태.
    pub state: AtemState,
    /// 접속 대상.
    pub target: Option<AtemTarget>,
    /// 대상이 정해진 경로.
    pub origin: Option<TargetOrigin>,
    /// `_pin` 제품명.
    pub product_name: Option<String>,
    /// `_pin` 모델 코드.
    pub model_code: Option<u8>,
    /// `_ver` 프로토콜 버전(예: "2.30").
    pub protocol_version: Option<String>,
    /// `_top`의 M/E 수.
    pub me_count: Option<u8>,
    /// `_top`의 소스 수(외부 입력 수가 아니다).
    pub source_count: Option<u8>,
    /// 외부 입력 수(`TlIn` 개수).
    pub input_count: Option<u8>,
    /// Hello 왕복 시간(접속할 때마다 한 번 잰다).
    pub rtt_ms: Option<f64>,
    /// 마지막 수신 뒤 지난 시간.
    pub last_recv_age_ms: Option<u64>,
    /// 마지막 수신 시각(유닉스 ms).
    pub last_recv_unix_ms: Option<u64>,
    /// 지금 연결이 맺어진 시각(유닉스 ms).
    pub connected_since_unix_ms: Option<u64>,
    /// 이 대상에서 끊긴 뒤 다시 붙은 횟수.
    pub reconnect_count: u32,
    /// M/E별 Program source id.
    pub program: Vec<Option<u16>>,
    /// M/E별 Preview source id.
    pub preview: Vec<Option<u16>>,
    /// ATEM이 보낸 `TlIn` 원본.
    pub tlin: Vec<u8>,
    /// 마지막 오류 설명.
    pub last_error: Option<String>,
}

/// 바인드 실패 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindErrorKind {
    /// 다른 프로그램이 포트를 쓰고 있다.
    AddrInUse,
    /// 고른 IP가 이 PC에 없다.
    AddrNotAvailable,
    /// 권한이 없다(방화벽·보안 프로그램 포함).
    PermissionDenied,
    /// 그 밖의 오류.
    Other,
}

/// 탈리 서버 소켓 상태.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ServerState {
    /// 아직 바인드 전.
    Starting,
    /// 수신 중.
    Listening,
    /// 바인드 실패(주기적으로 다시 시도한다).
    BindFailed {
        /// 실패 종류.
        kind: BindErrorKind,
        /// 사용자에게 보여 줄 설명.
        message: String,
    },
}

/// 탈리 세션 하나(원격 IP + 포트).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TallyClientStatus {
    /// 탈리 IP.
    pub ip: Ipv4Addr,
    /// 탈리가 쓰는 UDP 포트(재접속마다 바뀐다).
    pub port: u16,
    /// 초기 `TlIn`까지 보냈는지.
    pub initialized: bool,
    /// 마지막 수신 뒤 지난 시간.
    pub last_recv_age_ms: u64,
    /// 세션이 생긴 시각(유닉스 ms).
    pub connected_unix_ms: u64,
    /// 확인 응답이 없어 다시 보낸 횟수.
    pub resend_count: u32,
}

/// 탈리 장치 하나(IP 기준 누적 정보).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TallyDeviceStatus {
    /// 탈리 IP.
    pub ip: Ipv4Addr,
    /// 추정한 탈리 번호(펌웨어 웹 설정 페이지에서 읽음, 1부터). 모르면 `None`.
    pub tally_no: Option<u8>,
    /// 살아 있는 세션 수(보통 1).
    pub active_sessions: u32,
    /// 접속(초기화 완료) 횟수.
    pub connect_count: u32,
    /// 끊김(무수신 해제) 횟수.
    pub disconnect_count: u32,
    /// 마지막 수신 뒤 지난 시간.
    pub last_recv_age_ms: Option<u64>,
    /// 마지막 수신 시각(유닉스 ms).
    pub last_recv_unix_ms: Option<u64>,
    /// 와이파이 신호 세기(dBm). 탈리의 설정 페이지에서 주기적으로 읽는다. 모르면 `None`.
    #[serde(default)]
    pub signal_dbm: Option<i32>,
    /// 신호 세기를 읽은 뒤 지난 시간.
    #[serde(default)]
    pub signal_age_ms: Option<u64>,
}

fn unspecified_ip() -> Ipv4Addr {
    Ipv4Addr::UNSPECIFIED
}

/// 탈리 서버 상태.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatus {
    /// 소켓 상태.
    pub socket: ServerState,
    /// 바인드하려는 IP(0.0.0.0 = 전체). `socket` 상태가 따르는 값(적용된 바인딩)이다.
    pub bind_ip: Ipv4Addr,
    /// 실제 포트.
    pub port: u16,
    /// 마지막으로 요청한 바인딩 IP(`set_bind_interface`가 받은 값).
    #[serde(default = "unspecified_ip")]
    pub requested_bind_ip: Ipv4Addr,
    /// 바인딩을 바꾸는 중(요청한 바인딩을 탈리 서버가 아직 적용·게시하지 않았다). 이때 `socket`·`bind_ip`는
    /// 곧 버려질 옛 소켓의 값이므로 탈리 목적지 판정에 쓰지 않는다.
    #[serde(default)]
    pub bind_pending: bool,
    /// 세션 최대 수.
    pub max_clients: usize,
    /// 세션 목록.
    pub clients: Vec<TallyClientStatus>,
    /// 장치(IP)별 누적 정보.
    pub devices: Vec<TallyDeviceStatus>,
    /// 만원이라 거절한 Hello 수.
    pub rejected_count: u64,
    /// 형식이 틀려 버린 패킷 수.
    pub invalid_packets: u64,
}

/// 연결된 장비의 매핑을 어떤 프로필에서 가져왔는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileMatch {
    /// `제품명@IP`가 정확히 같은 프로필.
    Exact,
    /// 정확히 같은 프로필은 없고, 제품명이 같은 프로필이 하나뿐이라 그것을 썼다.
    ProductName,
    /// 제품명이 같은 프로필이 여러 개라 어느 것도 쓰지 않았다(항등).
    Ambiguous,
    /// 맞는 프로필이 없다(항등).
    None,
}

/// 지금 적용 중인 번호 매핑.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappingStatus {
    /// 연결된 장비의 프로필 키(제품명@IP). 장비를 아직 모르면 `None`.
    pub profile_key: Option<String>,
    /// 매핑을 어떤 프로필에서 가져왔는지.
    pub profile_match: ProfileMatch,
    /// 매핑을 가져온 프로필의 키. `product_name`이면 다른 IP의 프로필이다.
    pub matched_profile_key: Option<String>,
    /// 탈리 슬롯 1..40이 보는 ATEM 입력 번호(0 = 꺼짐).
    pub table: Vec<u16>,
    /// 항등 매핑인지.
    pub identity: bool,
}

/// 저장된 장비 프로필 요약.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    /// 프로필 키(제품명@IP).
    pub key: String,
    /// 제품명.
    pub product_name: String,
    /// 장비 IP.
    pub ip: Ipv4Addr,
    /// 매핑 표.
    pub table: Vec<u16>,
    /// 마지막 수정 시각(유닉스 ms).
    pub updated_unix_ms: u64,
}

/// 검색으로 찾은 ATEM 후보.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtemCandidate {
    /// 표시 이름.
    pub name: String,
    /// IPv4 주소.
    pub ip: Ipv4Addr,
    /// 제어 포트(9910).
    pub port: u16,
    /// 이 후보를 광고한 서비스 타입.
    pub services: Vec<String>,
    /// 호스트 이름.
    pub host: Option<String>,
}

/// 검색 상태.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryStatus {
    /// mDNS를 쓸 수 있는지. 못 써도 오류가 아니다(수동 IP를 쓰면 된다).
    pub available: bool,
    /// mDNS를 못 쓰는 이유.
    pub note: Option<String>,
    /// 후보 목록.
    pub candidates: Vec<AtemCandidate>,
    /// 후보가 여러 개라 사용자가 골라야 하는지.
    pub needs_selection: bool,
    /// 후보가 하나면 자동 연결하는 설정.
    pub auto_connect: bool,
}

/// PC의 IPv4 주소 하나.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LocalAddr {
    /// 인터페이스 이름.
    pub name: String,
    /// 주소.
    pub ip: Ipv4Addr,
    /// 프리픽스 길이.
    pub prefix_len: u8,
    /// 169.254.x.x(자동 할당) 주소인지.
    pub link_local: bool,
}

/// 네트워크 상태.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStatus {
    /// 현재 IPv4 목록(루프백 제외).
    pub addrs: Vec<LocalAddr>,
    /// 엔진 시작 뒤 목록이 바뀐 적이 있는지.
    pub changed_since_start: bool,
    /// 탈리 서버가 바인드하려는 IP가 지금 PC에 없는지.
    pub bind_ip_missing: bool,
}

/// 탈리 주소를 쓰고 있는, 탈리가 아닌 기기.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressConflict {
    /// 겹친 주소.
    pub ip: Ipv4Addr,
    /// 그 기기의 기기 번호(MAC). 모르면 `None`.
    pub mac: Option<String>,
    /// 처음 발견한 시각(유닉스 ms).
    pub since_unix_ms: u64,
}

/// 주소 감시 상태.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AddressWatchStatus {
    /// 감시 중인 주소 수(0이면 감시하지 않는다).
    pub watching: usize,
    /// 한 바퀴 사이 간격(초).
    pub interval_secs: u32,
    /// 마지막으로 한 바퀴를 끝낸 시각(유닉스 ms).
    pub last_checked_unix_ms: Option<u64>,
    /// 지금 겹쳐 있는 주소.
    pub conflicts: Vec<AddressConflict>,
    /// 마지막 바퀴에서 확인하지 못한 주소(핑·ARP 명령 실패 등). 충돌이 없다는 뜻이 아니다.
    #[serde(default)]
    pub unchecked: Vec<Ipv4Addr>,
    /// 확인하지 못한 이유(하나).
    #[serde(default)]
    pub unchecked_reason: Option<String>,
}

/// 받는 쪽 연동 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// 보내는 PC에 Hello를 보내고 답을 기다린다.
    Connecting,
    /// 보내는 PC가 답했고 서로 TallyBridge인지 확인하는 중.
    Handshaking,
    /// 상태를 받고 있다.
    Connected,
    /// 보내는 PC가 답하지 않는다(계속 시도한다).
    NoAnswer,
    /// 보내는 PC가 거절했거나 이쪽에서 거절했다(잠시 뒤 다시 시도한다).
    Refused,
    /// 받다가 끊겨 다시 붙는 중(탈리는 모두 꺼짐).
    Reconnecting,
    /// 멈춤: 보내는 PC가 끊었거나 자기 자신이다. 사용자가 다시 받기를 누를 때까지 붙지 않는다.
    Stopped,
}

/// 연동 문제·경고의 종류. 화면이 이 값으로 문장과 해결 방법을 고른다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkProblemCode {
    /// 자기 자신(이 PC)의 주소를 넣었다.
    SelfAddress,
    /// 넣은 주소가 TallyBridge가 아니라 ATEM으로 보인다.
    LooksLikeAtem,
    /// 그 주소·포트에서 ATEM 방식으로 답했지만 TallyBridge가 아니다(TallyBridge 표시 없음).
    NotTallyBridge,
    /// 보내는 PC가 응답하지 않는다.
    NoAnswer,
    /// 상대도 다른 TallyBridge에서 받는 중이다(연쇄 금지).
    PeerReceiving,
    /// 상대가 이 PC에서 받는 중이다(서로 받기, 순환).
    Loop,
    /// 두 TallyBridge의 연동 버전이 맞지 않아 연결할 수 없다.
    VersionIncompatible,
    /// 보내는 PC에 받는 PC가 가득 찼다.
    Full,
    /// 보내는 PC에서 이 PC의 연결을 끊었다.
    Kicked,
    /// 받다가 링크가 끊겼다(5초 무수신, 다시 붙는 중).
    LinkLost,
    /// 보내는 PC가 ATEM에 연결돼 있지 않다(방향이 반대일 수 있다).
    PeerNoAtem,
    /// 보내는 PC가 ATEM과 끊겨 다시 붙는 중이다.
    PeerAtemLost,
    /// 보내는 PC에 탈리가 접속해 있다(탈리는 받는 PC로 연결해야 한다).
    PeerHasTallies,
    /// 같은 보내는 PC에서 받는 PC가 여러 대다.
    ManyReceivers,
    /// 두 TallyBridge의 앱 버전이 다르다(연결은 된다).
    VersionMismatch,
    /// 보내는 PC가 다른 TallyBridge에서 받는 쪽으로 바뀌어 끊었다.
    SourceNowReceiving,
    /// 보내는 PC에서 '이 PC에서 보내기'가 꺼져 있다.
    SendDisabled,
}

/// 연동 문제 하나. 화면은 `code`로 문장을 고르고 나머지 값을 문장에 넣는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkProblem {
    /// 종류.
    pub code: LinkProblemCode,
    /// 상대 앱 버전(버전 문제일 때).
    #[serde(default)]
    pub peer_version: Option<String>,
    /// 상대 연동 프로토콜 버전(버전 문제일 때).
    #[serde(default)]
    pub peer_proto: Option<u16>,
    /// ATEM으로 보이는 장비의 이름(알 때).
    #[serde(default)]
    pub product_name: Option<String>,
    /// 무응답일 때: 상대 PC가 "그 포트에는 아무 프로그램도 없음"으로 답했다(앱이 꺼졌거나 다른 기기).
    #[serde(default)]
    pub refused: bool,
    /// 무응답일 때: 주소가 Tailscale(100.64.0.0/10)도, 이 PC가 있는 네트워크도 아니다.
    #[serde(default)]
    pub not_tailscale: bool,
    /// 수(탈리 수, 받는 PC 수).
    #[serde(default)]
    pub count: Option<u32>,
}

impl LinkProblem {
    /// 종류만 있는 문제.
    pub fn new(code: LinkProblemCode) -> LinkProblem {
        LinkProblem {
            code,
            peer_version: None,
            peer_proto: None,
            product_name: None,
            refused: false,
            not_tailscale: false,
            count: None,
        }
    }
}

/// 연동 상대(TallyBridge)의 정보.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPeerInfo {
    /// PC 이름.
    pub name: String,
    /// 앱 버전.
    pub app_version: String,
    /// 연동 프로토콜 버전.
    pub proto_version: u16,
    /// 실행마다 바뀌는 식별 번호(16진수).
    pub node_id: String,
}

/// 받는 쪽: 지금 받는 출처.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkSourceStatus {
    /// 보내는 PC 주소.
    pub target: LinkTarget,
    /// 연동 상태.
    pub state: LinkState,
    /// 보내는 PC(확인된 뒤에만).
    pub peer: Option<LinkPeerInfo>,
    /// 받지 못하게 하는 문제(있으면 탈리는 모두 꺼져 있다).
    pub problem: Option<LinkProblem>,
    /// 받는 중에 알릴 경고.
    pub warnings: Vec<LinkProblem>,
    /// 보내는 PC가 ATEM에 연결돼 있는지(상태를 받은 뒤에만 뜻이 있다).
    pub atem_connected: bool,
    /// 보내는 PC의 ATEM 연결 상태.
    pub atem_state: Option<AtemState>,
    /// 보내는 PC가 붙은 ATEM 제품명.
    pub product_name: Option<String>,
    /// 보내는 PC의 장비 프로필 키(제품명@IP). 받는 PC의 화면 설정(있어야 하는 탈리)을 이 키로 둔다.
    pub profile_key: Option<String>,
    /// ATEM 입력 수.
    pub input_count: Option<u8>,
    /// 보내는 PC의 송출 기준 모드.
    pub mode: Option<Mode>,
    /// 보내는 PC가 적용한 번호 매핑(탈리 번호 1..40 ← ATEM 입력). 표시용이다. 받는 쪽은 다시 적용하지 않는다.
    pub table: Vec<u16>,
    /// 보내는 PC의 카메라 이름(탈리 번호 → 이름).
    pub aliases: BTreeMap<u8, String>,
    /// 카메라 이름을 확인하는 중(지금 상태와 같은 판의 이름이 아직 다 오지 않았거나 보내는 PC가 장비를 막 바꿈).
    /// 이때 `aliases`는 비어 있다.
    pub names_pending: bool,
    /// 매핑 전 ATEM 입력별 플래그(입력 1부터, bit0 = Program, bit1 = Preview). 'ATEM 입력 전체' 표시용.
    /// 탈리 출력에는 쓰지 않는다(탈리는 보내는 쪽이 한 번 매핑한 플래그를 그대로 쓴다).
    pub inputs: Vec<u8>,
    /// 보내는 PC에 직접 접속한 탈리 수.
    pub sender_tally_count: u32,
    /// 보내는 PC에 붙은 받는 PC 수(이 PC 포함).
    pub receiver_count: u32,
    /// 마지막 수신 뒤 지난 시간.
    pub last_recv_age_ms: Option<u64>,
    /// 지금 연결이 맺어진 시각(유닉스 ms).
    pub connected_since_unix_ms: Option<u64>,
    /// 끊긴 뒤 다시 붙은 횟수.
    pub reconnect_count: u32,
    /// Hello 왕복 시간(접속할 때마다 한 번).
    pub rtt_ms: Option<f64>,
}

/// 보내는 쪽: 붙어 있는 받는 PC 하나.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkReceiverStatus {
    /// 받는 PC 주소(이 PC에서 본 출발 주소).
    pub ip: Ipv4Addr,
    /// 받는 PC의 UDP 포트.
    pub port: u16,
    /// PC 이름.
    pub name: String,
    /// 앱 버전.
    pub app_version: String,
    /// 연동 프로토콜 버전.
    pub proto_version: u16,
    /// 앱 버전이 이 PC와 다른지.
    pub version_mismatch: bool,
    /// 그 PC에 접속한 탈리 수(그 PC가 알려 준 값).
    pub tally_count: u32,
    /// 그 PC에 접속한 탈리 번호(알아낸 것만).
    pub tally_numbers: Vec<u8>,
    /// 접속했지만 번호를 아직 읽지 못한 탈리 수.
    pub tally_unknown: u32,
    /// 그 PC의 탈리 접속 보고가 최근 3초 안에 왔는지(거짓이면 탈리 수·번호는 '모름': 아직 보고 전이거나 보고가
    /// 끊겼다). 화면은 거짓이면 '확인 중'으로 보이고 아래 수·번호를 지금 접속으로 확정하지 않는다.
    pub reported: bool,
    /// 그 PC의 네트워크에서 ATEM이 보이는지(방향이 반대일 수 있다는 단서).
    pub sees_atem: bool,
    /// 붙은 시각(유닉스 ms).
    pub connected_unix_ms: u64,
    /// 마지막 수신 뒤 지난 시간.
    pub last_recv_age_ms: u64,
    /// 확인 응답이 없어 다시 보낸 횟수.
    pub resend_count: u32,
    /// 그 PC의 설치 식별 번호(16진수). 거절 기록과 같은 PC인지 이것으로 본다(주소·이름은 겹칠 수 있다).
    #[serde(default)]
    pub install: String,
}

/// 보내는 쪽: 최근에 거절한 받기 요청.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRefusal {
    /// 요청한 PC 주소.
    pub ip: Ipv4Addr,
    /// 요청한 PC 이름(알 때).
    pub name: Option<String>,
    /// 이유.
    pub code: LinkProblemCode,
    /// 요청한 PC의 앱 버전(알 때).
    pub peer_version: Option<String>,
    /// 요청한 PC의 연동 프로토콜 번호(알 때). 앱 버전을 모를 때도 버전 안내에 쓴다.
    #[serde(default)]
    pub peer_proto: Option<u16>,
    /// 거절한 시각(유닉스 ms).
    pub at_unix_ms: u64,
    /// 마지막 거절 뒤 지난 시간(ms). 같은 PC가 다시 시도할 때마다 새로 적으므로, 짧으면 그 PC가 아직 다시
    /// 붙으려는 중이고 길면 그만뒀다(이전 연결로 되돌아갔을 수 있다).
    #[serde(default)]
    pub age_ms: u64,
    /// 같은 PC가 같은 이유로 거절된 횟수(1 = 처음 요청). 2 이상이면 그 PC가 다시 요청한 것이다.
    #[serde(default = "one")]
    pub count: u32,
    /// 요청한 PC의 설치 식별 번호(16진수, 그 PC가 스스로 밝힌 뒤의 거절만). 같은 PC가 다른 경로로 붙었는지 이것으로 본다.
    #[serde(default)]
    pub install: Option<String>,
}

fn one() -> u32 {
    1
}

/// 지금 출처(대상 기준). 확인창을 연 때의 출처를 실어 보내고, 엔진은 확인 시점에 그대로일 때만 실행한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceRef {
    /// 출처 없음.
    None,
    /// ATEM에 직접 연결.
    Atem {
        /// 주소.
        ip: Ipv4Addr,
        /// 포트.
        port: u16,
    },
    /// 다른 TallyBridge에서 받기.
    Link {
        /// 주소.
        ip: Ipv4Addr,
        /// 포트.
        port: u16,
    },
}

/// 화면이 보내는 엔진 상태 변경 명령. 모두 [`crate::EngineHandle::apply`] 하나로 들어간다. 확인창을 거치는 명령은
/// 확인창이 가리킨 대상(지금 출처·장비·받을 네트워크·역할)을 함께 보내고, 엔진은 명령 잠금 안에서 그 대상이 그대로일
/// 때만 실행한다(바뀌었으면 거절하고 화면이 다시 확인받는다).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Control {
    /// ATEM에 연결(지금 출처 `from`을 끊고).
    ConnectAtem {
        /// 주소.
        address: String,
        /// 확인창(또는 화면)이 본 지금 출처.
        from: SourceRef,
    },
    /// 다른 TallyBridge에서 받기(지금 출처 `from`을 끊고).
    ConnectLink {
        /// 주소.
        address: String,
        /// 확인창(또는 화면)이 본 지금 출처.
        from: SourceRef,
    },
    /// ATEM 연결·받기 끊기.
    Disconnect {
        /// 확인창이 본 지금 출처.
        from: SourceRef,
    },
    /// '이 PC에서 보내기'. 끄면 지금과 이후 붙으려는 모든 받는 PC가 끊긴다(확인 문구가 그 범위 전체를 말한다).
    SetLinkSend {
        /// 켤지.
        enabled: bool,
    },
    /// 받는 PC 하나 끊기. 결과는 서버가 처리한 뒤 [`LinkStatus::kicks`]에 남는다.
    KickReceiver {
        /// 주소.
        ip: Ipv4Addr,
        /// 포트.
        port: u16,
        /// 설치 번호(16진수). 그 주소의 세션이 이 PC일 때만 끊는다.
        install: String,
    },
    /// 송출 기준.
    SetMode {
        /// 기준.
        mode: Mode,
        /// 확인창이 본 역할(받는 중이면 참). 확인 시점에 다르면 실행하지 않는다.
        receiving: bool,
    },
    /// 매핑 한 칸.
    SetMappingEntry {
        /// 탈리 번호.
        slot: u8,
        /// ATEM 입력(0 = 꺼짐).
        input: u16,
        /// 화면이 본 장비 키.
        device: String,
    },
    /// 지금 장비의 매핑을 1:1로.
    ResetMapping {
        /// 확인창이 본 장비 키.
        device: String,
    },
    /// 탈리 접속을 받을 네트워크.
    SetBind {
        /// 새 주소(0.0.0.0 = 전체).
        ip: Ipv4Addr,
        /// 확인창이 본 지금 요청 주소.
        from: Ipv4Addr,
    },
    /// 신호 세기 확인 주기.
    SetSignalPoll {
        /// 초(0 = 끔).
        seconds: u32,
    },
}

/// [`Control`]의 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ControlOutcome {
    /// 적용했다.
    Done,
    /// ATEM 연결 대상.
    Atem {
        /// 대상.
        target: AtemTarget,
    },
    /// 받기 결과.
    Link {
        /// 결과.
        outcome: LinkConnectOutcome,
    },
    /// 실제로 적용된 신호 세기 주기.
    SignalPoll {
        /// 초.
        seconds: u32,
    },
    /// 끊기를 서버에 맡겼다. 실제 결과는 [`LinkStatus::kicks`]에 같은 요청 번호로 나온다(그때까지 화면은 '처리 중').
    KickRequested {
        /// 요청 번호.
        request: u64,
    },
}

/// 마지막으로 실제 연결됐던 출처('이전 출처로 다시 연결' 버튼에 보인다).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviousSource {
    /// 출처.
    pub source: SourceRef,
    /// 화면에 보일 이름.
    pub label: String,
}

/// 받는 PC 끊기 처리 결과(서버가 확정).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KickOutcome {
    /// 끊었다.
    Kicked,
    /// 그 PC가 이미 떠났다.
    Gone,
    /// 그 주소에 다른 PC가 붙어 있어 끊지 않았다.
    Other,
}

/// 받는 PC 끊기 결과 기록(최근 것).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KickView {
    /// 주소.
    pub ip: Ipv4Addr,
    /// 포트.
    pub port: u16,
    /// 설치 번호(16진수).
    pub install: String,
    /// 끊기 요청 번호([`ControlOutcome::KickRequested`]가 돌려준 값).
    pub request: u64,
    /// 결과.
    pub result: KickOutcome,
    /// 처리 시각(유닉스 ms).
    pub at_unix_ms: u64,
}

/// 받기 시작 요청의 결과. 같은 출처를 이미 받는 중(또는 확인 중)이면 엔진이 아무것도 바꾸지 않고 `kept`로 알린다
/// (명령 잠금 안에서 판정한다. 화면 사본으로 판정하면 직전의 다른 선택을 놓칠 수 있다).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkConnectOutcome {
    /// 받기 대상.
    pub target: LinkTarget,
    /// 이미 그 출처에서 받는 중(또는 확인 중)이라 그대로 두었다.
    pub kept: bool,
    /// 그대로 둔 경우의 지금 상태.
    pub state: Option<LinkState>,
}

/// 보내는 쪽: 응답 없이 사라진 받는 PC(최근 10분, 다시 붙으면 지운다).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkDeparted {
    /// 주소.
    pub ip: Ipv4Addr,
    /// PC 이름.
    pub name: String,
    /// 사라진 시각(유닉스 ms).
    pub at_unix_ms: u64,
}

/// 두 대 연동 상태.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkStatus {
    /// '이 PC에서 보내기'(보내는 쪽 역할)가 켜져 있는지. 꺼져 있으면 받기 요청을 모두 거절한다.
    pub send_enabled: bool,
    /// 연동 포트를 열었는지.
    pub socket: ServerState,
    /// 연동 포트.
    pub port: u16,
    /// 이 PC 이름(상대 화면에 보인다).
    pub name: String,
    /// 실행마다 바뀌는 식별 번호(16진수).
    pub node_id: String,
    /// 앱 버전.
    pub app_version: String,
    /// 연동 프로토콜 버전.
    pub proto_version: u16,
    /// 받아 주는 상대 프로토콜 버전의 하한.
    pub min_peer_proto: u16,
    /// 보내는 쪽: 붙어 있는 받는 PC.
    pub receivers: Vec<LinkReceiverStatus>,
    /// 보내는 쪽: 최근에 거절한 받기 요청(1분 이내).
    pub refusals: Vec<LinkRefusal>,
    /// 보내는 쪽: 응답 없이 사라진 받는 PC(최근 10분).
    pub departed: Vec<LinkDeparted>,
    /// 받는 쪽: 마지막으로 실제 연결됐던 출처(지금 출처와 다를 때만). 새 출처가 거절되면 '이전 출처로 다시 연결'
    /// 버튼에 보인다(누르면 연결한다. 저절로 되돌리지 않는다).
    pub previous: Option<PreviousSource>,
    /// 보내는 쪽: 받는 PC 끊기 처리 결과(최근 1분).
    pub kicks: Vec<KickView>,
    /// 받는 쪽: 지금 받는 출처. 없으면 받지 않는다.
    pub source: Option<LinkSourceStatus>,
}

/// 시험 신호('불 켜 보기'·'색 진단')를 보낼 탈리 고르기.
///
/// 시험 신호는 탈리 한 대가 아니라 **탈리 번호의 칸**에 얹는다. 번호가 같은 탈리가 여러 대면 모두 켜진다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TallyPick {
    /// 접속 중인 탈리의 IP. 엔진이 지금 아는 그 탈리의 번호를 쓴다(번호를 아직 모르면 거부).
    Ip(Ipv4Addr),
    /// 탈리 번호(1~40).
    Number(u8),
}

/// '불 켜 보기'를 시작하지 않은 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentifyRefusal {
    /// 그 주소에 접속해 있는 탈리가 없다.
    NotConnected,
    /// 그 탈리의 번호를 아직 모른다(읽는 중이거나 읽지 못했다).
    NumberUnknown,
    /// 탈리 번호가 1~40 밖이다(41은 칸이 없어 무엇을 보내도 켜지지 않는다).
    NumberOutOfRange,
    /// 그 번호가 지금 실제 송출 중이다.
    OnProgram,
    /// 그 번호가 지금 실제 프리뷰 중이다(이미 초록).
    OnPreview,
    /// 색 진단 중이다.
    DiagRunning,
    /// '차례로 모두 켜 보기': 켜 볼 번호가 없다(번호를 아는 접속 탈리가 없다).
    NoTallies,
}

impl std::fmt::Display for IdentifyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            IdentifyRefusal::NotConnected => "접속해 있는 탈리가 아니라 켜 볼 수 없습니다.",
            IdentifyRefusal::NumberUnknown => {
                "이 탈리의 번호를 아직 읽지 못해 켜 볼 수 없습니다. 잠시 뒤 다시 시도하세요."
            }
            IdentifyRefusal::NumberOutOfRange => {
                "탈리 번호가 1~40 밖이라 켜 볼 수 없습니다. 탈리 번호를 1~40으로 바꾸세요."
            }
            IdentifyRefusal::OnProgram => "지금 송출 중이라 켜 볼 수 없습니다.",
            IdentifyRefusal::OnPreview => "이미 초록(프리뷰)으로 켜져 있습니다.",
            IdentifyRefusal::DiagRunning => "색 진단 중에는 켜 볼 수 없습니다.",
            IdentifyRefusal::NoTallies => "번호를 아는 접속 탈리가 없어 켜 볼 수 없습니다.",
        })
    }
}

/// '불 켜 보기'가 끝난 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentifyEndReason {
    /// 정해진 횟수를 다 깜빡였다.
    Completed,
    /// 사용자가 멈췄다.
    Stopped,
    /// 다른 번호의 '불 켜 보기'를 시작해 이것을 그만뒀다.
    Replaced,
    /// 그 번호가 실제 송출이 됐다(차례가 왔을 때 송출 중이라 건너뛴 것도 여기).
    OnProgram,
    /// 그 번호가 실제 프리뷰가 됐다(차례가 왔을 때 프리뷰 중이라 건너뛴 것도 여기).
    OnPreview,
    /// 그 번호였던 탈리의 번호를 다시 읽게 됐다(다시 붙었거나 앱이 번호를 바꿨다고 알렸다). 다른 칸으로
    /// 옮기지 않고 끝낸다.
    NumberChanged,
    /// 엔진이 내려간다.
    Shutdown,
}

/// '불 켜 보기' 시작 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentifyStarted {
    /// 깜빡이는 탈리 번호(1~40).
    pub tally_no: u8,
    /// 지금 접속해 있고 번호가 `tally_no`인 탈리 대수(엔진이 아는 것). 2 이상이면 그 탈리가 모두 깜빡인다.
    pub same_number: u32,
}

/// 지금 깜빡이는 번호.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentifyActive {
    /// 탈리 번호.
    pub tally_no: u8,
    /// 지금 접속해 있고 번호가 `tally_no`인 탈리 대수(스냅샷을 만든 때 엔진이 아는 것). 2 이상이면 함께 깜빡인다.
    #[serde(default)]
    pub same_number: u32,
    /// 지금 켬 구간인지.
    pub lit: bool,
    /// 몇 번째 깜빡임인지(1부터).
    pub blink: u32,
    /// 전체 깜빡임 횟수.
    pub blinks: u32,
    /// 스스로 끝나기까지 남은 시간.
    pub remaining_ms: u64,
}

/// 끝난 '불 켜 보기'.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentifyEnded {
    /// 탈리 번호.
    pub tally_no: u8,
    /// 끝난 이유.
    pub reason: IdentifyEndReason,
    /// 끝난 시각(유닉스 ms).
    pub at_unix_ms: u64,
}

/// '차례로 모두 켜 보기'에서 번호 하나의 차례.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentifySweepState {
    /// 아직 차례가 오지 않았다(도중에 멈췄으면 그대로 남는다).
    Waiting,
    /// 지금 깜빡이는 중.
    Running,
    /// 끝났다(건너뛴 것 포함. 이유는 `reason`).
    Done,
}

/// '차례로 모두 켜 보기'의 번호 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentifySweepItem {
    /// 탈리 번호.
    pub tally_no: u8,
    /// 지금 접속해 있고 번호가 `tally_no`인 탈리 대수(스냅샷을 만든 때 엔진이 아는 것).
    #[serde(default)]
    pub same_number: u32,
    /// 차례 상태.
    pub state: IdentifySweepState,
    /// 끝난 이유(`state`가 `done`일 때). 송출·프리뷰 중이라 건너뛴 번호는 `on_program`·`on_preview`다.
    pub reason: Option<IdentifyEndReason>,
}

/// '차례로 모두 켜 보기' 진행 상태. 번호 순서로 하나씩 한다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentifySweep {
    /// 진행 중인지(거짓이면 마지막 것의 결과).
    pub running: bool,
    /// 전체 번호 수.
    pub total: u32,
    /// 끝난(건너뛴 것 포함) 번호 수.
    pub done: u32,
    /// 차례 목록(번호 순서).
    pub items: Vec<IdentifySweepItem>,
}

/// '불 켜 보기' 상태.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IdentifyStatus {
    /// 지금 깜빡이는 번호(한 번에 하나).
    pub active: Option<IdentifyActive>,
    /// '차례로 모두 켜 보기'(진행 중이거나 마지막 결과).
    pub sweep: Option<IdentifySweep>,
    /// 마지막으로 끝난 것.
    pub last: Option<IdentifyEnded>,
}

/// '색 진단'이 게시하는 색.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagColor {
    /// 초록(프리뷰 비트).
    Green,
    /// 빨강(송출 비트).
    Red,
    /// 꺼짐.
    Off,
}

/// '색 진단'을 시작하지 않은 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagRefusal {
    /// 그 주소에 접속해 있는 탈리가 없다.
    NotConnected,
    /// 그 탈리의 번호를 아직 모른다.
    NumberUnknown,
    /// 탈리 번호가 1~40 밖이다.
    NumberOutOfRange,
    /// ATEM 접속 대상이 정해져 있거나(접속 시도 중 포함) 다른 TallyBridge에서 받는 쪽이다.
    SourceConnected,
    /// 실제 탈리 신호가 켜져 있다.
    TallyActive,
    /// '불 켜 보기' 중이다.
    IdentifyRunning,
    /// 이미 진단 중이다(멈춘 뒤 다시 시작한다).
    AlreadyRunning,
}

impl std::fmt::Display for DiagRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DiagRefusal::NotConnected => "접속해 있는 탈리가 아니라 진단할 수 없습니다.",
            DiagRefusal::NumberUnknown => {
                "이 탈리의 번호를 아직 읽지 못해 진단할 수 없습니다. 잠시 뒤 다시 시도하세요."
            }
            DiagRefusal::NumberOutOfRange => {
                "탈리 번호가 1~40 밖이라 진단할 수 없습니다. 탈리 번호를 1~40으로 바꾸세요."
            }
            DiagRefusal::SourceConnected => {
                "ATEM이나 보내는 PC에 연결돼 있으면 색 진단을 할 수 없습니다. 먼저 연결을 끊으세요."
            }
            DiagRefusal::TallyActive => "실제 탈리 신호가 켜져 있어 색 진단을 할 수 없습니다.",
            DiagRefusal::IdentifyRunning => "불 켜 보기가 끝난 뒤 진단하세요.",
            DiagRefusal::AlreadyRunning => "이미 색 진단 중입니다.",
        })
    }
}

/// '색 진단'이 끝난 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagEndReason {
    /// 정해진 횟수를 다 게시했다.
    Completed,
    /// 사용자가 멈췄다.
    Stopped,
    /// ATEM 접속 대상을 정했거나 다른 TallyBridge에서 받기 시작했다.
    SourceConnected,
    /// 실제 탈리 신호가 켜졌다.
    RealTally,
    /// 엔진이 내려간다.
    Shutdown,
}

/// '색 진단' 시작 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagStarted {
    /// 진단하는 탈리 번호(1~40).
    pub tally_no: u8,
    /// 지금 접속해 있고 번호가 `tally_no`인 탈리 대수(엔진이 아는 것).
    pub same_number: u32,
    /// 실제로 적용한 간격(ms).
    pub interval_ms: u32,
    /// 실제로 적용한 횟수.
    pub count: u32,
}

/// 진행 중인 '색 진단'.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagRunning {
    /// 진단하는 탈리 번호.
    pub tally_no: u8,
    /// 지금 접속해 있고 번호가 `tally_no`인 탈리 대수(스냅샷을 만든 때 엔진이 아는 것).
    #[serde(default)]
    pub same_number: u32,
    /// 간격(ms).
    pub interval_ms: u32,
    /// 전체 횟수.
    pub count: u32,
    /// 지금 몇 번째 색인지(1부터) = 지금까지 믹서가 색을 게시한 횟수. 시간이 밀려도 차례를 건너뛰지 않는다.
    /// 탈리가 그 패킷을 실제로 받았는지는 세지 않는다.
    pub step: u32,
    /// 남은 횟수(지금 것 다음부터).
    pub remaining: u32,
    /// 지금 게시한 색. 초록 → 빨강 → 꺼짐 순서로 돈다.
    pub color: DiagColor,
    /// 시작한 시각(유닉스 ms).
    pub started_unix_ms: u64,
    /// 시작한 뒤 지난 시간.
    pub elapsed_ms: u64,
}

/// 끝난 '색 진단'.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagEnded {
    /// 진단한 탈리 번호.
    pub tally_no: u8,
    /// 끝난 이유.
    pub reason: DiagEndReason,
    /// 믹서가 색을 게시한 횟수(건너뛴 차례는 없다). 발생 빈도의 분모로 쓴다.
    pub sent: u32,
    /// 전체 횟수.
    pub count: u32,
    /// 간격(ms).
    pub interval_ms: u32,
    /// 끝난 시각(유닉스 ms).
    pub at_unix_ms: u64,
}

/// '색 진단' 상태. `running`이 있으면 화면 맨 위에 "시험 중"을 띄운다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiagStatus {
    /// 진행 중인 진단.
    pub running: Option<DiagRunning>,
    /// 마지막으로 끝난 진단.
    pub last: Option<DiagEnded>,
}

/// 상태 스냅샷. `EngineHandle::snapshot`이 돌려준다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// 엔진 버전.
    pub engine_version: String,
    /// 스냅샷 시각(유닉스 ms).
    pub now_unix_ms: u64,
    /// 현재 송출 기준 모드.
    pub mode: Mode,
    /// 모드를 따로 저장하지 않았을 때 쓰는 기본값.
    pub default_mode: Mode,
    /// ATEM 상태.
    pub atem: AtemStatus,
    /// 탈리 서버 상태.
    pub server: ServerStatus,
    /// 탈리 플래그 40개(bit0 = Program, bit1 = Preview). 언제나 **실제 값**이다: '불 켜 보기'·'색 진단'이 이 PC의
    /// 탈리로 가는 프레임에 얹는 시험 신호는 들어 있지 않다(`identify`·`diag`를 본다).
    pub tally: Vec<u8>,
    /// 적용 중인 매핑.
    pub mapping: MappingStatus,
    /// 저장된 프로필.
    pub profiles: Vec<ProfileSummary>,
    /// 검색 상태.
    pub discovery: DiscoveryStatus,
    /// 네트워크 상태.
    pub network: NetworkStatus,
    /// 설정·로그 폴더.
    pub data_dir: Option<String>,
    /// 탈리 신호 세기를 읽는 주기(초). 0이면 읽지 않는다.
    #[serde(default)]
    pub signal_poll_secs: u32,
    /// 주소 감시 상태.
    #[serde(default)]
    pub address_watch: AddressWatchStatus,
    /// 두 대 연동 상태.
    pub link: LinkStatus,
    /// '불 켜 보기' 상태.
    #[serde(default)]
    pub identify: IdentifyStatus,
    /// '색 진단' 상태.
    #[serde(default)]
    pub diag: DiagStatus,
}

/// 엔진 이벤트. `EngineHandle::subscribe`로 받는다.
///
/// 수신이 밀려 `Lagged`가 나면 스냅샷을 다시 읽으면 된다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// ATEM 연결 상태가 바뀌었다.
    AtemState {
        /// 새 상태.
        state: AtemState,
        /// 대상.
        target: Option<AtemTarget>,
    },
    /// ATEM 제품명을 알았고 프로필을 적용했다.
    AtemIdentified {
        /// 제품명.
        product_name: String,
        /// 이 장비의 프로필 키(제품명@IP).
        profile_key: String,
        /// 매핑을 어떤 프로필에서 가져왔는지. `product_name`이면 IP가 다른 같은 제품의
        /// 프로필을 썼다는 뜻이니 사용자에게 알린다.
        profile_match: ProfileMatch,
        /// 매핑을 가져온 프로필의 키.
        matched_profile_key: Option<String>,
    },
    /// Program/Preview 버스가 바뀌었다.
    SourcesChanged {
        /// M/E별 Program.
        program: Vec<Option<u16>>,
        /// M/E별 Preview.
        preview: Vec<Option<u16>>,
    },
    /// 탈리 플래그(실제 값)가 바뀌었다. 시험 신호('불 켜 보기'·'색 진단')는 들어 있지 않다.
    TallyChanged {
        /// 플래그 40개.
        flags: Vec<u8>,
    },
    /// 탈리 서버 소켓 상태가 바뀌었다.
    ServerSocket {
        /// 새 상태.
        socket: ServerState,
        /// 바인드 IP.
        bind_ip: Ipv4Addr,
        /// 포트.
        port: u16,
    },
    /// 탈리가 접속해 초기화까지 끝났다.
    TallyClientConnected {
        /// 탈리 IP.
        ip: Ipv4Addr,
        /// 탈리 포트.
        port: u16,
    },
    /// 탈리 세션이 해제됐다.
    TallyClientDisconnected {
        /// 탈리 IP.
        ip: Ipv4Addr,
        /// 탈리 포트.
        port: u16,
        /// 이유.
        reason: String,
    },
    /// 세션이 가득 차 탈리를 거절했다.
    TallyClientRejected {
        /// 탈리 IP.
        ip: Ipv4Addr,
    },
    /// 탈리 번호를 알아냈다.
    TallyNumberLearned {
        /// 탈리 IP.
        ip: Ipv4Addr,
        /// 탈리 번호(1부터).
        tally_no: u8,
    },
    /// 송출 기준 모드가 바뀌었다.
    ModeChanged {
        /// 새 모드.
        mode: Mode,
    },
    /// 매핑이 바뀌었다.
    MappingChanged {
        /// 프로필 키.
        profile_key: Option<String>,
        /// 새 표.
        table: Vec<u16>,
    },
    /// 검색 후보가 바뀌었다.
    DiscoveryChanged {
        /// 후보 목록.
        candidates: Vec<AtemCandidate>,
    },
    /// PC의 IPv4 목록이 바뀌었다.
    LocalAddrsChanged {
        /// 현재 목록.
        addrs: Vec<LocalAddr>,
        /// 새로 생긴 주소.
        added: Vec<Ipv4Addr>,
        /// 사라진 주소.
        removed: Vec<Ipv4Addr>,
    },
    /// 설정 저장에 실패했다(중계는 계속된다).
    ConfigSaveFailed {
        /// 오류 설명.
        message: String,
    },
    /// 탈리 주소를 쓰는 다른 기기의 목록이 바뀌었다(빈 목록이면 모두 해소됐다).
    AddressConflictsChanged {
        /// 지금 겹쳐 있는 주소.
        conflicts: Vec<AddressConflict>,
    },
    /// 두 대 연동 상태가 바뀌었다(자세한 것은 스냅샷 `link`).
    LinkChanged,
    /// 탈리 번호를 다시 읽으려고 알던 번호를 버렸다(그 탈리가 다시 붙었거나 앱이 번호를 바꿨다고 알렸다).
    /// 다시 읽을 때까지 그 탈리의 번호는 "모름"이다.
    TallyNumberForgotten {
        /// 탈리 IP.
        ip: Ipv4Addr,
    },
    /// '불 켜 보기'나 '색 진단'의 상태가 바뀌었다(자세한 것은 스냅샷 `identify`·`diag`).
    TallyTestChanged,
}

/// [`Command`]의 실행 결과. `EngineHandle::execute_detailed`가 돌려준다(`execute`는 같은 일을 하고 결과를 버린다).
///
/// JSON 모양은 `{"result": "identify_started", "tally_no": 3, "same_number": 2}`처럼 결과 종류와 그 값이 한 층에 있다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum CommandOutcome {
    /// 돌려줄 값이 없는 명령을 실행했다.
    Done,
    /// '불 켜 보기'를 시작했다(시작한 순간의 번호와 같은 번호 대수).
    IdentifyStarted(IdentifyStarted),
    /// '차례로 모두 켜 보기'를 시작했다(시작한 순간의 진행 상태).
    IdentifyAllStarted(IdentifyStatus),
    /// '색 진단'을 시작했다(시작한 순간의 번호·같은 번호 대수·적용한 간격과 횟수).
    DiagStarted(DiagStarted),
    /// 멈춤 명령을 실행했다.
    Stopped {
        /// 멈춘 것이 있었는지.
        was_running: bool,
    },
}

/// UI 명령. `EngineHandle::execute`로 실행한다(같은 일을 하는 메서드도 있다).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// ATEM에 연결한다. `address`는 "IP" 또는 "IP:포트".
    Connect {
        /// 주소.
        address: String,
    },
    /// ATEM 연결을 끊는다(탈리는 모두 꺼진다).
    Disconnect,
    /// 송출 기준 모드를 바꾼다.
    SetMode {
        /// 모드.
        mode: Mode,
    },
    /// 매핑 표 전체(40칸)를 바꾼다. `profile_key`가 없으면 지금 연결된 장비에 적용한다.
    SetMapping {
        /// 슬롯 1..40이 볼 ATEM 입력 번호(0 = 꺼짐).
        table: Vec<u16>,
        /// 대상 프로필 키.
        #[serde(default)]
        profile_key: Option<String>,
    },
    /// 매핑 한 칸을 바꾼다(지금 연결된 장비).
    SetMappingEntry {
        /// 탈리 슬롯(1..40).
        slot: u8,
        /// ATEM 입력 번호(0 = 꺼짐).
        input: u16,
    },
    /// 지금 연결된 장비의 매핑을 항등으로 되돌린다.
    ResetMapping,
    /// 저장된 프로필을 지운다.
    DeleteProfile {
        /// 프로필 키.
        key: String,
    },
    /// 탈리 서버가 바인드할 IP를 고른다(0.0.0.0 = 전체).
    SetBindInterface {
        /// IP.
        ip: Ipv4Addr,
    },
    /// 후보가 하나일 때 자동 연결할지.
    SetAutoConnect {
        /// 켜기/끄기.
        enabled: bool,
    },
    /// 탈리 신호 세기를 읽는 주기(초). 0이면 끈다. 10초보다 짧으면 10초로 맞춘다.
    SetSignalPoll {
        /// 주기(초).
        seconds: u32,
    },
    /// 감시할 탈리 주소 목록을 정한다(빈 목록이면 감시를 끈다). 저장하지 않는다.
    SetAddressWatch {
        /// 주소 목록.
        addresses: Vec<Ipv4Addr>,
    },
    /// 다른 TallyBridge(보내는 쪽)에서 받는다. `address`는 "IP" 또는 "IP:포트".
    ConnectLink {
        /// 보내는 PC 주소.
        address: String,
    },
    /// 보내는 쪽: 붙어 있는 받는 PC 하나를 끊는다.
    KickLinkReceiver {
        /// 받는 PC 주소.
        ip: Ipv4Addr,
        /// 받는 PC 포트.
        port: u16,
    },
    /// 보내는 쪽: 받는 PC에 함께 보낼 카메라 이름(탈리 번호 → 이름). 저장하지 않는다.
    SetLinkLabels {
        /// 이름 목록.
        labels: BTreeMap<u8, String>,
        /// 이 이름이 어느 장비(장비 키 "제품명@IP")의 것인지. 지금 장비와 다르면 보내지 않는다.
        #[serde(default)]
        device_key: Option<String>,
    },
    /// 상대 화면에 보일 이 PC 이름. 저장하지 않는다.
    SetLinkName {
        /// 이름.
        name: String,
    },
    /// '이 PC에서 보내기'를 켜거나 끈다(보내는 쪽 역할). 설정에 기억한다.
    SetLinkSend {
        /// 켜기/끄기.
        enabled: bool,
    },
    /// '불 켜 보기': 탈리 번호 하나의 칸에 초록(프리뷰)을 깜빡인다.
    IdentifyStart {
        /// 켜 볼 탈리(IP 또는 번호).
        target: TallyPick,
    },
    /// '차례로 모두 켜 보기': 번호 순서로 하나씩 깜빡인다. `numbers`가 없으면 접속 중인 탈리의 아는 번호 전부.
    IdentifyAllStart {
        /// 켜 볼 번호(1~40). 없으면 접속 중인 탈리의 번호.
        #[serde(default)]
        numbers: Option<Vec<u8>>,
    },
    /// '불 켜 보기'(차례로 모두 포함)를 멈춘다.
    IdentifyStop,
    /// '색 진단'을 시작한다(ATEM 접속 대상이 없고 다른 TallyBridge에서 받지도 않을 때만).
    DiagStart {
        /// 진단할 탈리(IP 또는 번호).
        target: TallyPick,
        /// 간격(ms). 없으면 1000. 200~10000으로 맞춘다.
        #[serde(default)]
        interval_ms: Option<u32>,
        /// 횟수. 없으면 300. 1~10000으로 맞춘다.
        #[serde(default)]
        count: Option<u32>,
    },
    /// '색 진단'을 멈춘다.
    DiagStop,
    /// 이 탈리의 번호를 바꿨다: 알던 번호를 버리고 바로 다시 읽는다.
    TallyNumberChanged {
        /// 탈리 IP.
        ip: Ipv4Addr,
        /// 바꾼 새 번호(알면). 알던 번호와 이 번호 가운데 어느 칸이든 송출 중이면 읽기를 미룬다.
        #[serde(default)]
        new_number: Option<u8>,
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn target_parsing() {
        assert_eq!(
            AtemTarget::parse(" 192.168.10.240 "),
            Some(AtemTarget {
                ip: Ipv4Addr::new(192, 168, 10, 240),
                port: 9910
            })
        );
        assert_eq!(
            AtemTarget::parse("10.0.0.5:19910").map(|t| t.port),
            Some(19910)
        );
        assert_eq!(AtemTarget::parse("atem.local"), None);
        assert_eq!(AtemTarget::parse("10.0.0.5:0"), None);
        assert_eq!(AtemTarget::parse(""), None);
    }

    #[test]
    fn link_target_parsing() {
        let target = LinkTarget::parse(" 100.101.102.103 ").unwrap();
        assert_eq!(target.ip, Ipv4Addr::new(100, 101, 102, 103));
        assert_eq!(target.port, crate::defaults::LINK_PORT);
        assert_eq!(LinkTarget::parse("127.0.0.1:39911").unwrap().port, 39911);
        assert!(LinkTarget::parse("100.1.2.3:9910")
            .unwrap_err()
            .contains("9910"));
        assert!(LinkTarget::parse("100.1.2.3:0").is_err());
        assert!(LinkTarget::parse("0.0.0.0").is_err());
        assert!(LinkTarget::parse("mac-mini.local").is_err());
        assert!(LinkTarget::parse("").is_err());
    }

    #[test]
    fn serde_shapes_are_stable() {
        assert_eq!(serde_json::to_string(&Mode::Me1).unwrap(), "\"me1\"");
        assert_eq!(serde_json::to_string(&Mode::Tlin).unwrap(), "\"tlin\"");
        let cmd: Command =
            serde_json::from_str(r#"{"cmd":"connect","address":"192.168.0.10"}"#).unwrap();
        assert_eq!(
            cmd,
            Command::Connect {
                address: "192.168.0.10".into()
            }
        );
        let cmd: Command = serde_json::from_str(r#"{"cmd":"set_mode","mode":"tlin"}"#).unwrap();
        assert_eq!(cmd, Command::SetMode { mode: Mode::Tlin });
        let ev = serde_json::to_value(Event::ModeChanged { mode: Mode::Me1 }).unwrap();
        assert_eq!(ev["type"], "mode_changed");
        let st = serde_json::to_value(ServerState::BindFailed {
            kind: BindErrorKind::AddrInUse,
            message: "x".into(),
        })
        .unwrap();
        assert_eq!(st["state"], "bind_failed");
        assert_eq!(st["kind"], "addr_in_use");
    }
}
