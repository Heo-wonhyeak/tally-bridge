//! TallyBridge 엔진.
//!
//! PC가 (A) 실제 ATEM에 클라이언트로 붙고 (B) UDP 9910에서 탈리(ESP8266 펌웨어)용 가짜 ATEM
//! 서버가 되어, ATEM의 Program/Preview 상태를 탈리에게 중계한다. UI는 이 크레이트의
//! [`Engine`]/[`EngineHandle`]만 쓴다.
//!
//! ```no_run
//! use tallybridge_engine::{Engine, EngineOptions};
//!
//! let engine = Engine::start(EngineOptions::default())?;
//! let mut events = engine.subscribe();
//! engine.connect("192.168.10.240")?;
//! let snapshot = engine.snapshot();
//! println!("{:?}", snapshot.atem.state);
//! # let _ = &mut events;
//! # Ok::<(), tallybridge_engine::EngineError>(())
//! ```

mod addrwatch;
mod atem_client;
pub mod config;
pub mod defaults;
mod discovery;
mod engine;
pub mod link;
pub mod logging;
pub mod mixer;
pub mod model;
pub mod netprobe;
mod netwatch;
mod overlay;
pub mod probe;
mod signal;
mod tally_server;
mod util;

pub use addrwatch::MAX_WATCHED;
pub use defaults::{
    Timings, DEFAULT_MODE, DEFAULT_SIGNAL_POLL_SECS, DIAG_DEFAULT_COUNT, DIAG_DEFAULT_INTERVAL_MS,
    DIAG_MAX_COUNT, DIAG_MAX_INTERVAL_MS, DIAG_MIN_INTERVAL_MS, IDENTIFY_BLINKS, IDENTIFY_OFF,
    IDENTIFY_ON, LINK_MIN_PEER_PROTO, LINK_PORT, LINK_PROTO_VERSION, MAX_LINK_PEERS,
    MAX_TALLY_CLIENTS, TALLY_PORT, TALLY_SLOTS,
};
pub use discovery::{SERVICE_BLACKMAGIC, SERVICE_SWITCHER};
pub use engine::{Engine, EngineError, EngineHandle, EngineOptions, LinkTargetGuard};
pub use model::*;
pub use netwatch::list_ipv4;
