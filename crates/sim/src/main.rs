//! `tallysim`: 실기 없이 엔진을 시험하는 도구.
//!
//! ```text
//! tallysim fake-atem  --bind 127.0.0.1:19910 --inputs 8 --auto-ms 2000
//! tallysim engine     --atem 127.0.0.1:19910 --tally-port 9910 --same-ip-tallies
//! tallysim fake-tally --server 127.0.0.1:9910 --count 8
//! tallysim bench      --tallies 8,20,40 --changes 300 --loss 0,0.1,0.3
//! tallysim bench      --tallies 8 --loss 0,0.1 --link          # 단독과 두 대 경유를 나란히
//! tallysim engine     --atem 127.0.0.1:19910 --tally-port 29910 --link-port 29911 --no-discovery --send
//! tallysim engine     --link 127.0.0.1:29911 --tally-port 39910 --link-port 39911 --no-discovery
//! tallysim fake-site  --numbers 1,2,4 --web-port 18080
//! tallysim fake-site  --numbers 3,4 --waiting 3,4 --decoys 192.168.0.1 --silent 192.168.0.9
//! ```

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use tallybridge_engine::{Engine, EngineOptions, Mode};
use tallybridge_sim::bench::{self, BenchConfig};
use tallybridge_sim::fake_atem::{FakeAtem, FakeAtemConfig};
use tallybridge_sim::fake_tally::{FakeTally, FakeTallyConfig};
use tallybridge_sim::fake_web::{FakeWeb, WebDevice};

