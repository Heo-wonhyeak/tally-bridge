//! fake-atem ↔ 엔진 ↔ fake-tally N대를 한 프로세스에 엮는 시험대.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tallybridge_engine::{AtemState, Engine, EngineOptions, ServerState};
use tokio::sync::mpsc;

use crate::fake_atem::{FakeAtem, FakeAtemConfig};
use crate::fake_tally::{FakeTally, FakeTallyConfig, Observation};

/// 시험용 엔진 옵션: 설정 파일·검색·IP 감시·번호 읽기를 끄고 빈 포트를 쓴다.
///
/// 가짜 탈리는 모두 같은 IP(127.0.0.1)에서 접속하므로 "같은 IP의 옛 세션 교체"도 끈다.
/// 켜 두면 가짜 탈리끼리 서로를 밀어낸다. 그 기능 자체는 엔진 단위 시험과 탈리 한 대짜리
/// 통합 시험에서 켠 채로 본다.
pub fn sim_engine_options() -> EngineOptions {
    EngineOptions {
        persist: false,
        tally_port: 0,
        discovery: false,
        netwatch: false,
        tally_probe_port: None,
        replace_same_ip_sessions: false,
        // 두 대 연동 포트도 빈 포트로 연다(같은 PC에서 엔진 여러 개를 띄운다).
        link_port: Some(0),
        ..EngineOptions::default()
    }
}

/// 시험대 설정.
#[derive(Debug, Clone)]
pub struct RigConfig {
    /// 가짜 탈리 수. 번호는 1번부터 차례로(40을 넘으면 다시 1번부터) 준다.
    pub tallies: usize,
    /// 가짜 ATEM 설정.
    pub atem: FakeAtemConfig,
    /// 엔진 옵션.
    pub engine: EngineOptions,
    /// 탈리 쪽 링크의 양방향 유실 확률.
    pub tally_loss: f64,
    /// 가짜 탈리의 무수신 재접속 시간.
    pub tally_timeout: Duration,
}

impl RigConfig {
    /// 유실 없는 기본 구성.
    pub fn new(tallies: usize, inputs: usize) -> RigConfig {
        RigConfig {
            tallies,
            atem: FakeAtemConfig {
                inputs,
                ..FakeAtemConfig::default()
            },
            engine: sim_engine_options(),
            tally_loss: 0.0,
            tally_timeout: Duration::from_millis(5000),
        }
    }

    /// ATEM 쪽과 탈리 쪽 링크 모두에 같은 유실 확률을 건다.
    pub fn with_loss(mut self, loss: f64) -> RigConfig {
        self.atem.loss = loss;
        self.tally_loss = loss;
        self
    }
}

/// 돌아가는 시험대.
pub struct Rig {
    /// 가짜 ATEM.
    pub atem: FakeAtem,
    /// 엔진.
    pub engine: Engine,
    /// 가짜 탈리들.
    pub tallies: Vec<FakeTally>,
    /// 탈리가 본 `TlIn` 변화 기록.
    pub observations: mpsc::UnboundedReceiver<Observation>,
    /// 엔진 탈리 서버 주소.
    pub server: SocketAddr,
}

