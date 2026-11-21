//! 지연 측정.
//!
//! 가짜 ATEM이 Program/Preview를 바꾸는 패킷을 보내기 직전 시각부터, 각 가짜 탈리가 그 상태를
//! 담은 `TlIn`을 받은 시각까지를 잰다. 모두 같은 프로세스·루프백이라 네트워크 지연은 빠져 있고,
//! 엔진이 더하는 지연(수신 → 합성 → 송신)과 유실 시 재전송 대기가 드러난다.
//!
//! `via_link`를 켜면 두 대 연동 경로(가짜 ATEM → 보내는 엔진 → 중계기 → 받는 엔진 → 탈리)를 잰다.
//! 유실 확률은 ATEM 쪽, 링크(중계기), 탈리 쪽 세 구간 모두에 같이 건다.

use std::time::{Duration, Instant};

use serde::Serialize;
use tallybridge_engine::Mode;
use tokio::sync::mpsc;

use crate::fake_atem::FakeAtem;
use crate::fake_tally::Observation;
use crate::link_rig::{LinkRig, LinkRigConfig};
use crate::rig::{Rig, RigConfig};

/// 벤치 설정.
#[derive(Debug, Clone)]
pub struct BenchConfig {
    /// 탈리 수.
    pub tallies: usize,
    /// ATEM 입력 수.
    pub inputs: usize,
    /// 상태 변경 횟수.
    pub changes: usize,
    /// 양쪽 링크의 유실 확률.
    pub loss: f64,
    /// 변경 사이 쉬는 시간.
    pub interval: Duration,
    /// 난수 시드.
    pub seed: u64,
    /// 엔진의 Hello 수락 재송신 간격을 바꿔 비교할 때 쓴다. `None`이면 엔진 기본값(250ms).
    pub hello_resend: Option<Duration>,
    /// 송출 기준 모드. `None`이면 엔진 기본값(tlin).
    pub mode: Option<Mode>,
    /// 두 대 연동 경로로 잰다.
    pub via_link: bool,
}

/// 벤치 결과(ms).
#[derive(Debug, Clone, Serialize)]
pub struct BenchReport {
    /// 탈리 수.
    pub tallies: usize,
    /// 변경 횟수.
    pub changes: usize,
    /// 유실 확률.
    pub loss: f64,
    /// 난수 시드.
    pub seed: u64,
    /// 송출 기준 모드.
    pub mode: Mode,
    /// 경로: `single`(엔진 하나) 또는 `link`(두 대 연동).
    pub path: &'static str,
    /// 측정된 표본 수(변경 × 탈리 중 제한 시간 안에 도착한 것).
    pub samples: usize,
    /// 제한 시간 안에 도착하지 않은 표본 수.
    pub missing: usize,
    /// 모든 탈리가 처음 준비되기까지 걸린 시간.
    pub ready_ms: f64,
    /// 중앙값.
    pub p50_ms: f64,
    /// 90번째 백분위.
    pub p90_ms: f64,
    /// 99번째 백분위.
    pub p99_ms: f64,
    /// 최댓값.
    pub max_ms: f64,
    /// 평균.
    pub mean_ms: f64,
}

/// 변경 하나가 모든 탈리에 닿기를 기다리는 제한 시간.
const PER_CHANGE_TIMEOUT: Duration = Duration::from_secs(10);

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// 벤치를 돌린다.
pub async fn run(cfg: BenchConfig) -> Result<BenchReport, String> {
    if cfg.via_link {
        return run_link(cfg).await;
    }
    let mut rig_cfg = RigConfig::new(cfg.tallies, cfg.inputs).with_loss(cfg.loss);
    rig_cfg.atem.seed = cfg.seed;
    if let Some(hello_resend) = cfg.hello_resend {
        rig_cfg.engine.timings.tally_hello_resend = hello_resend;
    }
    let mut rig = Rig::start(rig_cfg).await?;
    if let Some(mode) = cfg.mode {
        rig.engine.set_mode(mode);
    }
    let mode = rig.engine.snapshot().mode;
    let ready = rig.wait_ready(Duration::from_secs(120)).await?;
    while rig.observations.try_recv().is_ok() {}
    measure(
        &cfg,
        &rig.atem,
        &mut rig.observations,
        mode,
        "single",
        ready,
    )
    .await
}

