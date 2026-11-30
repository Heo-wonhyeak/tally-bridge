//! 엔진 상태를 화면으로 흘려보내는 펌프.
//!
//! 엔진 이벤트가 폭주해도(방송 전환이 잦을 때) 화면 갱신은 초당 [`MAX_UPDATES_PER_SEC`]번으로
//! 묶는다. 이벤트 하나하나를 보내지 않고 "바뀌었음"만 표시해 두었다가 다음 틱에 스냅샷 한 장을
//! 보낸다. 바뀐 것이 없어도 1초마다 보내 "마지막 수신 n초 전" 같은 값이 흐른다.
//!
//! 펌프는 자기 스레드에서 돈다. 화면이 느리거나 멈춰도 엔진(중계)은 영향을 받지 않는다. 엔진의
//! 이벤트 채널이 밀려 `Lagged`가 나도 다음 스냅샷이 전체 상태를 담으므로 잃는 것이 없다.
//!
//! 이 PC가 있는 장소의 탈리 주소를 엔진의 주소 감시에 넘기는 일도 여기서 주기적으로 한다.

use std::net::Ipv4Addr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter};
use tokio::sync::broadcast::error::RecvError;
use tracing::warn;

use crate::core::Core;

/// 화면 갱신 상한(초당).
pub const MAX_UPDATES_PER_SEC: u32 = 4;
/// 화면으로 보내는 이벤트 이름.
pub const SNAPSHOT_EVENT: &str = "tb:snapshot";
/// 바뀐 것이 없어도 보내는 간격.
const HEARTBEAT: Duration = Duration::from_secs(1);
/// 주소 감시 목록을 다시 만드는 간격.
const WATCH_REFRESH: Duration = Duration::from_secs(5);

/// 펌프를 띄운다.
pub fn spawn(app: AppHandle, core: Arc<Core>) {
    let spawned = std::thread::Builder::new()
        .name("tallybridge-ui-pump".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    warn!(%e, "화면 갱신 런타임을 만들지 못함");
                    return;
                }
            };
            runtime.block_on(run(app, core));
        });
    if let Err(e) = spawned {
        warn!(%e, "화면 갱신 스레드를 만들지 못함");
    }
}

/// 이 PC가 있는 장소의 탈리 주소(감시 대상).
fn watch_list(core: &Core) -> Vec<Ipv4Addr> {
    let local: Vec<Ipv4Addr> = core
        .handle
        .snapshot()
        .network
        .addrs
        .iter()
        .map(|addr| addr.ip)
        .collect();
    core.sites.local_site_addresses(&local)
}

async fn run(app: AppHandle, core: Arc<Core>) {
    let mut events = core.handle.subscribe();
    let mut tick =
        tokio::time::interval(Duration::from_millis(1000 / u64::from(MAX_UPDATES_PER_SEC)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    let mut last_emit: Option<Instant> = None;
    let mut last_watch: Option<Instant> = None;
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(_) | Err(RecvError::Lagged(_)) => dirty = true,
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => {
                if core.quitting.load(Ordering::SeqCst) {
                    return;
                }
                let heartbeat = last_emit.is_none_or(|at| at.elapsed() >= HEARTBEAT);
                if dirty || heartbeat {
                    let snapshot = core.handle.snapshot();
                    if let Err(e) = app.emit(SNAPSHOT_EVENT, &snapshot) {
                        warn!(%e, "화면으로 상태를 보내지 못함");
                    }
                    dirty = false;
                    last_emit = Some(Instant::now());
                }
                // 번호를 바꾼 탈리가 엔진 목록에 다시 보이면 남은 번호 변경 알림을 보낸다(진행이 끝난 뒤에도).
                core.pending_numbers.flush(&core.handle);
                if last_watch.is_none_or(|at| at.elapsed() >= WATCH_REFRESH) {
                    core.handle.set_address_watch(&watch_list(&core));
                    // 받는 PC에 보낼 카메라 이름(지금 장비의 별칭)도 같은 주기로 맞춘다.
                    let view = core.ui_view(&core.handle.snapshot());
                    core.handle.set_link_labels(
                        view.device_key.as_deref(),
                        &crate::commands::link_labels(&view),
                    );
                    last_watch = Some(Instant::now());
                }
            }
        }
    }
}
