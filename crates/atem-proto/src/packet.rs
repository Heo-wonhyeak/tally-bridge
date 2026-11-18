//! 12바이트 헤더와 고정 형식 패킷.

use crate::{flag, hello, HEADER_LEN, HELLO_LEN, HELLO_SESSION, MAX_PACKET_LEN, PACKET_ID_MASK};

/// 헤더 해석 실패 이유. 호출 쪽은 이 패킷을 버리면 된다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketError {
    /// 12바이트보다 짧다.
    TooShort(usize),
    /// 헤더 길이 필드와 실제 데이터그램 크기가 다르다.
    LengthMismatch {
        /// 헤더에 적힌 길이.
        header: usize,
        /// 실제 크기.
        actual: usize,
    },
}

impl std::fmt::Display for PacketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PacketError::TooShort(n) => write!(f, "패킷이 너무 짧음({n}바이트)"),
            PacketError::LengthMismatch { header, actual } => {
                write!(f, "길이 불일치(헤더 {header}, 실제 {actual})")
            }
        }
    }
}

impl std::error::Error for PacketError {}

/// 패킷 헤더 (§1.1). 모두 빅엔디안.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Header {
    /// 플래그(b0 상위 5비트, 원시 비트 그대로).
    pub flags: u8,
    /// 헤더를 포함한 전체 길이(11비트).
    pub length: u16,
    /// 세션 id.
    pub session: u16,
    /// Ack 대상 packet id (b4-5).
    pub acked_id: u16,
    /// 재전송 요청 기준 id (b6-7).
    pub retransmit_from: u16,
    /// 의미가 알려지지 않은 b8-9.
    pub unknown: u16,
    /// 송신자의 packet id (b10-11).
    pub packet_id: u16,
}

impl Header {
    /// 데이터그램 전체를 받아 헤더를 해석한다. 길이 필드가 실제 크기와 다르면 실패한다.
    pub fn parse(datagram: &[u8]) -> Result<Header, PacketError> {
        if datagram.len() < HEADER_LEN {
            return Err(PacketError::TooShort(datagram.len()));
        }
        let length = (u16::from(datagram[0] & 0x07) << 8) | u16::from(datagram[1]);
        if usize::from(length) != datagram.len() {
            return Err(PacketError::LengthMismatch {
                header: usize::from(length),
                actual: datagram.len(),
            });
        }
        Ok(Header {
            flags: datagram[0] & flag::MASK,
            length,
            session: be16(datagram, 2),
            acked_id: be16(datagram, 4),
            retransmit_from: be16(datagram, 6),
            unknown: be16(datagram, 8),
            packet_id: be16(datagram, 10),
        })
    }

    /// 플래그 비트가 켜져 있는지.
    pub fn has(&self, bit: u8) -> bool {
        self.flags & bit != 0
    }

    /// 헤더 12바이트를 만든다. `length`는 호출 쪽이 채운 값을 그대로 쓴다.
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[0] = (self.flags & flag::MASK) | ((self.length >> 8) as u8 & 0x07);
        out[1] = (self.length & 0xFF) as u8;
        out[2..4].copy_from_slice(&self.session.to_be_bytes());
        out[4..6].copy_from_slice(&self.acked_id.to_be_bytes());
        out[6..8].copy_from_slice(&self.retransmit_from.to_be_bytes());
        out[8..10].copy_from_slice(&self.unknown.to_be_bytes());
        out[10..12].copy_from_slice(&self.packet_id.to_be_bytes());
        out
    }
}

fn be16(buf: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([buf[at], buf[at + 1]])
}

/// 클라이언트 Hello 20바이트 (§4).
pub fn hello_request() -> [u8; HELLO_LEN] {
    let mut out = [0u8; HELLO_LEN];
    let header = Header {
        flags: flag::HELLO,
        length: HELLO_LEN as u16,
        session: HELLO_SESSION,
        unknown: 0x003A,
        ..Header::default()
    };
    out[..HEADER_LEN].copy_from_slice(&header.encode());
    out[12] = hello::REQUEST;
    out
}

