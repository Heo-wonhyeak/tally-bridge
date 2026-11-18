//! TallyBridge 시뮬레이터.
//!
//! - [`fake_atem`]: ATEM 스위처 흉내(Hello, 상태 덤프, 변경 통지, 재전송, keepalive).
//! - [`fake_tally`]: 탈리 펌웨어의 ATEM 클라이언트 흉내(명세 `docs/protocol.md` §2).
//! - [`fake_web`]: 탈리 웹 설정 페이지 흉내(장소 이동 화면 확인용).
//! - [`bench`]: fake-atem ↔ 엔진 ↔ fake-tally N대를 한 프로세스에서 돌려 지연을 잰다.
//!
//! 펌웨어·라이브러리 소스(GPL)를 옮기지 않고 명세에 적힌 동작만 흉내 낸다.

pub mod bench;
pub mod fake_atem;
pub mod fake_tally;
pub mod fake_web;
pub mod lossy;
pub mod rig;

use std::sync::{Mutex, MutexGuard, PoisonError};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
