//! UI와 주고받는 공개 자료형(상태 스냅샷, 이벤트, 명령). 모두 serde로 직렬화된다.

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

/// 탈리 서버 상태.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatus {
    /// 소켓 상태.
    pub socket: ServerState,
    /// 바인드하려는 IP(0.0.0.0 = 전체).
    pub bind_ip: Ipv4Addr,
    /// 실제 포트.
    pub port: u16,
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
    /// 탈리에게 보내는 플래그 40개(bit0 = Program, bit1 = Preview).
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
    /// 탈리에게 보내는 플래그가 바뀌었다.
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
