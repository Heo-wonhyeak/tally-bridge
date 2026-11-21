//! 실행 환경: 데이터 폴더, 시작 옵션, 시뮬레이터용 환경 변수.
//!
//! | 환경 변수 | 뜻 |
//! |---|---|
//! | `TALLYBRIDGE_DATA_DIR` | 설정·로그·프로필·백업을 둘 폴더(기본은 OS 앱 데이터 폴더) |
//! | `TALLYBRIDGE_SIM_ROUTES` | `탈리IP=포트,…` 탈리 설정 요청을 이 PC의 `127.0.0.1:포트`로 돌린다(가짜 탈리용) |
//! | `TALLYBRIDGE_SIM_PROBE_PORT` | 탈리 번호·신호 세기를 읽을 웹 포트(기본 80) |
//! | `TALLYBRIDGE_SIM_IN_USE` | `주소=기기번호,…` 주소 확인에서 "다른 기기가 사용 중"으로 볼 주소(가짜) |
//! | `TALLYBRIDGE_SIM_TALLY_PORT` | 탈리 서버 UDP 포트(기본 9910). 같은 PC에 다른 TallyBridge가 9910을 쓰고 있을 때 시험용 |
//! | `TALLYBRIDGE_SIM_LINK_PORT` | 두 대 연결 포트(기본 9911). 같은 PC에 TallyBridge를 여러 개 띄워 시험할 때 |
//! | `TALLYBRIDGE_SIM_REST_DELAY_MS` | 시뮬레이터에서 일괄 전송의 탈리마다 보내기 전에 기다릴 시간(ms). 화면 자동 확인이 '멈추기'를 실제로 눌러 볼 틈을 만든다. 다른 `TALLYBRIDGE_SIM_*`가 없으면 무시 |
//! | `TALLYBRIDGE_SIM_FOREIGN_ADDRS` | `주소,…` 받기 무응답 안내에서 "이 PC 네트워크가 아님"으로 볼 이 PC 주소('다른 건물 랜 주소' 안내 확인용, 패킷은 이 PC 안에서만) |
//! | `TALLYBRIDGE_PC_NAME` | 두 대 연결 상대 화면에 보일 이 PC 이름(기본은 컴퓨터 이름) |
//!
//! `TALLYBRIDGE_SIM_*`는 `tallysim fake-site`와 함께 쓰는 시험용이다. 하나라도 켜져 있으면
//! **시뮬레이터 모드**다. 화면에 그렇게 보이고,
//! - 탈리 설정 요청은 `TALLYBRIDGE_SIM_ROUTES`에 적힌 주소로만 보낸다(나머지는 거절),
//! - 주소 확인(핑·ARP)은 실제로 하지 않고 `TALLYBRIDGE_SIM_IN_USE`로 답한다.
//!
//! 그래서 시뮬레이터로 시험하는 동안 이 PC 밖의 실제 장비로는 아무것도 나가지 않는다.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;

/// 데이터 폴더를 바꾸는 환경 변수.
pub const ENV_DATA_DIR: &str = "TALLYBRIDGE_DATA_DIR";
/// 탈리 설정 요청을 루프백으로 돌리는 환경 변수.
pub const ENV_SIM_ROUTES: &str = "TALLYBRIDGE_SIM_ROUTES";
/// 탈리 번호를 읽을 포트를 바꾸는 환경 변수.
pub const ENV_SIM_PROBE_PORT: &str = "TALLYBRIDGE_SIM_PROBE_PORT";
/// 주소 확인에서 "사용 중"으로 볼 가짜 주소 목록.
pub const ENV_SIM_IN_USE: &str = "TALLYBRIDGE_SIM_IN_USE";
/// 탈리 서버 포트를 바꾸는 환경 변수(시뮬레이터 전용).
pub const ENV_SIM_TALLY_PORT: &str = "TALLYBRIDGE_SIM_TALLY_PORT";
/// 두 대 연결 포트를 바꾸는 환경 변수(시뮬레이터 전용).
pub const ENV_SIM_LINK_PORT: &str = "TALLYBRIDGE_SIM_LINK_PORT";
/// 받기 무응답 안내에서 다른 네트워크로 볼 이 PC 주소(시뮬레이터 전용).
pub const ENV_SIM_FOREIGN_ADDRS: &str = "TALLYBRIDGE_SIM_FOREIGN_ADDRS";
/// 시뮬레이터 일괄 전송 지연(ms).
pub const ENV_SIM_REST_DELAY_MS: &str = "TALLYBRIDGE_SIM_REST_DELAY_MS";
/// 두 대 연결 상대 화면에 보일 이 PC 이름.
pub const ENV_PC_NAME: &str = "TALLYBRIDGE_PC_NAME";
/// 화면 자동 확인·캡처를 켜는 환경 변수(`qa` 기능으로 빌드했을 때만 뜻이 있다).
pub const ENV_QA_OUT: &str = "TALLYBRIDGE_QA_OUT";
/// 화면 자동 확인에서 돌릴 흐름(`ui2` = 탈리 찾기·이 PC로 연결·도움말). 없으면 기본 흐름.
pub const ENV_QA_FLOW: &str = "TALLYBRIDGE_QA_FLOW";
/// 로그인 시 자동 실행될 때 붙는 인자. 창을 띄우지 않고 트레이에서 시작한다.
pub const ARG_HIDDEN: &str = "--hidden";

