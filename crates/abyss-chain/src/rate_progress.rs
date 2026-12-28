//! How far the background work on stored statistics has come (`/api/stats` -> `backfill`).

use std::sync::atomic::{AtomicU64, Ordering};

/// Counters since start-up.
#[derive(Debug, Default)]
pub(crate) struct RateProgress {
    healed: AtomicU64,
    refined: AtomicU64,
}

impl RateProgress {
    /// Count a stored record brought up to date from what was stored.
    pub(crate) fn note_healed(&self) {
        self.healed.fetch_add(1, Ordering::Relaxed);
    }

    /// Count a block resolved for its exact rates.
    pub(crate) fn note_refined(&self) {
        self.refined.fetch_add(1, Ordering::Relaxed);
    }

    /// Blocks resolved for exact rates so far.
    pub(crate) fn refined(&self) -> u64 {
        self.refined.load(Ordering::Relaxed)
    }

    /// Records healed so far.
    pub(crate) fn healed(&self) -> u64 {
        self.healed.load(Ordering::Relaxed)
    }
}