/// 서버 Hello 응답 20바이트. `code`는 [`hello::ACCEPT`] 또는 [`hello::FULL`].
pub fn hello_response(session: u16, code: u8) -> [u8; HELLO_LEN] {
    let mut out = [0u8; HELLO_LEN];
    let header = Header {
        flags: flag::HELLO,
        length: HELLO_LEN as u16,
        session,
        ..Header::default()
    };
    out[..HEADER_LEN].copy_from_slice(&header.encode());
    out[12] = code;
    out
}

/// Hello 패킷의 b12 값. Hello 길이가 아니면 `None`.
pub fn hello_code(datagram: &[u8]) -> Option<u8> {
    datagram.get(12).copied()
}

/// Ack 12바이트. b4-5 = 확인하는 packet id.
pub fn ack(session: u16, acked_id: u16) -> [u8; HEADER_LEN] {
    Header {
        flags: flag::ACK,
        length: HEADER_LEN as u16,
        session,
        acked_id,
        ..Header::default()
    }
    .encode()
}

/// Hello 응답에 대한 Ack 12바이트(받은 Hello의 packet id가 0일 때). 관례대로 b9 = 0x03.
///
/// 탈리 펌웨어가 보내는 형태다(§4). ATEM에 붙는 클라이언트는 [`hello_ack_for`]를 쓴다.
pub fn hello_ack(session: u16) -> [u8; HEADER_LEN] {
    hello_ack_for(session, 0)
}

/// Hello 응답에 대한 Ack 12바이트. b4-5 = 받은 Hello 응답의 packet id(b10-11), b9 = 0x03 (§5.1).
pub fn hello_ack_for(session: u16, hello_packet_id: u16) -> [u8; HEADER_LEN] {
    Header {
        flags: flag::ACK,
        length: HEADER_LEN as u16,
        session,
        acked_id: hello_packet_id,
        unknown: 0x0003,
        ..Header::default()
    }
    .encode()
}

/// 본문 없는 AckRequest 12바이트(초기화 종료 신호, keepalive).
pub fn ack_request_empty(session: u16, packet_id: u16) -> [u8; HEADER_LEN] {
    Header {
        flags: flag::ACK_REQUEST,
        length: HEADER_LEN as u16,
        session,
        packet_id,
        ..Header::default()
    }
    .encode()
}

/// 재전송 요청 12바이트. b6-7 = 기준 id, 관례대로 b8 = 0x01.
pub fn retransmit_request(session: u16, from_id: u16) -> [u8; HEADER_LEN] {
    Header {
        flags: flag::RETRANSMIT_REQUEST,
        length: HEADER_LEN as u16,
        session,
        retransmit_from: from_id,
        unknown: 0x0100,
        ..Header::default()
    }
    .encode()
}

/// 헤더 + 명령 페이로드로 된 일반 패킷. 길이가 11비트를 넘으면 `None`.
pub fn packet(flags: u8, session: u16, packet_id: u16, payload: &[u8]) -> Option<Vec<u8>> {
    let total = HEADER_LEN + payload.len();
    if total > MAX_PACKET_LEN {
        return None;
    }
    let header = Header {
        flags,
        length: total as u16,
        session,
        packet_id,
        ..Header::default()
    };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&header.encode());
    out.extend_from_slice(payload);
    Some(out)
}

/// `TlIn` 하나만 담은 패킷 (§4). 플래그 수는 호출 쪽이 40 이하로 맞춘다.
pub fn tlin_packet(flags: u8, session: u16, packet_id: u16, tally: &[u8]) -> Vec<u8> {
    let cmd = crate::cmd_tally_by_index(tally);
    let total = HEADER_LEN + cmd.len();
    let header = Header {
        flags,
        length: total as u16,
        session,
        packet_id,
        ..Header::default()
    };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&header.encode());
    out.extend_from_slice(&cmd);
    out
}

/// 우리 서버가 탈리에게 쓰는 다음 packet id. 1부터 시작해 32767 다음은 1이다 (§6.4).
pub fn next_server_id(current: u16) -> u16 {
    let next = (current & PACKET_ID_MASK) + 1;
    if next > PACKET_ID_MASK {
        1
    } else {
        next
    }
}