/// `check`가 참이 될 때까지 기다린다. 걸린 시간을 돌려주고, 시간이 넘으면 `None`.
pub async fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> Option<Duration> {
    let started = Instant::now();
    loop {
        if check() {
            return Some(started.elapsed());
        }
        if started.elapsed() >= timeout {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

impl Rig {
    /// 가짜 ATEM과 엔진을 띄우고 엔진을 ATEM에 붙인 뒤 탈리를 띄운다.
    pub async fn start(cfg: RigConfig) -> Result<Rig, String> {
        let atem = FakeAtem::start(cfg.atem.clone())
            .await
            .map_err(|e| format!("가짜 ATEM 시작 실패: {e}"))?;
        let engine = Engine::start(cfg.engine.clone()).map_err(|e| e.to_string())?;
        let listening = wait_until(Duration::from_secs(5), || {
            let server = engine.snapshot().server;
            server.socket == ServerState::Listening && server.port != 0
        })
        .await;
        if listening.is_none() {
            return Err(format!(
                "탈리 서버가 열리지 않음: {:?}",
                engine.snapshot().server.socket
            ));
        }
        let server = SocketAddr::from(([127, 0, 0, 1], engine.snapshot().server.port));
        engine
            .connect(&atem.addr().to_string())
            .map_err(|e| e.to_string())?;

        let (tx, observations) = mpsc::unbounded_channel();
        let tallies = (0..cfg.tallies)
            .map(|i| {
                let tally_no = (i % atem_proto::MAX_TALLY) as u8 + 1;
                let mut tally_cfg = FakeTallyConfig::new(server, tally_no);
                tally_cfg.loss = cfg.tally_loss;
                tally_cfg.seed = cfg.atem.seed.wrapping_mul(1000) + i as u64;
                tally_cfg.timeout = cfg.tally_timeout;
                FakeTally::spawn(i, tally_cfg, Some(tx.clone()))
            })
            .collect();
        Ok(Rig {
            atem,
            engine,
            tallies,
            observations,
            server,
        })
    }

    /// 엔진이 ATEM에 붙고 모든 탈리가 `TlIn`을 받을 때까지 기다린다.
    pub async fn wait_ready(&self, timeout: Duration) -> Result<Duration, String> {
        wait_until(timeout, || {
            self.engine.snapshot().atem.state == AtemState::Connected
                && self.tallies.iter().all(|t| {
                    let view = t.view();
                    view.connected && !view.rejected && !view.flags.is_empty()
                })
        })
        .await
        .ok_or_else(|| {
            let connected = self.tallies.iter().filter(|t| t.view().connected).count();
            format!(
                "{timeout:?} 안에 준비되지 않음: ATEM {:?}, 탈리 {connected}/{}",
                self.engine.snapshot().atem.state,
                self.tallies.len()
            )
        })
    }

    /// 모든 탈리의 불이 `expected(탈리 번호)`와 같아질 때까지 기다린다.
    pub async fn wait_lights(
        &self,
        timeout: Duration,
        expected: impl Fn(u8) -> u8,
    ) -> Result<Duration, String> {
        wait_until(timeout, || {
            self.tallies
                .iter()
                .all(|t| t.light() == expected(t.tally_no()))
        })
        .await
        .ok_or_else(|| {
            let wrong: Vec<String> = self
                .tallies
                .iter()
                .filter(|t| t.light() != expected(t.tally_no()))
                .take(8)
                .map(|t| {
                    format!(
                        "탈리 {}번: {} (기대 {})",
                        t.tally_no(),
                        t.light(),
                        expected(t.tally_no())
                    )
                })
                .collect();
            format!("{timeout:?} 안에 불이 맞지 않음: {}", wrong.join(", "))
        })
    }
}

/// 지금까지 쌓인 `TlIn` 변화 기록을 모두 꺼낸다(받은 순서). 가짜 탈리는 받은 `TlIn`의 내용이 바로 앞과 다를
/// 때만 기록하므로, 한 탈리의 기록을 이으면 그 탈리가 본 값의 변화 순서가 된다.
pub fn drain_observations(
    observations: &mut mpsc::UnboundedReceiver<Observation>,
) -> Vec<Observation> {
    let mut seen = Vec::new();
    while let Ok(observation) = observations.try_recv() {
        seen.push(observation);
    }
    seen
}

/// 가짜 ATEM과 가짜 탈리가 받은 것 가운데 표준이 아닌 것이 있으면 그 설명을 돌려준다(없으면 `None`).
/// - 가짜 ATEM: 표준 Hello(20바이트)와 명령 없는 12바이트 헤더 밖의 패킷을 받았는지.
/// - 가짜 탈리: `TlIn` 밖의 명령을 받았는지.
///
/// "표준 패킷만 오갔다"는 확인이다. "ATEM이 무언가를 받았다", "탈리가 `TlIn`을 받았다"는 부르는 쪽이 따로 본다.
pub fn nonstandard_traffic(atem: &FakeAtem, tallies: &[FakeTally]) -> Option<String> {
    let unexpected = atem.unexpected_packets();
    if !unexpected.is_empty() {
        return Some(format!(
            "가짜 ATEM이 표준이 아닌 패킷을 받음: {unexpected:02x?}"
        ));
    }
    tallies.iter().find_map(|tally| {
        let commands = tally.view().commands;
        commands.iter().any(|name| name != "TlIn").then(|| {
            format!(
                "탈리 {}번이 TlIn 밖의 명령을 받음: {commands:?}",
                tally.tally_no()
            )
        })
    })
}

/// M/E 1 Program/Preview가 `program`/`preview`일 때 항등 매핑에서 탈리 `no`번의 불.
pub fn expected_light(no: u8, program: u16, preview: u16) -> u8 {
    let no = u16::from(no);
    u8::from(no == program) | (u8::from(no == preview) << 1)
}
