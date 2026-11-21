//! 두 대 연동 시험대: 가짜 ATEM ↔ 보내는 엔진 ↔ (유실 중계기) ↔ 받는 엔진 ↔ 가짜 탈리 N대.
//!
//! 모두 한 프로세스·루프백에서 돈다. 받는 엔진은 중계기 주소로 붙으므로 중계기로 링크 유실·끊김을
//! 흉내 낼 수 있다.

use std::net::SocketAddr;
use std::time::Duration;

use tallybridge_engine::{AtemState, Engine, EngineOptions, LinkState, ServerState, Snapshot};
use tokio::sync::mpsc;

use crate::fake_atem::{FakeAtem, FakeAtemConfig};
use crate::fake_tally::{FakeTally, FakeTallyConfig, Observation};
use crate::proxy::UdpProxy;
use crate::rig::{sim_engine_options, wait_until};

/// 시험대 설정.
#[derive(Debug, Clone)]
pub struct LinkRigConfig {
    /// 받는 엔진에 붙일 가짜 탈리 수(번호 1부터).
    pub tallies: usize,
    /// 가짜 ATEM 설정.
    pub atem: FakeAtemConfig,
    /// 보내는 엔진 옵션.
    pub sender: EngineOptions,
    /// 받는 엔진 옵션.
    pub receiver: EngineOptions,
    /// 링크(중계기) 양방향 유실 확률.
    pub link_loss: f64,
    /// 탈리 쪽 양방향 유실 확률.
    pub tally_loss: f64,
}

impl LinkRigConfig {
    /// 유실 없는 기본 구성.
    pub fn new(tallies: usize, inputs: usize) -> LinkRigConfig {
        LinkRigConfig {
            tallies,
            atem: FakeAtemConfig {
                inputs,
                ..FakeAtemConfig::default()
            },
            // 보내는 쪽은 '이 PC에서 보내기'를 켠다(기본은 꺼짐).
            sender: EngineOptions {
                link_send: Some(true),
                ..sim_engine_options()
            },
            receiver: sim_engine_options(),
            link_loss: 0.0,
            tally_loss: 0.0,
        }
    }

    /// ATEM 쪽, 링크, 탈리 쪽 모두에 같은 유실 확률을 건다.
    pub fn with_loss(mut self, loss: f64) -> LinkRigConfig {
        self.atem.loss = loss;
        self.link_loss = loss;
        self.tally_loss = loss;
        self
    }
}

/// 돌아가는 시험대.
pub struct LinkRig {
    /// 가짜 ATEM.
    pub atem: FakeAtem,
    /// 보내는 엔진(ATEM에 붙음).
    pub sender: Engine,
    /// 받는 엔진(탈리가 붙음).
    pub receiver: Engine,
    /// 두 엔진 사이 중계기.
    pub proxy: UdpProxy,
    /// 받는 엔진에 붙은 가짜 탈리.
    pub tallies: Vec<FakeTally>,
    /// 탈리가 본 `TlIn` 변화 기록.
    pub observations: mpsc::UnboundedReceiver<Observation>,
    /// 보내는 엔진의 연동 주소(중계기를 거치지 않는 주소).
    pub sender_link: SocketAddr,
    /// 받는 엔진의 탈리 서버 주소.
    pub receiver_server: SocketAddr,
}

/// 엔진의 탈리 서버와 연동 포트가 열릴 때까지 기다리고 (탈리 주소, 연동 주소)를 돌려준다.
pub async fn wait_listening(engine: &Engine) -> Result<(SocketAddr, SocketAddr), String> {
    let ok = wait_until(Duration::from_secs(5), || {
        let s = engine.snapshot();
        s.server.socket == ServerState::Listening
            && s.server.port != 0
            && s.link.socket == ServerState::Listening
            && s.link.port != 0
    })
    .await;
    if ok.is_none() {
        let s = engine.snapshot();
        return Err(format!(
            "포트가 열리지 않음: 탈리 {:?}, 연동 {:?}",
            s.server.socket, s.link.socket
        ));
    }
    let s = engine.snapshot();
    Ok((
        SocketAddr::from(([127, 0, 0, 1], s.server.port)),
        SocketAddr::from(([127, 0, 0, 1], s.link.port)),
    ))
}

