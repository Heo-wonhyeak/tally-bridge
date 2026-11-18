//! 주소 확인: 어떤 IPv4 주소를 지금 누가 쓰고 있는지 알아본다.
//!
//! 탈리에 고정 IP를 써 넣기 전에, 그 주소를 다른 기기가 이미 쓰고 있지 않은지 확인하는 데 쓴다.
//!
//! # 방법
//!
//! OS에 들어 있는 `ping`과 `arp` 명령을 실행해 결과를 읽는다.
//!
//! 1. `ping`으로 ICMP 에코를 한 번 보낸다. 응답이 오면 그 주소를 쓰는 기기가 켜져 있는 것이다.
//! 2. `arp`로 그 주소의 기기 번호(MAC)를 읽는다. 응답한 기기가 무엇인지 알려 주는 데 쓴다.
//!    핑 응답이 없는데 ARP 기록만 있으면 "기록만 있음"으로 따로 알린다.
//!
//! 직접 ICMP 소켓을 열지 않고 명령을 쓰는 이유:
//! - 이 작업 공간은 `unsafe` 코드를 금지한다. 윈도우에서 관리자 권한 없이 핑을 보내려면
//!   `IcmpSendEcho` 계열 Win32 API를 불러야 하는데, 이는 `unsafe` FFI다. 윈도우의 raw ICMP
//!   소켓은 관리자 권한이 필요하다. `ping.exe`는 그 API를 대신 불러 주며 권한이 필요 없다.
//! - 맥은 권한 없이 `SOCK_DGRAM` ICMP 소켓을 열 수 있지만, ARP 표를 읽는 데는 어차피
//!   `arp` 명령(또는 `unsafe` sysctl)이 필요하다. 두 OS에서 같은 길을 쓰는 편이 시험하기 쉽다.
//!
//! # 한계
//!
//! - **꺼져 있는 기기, 핑에 응답하지 않게 막아 둔 기기는 찾지 못한다.** 그래서 "비어 있음"은
//!   "지금 응답하는 기기가 없음"일 뿐이다. 탈리 주소는 공유기의 자동 할당(DHCP) 범위 밖으로
//!   정해야 한다.
//! - **같은 네트워크(같은 서브넷)의 주소만 뜻이 있다.** 다른 네트워크의 주소는 핑이 닿더라도
//!   ARP로 기기를 알 수 없고, 닿지 않으면 아무것도 알 수 없다.
//! - ARP 기록은 기기가 떠난 뒤에도 한동안(맥 기본 20분) 남는다. 그래서 ARP 기록만으로는
//!   "사용 중"이라고 판정하지 않는다([`Presence::ArpOnly`]).
//! - 명령 출력의 글자(언어)에 기대지 않으려고 숫자와 `TTL=`만 본다. 윈도우 `ping`은 "대상
//!   호스트에 연결할 수 없습니다" 응답에도 종료 코드 0을 줄 수 있어 `TTL=`이 있는지로 판정한다.
//! - 주소 하나에 프로세스를 두 번 띄운다(수십 ms + 응답 대기). 중계 경로와는 다른 태스크다.
//! - **명령을 실행하지 못했거나(없음·권한), 제한 시간 안에 끝나지 않았거나, 오류 종료 코드로
//!   끝나면 [`Presence::Unknown`]이다.** "응답 없음(비어 있음)"으로 바꾸지 않는다. 확인하지 못한
//!   주소를 점검한 것으로 저장하거나 보내기를 허락하면 안 되기 때문이다.

use std::future::Future;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

/// 주소 하나를 확인한 결과.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "presence", rename_all = "snake_case")]
pub enum Presence {
    /// 핑에 응답이 없고 ARP 기록도 없다. 지금 응답하는 기기가 없다(꺼진 기기는 알 수 없다).
    Free,
    /// 핑에 응답했다. 이 주소를 쓰는 기기가 켜져 있다.
    Replied {
        /// 응답한 기기의 기기 번호(MAC). 같은 네트워크가 아니면 알 수 없다.
        mac: Option<String>,
    },
    /// 핑에는 응답하지 않지만 ARP 기록이 있다. 핑을 막아 둔 기기이거나, 조금 전에 떠난 기기의
    /// 기록이 남은 것이다.
    ArpOnly {
        /// 기록에 있는 기기 번호(MAC).
        mac: String,
    },
    /// 확인하지 못했다(`ping`·`arp`를 실행하지 못함, 시간 초과, 오류 종료). 비어 있다는 뜻이 아니다.
    Unknown {
        /// 사용자에게 보여 줄 이유.
        reason: String,
    },
}