/// ATEM이 보낸 id의 다음 값. 15비트에서 돌아 32767 다음은 0이다 (§5.1).
pub fn next_client_seen_id(current: u16) -> u16 {
    current.wrapping_add(1) & PACKET_ID_MASK
}

/// `id`가 `last`보다 몇 칸 앞서 있는지(15비트 원형 거리).
///
/// 0이면 같은 패킷, 1이면 바로 다음, `0x4000` 이상이면 이미 받은(뒤처진) 패킷으로 본다.
pub fn id_ahead_by(last: u16, id: u16) -> u16 {
    id.wrapping_sub(last) & PACKET_ID_MASK
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect()
    }

    #[test]
    fn hello_request_matches_spec() {
        assert_eq!(
            hello_request().to_vec(),
            hex("10 14 53 ab 00 00 00 00 00 3a 00 00 01 00 00 00 00 00 00 00")
        );
    }

    #[test]
    fn hello_responses_match_spec() {
        assert_eq!(
            hello_response(0x53AB, hello::ACCEPT).to_vec(),
            hex("10 14 53 ab 00 00 00 00 00 00 00 00 02 00 00 00 00 00 00 00")
        );
        assert_eq!(
            hello_response(0x53AB, hello::FULL).to_vec(),
            hex("10 14 53 ab 00 00 00 00 00 00 00 00 03 00 00 00 00 00 00 00")
        );
    }

    #[test]
    fn acks_match_spec() {
        assert_eq!(
            hello_ack(0x53AB).to_vec(),
            hex("80 0c 53 ab 00 00 00 00 00 03 00 00")
        );
        assert_eq!(
            ack(0x53AB, 1).to_vec(),
            hex("80 0c 53 ab 00 01 00 00 00 00 00 00")
        );
        assert_eq!(
            ack(0x53AB, 2).to_vec(),
            hex("80 0c 53 ab 00 02 00 00 00 00 00 00")
        );
    }

    #[test]
    fn hello_ack_carries_hello_packet_id() {
        // §5.1: Hello 응답의 b10-11을 Ack의 b4-5에 넣는다. id가 0이면 탈리가 보내는 형태와 같다.
        assert_eq!(hello_ack_for(0x53AB, 0), hello_ack(0x53AB));
        assert_eq!(
            hello_ack_for(0x53AB, 0x0105).to_vec(),
            hex("80 0c 53 ab 01 05 00 00 00 03 00 00")
        );
        let header = Header::parse(&hello_ack_for(0x8001, 7)).unwrap();
        assert!(header.has(flag::ACK));
        assert_eq!(header.acked_id, 7);
        assert_eq!(header.packet_id, 0);
    }

    #[test]
    fn empty_ack_request_matches_spec() {
        assert_eq!(
            ack_request_empty(0x53AB, 2).to_vec(),
            hex("08 0c 53 ab 00 00 00 00 00 00 00 02")
        );
        assert_eq!(
            ack_request_empty(0x53AB, 5).to_vec(),
            hex("08 0c 53 ab 00 00 00 00 00 00 00 05")
        );
    }

    #[test]
    fn retransmit_request_matches_spec() {
        assert_eq!(
            retransmit_request(0x53AB, 0).to_vec(),
            hex("40 0c 53 ab 00 00 00 00 01 00 00 00")
        );
    }

    #[test]
    fn tlin_packets_match_spec() {
        assert_eq!(
            tlin_packet(flag::ACK_REQUEST, 0x53AB, 1, &[3, 0, 0, 0]),
            hex("08 1c 53 ab 00 00 00 00 00 00 00 01 00 10 00 00 54 6c 49 6e 00 04 03 00 00 00 00 00")
        );
        assert_eq!(
            tlin_packet(flag::ACK_REQUEST, 0x53AB, 3, &[1, 2, 0, 0]),
            hex("08 1c 53 ab 00 00 00 00 00 00 00 03 00 10 00 00 54 6c 49 6e 00 04 01 02 00 00 00 00")
        );
        assert_eq!(
            tlin_packet(
                flag::RETRANSMIT | flag::ACK | flag::ACK_REQUEST,
                0x53AB,
                1,
                &[3, 0, 0, 0]
            ),
            hex("a8 1c 53 ab 00 00 00 00 00 00 00 01 00 10 00 00 54 6c 49 6e 00 04 03 00 00 00 00 00")
        );
    }

    #[test]
    fn tlin_20_matches_spec() {
        // 명세 §4의 설명은 "입력4=PVW, 입력5=PGM"이지만 바이트는 인덱스 4·5(입력 5·6)다.
        // 스크립트로 만든 바이트를 기준으로 삼는다(docs/engine-notes.md에 기록).
        let mut flags = [0u8; 20];
        flags[4] = 2;
        flags[5] = 1;
        assert_eq!(
            tlin_packet(flag::ACK_REQUEST, 0x53AB, 3, &flags),
            hex(
                "08 2c 53 ab 00 00 00 00 00 00 00 03 00 20 00 00 54 6c 49 6e 00 14 \
                 00 00 00 00 02 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00"
            )
        );
    }

    #[test]
    fn tlin_40_is_64_bytes() {
        let pkt = tlin_packet(flag::ACK_REQUEST, 1, 1, &[0u8; 40]);
        assert_eq!(pkt.len(), 64);
        let header = Header::parse(&pkt).unwrap();
        assert_eq!(header.length, 64);
        assert_eq!(u16::from_be_bytes([pkt[12], pkt[13]]), 52);
    }

    #[test]
    fn header_roundtrip_and_flags() {
        let raw = hex(
            "a8 1c 53 ab 00 07 00 09 01 02 7f ff 00 10 00 00 54 6c 49 6e 00 04 03 00 00 00 00 00",
        );
        let header = Header::parse(&raw).unwrap();
        assert!(header.has(flag::ACK));
        assert!(header.has(flag::RETRANSMIT));
        assert!(header.has(flag::ACK_REQUEST));
        assert!(!header.has(flag::HELLO));
        assert_eq!(header.session, 0x53AB);
        assert_eq!(header.acked_id, 7);
        assert_eq!(header.retransmit_from, 9);
        assert_eq!(header.unknown, 0x0102);
        assert_eq!(header.packet_id, 0x7FFF);
        assert_eq!(header.encode().to_vec(), raw[..12].to_vec());
    }

    #[test]
    fn length_uses_all_eleven_bits() {
        // 펌웨어 서버는 상위 3비트를 놓치지만(§3.5) 우리는 11비트를 모두 쓴다.
        let payload = vec![0u8; 1000];
        let pkt = packet(flag::ACK_REQUEST, 0x8001, 4, &payload).unwrap();
        assert_eq!(pkt.len(), 1012);
        assert_eq!(pkt[0], 0x08 | 0x03);
        assert_eq!(pkt[1], 0xF4);
        assert_eq!(Header::parse(&pkt).unwrap().length, 1012);
        assert!(packet(flag::ACK_REQUEST, 1, 1, &vec![0u8; 2036]).is_none());
    }

    #[test]
    fn rejects_bad_datagrams() {
        assert_eq!(Header::parse(&[0x10, 0x14]), Err(PacketError::TooShort(2)));
        let mut raw = hello_request().to_vec();
        raw.push(0);
        assert_eq!(
            Header::parse(&raw),
            Err(PacketError::LengthMismatch {
                header: 20,
                actual: 21
            })
        );
        assert!(Header::parse(&[]).is_err());
    }

    #[test]
    fn packet_id_wraps() {
        assert_eq!(next_server_id(0), 1);
        assert_eq!(next_server_id(1), 2);
        assert_eq!(next_server_id(32766), 32767);
        assert_eq!(next_server_id(32767), 1);
        assert_eq!(next_client_seen_id(32767), 0);
        assert_eq!(next_client_seen_id(0), 1);
    }

    #[test]
    fn id_distance_handles_wrap() {
        assert_eq!(id_ahead_by(5, 5), 0);
        assert_eq!(id_ahead_by(5, 6), 1);
        assert_eq!(id_ahead_by(32767, 0), 1);
        assert_eq!(id_ahead_by(32766, 1), 3);
        assert!(id_ahead_by(6, 5) >= 0x4000);
        assert!(id_ahead_by(0, 32767) >= 0x4000);
    }
}