#[derive(Parser)]
#[command(name = "tallysim", about = "TallyBridge 시뮬레이터")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 가짜 ATEM 스위처를 띄운다.
    FakeAtem {
        /// 바인드 주소. 엔진과 같은 PC에서 돌릴 때는 9910이 아닌 포트를 쓴다.
        #[arg(long, default_value = "127.0.0.1:19910")]
        bind: SocketAddr,
        /// 외부 입력 수.
        #[arg(long, default_value_t = 8)]
        inputs: usize,
        /// M/E 수.
        #[arg(long, default_value_t = 1)]
        me: u8,
        /// 제품명.
        #[arg(long, default_value = "ATEM Television Studio HD8 ISO")]
        name: String,
        /// 양방향 유실 확률(0~1).
        #[arg(long, default_value_t = 0.0)]
        loss: f64,
        /// 이 간격(ms)마다 Program/Preview를 다음 입력으로 넘긴다. 0이면 넘기지 않는다.
        #[arg(long, default_value_t = 2000)]
        auto_ms: u64,
        /// 덤프 채움 패킷 수.
        #[arg(long, default_value_t = 30)]
        filler: usize,
        /// 제품명(`_pin`)이 든 첫 덤프 패킷만 보내고 다음 패킷을 1시간 붙잡는다(장비는 확인되지만 초기 동기화를
        /// 마치지 못하는 ATEM 흉내).
        #[arg(long)]
        stall_after_name: bool,
    },
    /// 가짜 탈리 N대를 띄운다.
    FakeTally {
        /// 중계 PC 주소.
        #[arg(long, default_value = "127.0.0.1:9910")]
        server: SocketAddr,
        /// 탈리 수.
        #[arg(long, default_value_t = 8)]
        count: usize,
        /// 첫 탈리 번호.
        #[arg(long, default_value_t = 1)]
        first_no: u8,
        /// 양방향 유실 확률(0~1).
        #[arg(long, default_value_t = 0.0)]
        loss: f64,
    },
    /// 엔진만 띄운다(UI 없이 중계). 설정 파일은 쓰지 않는다.
    Engine {
        /// ATEM 주소("IP" 또는 "IP:포트"). 없으면 mDNS 검색에 맡긴다.
        #[arg(long)]
        atem: Option<String>,
        /// 탈리 서버 포트.
        #[arg(long, default_value_t = 9910)]
        tally_port: u16,
        /// 송출 기준 모드(me1 또는 tlin).
        #[arg(long)]
        mode: Option<String>,
        /// 상태를 찍는 간격(ms).
        #[arg(long, default_value_t = 2000)]
        status_ms: u64,
        /// 한 IP에서 탈리 여러 대가 붙는 경우(같은 PC의 `fake-tally --count N`)에 켠다.
        /// 엔진 기본 동작인 "같은 IP의 옛 세션 교체"를 꺼서 가짜 탈리끼리 밀어내지 않게 한다.
        #[arg(long)]
        same_ip_tallies: bool,
        /// 다른 TallyBridge(보내는 쪽)에서 받는다("IP" 또는 "IP:포트"). `--atem`과 함께 쓰지 않는다.
        #[arg(long)]
        link: Option<String>,
        /// 두 대 연동 포트(보내는 쪽 역할). 0이면 빈 포트, 기본 9911.
        #[arg(long, default_value_t = 9911)]
        link_port: u16,
        /// 상대 화면에 보일 이 PC 이름.
        #[arg(long)]
        name: Option<String>,
        /// 받는 PC에 함께 보낼 카메라 이름("1=와이드,2=설교단").
        #[arg(long)]
        labels: Option<String>,
        /// 번호 매핑("1=3,3=1": 탈리 1 ← 입력 3, 탈리 3 ← 입력 1). ATEM에 연결된 뒤 적용한다.
        #[arg(long)]
        mapping: Option<String>,
        /// 연동 프로토콜 버전(버전 불일치 시험용).
        #[arg(long)]
        link_proto: Option<u16>,
        /// 받아 주는 상대 연동 프로토콜 하한(버전 불일치 시험용).
        #[arg(long)]
        link_min_proto: Option<u16>,
        /// 상대에게 알릴 앱 버전(버전 불일치 시험용).
        #[arg(long)]
        app_version: Option<String>,
        /// '이 PC에서 보내기'를 켠다(보내는 쪽 역할, 기본 꺼짐).
        #[arg(long)]
        send: bool,
        /// mDNS 검색을 끈다(같은 네트워크의 실제 ATEM에 저절로 붙지 않게, 시험 때 켠다).
        #[arg(long)]
        no_discovery: bool,
    },
    /// 앱 화면 확인용 가짜 탈리 세트: 탈리마다 이 PC의 서로 다른 주소에서 접속하고, 같은 주소에
    /// 설정 웹 페이지를 띄운다. 앱에 넣을 환경 변수를 찍는다. 이 PC 밖으로는 아무것도 보내지 않는다.
    FakeSite {
        /// 탈리 번호(쉼표로 여러 개).
        #[arg(long, value_delimiter = ',', default_value = "1,2,4")]
        numbers: Vec<u16>,
        /// 탈리마다 쓸 이 PC의 주소(쉼표로 여러 개). 없으면 이 PC의 IPv4 주소에서 차례로 고른다.
        #[arg(long, value_delimiter = ',')]
        ips: Vec<Ipv4Addr>,
        /// 중계 PC(앱)의 탈리 서버 포트.
        #[arg(long, default_value_t = 9910)]
        server_port: u16,
        /// 탈리 웹 페이지 포트(앱의 TALLYBRIDGE_SIM_PROBE_PORT).
        #[arg(long, default_value_t = 18080)]
        web_port: u16,
        /// 이동 후 주소의 앞 세 자리. N번 탈리는 <앞자리>.(50+N)으로 옮겨 간다고 보고 같은 페이지로 돌린다.
        #[arg(long, default_value = "192.168.50")]
        move_prefix: String,
        /// 탈리 설정 페이지에 적힌 지금 주소의 앞 세 자리. 없으면 첫 주소(중계 PC)의 앞 세 자리.
        /// N번 탈리의 설정은 <앞자리>.(50+N), 중계 PC는 첫 주소다. 이 주소도 같은 페이지로 돌린다.
        #[arg(long)]
        home_prefix: Option<String>,
        /// 탈리 설정의 와이파이 이름.
        #[arg(long, default_value = "VisionHall-AP")]
        ssid: String,
        /// 예전 중계기 주소를 보고 있는 탈리 번호(쉼표로 여러 개). 이 탈리들은 ATEM switcher IP가
        /// `--old-relay`라서 접속하지 않다가, 앱의 '이 PC로 연결'로 첫 주소(중계 PC)로 바뀌면
        /// `--restart-ms` 뒤 접속한다. 다른 주소로 다시 바뀌면 접속을 끊는다.
        #[arg(long, value_delimiter = ',')]
        waiting: Vec<u16>,
        /// 대기 탈리가 처음 보고 있는 예전 중계기 주소. 없으면 <설정상 주소 앞자리>.200.
        #[arg(long)]
        old_relay: Option<Ipv4Addr>,
        /// 대기 탈리가 저장 뒤 다시 접속하기까지 걸리는 시간(재시작 흉내, ms).
        #[arg(long, default_value_t = 3000)]
        restart_ms: u64,
        /// 탈리가 아닌 웹 기기(공유기 흉내)로 보일 주소(쉼표로 여러 개). 탈리 찾기 시험용.
        #[arg(long, value_delimiter = ',')]
        decoys: Vec<Ipv4Addr>,
        /// 응답하지 않는 주소(쉼표로 여러 개, 연결은 받지만 아무 답도 하지 않는 기기). 탈리 찾기 시험용.
        #[arg(long, value_delimiter = ',')]
        silent: Vec<Ipv4Addr>,
    },
    /// fake-atem ↔ 엔진 ↔ fake-tally를 한 프로세스에서 돌려 지연을 잰다.
    Bench {
        /// 탈리 수(쉼표로 여러 개).
        #[arg(long, value_delimiter = ',', default_value = "8,20,40")]
        tallies: Vec<usize>,
        /// 유실 확률(쉼표로 여러 개).
        #[arg(long, value_delimiter = ',', default_value = "0")]
        loss: Vec<f64>,
        /// 조합마다 상태 변경 횟수.
        #[arg(long, default_value_t = 300)]
        changes: usize,
        /// 변경 사이 간격(ms).
        #[arg(long, default_value_t = 20)]
        interval_ms: u64,
        /// 난수 시드(쉼표로 여러 개).
        #[arg(long, value_delimiter = ',', default_value = "7")]
        seed: Vec<u64>,
        /// 엔진의 Hello 수락 재송신 간격(ms)을 바꿔 비교한다. 기본은 엔진 값 250(명세값은 1500).
        #[arg(long)]
        hello_resend_ms: Option<u64>,
        /// 송출 기준 모드(me1 또는 tlin). 없으면 엔진 기본값(tlin).
        #[arg(long)]
        mode: Option<String>,
        /// 결과를 JSON 줄로 찍는다.
        #[arg(long)]
        json: bool,
        /// 두 대 연동 경로(ATEM → 보내는 엔진 → 링크 → 받는 엔진 → 탈리)도 함께 재서 단독과 나란히 찍는다.
        #[arg(long)]
        link: bool,
    },
}