impl Presence {
    /// 핑에 응답했는지(= 지금 이 주소를 쓰는 기기가 확실히 있는지).
    pub fn replied(&self) -> bool {
        matches!(self, Presence::Replied { .. })
    }

    /// 확인하지 못했으면 그 이유.
    pub fn unknown_reason(&self) -> Option<&str> {
        match self {
            Presence::Unknown { reason } => Some(reason),
            _ => None,
        }
    }

    /// 알아낸 기기 번호(MAC).
    pub fn mac(&self) -> Option<&str> {
        match self {
            Presence::Free | Presence::Unknown { .. } => None,
            Presence::Replied { mac } => mac.as_deref(),
            Presence::ArpOnly { mac } => Some(mac),
        }
    }
}

/// 주소 하나를 확인하는 함수. 기본은 [`system_checker`](실제 `ping`·`arp`)이고, 시뮬레이터·시험에서는
/// 정해 둔 답을 돌려주는 함수로 바꿔 끼운다(실제 장비로 핑을 보내지 않게).
pub type AddressChecker =
    Arc<dyn Fn(Ipv4Addr) -> Pin<Box<dyn Future<Output = Presence> + Send>> + Send + Sync>;

/// 실제 `ping`·`arp`로 확인하는 함수.
pub fn system_checker() -> AddressChecker {
    Arc::new(|ip| Box::pin(check_address(ip, DEFAULT_PING_TIMEOUT)))
}

/// 핑 응답을 기다리는 기본 시간.
pub const DEFAULT_PING_TIMEOUT: Duration = Duration::from_millis(1000);
/// 명령 하나가 끝나기를 기다리는 여유(응답 대기 시간에 더한다).
const COMMAND_GRACE: Duration = Duration::from_millis(1500);

/// `ping` 명령과 인자.
fn ping_command(ip: Ipv4Addr, timeout: Duration) -> Command {
    let ms = timeout.as_millis().clamp(100, 10_000);
    let mut command;
    if cfg!(target_os = "windows") {
        command = Command::new("ping");
        command.args(["-n", "1", "-w", &ms.to_string()]);
    } else if cfg!(target_os = "macos") {
        // 맥의 -W 는 ms 단위다.
        command = Command::new("/sbin/ping");
        command.args(["-n", "-c", "1", "-W", &ms.to_string()]);
    } else {
        // 리눅스의 -W 는 초 단위다.
        command = Command::new("ping");
        command.args(["-n", "-c", "1", "-W", &ms.div_ceil(1000).max(1).to_string()]);
    }
    command.arg(ip.to_string());
    command
}

/// `arp` 명령과 인자.
///
/// 윈도우는 표 전체(`arp -a`)를 읽는다. 주소 하나만 물으면 항목이 없을 때 오류 종료와 구분할 수 없는
/// 안내 문구(언어마다 다름)만 나오기 때문이다. 표 전체는 보통 게이트웨이 항목이 있어 정상 종료(0)한다.
fn arp_command(ip: Ipv4Addr) -> Command {
    let mut command;
    if cfg!(target_os = "windows") {
        command = Command::new("arp");
        command.arg("-a");
        return command;
    } else if cfg!(target_os = "macos") {
        command = Command::new("/usr/sbin/arp");
        command.arg("-n");
    } else {
        command = Command::new("arp");
        command.arg("-n");
    }
    command.arg(ip.to_string());
    command
}

/// `arp` 결과를 판정한다. `Ok(Some(mac))` 기록 있음, `Ok(None)` 정상적인 "항목 없음",
/// `Err(이유)` 확인하지 못함.
///
/// - 종료 코드가 없으면(신호로 끝남) 확인하지 못함.
/// - 0이면 출력에서 이 주소의 기기 번호를 찾는다(없으면 항목 없음).
/// - 맥·리눅스는 항목이 없으면 1로 끝나며 `<주소> (<주소>) -- no entry`를 찍는다. 이 줄이 있을 때만
///   "항목 없음"이고, 그 밖의 1(잘못된 주소 등)이나 다른 코드는 확인하지 못함.
/// - 윈도우(`arp -a` 표 전체)는 0이 아니면 확인하지 못함.
pub fn arp_outcome(
    code: Option<i32>,
    stdout: &str,
    ip: Ipv4Addr,
    flavor: PingFlavor,
) -> Result<Option<String>, String> {
    let Some(code) = code else {
        return Err("'arp' 명령이 비정상적으로 끝났습니다(신호로 종료)".into());
    };
    if code == 0 {
        return Ok(parse_arp_mac(stdout, ip));
    }
    let no_entry = flavor != PingFlavor::Windows
        && code == 1
        && stdout.lines().any(|line| {
            line.contains("-- no entry")
                && line
                    .split(|c: char| !(c.is_ascii_digit() || c == '.'))
                    .any(|token| token == ip.to_string())
        });
    if no_entry {
        Ok(None)
    } else {
        Err(format!("'arp' 명령이 오류로 끝났습니다(종료 코드 {code})"))
    }
}

