//! ATEM UDP 9910 패킷 인코딩/디코딩.
//!
//! I/O가 없는 순수 함수만 둔다. 레이아웃 근거는 `docs/protocol.md`(§1, §4, §5.2)다.
//! GPL 코드(펌웨어, ATEMbase 등)는 옮기지 않았고, 명세 문서를 보고 직접 작성했다.
//! 패킷 id 15비트 wrap과 "이미 받은 패킷" 판정은 MIT 라이선스인
//! sofie-atem-connection `src/lib/atemSocketChild.ts`(© Norsk rikskringkasting AS)의
//! 동작을 참고해 새로 구현했다.

mod command;
mod packet;

pub use command::{
    cmd_init_complete, cmd_preview_input, cmd_product_id, cmd_program_input, cmd_tally_by_index,
    cmd_topology, cmd_version, commands, encode_command, parse_product_id, parse_source_input,
    parse_tally_by_index, parse_topology, parse_version, Command, CommandIter, ProductId,
    SourceInput, Topology,
};
pub use packet::{
    ack, ack_request_empty, hello_ack, hello_ack_for, hello_code, hello_request, hello_response,
    id_ahead_by, next_client_seen_id, next_server_id, packet, retransmit_request, tlin_packet,
    Header, PacketError,
};

/// ATEM 제어 포트.
pub const ATEM_PORT: u16 = 9910;
/// 패킷 헤더 길이.
pub const HEADER_LEN: usize = 12;
/// Hello 패킷 길이.
pub const HELLO_LEN: usize = 20;
/// 길이 필드(11비트)로 표현할 수 있는 최대 패킷 길이.
pub const MAX_PACKET_LEN: usize = 2047;
/// 탈리 펌웨어가 받아들이는 `TlIn` 최대 개수 (§0-5).
pub const MAX_TALLY: usize = 40;
/// 클라이언트가 Hello에 넣는 임시 세션 값.
pub const HELLO_SESSION: u16 = 0x53AB;
/// 패킷 id는 15비트 범위에서 돈다 (§5.1).
pub const PACKET_ID_MASK: u16 = 0x7FFF;

/// 헤더 첫 바이트의 플래그 비트 (§1.2).
pub mod flag {
    /// 받으면 Ack를 달라는 뜻. packet id가 유효하다.
    pub const ACK_REQUEST: u8 = 0x08;
    /// Hello 핸드셰이크 패킷.
    pub const HELLO: u8 = 0x10;
    /// 재전송된 패킷.
    pub const RETRANSMIT: u8 = 0x20;
    /// 재전송 요청.
    pub const RETRANSMIT_REQUEST: u8 = 0x40;
    /// b4-5 id에 대한 확인.
    pub const ACK: u8 = 0x80;
    /// 플래그가 차지하는 비트 전체.
    pub const MASK: u8 = 0xF8;
}

/// Hello 패킷 b12 값 (§2.1).
pub mod hello {
    /// 클라이언트가 보내는 요청.
    pub const REQUEST: u8 = 0x01;
    /// 수락.
    pub const ACCEPT: u8 = 0x02;
    /// 만원(거절).
    pub const FULL: u8 = 0x03;
}

/// `TlIn` 플래그 비트 (§2.4).
pub mod tally {
    /// Program.
    pub const PROGRAM: u8 = 0x01;
    /// Preview.
    pub const PREVIEW: u8 = 0x02;
    /// 유효 비트.
    pub const MASK: u8 = 0x03;
}
