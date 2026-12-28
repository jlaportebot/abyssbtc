//! Sampling the live mempool into the recorded history, and persisting it.

use crate::core::Core;
use crate::history::{band_of, Interval, BAND_COUNT, KEEP_SECONDS, SAMPLE_SECONDS};
use crate::mempool_feed::now_secs;
use abyss_core::api::{HistoryRange, MempoolHistory};
use abyss_core::{Fresh, Freshness};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A sample is taken this long after the start of its 10 s slot.
const SAMPLE_OFFSET: Duration = Duration::from_millis(500);
/// Reconcile intervals without a completed pass after which the model is not trusted.
const STALE_AFTER_RECONCILES: u64 = 2;
/// How often expired records are deleted.
const TRIM_EVERY: u32 = 3_600;

/// Restore the persisted history, then sample every 10 s until the engine stops.
pub(crate) async fn run_recorder(core: Arc<Core>) {
    core.restore_history(now_secs()).await;
    let mut stop = core.stop_signal();
    while !core.stopped() {
        tokio::select! {
            () = tokio::time::sleep(until_next_sample()) => {}
            _ = stop.changed() => return,
        }
        core.record_mempool(now_secs()).await;
    }
}

fn until_next_sample() -> Duration {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let slot = Duration::from_secs(u64::from(SAMPLE_SECONDS));
    let into = Duration::from_nanos((since.as_nanos() % slot.as_nanos()) as u64);
    slot - into + SAMPLE_OFFSET
}

impl Core {
    pub(crate) async fn restore_history(&self, now: u32) {
        let from = now.saturating_sub(KEEP_SECONDS);
        let records = self
            .store_call(move |s| {
                s.trim_mempool_minutes(from)?;
                s.mempool_minutes(from)
            })
            .await;
        let records = records.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "failed to restore the mempool history");
            Vec::new()
        });
        let old = records
            .iter()
            .filter(|(_, r)| Interval::has_old_bands(r))
            .count();
        if old > 0 {
            tracing::warn!(
                skipped = old,
                "skipping mempool history with the old fee bands"
            );
        }
        self.history.lock().restore(
            records
                .iter()
                .filter_map(|(time, record)| Interval::decode(*time, record)),
        );
    }

    /// One tick at `now`: sample the pool if it can be trusted, and persist a finished minute.
    pub(crate) async fn record_mempool(self: &Arc<Self>, now: u32) {
        // The sample walks the whole pool under its read lock: milliseconds for a full one.
        let core = Arc::clone(self);
        let sample = self
            .blocking(move || core.mempool_sample(now))
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "mempool history: sample failed");
                None
            });
        let finished = {
            let mut history = self.history.lock();
            // Before adding: the newest finished minute may be the one the sample leaves.
            let finished = history.closed_minute(now);
            if let Some(sample) = &sample {
                history.add(sample);
            }
            finished
        };
        if let Some(minute) = finished {
            self.persist_minute(minute).await;
        }
    }

    async fn persist_minute(&self, minute: Interval) {
        let written = self
            .store_call(move |s| {
                if minute.start % TRIM_EVERY == 0 {
                    s.trim_mempool_minutes(minute.start.saturating_sub(KEEP_SECONDS))?;
                }
                s.put_mempool_minute(minute.start, &minute.encode())
            })
            .await;
        if let Err(e) = written {
            tracing::warn!(error = %e, "failed to persist the mempool history");
        }
    }

    /// The pool as it is now; `None` while it is bootstrapping or has lost touch with the node.
    fn mempool_sample(&self, now: u32) -> Option<Interval> {
        let max_age = self.cfg.mempool_reconcile_secs * STALE_AFTER_RECONCILES;
        let confirmed = self.mempool.confirmed_at.load(Ordering::Acquire);
        if !self.mempool.bootstrapped.load(Ordering::Acquire)
            || confirmed == 0
            || u64::from(now.saturating_sub(confirmed)) > max_age
        {
            return None;
        }
        let fees = self.mempool.snapshot().fees;
        let mut sample = Interval {
            start: now,
            samples: 1,
            count: 0,
            total_fee: 0,
            bands: [0; BAND_COUNT],
            min_fee_rate: f64::INFINITY,
            fastest: fees.fastest,
            half_hour: fees.half_hour,
            hour: fees.hour,
        };
        self.mempool.for_each_tx(|fee, vsize| {
            sample.count += 1;
            sample.total_fee += fee;
            sample.bands[band_of(fee, vsize)] += u64::from(vsize);
            let rate = fee as f64 / f64::from(vsize.max(1));
            sample.min_fee_rate = sample.min_fee_rate.min(rate);
        });
        sample.min_fee_rate = if sample.count == 0 {
            0.0
        } else {
            abyss_core::fee::round_rate(sample.min_fee_rate)
        };
        Some(sample)
    }

    /// `Explorer::mempool_history`: from memory, valid until the next interval completes.
    pub(crate) fn mempool_history_query(
        &self,
        range: HistoryRange,
        now: u32,
    ) -> Fresh<Arc<MempoolHistory>> {
        let (history, restored) = {
            let history = self.history.lock();
            (history.render(range, now), history.is_restored())
        };
        // Until the persisted records are loaded the answer is about to change.
        let left = if restored {
            range.step() - now % range.step()
        } else {
            1
        };
        let freshness = Freshness::MaxAge(Duration::from_secs(u64::from(left)));
        Fresh::new(Arc::new(history), freshness)
    }
}