/// 명령을 실행해 (종료 코드, 표준 출력)을 돌려준다. 실행하지 못했거나 시간이 넘으면 그 이유.
async fn run(mut command: Command, limit: Duration) -> Result<(Option<i32>, String), String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        // 콘솔 창이 깜빡이지 않게 한다(CREATE_NO_WINDOW).
        command.creation_flags(0x0800_0000);
    }
    let program = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    let output = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| format!("'{program}' 명령이 제한 시간 안에 끝나지 않았습니다"))?
        .map_err(|e| format!("'{program}' 명령을 실행하지 못했습니다({e})"))?;
    Ok((
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    ))
}

/// 어느 OS의 `ping` 출력인지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PingFlavor {
    /// 윈도우 `ping.exe`.
    Windows,
    /// 맥 `/sbin/ping`.
    Macos,
    /// 리눅스 iputils `ping`.
    Linux,
}

impl PingFlavor {
    /// 이 PC의 것.
    pub fn current() -> PingFlavor {
        if cfg!(target_os = "windows") {
            PingFlavor::Windows
        } else if cfg!(target_os = "macos") {
            PingFlavor::Macos
        } else {
            PingFlavor::Linux
        }
    }
}

/// 핑 한 번의 판정.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PingOutcome {
    /// 응답이 왔다.
    Replied,
    /// 보냈지만 응답이 없었다.
    NoReply,
    /// 명령이 오류로 끝났다(잘못된 주소·권한·네트워크 없음 등). 응답 여부를 알 수 없다.
    Failed,
}

/// 핑 명령의 종료 코드와 출력을 판정한다.
///
/// - 맥: 0 응답, 2 응답 없음, 그 밖(64 사용법, 68 주소 모름, 77 권한 등)은 실패.
/// - 리눅스: 0 응답, 1 응답 없음, 그 밖(2 오류)은 실패.
/// - 윈도우: 종료 코드만으로는 알 수 없어 `TTL=`이 있으면 응답, 없고 종료 코드가 0·1이면
///   응답 없음("대상 호스트에 연결할 수 없습니다"도 0일 수 있다), 그 밖은 실패.
/// - 종료 코드가 없으면(신호로 끝남) 실패.
pub fn ping_outcome(code: Option<i32>, stdout: &str, flavor: PingFlavor) -> PingOutcome {
    let Some(code) = code else {
        return PingOutcome::Failed;
    };
    match flavor {
        PingFlavor::Windows => {
            if ping_replied(code == 0, stdout, true) {
                PingOutcome::Replied
            } else if code == 0 || code == 1 {
                PingOutcome::NoReply
            } else {
                PingOutcome::Failed
            }
        }
        PingFlavor::Macos => match code {
            0 => PingOutcome::Replied,
            2 => PingOutcome::NoReply,
            _ => PingOutcome::Failed,
        },
        PingFlavor::Linux => match code {
            0 => PingOutcome::Replied,
            1 => PingOutcome::NoReply,
            _ => PingOutcome::Failed,
        },
    }
}

/// 핑 결과를 해석한다. 윈도우는 종료 코드만으로는 알 수 없어 `TTL=`을 찾는다.
pub fn ping_replied(success: bool, stdout: &str, windows: bool) -> bool {
    if windows {
        stdout.to_ascii_uppercase().contains("TTL=")
    } else {
        success
    }
}