/// 받는 엔진의 출처 상태.
pub fn source_state(snapshot: &Snapshot) -> Option<LinkState> {
    snapshot.link.source.as_ref().map(|s| s.state)
}

impl LinkRig {
    /// 가짜 ATEM, 두 엔진, 중계기를 띄우고 보내는 엔진을 ATEM에, 받는 엔진을 보내는 엔진에 붙인 뒤
    /// 받는 엔진에 탈리를 붙인다.
    pub async fn start(cfg: LinkRigConfig) -> Result<LinkRig, String> {
        let atem = FakeAtem::start(cfg.atem.clone())
            .await
            .map_err(|e| format!("가짜 ATEM 시작 실패: {e}"))?;
        let sender = Engine::start(cfg.sender.clone()).map_err(|e| e.to_string())?;
        let receiver = Engine::start(cfg.receiver.clone()).map_err(|e| e.to_string())?;
        let (_, sender_link) = wait_listening(&sender).await?;
        let (receiver_server, _) = wait_listening(&receiver).await?;
        let proxy = UdpProxy::start(sender_link, cfg.link_loss, cfg.atem.seed.wrapping_add(77))
            .await
            .map_err(|e| format!("중계기 시작 실패: {e}"))?;
        sender
            .connect(&atem.addr().to_string())
            .map_err(|e| e.to_string())?;
        receiver
            .connect_link(&proxy.addr().to_string())
            .map_err(|e| e.to_string())?;
        let (tx, observations) = mpsc::unbounded_channel();
        let tallies = (0..cfg.tallies)
            .map(|i| {
                let tally_no = (i % atem_proto::MAX_TALLY) as u8 + 1;
                let mut tally_cfg = FakeTallyConfig::new(receiver_server, tally_no);
                tally_cfg.loss = cfg.tally_loss;
                tally_cfg.seed = cfg.atem.seed.wrapping_mul(1000) + i as u64;
                FakeTally::spawn(i, tally_cfg, Some(tx.clone()))
            })
            .collect();
        Ok(LinkRig {
            atem,
            sender,
            receiver,
            proxy,
            tallies,
            observations,
            sender_link,
            receiver_server,
        })
    }

    /// 보내는 엔진이 ATEM에, 받는 엔진이 보내는 엔진에 붙고 모든 탈리가 `TlIn`을 받을 때까지 기다린다.
    pub async fn wait_ready(&self, timeout: Duration) -> Result<Duration, String> {
        // 받는 쪽 연결됨과 보내는 쪽 목록은 각 엔진이 따로 게시한다(보내는 쪽은 첫 상태를 보낸 뒤 목록을 게시).
        // 둘 다 참일 때까지 함께 기다린다(준비 뒤 `receivers[0]`을 읽는 시험이 빈 목록을 보지 않게).
        wait_until(timeout, || {
            self.sender.snapshot().atem.state == AtemState::Connected
                && !self.sender.snapshot().link.receivers.is_empty()
                && source_state(&self.receiver.snapshot()) == Some(LinkState::Connected)
                && self.tallies.iter().all(|t| {
                    let view = t.view();
                    view.connected && !view.rejected && !view.flags.is_empty()
                })
        })
        .await
        .ok_or_else(|| {
            let connected = self.tallies.iter().filter(|t| t.view().connected).count();
            format!(
                "{timeout:?} 안에 준비되지 않음: 보내는 쪽 ATEM {:?}, 받는 쪽 {:?}, 탈리 {connected}/{}",
                self.sender.snapshot().atem.state,
                source_state(&self.receiver.snapshot()),
                self.tallies.len()
            )
        })
    }

    /// 지금 모든 탈리의 불이 `expected(탈리 번호)`와 같은지(다른 조건과 함께 한 번에 기다릴 때 쓴다).
    pub fn lights_are(&self, expected: impl Fn(u8) -> u8) -> bool {
        self.tallies
            .iter()
            .all(|t| t.light() == expected(t.tally_no()))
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

    /// 모든 탈리가 꺼질 때까지 걸린 시간.
    pub async fn wait_dark(&self, timeout: Duration) -> Result<Duration, String> {
        self.wait_lights(timeout, |_| 0).await
    }
}
