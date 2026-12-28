//! Who is waiting for a shared job, and for how long nobody has been.

use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// The interest in one job; work stops once it has been idle for the grace period.
pub(crate) struct Interest {
    subscribers: watch::Sender<usize>,
    idle_since: Mutex<Instant>,
}

/// One waiting caller. Dropping the last one starts the idle grace period.
pub(crate) struct Subscription {
    interest: Arc<Interest>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let interest = &self.interest;
        interest.subscribers.send_modify(|n| {
            *n = n.saturating_sub(1);
            if *n == 0 {
                *interest.idle_since.lock() = Instant::now();
            }
        });
    }
}

impl Interest {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            subscribers: watch::channel(0).0,
            idle_since: Mutex::new(Instant::now()),
        })
    }

    /// Register a waiting caller. Callers hold the jobs lock so the job cannot stop meanwhile.
    pub(crate) fn join(self: &Arc<Self>) -> Subscription {
        self.subscribers.send_modify(|n| *n += 1);
        Subscription {
            interest: Arc::clone(self),
        }
    }

    /// Callers waiting now.
    pub(crate) fn count(&self) -> usize {
        *self.subscribers.borrow()
    }

    /// True when nobody is waiting and `grace` has passed since the last one left.
    pub(crate) fn idle_beyond(&self, grace: Duration) -> bool {
        self.count() == 0 && self.idle_since.lock().elapsed() >= grace
    }

    /// Resolves once there has been no subscriber for `grace`.
    pub(crate) async fn idle_expired(&self, grace: Duration) {
        let mut rx = self.subscribers.subscribe();
        loop {
            if rx.wait_for(|n| *n == 0).await.is_err() {
                return;
            }
            let deadline = *self.idle_since.lock() + grace;
            let rejoined = tokio::time::timeout_at(deadline, rx.wait_for(|n| *n > 0)).await;
            if rejoined.is_err() {
                return;
            }
        }
    }
}
