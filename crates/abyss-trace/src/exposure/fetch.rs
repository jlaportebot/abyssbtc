//! Cached, bounded, concurrent access to the trace source.

use crate::source::TraceSource;
use abyss_core::api::{Outspend, TxDetail};
use abyss_core::{ExplorerError, Txid};
use futures_util::stream::{iter, StreamExt};
use rustc_hash::{FxHashMap, FxHashSet};
use std::future::{ready, Future};
use std::sync::Arc;
use tokio::time::{timeout_at, Instant};

/// What bounds the lookups of one direction.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// Most distinct transactions asked for by the whole analysis so far.
    pub max_nodes: u32,
    /// When to stop starting lookups and waiting for them.
    pub deadline: Instant,
    pub concurrency: usize,
}

impl Limits {
    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// What the cache knows about one lookup.
pub(super) enum Lookup<'a, T> {
    /// Not made, or abandoned unanswered: a limit stopped it.
    Skipped,
    Failed,
    Found(&'a T),
}

type Cache<T> = FxHashMap<Txid, Option<T>>;

fn lookup<T>(cache: &Cache<T>, txid: Txid) -> Lookup<'_, T> {
    match cache.get(&txid) {
        None => Lookup::Skipped,
        Some(None) => Lookup::Failed,
        Some(Some(found)) => Lookup::Found(found),
    }
}

/// Every transaction and outspend list of one analysis. An answered lookup is never repeated; one
/// abandoned at a deadline may be asked again under a later one.
pub(super) struct Fetcher<S> {
    source: Arc<S>,
    limits: Limits,
    /// Every transaction asked for, answered or not.
    asked: FxHashSet<Txid>,
    txs: Cache<Arc<TxDetail>>,
    outspends: Cache<Arc<[Outspend]>>,
}

impl<S: TraceSource> Fetcher<S> {
    pub fn new(source: Arc<S>, limits: Limits) -> Self {
        Self {
            source,
            limits,
            asked: FxHashSet::default(),
            txs: Cache::default(),
            outspends: Cache::default(),
        }
    }

    pub fn expired(&self) -> bool {
        self.limits.expired()
    }

    /// Bound every later lookup by `limits`.
    pub fn limit(&mut self, limits: Limits) {
        self.limits = limits;
    }

    /// Distinct transactions asked for, failed and abandoned ones included.
    pub fn nodes(&self) -> u32 {
        u32::try_from(self.asked.len()).unwrap_or(u32::MAX)
    }

