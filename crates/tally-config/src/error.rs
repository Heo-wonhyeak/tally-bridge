//! 탈리 한 대에 대한 읽기·전송이 실패한 이유.

use std::net::Ipv4Addr;

use serde::Serialize;

use crate::html::PageError;

/// 실패 사유. 메시지는 사용자에게 그대로 보여 줄 수 있고 비밀번호를 담지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FailureReason {
    /// 사설 대역이 아닌 주소라 요청을 보내지 않았다(명세 §5.7: 임의 주소로 POST 금지).
    #[error("{address} 은(는) 사설 대역 주소가 아니어서 요청을 보내지 않았습니다.")]
    TargetNotAllowed {
        /// 거부한 주소.
        address: Ipv4Addr,
    },
    /// 같은 주소가 대상 목록에 두 번 있다.
    #[error("같은 주소가 대상 목록에 두 번 들어 있습니다.")]
    DuplicateTarget,
    /// 연결하지 못했다(탈리가 꺼져 있거나 다른 네트워크에 있다).
    #[error("탈리에 연결하지 못했습니다: {detail}")]
    ConnectFailed {
        /// OS가 알려 준 이유.
        detail: String,
    },
    /// 연결 시간 초과.
    #[error("탈리 연결 시간이 초과됐습니다. PC와 탈리가 같은 네트워크에 있는지 확인하세요.")]
    ConnectTimeout,
    /// 요청을 보내는 도중 끊겼다.
    #[error("요청을 보내는 중 연결이 끊겼습니다: {detail}")]
    SendFailed {
        /// OS가 알려 준 이유.
        detail: String,
    },
    /// 요청은 보냈지만 시간 안에 응답이 없었다.
    #[error("탈리가 시간 안에 응답하지 않았습니다.")]
    ResponseTimeout,
    /// 응답을 받기 전에 연결이 끊겼다(설정 읽기에서만 실패로 본다).
    #[error("응답을 받기 전에 연결이 끊겼습니다.")]
    ConnectionLost,
    /// 응답이 중간에 잘렸다.
    #[error("응답이 중간에 잘렸습니다.")]
    ResponseTruncated,
    /// 응답이 비정상적으로 크다.
    #[error("응답이 너무 큽니다. 탈리가 아닌 장비일 수 있습니다.")]
    ResponseTooLarge,
    /// 200이 아닌 응답.
    #[error("탈리가 HTTP {status} (으)로 응답했습니다.")]
    HttpStatus {
        /// 상태 코드.
        status: u16,
    },
    /// HTTP가 아니거나 탈리의 저장 응답이 아니다.
    #[error("예상하지 못한 응답입니다: {detail}")]
    UnexpectedResponse {
        /// 무엇이 달랐는지.
        detail: String,
    },
    /// 설정 페이지를 해석하지 못했다.
    #[error("{error}")]
    Page {
        /// 해석 오류.
        error: PageError,
    },
    /// 원래 설정을 백업하지 못해 전송하지 않았다.
    #[error("원래 설정을 백업하지 못해 전송하지 않았습니다: {detail}")]
    BackupFailed {
        /// 파일 오류.
        detail: String,
    },
    /// 전송을 실행하던 작업이 비정상 종료했다(프로그램 종료 중, 내부 오류). 결과를 모른다.
    /// 호출자가 기다리기를 그만둔 것만으로는 생기지 않는다(단계는 끝까지 실행된다).
    #[error(
        "전송이 도중에 중단돼 결과를 알 수 없습니다. 탈리 설정이 바뀌었을 수 있으니 확인하세요."
    )]
    Interrupted,
    /// 보내기 직전 확인에서 새 주소를 다른 기기가 쓰고 있었다. 이번에는 보내지 않았다.
    #[error("{detail}")]
    AddressInUse {
        /// 사용자에게 보여 줄 설명.
        detail: String,
    },
    /// 설정을 읽은 지 오래돼 전송하지 않았다.
    #[error("설정을 읽은 지 오래돼 전송하지 않았습니다. 미리보기를 다시 만드세요.")]
    SnapshotStale,
    /// 보내기 직전(그 탈리의 잠금을 얻은 뒤) 목적지 확인([`crate::DestinationGuard`])이 새 중계 PC 주소를
    /// 거부했다. 요청을 보내지 않았다.
    #[error("{detail}")]
    DestinationRejected {
        /// 사용자에게 보여 줄 설명.
        detail: String,
    },
}

impl From<PageError> for FailureReason {
    fn from(error: PageError) -> Self {
        FailureReason::Page { error }
    }
}
