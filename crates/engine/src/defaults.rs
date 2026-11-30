//! 기본값과 타이밍 상수. 값을 바꿀 때는 이 파일만 고친다.

use std::time::Duration;

use crate::model::Mode;

/// 송출 기준 모드의 기본값.
///
/// 사용자가 `tlin`(ATEM이 계산한 `TlIn`을 그대로 전달)으로 확정했다(2026-11-18).
/// `me1`은 옵션으로 남아 있다. 이 값을 바꾸면 설정 파일에 모드를 따로 저장하지 않은
/// 모든 설치본이 따라 바뀐다.
pub const DEFAULT_MODE: Mode = Mode::Tlin;

/// 탈리에게 보내는 `TlIn` 항목 수. 40 고정(명세 §6.4).
pub const TALLY_SLOTS: usize = atem_proto::MAX_TALLY;

/// 탈리 클라이언트(세션) 최대 수.
pub const MAX_TALLY_CLIENTS: usize = 40;

/// 탈리 서버 포트.
pub const TALLY_PORT: u16 = atem_proto::ATEM_PORT;

/// TallyBridge 두 대 연동 포트(보내는 쪽이 받는다, UDP). 탈리용 9910과 따로 둔다.
///
/// 받는 쪽이 이 포트로만 연동 패킷을 보내므로, 받는 쪽에 실제 ATEM 주소를 잘못 넣어도
/// ATEM의 제어 포트(9910)에는 새 명령이 가지 않는다(`docs/engine-notes.md` 3.11).
pub const LINK_PORT: u16 = 9911;

/// 연동 프로토콜 버전. 패킷 모양이나 뜻이 바뀌면 올린다. 두 대 연동은 아직 배포된 적이 없어 옛 형식과의 호환은
/// 두지 않는다(지금 형식 하나). 3: 모든 `TB` 패킷 맨 앞의 접속 봉투(`TBcn`), PC 이름 40글자 온전히, 끊음·거절의
/// 버전 앞부분 고정.
pub const LINK_PROTO_VERSION: u16 = 3;

/// `TBid`에 싣는 '받아 주는 하한'(표시용). 판정은 상대 프로토콜 번호가 [`LINK_PROTO_VERSION`]과 정확히 같은지만
/// 본다(`link::compatible`). 버전이 다르면 양쪽 모두 버전 안내로 거절한다(버전은 `TBid`·`TBby`·`TBrj` 본문의 고정
/// 위치에 있어 다른 형식의 상대도 읽는다). 같은 프로토콜 안에서 앱 버전만 다르면 연결하고 경고만 한다.
pub const LINK_MIN_PEER_PROTO: u16 = LINK_PROTO_VERSION;

/// 보내는 쪽 한 대에 붙을 수 있는 받는 PC 수.
pub const MAX_LINK_PEERS: usize = 8;

/// 탈리 펌웨어 웹 설정 페이지 포트(탈리 번호 추정에 쓴다).
pub const TALLY_WEB_PORT: u16 = 80;

/// 탈리 신호 세기(dBm)를 읽는 주기의 기본값(초). 0은 끔.
pub const DEFAULT_SIGNAL_POLL_SECS: u32 = 60;
/// 신호 세기 읽기 주기의 하한(초). 이보다 짧게 정하면 이 값으로 올린다.
pub const MIN_SIGNAL_POLL_SECS: u32 = 10;
/// 신호 세기 읽기 주기의 상한(초).
pub const MAX_SIGNAL_POLL_SECS: u32 = 3600;
/// 신호 세기를 읽을 때 탈리 사이에 두는 간격.
pub const SIGNAL_POLL_GAP: Duration = Duration::from_millis(500);
/// 탈리 주소 감시(다른 기기가 탈리 주소를 쓰는지) 주기의 기본값.
pub const DEFAULT_ADDRESS_WATCH_INTERVAL: Duration = Duration::from_secs(60);

/// '불 켜 보기': 초록(프리뷰)을 켜 두는 시간.
pub const IDENTIFY_ON: Duration = Duration::from_millis(400);
/// '불 켜 보기': 꺼 두는 시간.
pub const IDENTIFY_OFF: Duration = Duration::from_millis(400);
/// '불 켜 보기': 깜빡이는 횟수. (켬 + 끔) × 이 횟수가 지나면 스스로 끝난다(약 4초).
pub const IDENTIFY_BLINKS: u32 = 5;

/// '색 진단': 색 하나를 게시하고 다음 색을 게시하기까지의 간격 기본값(ms).
pub const DIAG_DEFAULT_INTERVAL_MS: u32 = 1000;
/// '색 진단' 간격의 하한(ms).
pub const DIAG_MIN_INTERVAL_MS: u32 = 200;
/// '색 진단' 간격의 상한(ms).
pub const DIAG_MAX_INTERVAL_MS: u32 = 10_000;
/// '색 진단'에서 색을 게시하는 횟수의 기본값.
pub const DIAG_DEFAULT_COUNT: u32 = 300;
/// '색 진단' 횟수의 상한.
pub const DIAG_MAX_COUNT: u32 = 10_000;