/// `arp` 출력에서 이 주소의 기기 번호(MAC)를 꺼낸다. 없거나 미완성(incomplete)이면 `None`.
///
/// 맥: `? (192.168.0.5) at a4:83:e7:2c:10:9f on en0 ifscope [ethernet]`
/// 윈도우: `  192.168.0.5           a4-83-e7-2c-10-9f     dynamic`
///
/// 돌려주는 값은 `aa:bb:cc:dd:ee:ff` 꼴(소문자, 두 자리씩)로 맞춘다.
pub fn parse_arp_mac(output: &str, ip: Ipv4Addr) -> Option<String> {
    let needle = ip.to_string();
    for line in output.lines() {
        // 주소가 다른 주소의 일부로 들어 있는 줄(예: 10.0.0.1 과 10.0.0.12)은 건너뛴다.
        let mentions = line
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .any(|token| token == needle);
        if !mentions {
            continue;
        }
        for token in line.split_whitespace() {
            if let Some(mac) = normalize_mac(token) {
                return Some(mac);
            }
        }
    }
    None
}

/// `a4:83:e7:2c:10:9f`, `0:1c:42:0:0:8`, `A4-83-E7-2C-10-9F`를 표준 꼴로 바꾼다.
/// 방송 주소(`ff:ff:ff:ff:ff:ff`)와 0으로만 된 주소는 기기가 아니므로 버린다.
fn normalize_mac(token: &str) -> Option<String> {
    let separator = if token.contains(':') { ':' } else { '-' };
    let parts: Vec<&str> = token.split(separator).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut bytes = [0u8; 6];
    for (byte, part) in bytes.iter_mut().zip(&parts) {
        if part.is_empty() || part.len() > 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    if bytes == [0xff; 6] || bytes == [0; 6] {
        return None;
    }
    Some(
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// 주소 하나를 확인한다: 핑 한 번 → ARP 기록 읽기.
///
/// `ping`·`arp`를 실행하지 못했거나 시간이 넘었거나 핑이 오류로 끝나면 [`Presence::Unknown`]이다
/// (비어 있음으로 판정하지 않는다). 핑이 응답했으면 `arp`가 실패해도 "응답함(기기 번호 모름)"이다.
pub async fn check_address(ip: Ipv4Addr, timeout: Duration) -> Presence {
    let ping = match run(ping_command(ip, timeout), timeout + COMMAND_GRACE).await {
        Ok((code, stdout)) => ping_outcome(code, &stdout, PingFlavor::current()),
        Err(reason) => return Presence::Unknown { reason },
    };
    if ping == PingOutcome::Failed {
        return Presence::Unknown {
            reason: "핑 명령이 오류로 끝났습니다(이 PC의 네트워크 연결이나 권한을 확인하세요)"
                .into(),
        };
    }
    let mac = run(arp_command(ip), COMMAND_GRACE)
        .await
        .and_then(|(code, stdout)| arp_outcome(code, &stdout, ip, PingFlavor::current()));
    combine(ping, mac)
}

/// 핑 판정과 ARP 판정을 합친다(핑이 `Failed`면 부르기 전에 `Unknown`이 된다).
fn combine(ping: PingOutcome, mac: Result<Option<String>, String>) -> Presence {
    match (ping, mac) {
        (PingOutcome::Replied, mac) => Presence::Replied {
            mac: mac.ok().flatten(),
        },
        (_, Ok(Some(mac))) => Presence::ArpOnly { mac },
        (_, Ok(None)) => Presence::Free,
        // 핑 응답이 없는데 ARP 기록을 읽지 못했다: 핑을 막은 기기인지 알 수 없다.
        (_, Err(reason)) => Presence::Unknown { reason },
    }
}

/// `ping` 명령을 실행할 수 있는지(루프백에 한 번 보내 본다). 못 쓰면 주소 확인 결과를 믿을 수 없다.
pub async fn tools_available() -> bool {
    check_address(Ipv4Addr::LOCALHOST, Duration::from_millis(500))
        .await
        .replied()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    #[test]
    fn parses_macos_arp_output() {
        let out = "? (192.168.219.1) at a4:83:e7:2c:10:9f on en1 ifscope [ethernet]\n";
        assert_eq!(
            parse_arp_mac(out, ip("192.168.219.1")).as_deref(),
            Some("a4:83:e7:2c:10:9f")
        );
        // 맥은 앞자리 0을 뺀다.
        let short = "? (10.0.0.8) at 0:1c:42:0:0:8 on en0 ifscope [ethernet]\n";
        assert_eq!(
            parse_arp_mac(short, ip("10.0.0.8")).as_deref(),
            Some("00:1c:42:00:00:08")
        );
        // 미완성 기록과 "없음"은 기기가 아니다.
        let incomplete = "? (192.168.219.77) at (incomplete) on en1 ifscope [ethernet]\n";
        assert_eq!(parse_arp_mac(incomplete, ip("192.168.219.77")), None);
        assert_eq!(
            parse_arp_mac(
                "192.168.219.78 (192.168.219.78) -- no entry\n",
                ip("192.168.219.78")
            ),
            None
        );
    }

    #[test]
    fn parses_windows_arp_output() {
        let out = "\r\nInterface: 192.168.0.34 --- 0x7\r\n  Internet Address      Physical Address      Type\r\n  192.168.0.5           A4-83-E7-2C-10-9F     dynamic\r\n  192.168.0.255         ff-ff-ff-ff-ff-ff     static\r\n";
        assert_eq!(
            parse_arp_mac(out, ip("192.168.0.5")).as_deref(),
            Some("a4:83:e7:2c:10:9f")
        );
        // 방송 주소는 기기가 아니다.
        assert_eq!(parse_arp_mac(out, ip("192.168.0.255")), None);
        assert_eq!(
            parse_arp_mac("No ARP Entries Found.\r\n", ip("192.168.0.9")),
            None
        );
    }

    #[test]
    fn arp_lookup_matches_the_whole_address_only() {
        // 192.168.0.5 를 찾는데 192.168.0.51 의 줄을 집으면 안 된다.
        let out = "  192.168.0.51          11-22-33-44-55-66     dynamic\n";
        assert_eq!(parse_arp_mac(out, ip("192.168.0.5")), None);
        assert_eq!(
            parse_arp_mac(out, ip("192.168.0.51")).as_deref(),
            Some("11:22:33:44:55:66")
        );
    }

    #[test]
    fn ping_result_rules() {
        // 유닉스: 종료 코드.
        assert!(ping_replied(true, "", false));
        assert!(!ping_replied(
            false,
            "1 packets transmitted, 0 packets received",
            false
        ));
        // 윈도우: 종료 코드가 0이어도 TTL= 이 없으면 응답이 아니다.
        assert!(ping_replied(
            true,
            "Reply from 192.168.0.5: bytes=32 time=1ms TTL=64",
            true
        ));
        assert!(ping_replied(
            true,
            "192.168.0.5의 응답: 바이트=32 시간=1ms TTL=64",
            true
        ));
        assert!(!ping_replied(
            true,
            "Reply from 192.168.0.34: Destination host unreachable.",
            true
        ));
        assert!(!ping_replied(false, "Request timed out.", true));
    }

    #[test]
    fn ping_exit_codes_separate_no_reply_from_failure() {
        use PingFlavor::*;
        assert_eq!(ping_outcome(Some(0), "", Macos), PingOutcome::Replied);
        assert_eq!(ping_outcome(Some(2), "", Macos), PingOutcome::NoReply);
        assert_eq!(ping_outcome(Some(68), "", Macos), PingOutcome::Failed);
        assert_eq!(ping_outcome(Some(64), "", Macos), PingOutcome::Failed);
        assert_eq!(ping_outcome(None, "", Macos), PingOutcome::Failed);
        assert_eq!(ping_outcome(Some(1), "", Linux), PingOutcome::NoReply);
        assert_eq!(ping_outcome(Some(2), "", Linux), PingOutcome::Failed);
        assert_eq!(
            ping_outcome(
                Some(0),
                "Reply from 192.168.0.34: bytes=32 time<1ms TTL=128",
                Windows
            ),
            PingOutcome::Replied
        );
        assert_eq!(
            ping_outcome(Some(0), "Destination host unreachable.", Windows),
            PingOutcome::NoReply
        );
        assert_eq!(
            ping_outcome(Some(1), "Request timed out.", Windows),
            PingOutcome::NoReply
        );
        assert_eq!(ping_outcome(Some(2), "", Windows), PingOutcome::Failed);
    }

    #[test]
    fn arp_failure_after_no_ping_reply_is_unknown_not_free() {
        let failed = arp_outcome(Some(1), "", ip("192.168.0.9"), PingFlavor::Macos);
        assert!(matches!(
            combine(PingOutcome::NoReply, failed),
            Presence::Unknown { .. }
        ));
        let signal = arp_outcome(None, "", ip("192.168.0.9"), PingFlavor::Macos);
        assert!(matches!(
            combine(PingOutcome::NoReply, signal),
            Presence::Unknown { .. }
        ));
        assert_eq!(combine(PingOutcome::NoReply, Ok(None)), Presence::Free);
        // 핑이 응답했으면 ARP를 못 읽어도 "응답함(기기 번호 모름)".
        assert_eq!(
            combine(PingOutcome::Replied, Err("x".into())),
            Presence::Replied { mac: None }
        );
    }

    #[test]
    fn arp_separates_no_entry_from_errors() {
        use PingFlavor::*;
        let target = ip("192.168.219.199");
        // 맥에서 확인한 실제 출력: 항목 없음은 1 + "-- no entry".
        let no_entry = "192.168.219.199 (192.168.219.199) -- no entry\n";
        assert_eq!(arp_outcome(Some(1), no_entry, target, Macos), Ok(None));
        assert_eq!(arp_outcome(Some(1), no_entry, target, Linux), Ok(None));
        // 다른 주소의 "no entry"나, 출력 없는 1(잘못된 주소 등)은 확인하지 못함.
        let other = "192.168.219.19 (192.168.219.19) -- no entry\n";
        assert!(arp_outcome(Some(1), other, target, Macos).is_err());
        assert!(arp_outcome(Some(1), "", target, Macos).is_err());
        assert!(arp_outcome(Some(2), no_entry, target, Macos).is_err());
        // 신호로 끝남(code=None)은 출력과 관계없이 확인하지 못함.
        assert!(arp_outcome(None, no_entry, target, Macos)
            .unwrap_err()
            .contains("비정상"));
        assert!(arp_outcome(None, "", target, Windows).is_err());
        // 정상 종료: 기록이 있으면 기기 번호, 없으면 항목 없음.
        let found = "? (192.168.219.199) at a4:83:e7:2c:10:9f on en1 ifscope [ethernet]\n";
        assert_eq!(
            arp_outcome(Some(0), found, target, Macos),
            Ok(Some("a4:83:e7:2c:10:9f".to_string()))
        );
        let table =
            "Interface: 192.168.219.10 --- 0x5\n  192.168.219.1   e4-7c-1a-08-21-7a   dynamic\n";
        assert_eq!(arp_outcome(Some(0), table, target, Windows), Ok(None));
        // 윈도우는 0이 아니면 문구와 관계없이 확인하지 못함.
        assert!(arp_outcome(Some(1), "No ARP Entries Found.", target, Windows).is_err());
    }

    #[tokio::test]
    async fn command_that_cannot_run_is_unknown_not_free() {
        let result = run(
            Command::new("/nonexistent/tallybridge-no-such-ping"),
            Duration::from_secs(2),
        )
        .await;
        assert!(result.unwrap_err().contains("실행하지 못했습니다"));
        let unknown = Presence::Unknown { reason: "x".into() };
        assert!(!unknown.replied());
        assert_eq!(unknown.mac(), None);
        assert_eq!(unknown.unknown_reason(), Some("x"));
        assert_eq!(
            serde_json::to_value(&unknown).unwrap()["presence"],
            "unknown"
        );
    }

    #[test]
    fn presence_helpers_and_json_shape() {
        let replied = Presence::Replied {
            mac: Some("aa:bb:cc:dd:ee:ff".into()),
        };
        assert!(replied.replied());
        assert_eq!(replied.mac(), Some("aa:bb:cc:dd:ee:ff"));
        assert!(!Presence::Free.replied());
        let arp = Presence::ArpOnly {
            mac: "aa:bb:cc:dd:ee:ff".into(),
        };
        assert!(!arp.replied());
        let json = serde_json::to_value(&arp).unwrap();
        assert_eq!(json["presence"], "arp_only");
        assert_eq!(
            serde_json::to_value(Presence::Free).unwrap()["presence"],
            "free"
        );
    }

    /// 실제 `ping` 명령으로 루프백을 확인한다(바깥으로 나가는 패킷은 없다).
    #[tokio::test]
    async fn loopback_replies_and_unassigned_loopback_is_free() {
        if !tools_available().await {
            // ping 을 실행할 수 없는 환경(막힌 샌드박스 등)에서는 판정할 것이 없다.
            eprintln!("ping 명령을 쓸 수 없어 건너뜀");
            return;
        }
        assert!(
            check_address(Ipv4Addr::LOCALHOST, Duration::from_millis(500))
                .await
                .replied()
        );
        // 127.0.0.0/8 안의 배정되지 않은 주소: 루프백 밖으로 나가지 않고 응답도 없다.
        // (리눅스는 127/8 전체가 응답하므로 맥·윈도우에서만 본다.)
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            let unassigned = check_address(ip("127.123.45.67"), Duration::from_millis(300)).await;
            if cfg!(target_os = "macos") {
                assert_eq!(unassigned, Presence::Free);
            }
        }
    }
}
