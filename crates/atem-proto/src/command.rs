//! 페이로드 안의 명령 프레임 (§1.3, §5.2).

use crate::tally;

/// 명령 프레임 헤더 길이(길이 2 + 불명 2 + 이름 4).
const CMD_HEADER: usize = 8;

/// 명령 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command<'a> {
    /// 4글자 이름.
    pub name: [u8; 4],
    /// 본문(패딩 포함).
    pub body: &'a [u8],
}

/// 페이로드(헤더 12바이트 뒤)를 명령 단위로 돈다.
///
/// 길이가 8 미만이거나 남은 바이트보다 크면 거기서 멈춘다(나머지는 버린다).
pub fn commands(payload: &[u8]) -> CommandIter<'_> {
    CommandIter { rest: payload }
}

/// [`commands`]가 돌려주는 반복자.
#[derive(Debug, Clone)]
pub struct CommandIter<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for CommandIter<'a> {
    type Item = Command<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.len() < CMD_HEADER {
            self.rest = &[];
            return None;
        }
        let len = usize::from(u16::from_be_bytes([self.rest[0], self.rest[1]]));
        if len < CMD_HEADER || len > self.rest.len() {
            self.rest = &[];
            return None;
        }
        let (frame, rest) = self.rest.split_at(len);
        self.rest = rest;
        let mut name = [0u8; 4];
        name.copy_from_slice(&frame[4..8]);
        Some(Command {
            name,
            body: &frame[CMD_HEADER..],
        })
    }
}

/// 명령 프레임을 만든다. 실 ATEM처럼 4의 배수로 0 패딩한다.
pub fn encode_command(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let len = (CMD_HEADER + body.len() + 3) & !3;
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(name);
    out.extend_from_slice(body);
    out.resize(len, 0);
    out
}

/// `TlIn` 명령. 본문 = 개수(u16) + 항목당 1바이트 플래그.
pub fn cmd_tally_by_index(flags: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(2 + flags.len());
    body.extend_from_slice(&(flags.len() as u16).to_be_bytes());
    body.extend(flags.iter().map(|f| f & tally::MASK));
    encode_command(b"TlIn", &body)
}

/// `TlIn` 본문에서 플래그 배열을 꺼낸다. 개수가 본문보다 크면 `None`.
pub fn parse_tally_by_index(body: &[u8]) -> Option<&[u8]> {
    if body.len() < 2 {
        return None;
    }
    let count = usize::from(u16::from_be_bytes([body[0], body[1]]));
    body.get(2..2 + count)
}

/// `PrgI`/`PrvI` 본문의 앞 4바이트.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceInput {
    /// M/E 인덱스(0 = M/E 1).
    pub me: u8,
    /// source id.
    pub source: u16,
}

/// `PrgI`/`PrvI` 본문 해석.
pub fn parse_source_input(body: &[u8]) -> Option<SourceInput> {
    if body.len() < 4 {
        return None;
    }
    Some(SourceInput {
        me: body[0],
        source: u16::from_be_bytes([body[2], body[3]]),
    })
}

/// `PrgI` 명령(총 12바이트).
pub fn cmd_program_input(me: u8, source: u16) -> Vec<u8> {
    let s = source.to_be_bytes();
    encode_command(b"PrgI", &[me, 0, s[0], s[1]])
}

/// `PrvI` 명령(총 16바이트, 뒤 4바이트는 의미 미확인이라 0).
pub fn cmd_preview_input(me: u8, source: u16) -> Vec<u8> {
    let s = source.to_be_bytes();
    encode_command(b"PrvI", &[me, 0, s[0], s[1], 0, 0, 0, 0])
}

/// `_pin` 해석 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductId {
    /// 제품명.
    pub name: String,
    /// 모델 코드(본문 40번째 바이트). 없으면 `None`.
    pub model: Option<u8>,
}

/// `_pin` 본문 해석. 이름은 최대 40바이트, 널에서 끊는다.
pub fn parse_product_id(body: &[u8]) -> Option<ProductId> {
    if body.is_empty() {
        return None;
    }
    let field = &body[..body.len().min(40)];
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    let name = String::from_utf8_lossy(&field[..end]).trim().to_string();
    Some(ProductId {
        name,
        model: body.get(40).copied(),
    })
}

/// `_pin` 명령. 이름은 39바이트까지만 넣는다.
pub fn cmd_product_id(name: &str, model: u8) -> Vec<u8> {
    let mut body = [0u8; 44];
    let bytes = name.as_bytes();
    let n = bytes.len().min(39);
    body[..n].copy_from_slice(&bytes[..n]);
    body[40] = model;
    encode_command(b"_pin", &body)
}

/// `_top` 해석 결과(앞부분만).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Topology {
    /// M/E 수.
    pub me_count: u8,
    /// 소스 수(외부 입력 수가 아니다, §5.3-1).
    pub source_count: u8,
}

/// `_top` 본문 해석.
pub fn parse_topology(body: &[u8]) -> Option<Topology> {
    if body.len() < 2 {
        return None;
    }
    Some(Topology {
        me_count: body[0],
        source_count: body[1],
    })
}

/// `_top` 명령(본문 28바이트, 앞 두 바이트만 채움).
pub fn cmd_topology(me_count: u8, source_count: u8) -> Vec<u8> {
    let mut body = [0u8; 28];
    body[0] = me_count;
    body[1] = source_count;
    encode_command(b"_top", &body)
}

/// `_ver` 본문 해석. (major, minor).
pub fn parse_version(body: &[u8]) -> Option<(u16, u16)> {
    if body.len() < 4 {
        return None;
    }
    Some((
        u16::from_be_bytes([body[0], body[1]]),
        u16::from_be_bytes([body[2], body[3]]),
    ))
}