/// 실행 환경.
#[derive(Debug, Clone)]
pub struct RuntimeEnv {
    /// 설정·로그·프로필·백업 폴더.
    pub data_dir: PathBuf,
    /// 창을 띄우지 않고 시작할지.
    pub start_hidden: bool,
    /// 탈리 IP → 루프백 포트(시뮬레이터).
    pub sim_routes: HashMap<Ipv4Addr, u16>,
    /// 탈리 번호를 읽을 포트(시뮬레이터). `None`이면 엔진 기본값.
    pub sim_probe_port: Option<u16>,
    /// 주소 확인에서 "사용 중"으로 볼 가짜 주소(시뮬레이터) → 기기 번호.
    pub sim_in_use: HashMap<Ipv4Addr, Option<String>>,
    /// 탈리 서버 포트(시뮬레이터). `None`이면 엔진 기본값(9910).
    pub sim_tally_port: Option<u16>,
    /// 두 대 연결 포트(시뮬레이터). `None`이면 엔진 기본값(9911).
    pub sim_link_port: Option<u16>,
    /// 받기 무응답 안내에서 다른 네트워크로 볼 이 PC 주소(시뮬레이터).
    pub sim_foreign_addrs: Vec<Ipv4Addr>,
    /// 일괄 전송에서 탈리마다 보내기 전에 기다릴 시간(시뮬레이터에서만 쓴다, [`RuntimeEnv::rest_delay`]).
    pub sim_rest_delay: Option<std::time::Duration>,
    /// 이 PC 이름(두 대 연결 상대 화면에 보인다). `None`이면 컴퓨터 이름.
    pub pc_name: Option<String>,
    /// 화면 자동 확인·캡처를 저장할 폴더.
    pub qa_out: Option<PathBuf>,
    /// 화면 자동 확인에서 돌릴 흐름 이름.
    pub qa_flow: Option<String>,
    /// 시작할 때 사용자에게 알릴 것.
    pub warnings: Vec<String>,
}