/// 두 대 연동 경로로 잰다.
async fn run_link(cfg: BenchConfig) -> Result<BenchReport, String> {
    let mut rig_cfg = LinkRigConfig::new(cfg.tallies, cfg.inputs).with_loss(cfg.loss);
    rig_cfg.atem.seed = cfg.seed;
    if let Some(hello_resend) = cfg.hello_resend {
        rig_cfg.receiver.timings.tally_hello_resend = hello_resend;
    }
    let mut rig = LinkRig::start(rig_cfg).await?;
    if let Some(mode) = cfg.mode {
        rig.sender.set_mode(mode);
    }
    let mode = rig.sender.snapshot().mode;
    let ready = rig.wait_ready(Duration::from_secs(120)).await?;
    while rig.observations.try_recv().is_ok() {}
    measure(&cfg, &rig.atem, &mut rig.observations, mode, "link", ready).await
}

async fn measure(
    cfg: &BenchConfig,
    atem: &FakeAtem,
    observations: &mut mpsc::UnboundedReceiver<Observation>,
    mode: Mode,
    path: &'static str,
    ready: Duration,
) -> Result<BenchReport, String> {
    let inputs = cfg.inputs.max(2) as u16;
    let mut latencies: Vec<f64> = Vec::with_capacity(cfg.changes * cfg.tallies);
    let mut missing = 0usize;
    for change in 0..cfg.changes {
        // 직전 상태(초기값은 Program 1 / Preview 2)와 항상 다른 조합을 고른다.
        let program = (change as u16 + 1) % inputs + 1;
        let preview = (change as u16 + 2) % inputs + 1;
        let mut expected = [0u8; atem_proto::MAX_TALLY];
        expected[usize::from(program) - 1] |= 1;
        expected[usize::from(preview) - 1] |= 2;

        let sent_at = atem.cut(program, preview).await;
        let deadline = Instant::now() + PER_CHANGE_TIMEOUT;
        let mut arrived = vec![false; cfg.tallies];
        let mut count = 0usize;
        while count < cfg.tallies {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let Ok(Some(observation)) = tokio::time::timeout(left, observations.recv()).await
            else {
                break;
            };
            if observation.flags != expected || arrived[observation.index] {
                continue;
            }
            arrived[observation.index] = true;
            count += 1;
            let latency = observation.at.saturating_duration_since(sent_at);
            latencies.push(latency.as_secs_f64() * 1000.0);
        }
        missing += cfg.tallies - count;
        tokio::time::sleep(cfg.interval).await;
    }

    latencies.sort_by(|a, b| a.total_cmp(b));
    let mean = if latencies.is_empty() {
        f64::NAN
    } else {
        latencies.iter().sum::<f64>() / latencies.len() as f64
    };
    Ok(BenchReport {
        tallies: cfg.tallies,
        changes: cfg.changes,
        loss: cfg.loss,
        seed: cfg.seed,
        mode,
        path,
        samples: latencies.len(),
        missing,
        ready_ms: ready.as_secs_f64() * 1000.0,
        p50_ms: percentile(&latencies, 0.50),
        p90_ms: percentile(&latencies, 0.90),
        p99_ms: percentile(&latencies, 0.99),
        max_ms: latencies.last().copied().unwrap_or(f64::NAN),
        mean_ms: mean,
    })
}

#[cfg(test)]
mod tests {
    use super::percentile;

    #[test]
    fn percentiles() {
        let data: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&data, 0.50), 50.0);
        assert_eq!(percentile(&data, 0.99), 99.0);
        assert_eq!(percentile(&data, 1.0), 100.0);
        assert_eq!(percentile(&[7.0], 0.5), 7.0);
        assert!(percentile(&[], 0.5).is_nan());
    }
}
