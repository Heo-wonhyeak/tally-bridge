//! TallyBridge 시뮬레이터.
//!
//! - [`fake_atem`]: ATEM 스위처 흉내(Hello, 상태 덤프, 변경 통지, 재전송, keepalive).
//! - [`fake_tally`]: 탈리 펌웨어의 ATEM 클라이언트 흉내(명세 `docs/protocol.md` §2).
//! - [`fake_web`]: 탈리 웹 설정 페이지 흉내(장소 이동 화면 확인용).
//! - [`bench`]: fake-atem ↔ 엔진 ↔ fake-tally N대를 한 프로세스에서 돌려 지연을 잰다.
//! - [`link_rig`]: fake-atem ↔ 보내는 엔진 ↔ (유실 중계기) ↔ 받는 엔진 ↔ fake-tally N대(두 대 연동).
//! - [`proxy`]: 두 엔진 사이에 유실·끊김을 넣는 UDP 중계기.
//! - [`hello_only`]: 표준 Hello에만 답하는 서비스(TallyBridge가 아닌 상대) 흉내.
//!
//! 펌웨어·라이브러리 소스(GPL)를 옮기지 않고 명세에 적힌 동작만 흉내 낸다.

pub mod bench;
pub mod fake_atem;
pub mod fake_tally;
pub mod fake_web;
pub mod hello_only;
pub mod link_rig;
pub mod lossy;
pub mod proxy;
pub mod rig;

use std::sync::{Mutex, MutexGuard, PoisonError};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