/// `_ver` 명령(총 12바이트).
pub fn cmd_version(major: u16, minor: u16) -> Vec<u8> {
    let a = major.to_be_bytes();
    let b = minor.to_be_bytes();
    encode_command(b"_ver", &[a[0], a[1], b[0], b[1]])
}

/// `InCm` 명령(총 12바이트).
pub fn cmd_init_complete() -> Vec<u8> {
    encode_command(b"InCm", &[1, 0, 0, 0])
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
    fn tlin_command_layout() {
        assert_eq!(
            cmd_tally_by_index(&[3, 0, 0, 0]),
            hex("00 10 00 00 54 6c 49 6e 00 04 03 00 00 00 00 00")
        );
        // 길이 규칙: ceil4(10 + N)
        for (n, len) in [(4usize, 16usize), (8, 20), (20, 32), (40, 52)] {
            assert_eq!(cmd_tally_by_index(&vec![0u8; n]).len(), len);
        }
    }

    #[test]
    fn tlin_flags_are_masked() {
        let cmd = cmd_tally_by_index(&[0xFF, 0x05]);
        assert_eq!(&cmd[10..12], &[3, 1]);
    }

    #[test]
    fn parses_real_atem_prgi() {
        // 실 덤프 예: 00 0c .. .. 50 72 67 49 00 00 00 06 (§5.2)
        let raw = hex("00 0c ff 01 50 72 67 49 00 00 00 06");
        let cmd = commands(&raw).next().unwrap();
        assert_eq!(&cmd.name, b"PrgI");
        assert_eq!(
            parse_source_input(cmd.body),
            Some(SourceInput { me: 0, source: 6 })
        );
    }

    #[test]
    fn parses_padded_and_unpadded_tlin() {
        // 4배수 패딩(실 ATEM)과 펌웨어식 무패딩(§4) 둘 다 읽는다.
        let padded = hex("00 10 00 47 54 6c 49 6e 00 04 03 00 00 00 ff ff");
        let cmd = commands(&padded).next().unwrap();
        assert_eq!(parse_tally_by_index(cmd.body), Some(&[3u8, 0, 0, 0][..]));

        let unpadded = hex("00 0e 00 00 54 6c 49 6e 00 04 03 00 00 00");
        let cmd = commands(&unpadded).next().unwrap();
        assert_eq!(parse_tally_by_index(cmd.body), Some(&[3u8, 0, 0, 0][..]));
    }

    #[test]
    fn tlin_count_larger_than_body_is_rejected() {
        assert_eq!(parse_tally_by_index(&[0, 9, 1, 2]), None);
        assert_eq!(parse_tally_by_index(&[0]), None);
        assert_eq!(parse_tally_by_index(&[0, 0]), Some(&[][..]));
    }

    #[test]
    fn iterates_multiple_commands_and_skips_unknown() {
        let mut payload = Vec::new();
        payload.extend(cmd_version(2, 30));
        payload.extend(encode_command(b"Zzzz", &[1, 2, 3]));
        payload.extend(cmd_program_input(1, 3010));
        payload.extend(cmd_preview_input(0, 5));
        payload.extend(cmd_init_complete());
        let names: Vec<[u8; 4]> = commands(&payload).map(|c| c.name).collect();
        assert_eq!(
            names,
            vec![*b"_ver", *b"Zzzz", *b"PrgI", *b"PrvI", *b"InCm"]
        );
        let prg = commands(&payload).nth(2).unwrap();
        assert_eq!(
            parse_source_input(prg.body),
            Some(SourceInput {
                me: 1,
                source: 3010
            })
        );
        assert_eq!(cmd_program_input(0, 1).len(), 12);
        assert_eq!(cmd_preview_input(0, 1).len(), 16);
        assert_eq!(cmd_init_complete().len(), 12);
    }

    #[test]
    fn stops_on_broken_lengths() {
        // 길이 < 8
        assert_eq!(commands(&hex("00 04 00 00 54 6c 49 6e")).count(), 0);
        // 길이가 남은 바이트보다 큼
        assert_eq!(commands(&hex("00 40 00 00 54 6c 49 6e 00 00")).count(), 0);
        // 꼬리 쓰레기
        let mut payload = cmd_version(2, 30);
        payload.extend_from_slice(&[1, 2, 3]);
        assert_eq!(commands(&payload).count(), 1);
        assert_eq!(commands(&[]).count(), 0);
    }

    #[test]
    fn product_id_roundtrip() {
        let cmd = cmd_product_id("ATEM Television Studio HD8 ISO", 0x1c);
        let parsed = commands(&cmd).next().unwrap();
        assert_eq!(&parsed.name, b"_pin");
        assert_eq!(
            parse_product_id(parsed.body),
            Some(ProductId {
                name: "ATEM Television Studio HD8 ISO".to_string(),
                model: Some(0x1c)
            })
        );
        // 짧은 본문도 견딘다.
        assert_eq!(
            parse_product_id(b"ATEM Mini"),
            Some(ProductId {
                name: "ATEM Mini".to_string(),
                model: None
            })
        );
        assert_eq!(parse_product_id(&[]), None);
    }

    #[test]
    fn topology_and_version_roundtrip() {
        let top = cmd_topology(2, 57);
        let parsed = commands(&top).next().unwrap();
        assert_eq!(
            parse_topology(parsed.body),
            Some(Topology {
                me_count: 2,
                source_count: 57
            })
        );
        // 실 덤프 예: 00 02 00 1d = 2.29
        assert_eq!(parse_version(&[0, 2, 0, 0x1d]), Some((2, 29)));
        assert_eq!(parse_version(&[0, 2]), None);
        assert_eq!(cmd_version(2, 29).len(), 12);
    }
}
