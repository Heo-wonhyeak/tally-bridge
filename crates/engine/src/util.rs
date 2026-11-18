//! 작은 공용 도구.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// 뮤텍스를 잠근다. 다른 스레드가 잠근 채 죽었어도 값을 그대로 꺼내 계속 간다.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 현재 시각(유닉스 ms).
pub(crate) fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `Instant`를 벽시계 시각으로 바꾸는 기준점.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    base_instant: Instant,
    base_unix_ms: u64,
}

impl Clock {
    pub(crate) fn new() -> Clock {
        Clock {
            base_instant: Instant::now(),
            base_unix_ms: unix_ms_now(),
        }
    }

    /// `at`의 유닉스 ms.
    pub(crate) fn unix_ms(&self, at: Instant) -> u64 {
        match at.checked_duration_since(self.base_instant) {
            Some(after) => self.base_unix_ms + after.as_millis() as u64,
            None => {
                let before = self.base_instant.duration_since(at).as_millis() as u64;
                self.base_unix_ms.saturating_sub(before)
            }
        }
    }
}

/// `at`에서 `now`까지 지난 ms.
pub(crate) fn age_ms(now: Instant, at: Instant) -> u64 {
    now.saturating_duration_since(at).as_millis() as u64
}
