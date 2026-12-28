//! One global rate limit for the block fetches of address scans, with priorities.

use super::lanes::ScanClass;
use parking_lot::Mutex;
use std::time::Duration;
use tokio::time::Instant;

/// Most tokens of the burst that bulk fetches leave for urgent ones.
const BULK_RESERVE: u32 = 16;

/// Paces callers to `per_sec` acquisitions per second in the long run, after a burst of up to
/// `burst` back-to-back acquisitions (a generic cell rate limiter). A class takes a token only
/// while its reserve stays untouched, so urgent fetches overtake waiting bulk ones.
pub(crate) struct ScanThrottle {
    interval: Duration,
    burst_span: Duration,
    /// Tokens bulk fetches may not use; long scans' openings may not use half of them.
    bulk_reserve: u32,
    next_free: Mutex<Instant>,
    /// Bulk callers wait in line, one at a time.
    bulk_line: tokio::sync::Mutex<()>,
}

impl ScanThrottle {
    /// A limiter allowing `per_sec` acquisitions per second (at least one) and bursts of `burst`
    /// (at least one).
    pub(crate) fn new(per_sec: u32, burst: u32) -> Self {
        let interval = Duration::from_secs(1) / per_sec.max(1);
        let burst_span = interval * burst.saturating_sub(1);
        let now = Instant::now();
        Self {
            interval,
            burst_span,
            bulk_reserve: BULK_RESERVE.min(burst / 2),
            next_free: Mutex::new(now.checked_sub(burst_span).unwrap_or(now)),
            bulk_line: tokio::sync::Mutex::new(()),
        }
    }

    /// Wait until a caller of `class` may start one more fetch.
    pub(crate) async fn acquire(&self, class: ScanClass) {
        let (reserve, _turn) = match class {
            ScanClass::Short => (0, None),
            ScanClass::Opening => (self.bulk_reserve / 2, None),
            ScanClass::Bulk => (self.bulk_reserve, Some(self.bulk_line.lock().await)),
        };
        while let Err(eligible) = self.try_take(reserve) {
            tokio::time::sleep_until(eligible).await;
        }
    }

    /// Take a token if more than `reserve` are there, else say when to look again.
    fn try_take(&self, reserve: u32) -> Result<(), Instant> {
        let mut next_free = self.next_free.lock();
        let now = Instant::now();
        let earliest = now.checked_sub(self.burst_span).unwrap_or(now);
        let slot = (*next_free).max(earliest);
        let eligible = slot + self.interval * reserve;
        if eligible > now {
            return Err(eligible);
        }
        *next_free = slot + self.interval;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn paces_acquisitions_to_the_configured_rate() {
        let throttle = ScanThrottle::new(10, 1);
        let started = Instant::now();
        for _ in 0..51 {
            throttle.acquire(ScanClass::Short).await;
        }
        assert_eq!(started.elapsed(), Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_callers_share_one_budget() {
        let throttle = std::sync::Arc::new(ScanThrottle::new(4, 1));
        let started = Instant::now();
        let calls: Vec<_> = (0..9)
            .map(|_| {
                let throttle = std::sync::Arc::clone(&throttle);
                tokio::spawn(async move { throttle.acquire(ScanClass::Short).await })
            })
            .collect();
        for call in calls {
            call.await.expect("join");
        }
        assert_eq!(started.elapsed(), Duration::from_secs(2));
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_limiter_allows_exactly_one_burst() {
        let throttle = ScanThrottle::new(10, 5);
        tokio::time::sleep(Duration::from_secs(60)).await;
        let started = Instant::now();
        for _ in 0..5 {
            throttle.acquire(ScanClass::Short).await;
        }
        assert_eq!(started.elapsed(), Duration::ZERO);
        throttle.acquire(ScanClass::Short).await;
        assert_eq!(started.elapsed(), Duration::from_millis(100));
        for _ in 0..9 {
            throttle.acquire(ScanClass::Short).await;
        }
        assert_eq!(started.elapsed(), Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn sustained_rate_holds_after_the_burst() {
        let throttle = ScanThrottle::new(10, 4);
        tokio::time::sleep(Duration::from_secs(60)).await;
        let started = Instant::now();
        for _ in 0..44 {
            throttle.acquire(ScanClass::Short).await;
        }
        assert_eq!(started.elapsed(), Duration::from_secs(4));
    }

    #[tokio::test(start_paused = true)]
    async fn bulk_fetches_leave_a_reserve_that_urgent_ones_may_use() {
        let throttle = ScanThrottle::new(10, 32);
        tokio::time::sleep(Duration::from_secs(60)).await;
        let started = Instant::now();
        for _ in 0..16 {
            throttle.acquire(ScanClass::Bulk).await;
        }
        for _ in 0..8 {
            throttle.acquire(ScanClass::Opening).await;
        }
        for _ in 0..8 {
            throttle.acquire(ScanClass::Short).await;
        }
        assert_eq!(started.elapsed(), Duration::ZERO);
        throttle.acquire(ScanClass::Bulk).await;
        assert_eq!(started.elapsed(), Duration::from_millis(1_700));
    }

    #[tokio::test(start_paused = true)]
    async fn an_urgent_fetch_overtakes_waiting_bulk_ones() {
        let throttle = std::sync::Arc::new(ScanThrottle::new(10, 1));
        throttle.acquire(ScanClass::Short).await;
        let slow = std::sync::Arc::clone(&throttle);
        let bulk: Vec<_> = (0..5)
            .map(|_| {
                let throttle = std::sync::Arc::clone(&slow);
                tokio::spawn(async move { throttle.acquire(ScanClass::Bulk).await })
            })
            .collect();
        tokio::task::yield_now().await;
        let started = Instant::now();
        throttle.acquire(ScanClass::Short).await;
        assert!(started.elapsed() <= Duration::from_millis(200));
        for call in bulk {
            call.await.expect("join");
        }
    }
}
