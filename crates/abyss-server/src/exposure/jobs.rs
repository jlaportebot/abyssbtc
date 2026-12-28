//! On-demand analyses: one task per question, a few at a time, cancelled when nobody asks any
//! more, the answer kept until it is stale.

use abyss_chain::{in_lane, Lane};
use abyss_core::ExplorerError;
use futures_util::FutureExt;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::time::Instant;

/// Bounds of a [`Jobs`] registry.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Analyses computing at once; the others wait their turn.
    pub running: usize,
    /// Analyses running or waiting; a further question is refused.
    pub pending: usize,
    /// Answers and failures kept.
    pub kept: usize,
    /// A job nobody has asked about for this long is cancelled.
    pub unasked: Duration,
    /// A failure answers its error for this long.
    pub failed: Duration,
    /// An answer this young is served although a block has arrived since.
    pub grace: Duration,
}

/// The state of the chain an answer was computed in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// Changes with every block.
    pub generation: u64,
    /// Changes when the cache is cleared (a reorg): nothing from before may be served.
    pub epoch: u64,
}

/// An answer the registry can keep.
pub(crate) trait Answered: Clone + Send + 'static {
    /// How long the answer may be kept at most; `None`: as long as the chain allows.
    fn lifetime(&self) -> Option<Duration> {
        None
    }
}

/// When a job was last asked about; also tells one job from a later one of the same key.
type Asked = Arc<Mutex<Instant>>;

enum Slot<V> {
    Pending(Asked),
    Done { value: V, stamp: Stamp, at: Instant },
    Failed { error: ExplorerError, at: Instant },
}

type Slots<V> = Arc<Mutex<HashMap<String, Slot<V>>>>;

/// Keyed analyses and their answers.
pub(crate) struct Jobs<V> {
    slots: Slots<V>,
    permits: Arc<Semaphore>,
    limits: Limits,
}

/// One job's place in the registry.
struct Job<V> {
    slots: Slots<V>,
    key: String,
    stamp: Stamp,
    asked: Asked,
    limits: Limits,
}

impl<V: Answered> Jobs<V> {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            slots: Arc::default(),
            permits: Arc::new(Semaphore::new(limits.running)),
            limits,
        }
    }

    /// The answer to `key` if it is there, else `None` after making sure that it is being
    /// computed. `stamp` is the state of the chain now; see [`Jobs::serves`] for what is stale.
    /// `prepare` runs at once; `run` waits for one of the running places.
    ///
    /// # Errors
    /// The job's own recent failure, or `TooBusy` when too many questions are pending.
    pub(crate) fn ask<P, R, Fut>(
        &self,
        key: &str,
        stamp: Stamp,
        prepare: P,
        run: R,
    ) -> Result<Option<V>, ExplorerError>
    where
        P: Future + Send + 'static,
        P::Output: Send,
        R: FnOnce(P::Output) -> Fut + Send + 'static,
        Fut: Future<Output = Result<V, ExplorerError>> + Send,
    {
        let mut slots = self.slots.lock();
        if let Some(known) = self.known(slots.get(key), stamp) {
            return known;
        }
        let pending = slots.values().filter(|s| matches!(s, Slot::Pending(_)));
        if pending.count() >= self.limits.pending {
            return Err(ExplorerError::TooBusy(
                "too many analyses are waiting; ask again later".to_owned(),
            ));
        }
        let job = Job {
            slots: Arc::clone(&self.slots),
            key: key.to_owned(),
            stamp,
            asked: Arc::new(Mutex::new(Instant::now())),
            limits: self.limits,
        };
        slots.insert(job.key.clone(), Slot::Pending(Arc::clone(&job.asked)));
        let permits = Arc::clone(&self.permits);
        let work = async move {
            let prepared = prepare.await;
            let _permit = permits.acquire_owned().await.map_err(|_| stopped())?;
            run(prepared).await
        };
        tokio::spawn(in_lane(Lane::Background, job.drive(work)));
        Ok(None)
    }

    /// What `slot` already answers; `None` when a job has to be started.
    fn known(
        &self,
        slot: Option<&Slot<V>>,
        stamp: Stamp,
    ) -> Option<Result<Option<V>, ExplorerError>> {
        match slot? {
            Slot::Pending(asked) => {
                *asked.lock() = Instant::now();
                Some(Ok(None))
            }
            Slot::Done {
                value,
                stamp: of,
                at,
            } => self
                .serves(value, *of, stamp, at.elapsed())
                .then(|| Ok(Some(value.clone()))),
            Slot::Failed { error, at } => {
                (at.elapsed() < self.limits.failed).then(|| Err(error.clone()))
            }
        }
    }

    /// Whether an answer computed at `of`, `age` ago, still answers at `now`.
    fn serves(&self, value: &V, of: Stamp, now: Stamp, age: Duration) -> bool {
        let alive = value.lifetime().is_none_or(|lifetime| age < lifetime);
        let current = of.generation == now.generation || age < self.limits.grace;
        alive && current && of.epoch == now.epoch
    }
}

impl<V: Answered> Job<V> {
    /// Run `work` to its end, or drop it (and every lookup in it) once nobody asks any more.
    async fn drive(self, work: impl Future<Output = Result<V, ExplorerError>>) {
        let work = AssertUnwindSafe(work).catch_unwind();
        tokio::pin!(work);
        loop {
            let deadline = *self.asked.lock() + self.limits.unasked;
            tokio::select! {
                result = &mut work => {
                    let result = result.unwrap_or_else(|_| Err(panicked()));
                    return self.finish(result);
                }
                () = tokio::time::sleep_until(deadline) => {
                    if self.abandon() {
                        return;
                    }
                }
            }
        }
    }

    /// Leave the registry, unless somebody asked meanwhile.
    fn abandon(&self) -> bool {
        let mut slots = self.slots.lock();
        if self.asked.lock().elapsed() < self.limits.unasked {
            return false;
        }
        slots.remove(&self.key);
        true
    }

    fn finish(self, result: Result<V, ExplorerError>) {
        let at = Instant::now();
        let slot = match result {
            Ok(value) => Slot::Done {
                value,
                stamp: self.stamp,
                at,
            },
            Err(error) => {
                tracing::warn!(%error, "analysis failed");
                Slot::Failed { error, at }
            }
        };
        let mut slots = self.slots.lock();
        slots.insert(self.key, slot);
        evict_oldest(&mut slots, self.limits.kept);
    }
}

/// Drop the oldest answers above `kept`.
fn evict_oldest<V>(slots: &mut HashMap<String, Slot<V>>, kept: usize) {
    let mut settled: Vec<(Instant, String)> = slots
        .iter()
        .filter_map(|(key, slot)| match slot {
            Slot::Pending(_) => None,
            Slot::Done { at, .. } | Slot::Failed { at, .. } => Some((*at, key.clone())),
        })
        .collect();
    let excess = settled.len().saturating_sub(kept);
    settled.sort_unstable();
    for (_, key) in settled.into_iter().take(excess) {
        slots.remove(&key);
    }
}

fn stopped() -> ExplorerError {
    ExplorerError::Upstream("the server is stopping".to_owned())
}

fn panicked() -> ExplorerError {
    ExplorerError::Upstream("internal error during the analysis".to_owned())
}

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod tests;