/// "1=와이드,2=설교단" 모양을 읽는다.
fn parse_pairs(text: &str) -> Result<BTreeMap<u8, String>, String> {
    let mut out = BTreeMap::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| format!("\"번호=값\" 모양이 아닙니다: {part}"))?;
        let key: u8 = key
            .trim()
            .parse()
            .map_err(|_| format!("번호가 아닙니다: {key}"))?;
        out.insert(key, value.trim().to_string());
    }
    Ok(out)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // 벤치 결과 표가 로그에 묻히지 않게 벤치는 경고 이상만 찍는다.
    let default_level = if matches!(cli.command, Cmd::Bench { .. }) {
        "warn"
    } else {
        "info"
    };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("TALLYBRIDGE_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_level)),
        )
        .with_writer(std::io::stderr)
        .try_init();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("런타임을 만들지 못했습니다: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cli.command)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("오류: {message}");
            ExitCode::FAILURE
        }
    }
}

fn parse_mode(text: Option<&str>) -> Result<Option<Mode>, String> {
    match text {
        None => Ok(None),
        Some("me1") => Ok(Some(Mode::Me1)),
        Some("tlin") => Ok(Some(Mode::Tlin)),
        Some(other) => Err(format!("모르는 모드: {other} (me1 또는 tlin)")),
    }
}