    pub fn tx(&self, txid: Txid) -> Lookup<'_, Arc<TxDetail>> {
        lookup(&self.txs, txid)
    }

    pub fn outspends(&self, txid: Txid) -> Lookup<'_, Arc<[Outspend]>> {
        lookup(&self.outspends, txid)
    }

    /// Fetch distinct `txids` regardless of the node cap; the first failure in their order is
    /// returned. A root still unanswered at the deadline fails with [`ExplorerError::Timeout`].
    pub async fn fetch_roots(
        &mut self,
        txids: &[Txid],
    ) -> Result<Vec<Arc<TxDetail>>, ExplorerError> {
        let source = Arc::clone(&self.source);
        let deadline = self.limits.deadline;
        let call = move |txid| {
            let source = Arc::clone(&source);
            async move {
                let answer = timeout_at(deadline, source.tx(txid)).await;
                answer.unwrap_or_else(|_| Err(unanswered()))
            }
        };
        let concurrency = self.limits.concurrency;
        let mut results: FxHashMap<Txid, _> = fan_out(txids.to_vec(), concurrency, call)
            .await
            .into_iter()
            .collect();
        let mut roots = Vec::with_capacity(txids.len());
        for txid in txids {
            let Some(result) = results.remove(txid) else {
                continue;
            };
            let tx = result.map_err(|error| name_root(*txid, error))?;
            self.asked.insert(*txid);
            self.txs.insert(*txid, Some(Arc::clone(&tx)));
            roots.push(tx);
        }
        Ok(roots)
    }

    /// Fetch the uncached ones of `txids` while the node cap and the deadline allow.
    pub async fn prefetch_txs(&mut self, txids: impl Iterator<Item = Txid>) {
        let missing = self.affordable(txids);
        let source = Arc::clone(&self.source);
        let call = move |txid| {
            let source = Arc::clone(&source);
            async move { source.tx(txid).await }
        };
        for (txid, answer) in fan_out_until(missing, self.limits, call).await {
            self.asked.insert(txid);
            if let Some(result) = answer {
                self.txs.insert(txid, result.map_err(log_failure).ok());
            }
        }
    }

    /// The uncached ones of `txids` the node cap has room for; asking again costs no room.
    fn affordable(&self, txids: impl Iterator<Item = Txid>) -> Vec<Txid> {
        let mut room = self.limits.max_nodes.saturating_sub(self.nodes());
        txids
            .filter(|t| !self.txs.contains_key(t))
            .filter(|t| {
                if self.asked.contains(t) {
                    return true;
                }
                let fits = room > 0;
                room = room.saturating_sub(1);
                fits
            })
            .collect()
    }

    /// Fetch the uncached outspend lists of distinct `txids` while the deadline allows.
    pub async fn prefetch_outspends(&mut self, mut txids: Vec<Txid>) {
        txids.retain(|t| !self.outspends.contains_key(t));
        let source = Arc::clone(&self.source);
        let call = move |txid| {
            let source = Arc::clone(&source);
            async move { source.outspends(txid).await }
        };
        for (txid, answer) in fan_out_until(txids, self.limits, call).await {
            if let Some(result) = answer {
                self.outspends
                    .insert(txid, result.map_err(log_failure).ok());
            }
        }
    }
}

/// Run `call` for every txid, `concurrency` at a time.
async fn fan_out<F, Fut>(txids: Vec<Txid>, concurrency: usize, call: F) -> Vec<(Txid, Fut::Output)>
where
    F: Fn(Txid) -> Fut,
    Fut: Future,
{
    iter(txids)
        .map(|txid| {
            let pending = call(txid);
            async move { (txid, pending.await) }
        })
        .buffer_unordered(concurrency)
        .collect()
        .await
}

/// Like [`fan_out`] under a deadline: no call starts after it, and one still unanswered then is
/// dropped and returned as `None`. The list holds the started calls only.
async fn fan_out_until<F, Fut>(
    txids: Vec<Txid>,
    limits: Limits,
    call: F,
) -> Vec<(Txid, Option<Fut::Output>)>
where
    F: Fn(Txid) -> Fut,
    Fut: Future,
{
    iter(txids)
        .take_while(move |_| ready(!limits.expired()))
        .map(|txid| {
            let pending = timeout_at(limits.deadline, call(txid));
            async move { (txid, pending.await.ok()) }
        })
        .buffer_unordered(limits.concurrency)
        .collect()
        .await
}

fn unanswered() -> ExplorerError {
    ExplorerError::Timeout("no answer within the time budget".to_owned())
}

fn log_failure(error: ExplorerError) {
    tracing::warn!(%error, "exposure lookup failed");
}

/// `error` with the failing starting transaction named, keeping its kind.
fn name_root(txid: Txid, error: ExplorerError) -> ExplorerError {
    use ExplorerError as E;
    let name = |message: String| format!("starting transaction {txid}: {message}");
    match error {
        E::NotFound(m) => E::NotFound(name(m)),
        E::BadRequest(m) => E::BadRequest(name(m)),
        E::Upstream(m) => E::Upstream(name(m)),
        E::Timeout(m) => E::Timeout(name(m)),
        E::TooBusy(m) => E::TooBusy(name(m)),
        E::TooLarge(m) => E::TooLarge(name(m)),
        E::Pending(m) => E::Pending(name(m)),
    }
}
