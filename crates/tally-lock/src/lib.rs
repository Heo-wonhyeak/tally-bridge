//! 탈리 웹 서버 요청 잠금: **같은 탈리로 HTTP 요청이 동시에 두 개 나가지 않게** 한다.
//!
//! 탈리(ESP8266) 웹 서버는 한 번에 클라이언트 하나만 처리한다(명세 `tally-config-api.md` §5.5).
//! 엔진(탈리 번호 읽기, 신호 세기 읽기, 주소 감시의 탈리 확인)과 탈리 장소 이동(설정 읽기·저장,
//! 복구)은 서로 다른 크레이트지만 같은 탈리에 요청을 보낸다. 둘이 이 잠금 하나를 함께 쓰면 탈리
//! 주소별로 한 요청씩만 나간다.
//!
//! 앱은 [`TallyLocks`] 하나를 만들어 엔진(`EngineOptions::tally_locks`)과 장소 이동
//! (`TallyHttp::with_routes_and_locks`)에 같은 것을 넘긴다. 복제하면 같은 잠금 목록을 가리킨다.

use std::collections::HashMap;
use std::fmt;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// 탈리 주소별 요청 잠금 목록. 복제하면 같은 목록을 가리킨다.
#[derive(Clone, Default)]
pub struct TallyLocks {
    inner: Arc<Mutex<HashMap<Ipv4Addr, Arc<AsyncMutex<()>>>>>,
}

/// 쥐고 있는 동안 그 탈리로 다른 요청이 나가지 않는다. 버리면 풀린다.
#[must_use = "버리면 바로 잠금이 풀린다"]
pub struct TallyGuard {
    _guard: OwnedMutexGuard<()>,
}

impl fmt::Debug for TallyLocks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        f.debug_struct("TallyLocks")
            .field("addresses", &count)
            .finish()
    }
}

impl TallyLocks {
    /// 빈 목록.
    pub fn new() -> TallyLocks {
        TallyLocks::default()
    }

    /// 이 탈리 주소의 잠금을 얻을 때까지 기다린다. 먼저 온 요청이 끝나야 다음 요청이 나간다.
    pub async fn lock(&self, ip: Ipv4Addr) -> TallyGuard {
        let lock = {
            let mut map = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(map.entry(ip).or_default())
        };
        TallyGuard {
            _guard: lock.lock_owned().await,
        }
    }

    /// 두 손잡이가 같은 잠금 목록인지.
    pub fn same_as(&self, other: &TallyLocks) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    async fn overlap(locks_a: TallyLocks, locks_b: TallyLocks, a: Ipv4Addr, b: Ipv4Addr) -> usize {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let run = |locks: TallyLocks, ip: Ipv4Addr| {
            let active = active.clone();
            let peak = peak.clone();
            tokio::spawn(async move {
                let _guard = locks.lock(ip).await;
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                active.fetch_sub(1, Ordering::SeqCst);
            })
        };
        let first = run(locks_a, a);
        let second = run(locks_b, b);
        first.await.unwrap();
        second.await.unwrap();
        peak.load(Ordering::SeqCst)
    }

    #[tokio::test]
    async fn same_address_is_serialized_across_clones() {
        let locks = TallyLocks::new();
        let ip = Ipv4Addr::new(192, 168, 0, 51);
        assert_eq!(overlap(locks.clone(), locks.clone(), ip, ip).await, 1);
        assert!(locks.same_as(&locks.clone()));
    }

    #[tokio::test]
    async fn different_addresses_and_separate_lists_do_not_block_each_other() {
        let locks = TallyLocks::new();
        let a = Ipv4Addr::new(192, 168, 0, 51);
        let b = Ipv4Addr::new(192, 168, 0, 52);
        assert_eq!(overlap(locks.clone(), locks.clone(), a, b).await, 2);
        // 따로 만든 목록끼리는 서로를 막지 않는다(그래서 앱은 하나를 함께 넘겨야 한다).
        let other = TallyLocks::new();
        assert!(!locks.same_as(&other));
        assert_eq!(overlap(locks, other, a, a).await, 2);
    }
}