impl RuntimeEnv {
    /// 프로세스의 환경 변수와 인자에서 읽는다.
    pub fn from_process() -> RuntimeEnv {
        let mut warnings = Vec::new();
        let data_dir = std::env::var_os(ENV_DATA_DIR)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(tallybridge_engine::config::default_data_dir)
            .unwrap_or_else(|| {
                let fallback = std::env::temp_dir().join("TallyBridge");
                warnings.push(format!(
                    "앱 데이터 폴더를 찾지 못해 임시 폴더를 씁니다: {}. 컴퓨터를 다시 켜면 설정이 사라질 수 있습니다.",
                    fallback.display()
                ));
                fallback
            });
        let sim_routes = match std::env::var(ENV_SIM_ROUTES) {
            Ok(text) if !text.trim().is_empty() => match parse_routes(&text) {
                Ok(routes) => routes,
                Err(error) => {
                    warnings.push(format!("{ENV_SIM_ROUTES} 값을 무시했습니다: {error}"));
                    HashMap::new()
                }
            },
            _ => HashMap::new(),
        };
        let sim_probe_port = match std::env::var(ENV_SIM_PROBE_PORT) {
            Ok(text) if !text.trim().is_empty() => match text.trim().parse::<u16>() {
                Ok(port) if port != 0 => Some(port),
                _ => {
                    warnings.push(format!(
                        "{ENV_SIM_PROBE_PORT} 값을 무시했습니다: 1~65535의 숫자가 아닙니다."
                    ));
                    None
                }
            },
            _ => None,
        };
        let sim_in_use = match std::env::var(ENV_SIM_IN_USE) {
            Ok(text) if !text.trim().is_empty() => match parse_in_use(&text) {
                Ok(list) => list,
                Err(error) => {
                    warnings.push(format!("{ENV_SIM_IN_USE} 값을 무시했습니다: {error}"));
                    HashMap::new()
                }
            },
            _ => HashMap::new(),
        };
        let sim_tally_port = match std::env::var(ENV_SIM_TALLY_PORT) {
            Ok(text) if !text.trim().is_empty() => match text.trim().parse::<u16>() {
                Ok(port) if port != 0 => Some(port),
                _ => {
                    warnings.push(format!(
                        "{ENV_SIM_TALLY_PORT} 값을 무시했습니다: 1~65535의 숫자가 아닙니다."
                    ));
                    None
                }
            },
            _ => None,
        };
        let port_var = |name: &str, warnings: &mut Vec<String>| match std::env::var(name) {
            Ok(text) if !text.trim().is_empty() => match text.trim().parse::<u16>() {
                Ok(port) if port != 0 => Some(port),
                _ => {
                    warnings.push(format!(
                        "{name} 값을 무시했습니다: 1~65535의 숫자가 아닙니다."
                    ));
                    None
                }
            },
            _ => None,
        };
        let sim_link_port = port_var(ENV_SIM_LINK_PORT, &mut warnings);
        let sim_foreign_addrs = match std::env::var(ENV_SIM_FOREIGN_ADDRS) {
            Ok(text) if !text.trim().is_empty() => {
                let parsed: Result<Vec<Ipv4Addr>, _> = text
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::parse::<Ipv4Addr>)
                    .collect();
                parsed.unwrap_or_else(|_| {
                    warnings.push(format!(
                        "{ENV_SIM_FOREIGN_ADDRS} 값을 무시했습니다: IPv4 주소 목록이 아닙니다."
                    ));
                    Vec::new()
                })
            }
            _ => Vec::new(),
        };
        let sim_rest_delay = std::env::var(ENV_SIM_REST_DELAY_MS)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|ms| *ms > 0 && *ms <= 60_000)
            .map(std::time::Duration::from_millis);
        let pc_name = std::env::var(ENV_PC_NAME)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let qa_out = std::env::var_os(ENV_QA_OUT)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let qa_flow = std::env::var(ENV_QA_FLOW)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        RuntimeEnv {
            data_dir,
            start_hidden: std::env::args().any(|arg| arg == ARG_HIDDEN),
            sim_routes,
            sim_probe_port,
            sim_in_use,
            sim_tally_port,
            sim_link_port,
            sim_foreign_addrs,
            sim_rest_delay,
            pc_name,
            qa_out,
            qa_flow,
            warnings,
        }
    }

    /// 일괄 전송의 탈리마다 보내기 전 지연. 시뮬레이터 모드일 때만(실제 운용에는 지연이 없다).
    pub fn rest_delay(&self) -> Option<std::time::Duration> {
        self.sim_rest_delay.filter(|_| self.simulated())
    }

    /// 시뮬레이터 모드인지.
    pub fn simulated(&self) -> bool {
        !self.sim_routes.is_empty()
            || self.sim_probe_port.is_some()
            || !self.sim_in_use.is_empty()
            || self.sim_tally_port.is_some()
            || self.sim_link_port.is_some()
            || !self.sim_foreign_addrs.is_empty()
    }

    /// 시뮬레이터 모드에서 이 주소로 탈리 설정 요청을 보내도 되는지(가짜 탈리로 돌려 둔 주소만).
    /// 시뮬레이터 모드가 아니면 언제나 된다.
    pub fn allows_tally_request(&self, ip: Ipv4Addr) -> bool {
        !self.simulated() || self.sim_routes.contains_key(&ip)
    }

    /// 시뮬레이터용 설정이 켜져 있으면 화면에 보일 설명.
    pub fn sim_note(&self) -> Option<String> {
        if !self.simulated() {
            return None;
        }
        let mut parts = Vec::new();
        if !self.sim_routes.is_empty() {
            parts.push(format!(
                "탈리 설정 요청 {}개 주소를 이 PC의 가짜 탈리로 보냅니다",
                self.sim_routes.len()
            ));
        }
        if let Some(port) = self.sim_probe_port {
            parts.push(format!("탈리 번호를 {port}번 포트에서 읽습니다"));
        }
        if let Some(port) = self.sim_tally_port {
            parts.push(format!("탈리 접속을 UDP {port}번 포트에서 받습니다"));
        }
        if let Some(port) = self.sim_link_port {
            parts.push(format!("두 대 연결을 UDP {port}번 포트에서 받습니다"));
        }
        parts.push("다른 TallyBridge에서 받기는 이 PC 주소로만 합니다".to_string());
        parts.push("주소 확인은 실제 핑 대신 가짜 답을 씁니다".to_string());
        Some(parts.join(", "))
    }
}

