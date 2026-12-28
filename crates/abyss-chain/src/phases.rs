//! Cheap per-phase duration histograms for the engine, exposed through `/api/stats`.
//!
//! One `hdrhistogram` per engine phase plus a running total of recorded microseconds.
//! Recording is deliberately inexpensive: one short-held parking_lot lock and one
//! atomic add, no allocation.

use abyss_core::api::PhaseStats;
use hdrhistogram::Histogram;
use parking_lot::Mutex;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Engine phases whose durations are recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    BlockResolve,
    BlockResolveRest,
    BlockResolveV3,
    BlockResolveBuild,
    BlockResolvePersist,
    BlockInfo,
    BlockRaw,
    TxResolve,
    TxRpc,
    TxOutspends,
    AddressFirstRows,
    AddressBatch,
    ElectrsCatchUp,
    MempoolSnapshot,
}

const PHASE_COUNT: usize = 14;

/// `snapshot` keys, in the same order as [`Phase`].
const PHASE_NAMES: [&str; PHASE_COUNT] = [
    "block.resolve",
    "block.resolve.rest",
    "block.resolve.v3",
    "block.resolve.build",
    "block.resolve.persist",
    "block.info",
    "block.raw",
    "tx.resolve",
    "tx.rpc",
    "tx.outspends",
    "address.first_rows",
    "address.batch",
    "electrs.catch_up",
    "mempool.snapshot",
];

/// Largest recordable duration, µs (600 s); larger values saturate at this bound.
const HISTOGRAM_MAX_US: u64 = 600_000_000;
/// Smallest recordable duration, µs; smaller values saturate at 1 µs.
const HISTOGRAM_MIN_US: u64 = 1;
/// Significant decimal digits kept by each histogram (~1 % precision).
const HISTOGRAM_SIGFIG: u8 = 2;
/// Microseconds per millisecond.
const US_PER_MS: u64 = 1_000;

/// One histogram per phase plus a running total of recorded microseconds per phase.
pub(crate) struct Phases {
    hists: [Mutex<Histogram<u64>>; PHASE_COUNT],
    total_us: [AtomicU64; PHASE_COUNT],
}

impl Phases {
    /// Empty histograms for every phase.
    pub(crate) fn new() -> Self {
        Self {
            hists: std::array::from_fn(|_| {
                Mutex::new(
                    Histogram::new_with_bounds(
                        HISTOGRAM_MIN_US,
                        HISTOGRAM_MAX_US,
                        HISTOGRAM_SIGFIG,
                    )
                    .expect("constant histogram bounds are valid"),
                )
            }),
            total_us: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// Record one completed occurrence of `phase`.
    ///
    /// Values above `HISTOGRAM_MAX_US` saturate in the histogram, but the real (unclamped)
    /// duration still feeds `total_us` (saturating on overflow).
    pub(crate) fn record(&self, phase: Phase, took: Duration) {
        let index = phase as usize;
        let micros = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
        self.hists[index]
            .lock()
            .saturating_record(micros.min(HISTOGRAM_MAX_US));
        let mut current = self.total_us[index].load(Ordering::Relaxed);
        loop {
            let merged = current.saturating_add(micros);
            match self.total_us[index].compare_exchange_weak(
                current,
                merged,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }

    /// One [`PhaseStats`] per phase, in enum order; phases with zero occurrences are included.
    pub(crate) fn snapshot(&self) -> Vec<(&'static str, PhaseStats)> {
        PHASE_NAMES
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let hist = self.hists[index].lock();
                let total_us = self.total_us[index].load(Ordering::Relaxed);
                (
                    *name,
                    PhaseStats {
                        count: hist.len(),
                        p50_us: hist.value_at_quantile(0.50),
                        p90_us: hist.value_at_quantile(0.90),
                        p99_us: hist.value_at_quantile(0.99),
                        max_us: hist.max(),
                        total_ms: total_us / US_PER_MS,
                    },
                )
            })
            .collect()
    }
}

/// Await `fut`, record its duration under `phase` (also on error), return its output.
pub(crate) async fn timed<T>(phases: &Phases, phase: Phase, fut: impl Future<Output = T>) -> T {
    let started = Instant::now();
    let result = fut.await;
    phases.record(phase, started.elapsed());
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_percentiles_of_known_samples() {
        let phases = Phases::new();
        for i in 1..=1000 {
            phases.record(Phase::TxRpc, Duration::from_micros(i));
        }
        let stats: std::collections::BTreeMap<&'static str, PhaseStats> =
            phases.snapshot().into_iter().collect();
        let s = stats.get("tx.rpc").expect("tx.rpc phase present");
        assert_eq!(s.count, 1000);
        // uniform 1..1000 µs: exact p50 = 500, p90 = 900, p99 = 990; a reported percentile is the
        // highest value equivalent to the true one at this precision, so it can sit slightly above
        // it — allow 2 % around the exact value. count and total_ms stay exact.
        assert!((490..=510).contains(&s.p50_us), "p50_us = {}", s.p50_us);
        assert!((882..=918).contains(&s.p90_us), "p90_us = {}", s.p90_us);
        assert!((970..=1010).contains(&s.p99_us), "p99_us = {}", s.p99_us);
        assert!((980..=1020).contains(&s.max_us), "max_us = {}", s.max_us);
        assert_eq!(s.total_ms, 500);
    }

    #[test]
    fn phases_snapshot_lists_every_phase_in_order() {
        let phases = Phases::new();
        let names: Vec<&'static str> = phases.snapshot().iter().map(|(n, _)| *n).collect();
        assert_eq!(names, PHASE_NAMES);
        for (_, stats) in phases.snapshot() {
            assert_eq!(stats.count, 0);
            assert_eq!(stats.total_ms, 0);
        }
    }

    #[test]
    fn phases_saturates_above_600_seconds() {
        let phases = Phases::new();
        phases.record(Phase::BlockRaw, Duration::from_secs(700));
        let stats: std::collections::BTreeMap<&'static str, PhaseStats> =
            phases.snapshot().into_iter().collect();
        let s = stats.get("block.raw").expect("block.raw phase present");
        assert_eq!(s.count, 1);
        // histogram saturates at the 600 s bound (precision may round it up slightly),
        // but total_ms tracks the real 700 s value.
        assert!(
            s.max_us >= 600_000_000 && s.max_us <= 606_000_000,
            "max_us = {}",
            s.max_us
        );
        assert_eq!(s.total_ms, 700_000);
    }
}