async fn run(command: Cmd) -> Result<(), String> {
    match command {
        Cmd::FakeAtem {
            bind,
            inputs,
            me,
            name,
            loss,
            auto_ms,
            filler,
            stall_after_name,
        } => {
            let atem = FakeAtem::start(FakeAtemConfig {
                bind,
                product_name: name,
                me_count: me.max(1),
                inputs: inputs.clamp(1, 40),
                loss,
                filler_packets: filler,
                withhold_dump_packet: stall_after_name.then_some((1, Duration::from_secs(3600))),
                ..FakeAtemConfig::default()
            })
            .await
            .map_err(|e| format!("{bind}에 바인드하지 못했습니다: {e}"))?;
            println!("가짜 ATEM: {} (입력 {inputs}개)", atem.addr());
            let inputs = inputs.clamp(2, 40) as u16;
            let mut step = 0u16;
            loop {
                if auto_ms == 0 {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    continue;
                }
                tokio::time::sleep(Duration::from_millis(auto_ms)).await;
                step = step.wrapping_add(1);
                let program = step % inputs + 1;
                let preview = step.wrapping_add(1) % inputs + 1;
                atem.cut(program, preview).await;
                println!(
                    "PGM {program} / PVW {preview}  (세션 {}, 통계 {:?})",
                    atem.session_count(),
                    atem.stats()
                );
            }
        }
        Cmd::FakeTally {
            server,
            count,
            first_no,
            loss,
        } => {
            let tallies: Vec<FakeTally> = (0..count)
                .map(|i| {
                    let tally_no = ((usize::from(first_no.max(1)) - 1 + i) % 41) as u8 + 1;
                    let mut cfg = FakeTallyConfig::new(server, tally_no);
                    cfg.loss = loss;
                    cfg.seed = 500 + i as u64;
                    FakeTally::spawn(i, cfg, None)
                })
                .collect();
            println!("가짜 탈리 {count}대 → {server}");
            let mut last = String::new();
            loop {
                tokio::time::sleep(Duration::from_millis(200)).await;
                let line: String = tallies
                    .iter()
                    .map(|t| {
                        let view = t.view();
                        let mark = if view.rejected {
                            "거절"
                        } else if !view.connected {
                            "…"
                        } else {
                            match t.light() {
                                1 => "PGM",
                                2 => "PVW",
                                3 => "PGM+PVW",
                                _ => "-",
                            }
                        };
                        format!("{}:{mark}", t.tally_no())
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                if line != last {
                    println!("{line}");
                    last = line;
                }
            }
        }
        Cmd::Engine {
            atem,
            tally_port,
            mode,
            status_ms,
            same_ip_tallies,
            link,
            link_port,
            name,
            labels,
            mapping,
            link_proto,
            link_min_proto,
            app_version,
            send,
            no_discovery,
        } => {
            if atem.is_some() && link.is_some() {
                return Err("--atem과 --link는 함께 쓸 수 없습니다(한 번에 한 출처).".into());
            }
            let defaults = EngineOptions::default();
            let engine = Engine::start(EngineOptions {
                persist: false,
                tally_port,
                replace_same_ip_sessions: !same_ip_tallies,
                discovery: !no_discovery,
                link_port: Some(link_port),
                link_name: name,
                link_proto_version: link_proto.unwrap_or(defaults.link_proto_version),
                link_min_peer_proto: link_min_proto.unwrap_or(defaults.link_min_peer_proto),
                link_app_version: app_version.unwrap_or(defaults.link_app_version.clone()),
                link_send: Some(send),
                ..defaults
            })
            .map_err(|e| e.to_string())?;
            if let Some(mode) = parse_mode(mode.as_deref())? {
                engine.set_mode(mode);
            }
            if let Some(labels) = labels.as_deref() {
                engine.set_link_labels(None, &parse_pairs(labels)?);
            }
            if let Some(address) = atem {
                engine.connect(&address).map_err(|e| e.to_string())?;
                if let Some(mapping) = mapping.as_deref() {
                    let pairs = parse_pairs(mapping)?;
                    // 장비를 알아야 매핑을 저장할 수 있다.
                    for _ in 0..100 {
                        if engine.snapshot().mapping.profile_key.is_some() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    for (slot, input) in pairs {
                        let input: u16 = input
                            .parse()
                            .map_err(|_| format!("입력 번호가 아닙니다: {input}"))?;
                        engine
                            .set_mapping_entry(slot, input)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            if let Some(address) = link {
                engine.connect_link(&address).map_err(|e| e.to_string())?;
            }
            loop {
                tokio::time::sleep(Duration::from_millis(status_ms.max(100))).await;
                let s = engine.snapshot();
                let lit: Vec<String> = s
                    .tally
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| **f != 0)
                    .map(|(i, f)| format!("{}={f}", i + 1))
                    .collect();
                let link = match &s.link.source {
                    Some(source) => format!(
                        "받는 중 {:?} {:?} 경고 {:?}",
                        source.state,
                        source.problem.as_ref().map(|p| p.code),
                        source.warnings.iter().map(|w| w.code).collect::<Vec<_>>()
                    ),
                    None => format!(
                        "연동 포트 {}:{} 받는 PC {}대",
                        match s.link.socket {
                            tallybridge_engine::ServerState::Listening => "열림",
                            _ => "닫힘",
                        },
                        s.link.port,
                        s.link.receivers.len()
                    ),
                };
                println!(
                    "ATEM {:?} {:?} {} | 서버 {:?}:{} 세션 {} | 모드 {:?} | 켜짐 [{}] | {link}",
                    s.atem.state,
                    s.atem.target.map(|t| t.socket_addr()),
                    s.atem.product_name.as_deref().unwrap_or("-"),
                    s.server.socket,
                    s.server.port,
                    s.server.clients.len(),
                    s.mode,
                    lit.join(" ")
                );
            }
        }
        Cmd::FakeSite {
            numbers,
            ips,
            server_port,
            web_port,
            move_prefix,
            home_prefix,
            ssid,
            waiting,
            old_relay,
            restart_ms,
            decoys,
            silent,
        } => {
            fake_site(SiteOptions {
                numbers,
                ips,
                server_port,
                web_port,
                move_prefix,
                home_prefix,
                ssid,
                waiting,
                old_relay,
                restart: Duration::from_millis(restart_ms),
                decoys,
                silent,
            })
            .await
        }
        Cmd::Bench {
            tallies,
            loss,
            changes,
            interval_ms,
            seed,
            hello_resend_ms,
            mode,
            json,
            link,
        } => {
            let mode = parse_mode(mode.as_deref())?;
            let paths: &[bool] = if link { &[false, true] } else { &[false] };
            if !json {
                println!(
                    "{:>6} {:>5} {:>6} {:>6} {:>6} {:>8} {:>8} {:>9} {:>9} {:>9} {:>9} {:>9}",
                    "경로",
                    "모드",
                    "탈리",
                    "유실",
                    "시드",
                    "표본",
                    "미도착",
                    "p50(ms)",
                    "p90(ms)",
                    "p99(ms)",
                    "max(ms)",
                    "준비(ms)"
                );
            }
            let mut combos = Vec::new();
            for loss in &loss {
                for count in &tallies {
                    for seed in &seed {
                        combos.push((*loss, *count, *seed));
                    }
                }
            }
            for (loss, count, seed) in combos {
                for &via_link in paths {
                    let report = bench::run(BenchConfig {
                        tallies: count,
                        inputs: count.clamp(4, 40),
                        changes,
                        loss,
                        interval: Duration::from_millis(interval_ms),
                        seed,
                        hello_resend: hello_resend_ms.map(Duration::from_millis),
                        mode,
                        via_link,
                    })
                    .await?;
                    if json {
                        let line = serde_json::to_string(&report).map_err(|e| e.to_string())?;
                        println!("{line}");
                    } else {
                        println!(
                            "{:>6} {:>5} {:>6} {:>6.2} {:>6} {:>8} {:>8} {:>9.3} {:>9.3} {:>9.3} {:>9.3} {:>9.0}",
                            if report.path == "link" { "두대" } else { "단독" },
                            match report.mode {
                                Mode::Me1 => "me1",
                                Mode::Tlin => "tlin",
                            },
                            report.tallies,
                            report.loss,
                            report.seed,
                            report.samples,
                            report.missing,
                            report.p50_ms,
                            report.p90_ms,
                            report.p99_ms,
                            report.max_ms,
                            report.ready_ms
                        );
                    }
                }
            }
            Ok(())
        }
    }
}

/// `fake-site`: 가짜 탈리 세트를 띄운다.
/// "192.168.50" → [192, 168, 50].
fn prefix3(text: &str, flag: &str) -> Result<[u8; 3], String> {
    let parts: Vec<u8> = text
        .split('.')
        .map(|part| part.parse::<u8>())
        .collect::<Result<_, _>>()
        .map_err(|_| format!("{flag} 는 192.168.50 꼴이어야 합니다."))?;
    match parts[..] {
        [a, b, c] => Ok([a, b, c]),
        _ => Err(format!("{flag} 는 숫자 세 개여야 합니다.")),
    }
}

/// `fake-site` 설정.
struct SiteOptions {
    numbers: Vec<u16>,
    ips: Vec<Ipv4Addr>,
    server_port: u16,
    web_port: u16,
    move_prefix: String,
    home_prefix: Option<String>,
    ssid: String,
    waiting: Vec<u16>,
    old_relay: Option<Ipv4Addr>,
    restart: Duration,
    decoys: Vec<Ipv4Addr>,
    silent: Vec<Ipv4Addr>,
}

/// 탈리가 아닌 웹 기기(공유기 관리 페이지 흉내). 루프백 포트를 돌려준다.
async fn decoy_server() -> Result<u16, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("가짜 공유기 페이지를 열지 못했습니다: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("가짜 공유기 페이지 주소를 알 수 없습니다: {e}"))?
        .port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let body = "<!DOCTYPE html><html><head><title>Router</title></head><body><form action=\"/login\" method=\"post\"><input name=\"user\"/><input type=\"password\" name=\"pass\"/></form></body></html>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok(port)
}

/// 연결은 받지만 아무 답도 하지 않는 루프백 포트(멈춘 기기 흉내). 탈리 찾기는 시간 제한까지 기다린다.
async fn silent_server() -> Result<u16, String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("응답 없는 기기를 열지 못했습니다: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("응답 없는 기기 주소를 알 수 없습니다: {e}"))?
        .port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
            if held.len() > 64 {
                held.remove(0);
            }
        }
    });
    Ok(port)
}

/// 대기 탈리(예전 중계기를 보고 있는 탈리)의 상태.
struct Waiting {
    /// 지금 켜져(접속하려고) 있는지.
    powered: bool,
    /// 지난번에 본 저장 횟수.
    saves: u32,
    /// 다시 켜질 때(재시작 흉내).
    wake_at: Option<tokio::time::Instant>,
}

async fn fake_site(options: SiteOptions) -> Result<(), String> {
    let SiteOptions {
        numbers,
        ips,
        server_port,
        web_port,
        move_prefix,
        home_prefix,
        ssid,
        waiting,
        old_relay,
        restart,
        decoys,
        silent,
    } = options;
    let ssid = ssid.as_str();
    if numbers.is_empty() || numbers.iter().any(|n| !(1..=40).contains(n)) {
        return Err("탈리 번호는 1~40이어야 합니다.".into());
    }
    if let Some(n) = waiting.iter().find(|n| !numbers.contains(n)) {
        return Err(format!("--waiting 의 {n}번이 --numbers 에 없습니다."));
    }
    let ips = if ips.is_empty() {
        tallybridge_engine::list_ipv4()
            .unwrap_or_default()
            .into_iter()
            .filter(|addr| !addr.link_local)
            .map(|addr| addr.ip)
            .collect::<Vec<_>>()
    } else {
        ips
    };
    if ips.len() < numbers.len() {
        return Err(format!(
            "탈리 {}대에 쓸 이 PC의 주소가 {}개뿐입니다. --ips 로 주소를 직접 주거나 --numbers 를 줄이세요.",
            numbers.len(),
            ips.len()
        ));
    }
    let [a, b, c] = prefix3(&move_prefix, "--move-prefix")?;
    let relay = ips[0];
    let [h1, h2, h3] = match home_prefix.as_deref() {
        Some(text) => prefix3(text, "--home-prefix")?,
        None => {
            let o = relay.octets();
            [o[0], o[1], o[2]]
        }
    };
    let old_relay = old_relay.unwrap_or(Ipv4Addr::new(h1, h2, h3, 200));
    let mut routes = Vec::new();
    let mut keep = Vec::new();
    let mut states: Vec<Option<Waiting>> = Vec::new();
    for (index, (&number, &ip)) in numbers.iter().zip(&ips).enumerate() {
        let is_waiting = waiting.contains(&number);
        let home = Ipv4Addr::new(h1, h2, h3, (50 + number).min(254) as u8);
        let mut device = WebDevice::new(
            number,
            home,
            if is_waiting { old_relay } else { relay },
            ssid,
            "vision-pass-1234",
        );
        if is_waiting {
            device.atem_status = "Disconnected".into();
        }
        // 2번 탈리는 신호가 약한 것으로 흉내 낸다.
        device.signal_dbm = if number == 2 {
            -79
        } else {
            -52 - i32::from(number)
        };
        let binds: [SocketAddr; 2] = [
            SocketAddr::new(IpAddr::V4(ip), web_port),
            SocketAddr::from(([127, 0, 0, 1], 0)),
        ];
        let web = FakeWeb::start(device, &binds)
            .await
            .map_err(|e| format!("{ip}:{web_port} 에 웹 페이지를 열지 못했습니다: {e}"))?;
        let loopback = web.addrs()[1].port();
        routes.push(format!("{ip}={loopback}"));
        routes.push(format!("{home}={loopback}"));
        let moved = Ipv4Addr::new(a, b, c, (50 + number).min(254) as u8);
        routes.push(format!("{moved}={loopback}"));
        if index == 0 {
            // 복구 모드(설정 AP 192.168.4.1)는 첫 탈리로 간다.
            routes.push(format!("192.168.4.1={loopback}"));
        }
        let mut cfg = FakeTallyConfig::new(
            SocketAddr::new(IpAddr::V4(ip), server_port),
            number.min(255) as u8,
        );
        cfg.bind_ip = Some(IpAddr::V4(ip));
        cfg.seed = 900 + u64::from(number);
        cfg.start_powered = !is_waiting;
        let tally = FakeTally::spawn(index, cfg, None);
        if is_waiting {
            println!(
                "탈리 {number}번: 예전 중계기 {old_relay} 를 보고 있어 접속하지 않음. 웹 페이지 {ip}:{web_port} (루프백 {loopback}), 설정상 주소 {home}. ATEM switcher IP가 {relay} 로 바뀌면 {}초 뒤 {ip} 에서 접속",
                restart.as_secs_f32()
            );
            states.push(Some(Waiting {
                powered: false,
                saves: 0,
                wake_at: None,
            }));
        } else {
            println!(
                "탈리 {number}번: {ip} 에서 접속, 웹 페이지 {ip}:{web_port} (루프백 {loopback}), 설정상 주소 {home}"
            );
            states.push(None);
        }
        keep.push((tally, web));
    }
    for decoy in &decoys {
        let port = decoy_server().await?;
        routes.push(format!("{decoy}={port}"));
        println!("탈리가 아닌 웹 기기(공유기 흉내): {decoy} (루프백 {port})");
    }
    for quiet in &silent {
        let port = silent_server().await?;
        routes.push(format!("{quiet}={port}"));
        println!("응답 없는 주소: {quiet}");
    }
    println!();
    println!("앱을 이 환경 변수로 실행하세요:");
    println!("TALLYBRIDGE_SIM_ROUTES={}", routes.join(","));
    println!("TALLYBRIDGE_SIM_PROBE_PORT={web_port}");
    let mut last = String::new();
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        // 대기 탈리: 저장하면 재시작하고, ATEM switcher IP가 중계 PC(첫 주소)면 다시 켜져 접속한다.
        let now = tokio::time::Instant::now();
        for ((tally, web), state) in keep.iter().zip(states.iter_mut()) {
            let Some(state) = state.as_mut() else {
                continue;
            };
            let device = web.device();
            let saves = web.saves();
            if saves != state.saves {
                state.saves = saves;
                tally.set_power(false);
                state.powered = false;
                web.set_atem_status("Disconnected");
                state.wake_at = Some(now + restart);
                println!("탈리 {}번: 저장 → 재시작", tally.tally_no());
            }
            let linked = device.atem == relay;
            match state.wake_at {
                Some(at) if now < at => {}
                _ => {
                    state.wake_at = None;
                    if linked && !state.powered {
                        tally.set_power(true);
                        state.powered = true;
                        web.set_atem_status("Connected");
                        println!("탈리 {}번: {relay} 로 접속", tally.tally_no());
                    } else if !linked && state.powered {
                        tally.set_power(false);
                        state.powered = false;
                        web.set_atem_status("Disconnected");
                    }
                }
            }
        }
        let line: String = keep
            .iter()
            .map(|(tally, web)| {
                let view = tally.view();
                let mark = if !view.connected {
                    "…"
                } else {
                    match tally.light() {
                        1 => "PGM",
                        2 => "PVW",
                        3 => "PGM+PVW",
                        _ => "-",
                    }
                };
                format!("{}:{mark}(저장 {})", tally.tally_no(), web.saves())
            })
            .collect::<Vec<_>>()
            .join(" ");
        if line != last {
            println!("{line}");
            last = line;
        }
    }
}