/// `"192.168.0.51=18101, 192.168.0.52=18102"`를 해석한다.
pub fn parse_routes(text: &str) -> Result<HashMap<Ipv4Addr, u16>, String> {
    let mut routes = HashMap::new();
    for item in text
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        let (ip, port) = item
            .split_once('=')
            .ok_or_else(|| format!("\"{item}\"은(는) \"IP=포트\" 꼴이 아닙니다."))?;
        let ip: Ipv4Addr = ip
            .trim()
            .parse()
            .map_err(|_| format!("\"{}\"은(는) IPv4 주소가 아닙니다.", ip.trim()))?;
        let port: u16 = port
            .trim()
            .parse()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| format!("\"{}\"은(는) 포트 번호가 아닙니다.", port.trim()))?;
        routes.insert(ip, port);
    }
    Ok(routes)
}

/// `"192.168.50.53=a4:83:e7:2c:10:9f, 192.168.50.60"`을 해석한다(기기 번호는 없어도 된다).
pub fn parse_in_use(text: &str) -> Result<HashMap<Ipv4Addr, Option<String>>, String> {
    let mut list = HashMap::new();
    for item in text
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        let (ip, mac) = match item.split_once('=') {
            Some((ip, mac)) => (ip.trim(), Some(mac.trim().to_ascii_lowercase())),
            None => (item, None),
        };
        let ip: Ipv4Addr = ip
            .parse()
            .map_err(|_| format!("\"{ip}\"은(는) IPv4 주소가 아닙니다."))?;
        list.insert(ip, mac.filter(|mac| !mac.is_empty()));
    }
    Ok(list)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_routes() {
        let routes = parse_routes(" 192.168.0.51=18101, 10.0.0.2 = 18102 ,").unwrap();
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[&Ipv4Addr::new(192, 168, 0, 51)], 18101);
        assert_eq!(routes[&Ipv4Addr::new(10, 0, 0, 2)], 18102);
        assert!(parse_routes("").unwrap().is_empty());
    }

    #[test]
    fn parses_in_use_list() {
        let list = parse_in_use("192.168.50.53=A4:83:E7:2C:10:9F, 192.168.50.60").unwrap();
        assert_eq!(
            list[&Ipv4Addr::new(192, 168, 50, 53)].as_deref(),
            Some("a4:83:e7:2c:10:9f")
        );
        assert_eq!(list[&Ipv4Addr::new(192, 168, 50, 60)], None);
        assert!(parse_in_use("tally").is_err());
    }

    #[test]
    fn rejects_bad_routes() {
        assert!(parse_routes("192.168.0.51").is_err());
        assert!(parse_routes("tally=1").is_err());
        assert!(parse_routes("192.168.0.51=0").is_err());
        assert!(parse_routes("192.168.0.51=70000").is_err());
    }
}