/// '색 진단' 간격을 허용 범위로 맞춘다(`None`은 기본값).
pub fn clamp_diag_interval_ms(interval_ms: Option<u32>) -> u32 {
    interval_ms
        .unwrap_or(DIAG_DEFAULT_INTERVAL_MS)
        .clamp(DIAG_MIN_INTERVAL_MS, DIAG_MAX_INTERVAL_MS)
}

/// '색 진단' 횟수를 허용 범위로 맞춘다(`None`은 기본값).
pub fn clamp_diag_count(count: Option<u32>) -> u32 {
    count.unwrap_or(DIAG_DEFAULT_COUNT).clamp(1, DIAG_MAX_COUNT)
}

/// 신호 세기 읽기 주기를 허용 범위로 맞춘다(0은 그대로 "끔").
pub fn clamp_signal_poll_secs(seconds: u32) -> u32 {
    if seconds == 0 {
        0
    } else {
        seconds.clamp(MIN_SIGNAL_POLL_SECS, MAX_SIGNAL_POLL_SECS)
    }
}

/// 엔진 타이밍. 명세에 값이 있는 항목은 그 값을 그대로 쓴다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timings {
    /// ATEM에서 이 시간 동안 아무것도 못 받으면 끊긴 것으로 본다(§5.1: 5000ms).
    pub atem_timeout: Duration,
    /// ATEM Hello 재시도 간격의 시작값.
    pub atem_backoff_min: Duration,
    /// ATEM Hello 재시도 간격의 상한.
    pub atem_backoff_max: Duration,
    /// Hello 수락 뒤 이 시간 안에 `InCm`이 안 오면 받은 상태로 송출을 시작한다.
    pub atem_init_fallback: Duration,
    /// 탈리가 확인하지 않은 `TlIn`의 재송신 간격(§3.1: 250ms).
    pub tally_resend: Duration,
    /// 탈리 keepalive 간격(§3.1: 1500ms).
    pub tally_keepalive: Duration,
    /// 탈리 무수신 해제 시간(§3.1: 5000ms).
    pub tally_timeout: Duration,
    /// 초기화 전 탈리에게 Hello 수락을 다시 보내는 간격.
    ///
    /// 명세 §3.1은 1500ms지만 총괄 결정(2026-11-18)으로 250ms를 쓴다. 유실이 있는
    /// 와이파이에서 탈리 접속이 빨라진다.
    pub tally_hello_resend: Duration,
    /// 변경이 없어도 전체 상태를 다시 보내는 주기. `None`이면 끈다.
    pub tally_refresh: Option<Duration>,
    /// 탈리 서버 유지 루프 주기.
    pub tally_tick: Duration,
    /// 9910 바인드 실패 뒤 재시도 간격.
    pub bind_retry: Duration,
    /// 로컬 IPv4 목록 확인 주기.
    pub netwatch_interval: Duration,
    /// 검색 후보가 하나로 유지돼야 자동 연결하는 시간.
    pub discovery_settle: Duration,
    /// 연동: 상대에게서 이 시간 동안 아무것도 못 받으면 끊긴 것으로 본다(받는 쪽은 탈리를 모두
    /// 끄고 다시 붙는다, 보내는 쪽은 그 받는 PC를 목록에서 뺀다).
    pub link_timeout: Duration,
    /// 연동: 받는 쪽이 확인하지 않은 상태 패킷을 다시 보내는 간격.
    pub link_resend: Duration,
    /// 연동: 변경이 없어도 전체 상태를 다시 보내는 주기(받는 쪽의 살아 있음 확인을 겸한다).
    pub link_refresh: Duration,
    /// 연동: Hello 수락·식별 패킷을 다시 보내는 간격.
    pub link_handshake_resend: Duration,
    /// 연동: 받는 쪽이 Hello를 다시 보내는 간격.
    pub link_hello_retry: Duration,
    /// 연동: 이 시간 동안 Hello에 답이 없으면 "응답 없음"으로 알리고 원인을 살핀다.
    pub link_no_answer: Duration,
    /// 연동: 거절당한 뒤 다시 시도하기까지 기다리는 시간.
    pub link_refused_retry: Duration,
    /// 연동: 받는 쪽이 자기 탈리 접속 정보를 보내는 주기.
    pub link_report: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            atem_timeout: Duration::from_millis(5000),
            atem_backoff_min: Duration::from_millis(300),
            atem_backoff_max: Duration::from_millis(2000),
            atem_init_fallback: Duration::from_millis(2000),
            tally_resend: Duration::from_millis(250),
            tally_keepalive: Duration::from_millis(1500),
            tally_timeout: Duration::from_millis(5000),
            tally_hello_resend: Duration::from_millis(250),
            tally_refresh: Some(Duration::from_millis(1000)),
            tally_tick: Duration::from_millis(25),
            bind_retry: Duration::from_millis(2000),
            netwatch_interval: Duration::from_millis(2000),
            discovery_settle: Duration::from_millis(1500),
            link_timeout: Duration::from_millis(5000),
            link_resend: Duration::from_millis(100),
            link_refresh: Duration::from_millis(1000),
            link_handshake_resend: Duration::from_millis(250),
            link_hello_retry: Duration::from_millis(500),
            link_no_answer: Duration::from_millis(3000),
            link_refused_retry: Duration::from_millis(5000),
            link_report: Duration::from_millis(1000),
        }
    }
}
