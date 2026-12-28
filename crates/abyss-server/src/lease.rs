//! A place held for a body that no task of ours drives.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::OwnedSemaphorePermit;
use tokio::task::AbortHandle;

/// The permit, until whichever of the lease and its timer takes it first.
type Held = Arc<Mutex<Option<OwnedSemaphorePermit>>>;

/// Holds a permit until dropped, or until its lifetime ends, whichever comes first. A body that
/// is only polled while its reader takes bytes cannot time itself out.
pub(crate) struct Lease {
    held: Held,
    timer: AbortHandle,
}

impl Drop for Lease {
    /// The permit is free as soon as this returns: a finished download frees its place at once.
    fn drop(&mut self) {
        release(&self.held);
        self.timer.abort();
    }
}

fn release(held: &Held) {
    drop(held.lock().unwrap_or_else(PoisonError::into_inner).take());
}

/// Keep `permit` for as long as the lease lives, at most `lifetime`.
pub(crate) fn lease(permit: OwnedSemaphorePermit, lifetime: Duration) -> Lease {
    let held: Held = Arc::new(Mutex::new(Some(permit)));
    let expired = Arc::clone(&held);
    let timer = tokio::spawn(async move {
        tokio::time::sleep(lifetime).await;
        release(&expired);
    });
    Lease {
        held,
        timer: timer.abort_handle(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Semaphore;

    #[tokio::test(start_paused = true)]
    async fn a_lease_returns_its_permit_when_dropped_or_after_its_lifetime() {
        let slots = Arc::new(Semaphore::new(1));
        let take = || Arc::clone(&slots).try_acquire_owned().expect("free");
        let life = Duration::from_secs(60);
        drop(lease(take(), life));
        assert_eq!(slots.available_permits(), 1);
        let _held = lease(take(), life);
        tokio::time::sleep(life / 2).await;
        assert_eq!(slots.available_permits(), 0);
        tokio::time::sleep(life).await;
        assert_eq!(slots.available_permits(), 1);
    }
}
