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
        }
    }
}
