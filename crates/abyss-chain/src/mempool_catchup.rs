//! The reconcile pass: makes the pool match the node's, and after a burst reads the whole
//! difference at once instead of a few hundred a minute.

use crate::core::Core;
use crate::sources::{MempoolBootEntry, MempoolSource};
use abyss_core::api::MempoolCoverage;
use abyss_core::Txid;
use abyss_net::TxInvItem;
use futures_util::stream::{self, StreamExt};
use std::collections::HashSet;
use std::time::Duration;

/// More missing than this are read the bootstrap's way, and leaving more than this behind
/// brings the next pass forward.
const MANY_MISSING: usize = 100;
/// A node pool above this is too big for `getrawmempool true` on the Pi 4.
const LARGE_POOL: usize = 20_000;
/// Pause before a pass that was brought forward.
const CATCH_UP_DELAY: Duration = Duration::from_secs(5);
/// `getmempoolentry` calls in flight over a large pool: the node's RPC slots.
const ENTRY_CONCURRENCY: usize = 4;

/// How the entries of the missing transactions are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lookup {
    /// One `getmempoolentry` as each arrives, like a live announcement.
    Each,
    /// One `getrawmempool true` for all.
    Snapshot,
    /// `getmempoolentry` for a batch at a time.
    Batched,
}

fn lookup_for(node_count: usize, missing: usize) -> Lookup {
    match missing {
        0..=MANY_MISSING => Lookup::Each,
        _ if node_count <= LARGE_POOL => Lookup::Snapshot,
        _ => Lookup::Batched,
    }
}

/// What one pass achieved.
struct Pass {
    loaded: usize,
    left: usize,
}

impl Pass {
    /// Items the peer does not have get one more try; they do not keep the pass running.
    fn wants_another(&self, was_brought_forward: bool) -> bool {
        self.left > MANY_MISSING && (self.loaded > 0 || !was_brought_forward)
    }
}

impl Core {
    /// Reconcile, again after a short pause while a pass leaves much missing.
    pub(crate) async fn reconcile_until_caught_up(&self, source: &dyn MempoolSource) {
        let mut brought_forward = false;
        while let Some(pass) = self.reconcile_mempool(source).await {
            if !pass.wants_another(brought_forward) {
                break;
            }
            brought_forward = true;
            tokio::time::sleep(CATCH_UP_DELAY).await;
        }
    }

    /// One pass; `None` when the node's list could not be read.
    async fn reconcile_mempool(&self, source: &dyn MempoolSource) -> Option<Pass> {
        let as_of = self.mempool.generation();
        let txids = source.mempool_txids().await.ok()?;
        let live: HashSet<Txid> = txids.into_iter().collect();
        let diff = self.mempool.reconcile(&live, as_of);
        for txid in &diff.removed {
            self.tx_cache.invalidate(txid).await;
        }
        self.announce_gone(diff.removed);
        let missing = diff.missing;
        match lookup_for(live.len(), missing.len()) {
            Lookup::Each => self.fetch_each(source, &missing).await,
            Lookup::Snapshot => self.catch_up_listed(source, &missing).await,
            Lookup::Batched => self.catch_up_batched(source, &missing).await,
        }
        let left = missing
            .iter()
            .filter(|txid| !self.mempool.contains(txid))
            .count();
        self.mempool
            .note_coverage(MempoolCoverage::of(live.len(), left));
        Some(Pass {
            loaded: missing.len() - left,
            left,
        })
    }

    async fn fetch_each(&self, source: &dyn MempoolSource, missing: &[Txid]) {
        if missing.is_empty() {
            return;
        }
        let items: Vec<TxInvItem> = missing.iter().copied().map(TxInvItem::Txid).collect();
        for (txid, raw) in source.fetch_announced(&items).await {
            self.insert_live(source, txid, &raw).await;
        }
    }

    async fn catch_up_listed(&self, source: &dyn MempoolSource, missing: &[Txid]) {
        let mut listed = match source.mempool_snapshot().await {
            Ok(listed) => listed,
            Err(e) => {
                tracing::warn!(error = %e, "mempool catch-up could not list the pool");
                return;
            }
        };
        let missing: HashSet<&Txid> = missing.iter().collect();
        listed.retain(|entry| missing.contains(&entry.txid));
        self.load_listed(source, &listed).await;
    }

    async fn catch_up_batched(&self, source: &dyn MempoolSource, missing: &[Txid]) {
        for chunk in missing.chunks(self.cfg.mempool_bootstrap_batch.max(1)) {
            if self.stopped() {
                return;
            }
            // Built first: a closure in the stream would not be `Send` for every lifetime.
            let calls: Vec<_> = chunk.iter().map(|t| source.mempool_entry(t)).collect();
            let answers: Vec<_> = stream::iter(calls)
                .buffer_unordered(ENTRY_CONCURRENCY)
                .collect()
                .await;
            let listed: Vec<MempoolBootEntry> =
                answers.into_iter().filter_map(Result::ok).collect();
            self.load_listed(source, &listed).await;
        }
    }

    /// Load `listed` batch by batch and announce what arrived.
    async fn load_listed(&self, source: &dyn MempoolSource, listed: &[MempoolBootEntry]) {
        for chunk in listed.chunks(self.cfg.mempool_bootstrap_batch.max(1)) {
            if self.stopped() {
                return;
            }
            let loaded = self.bootstrap_batch(source, chunk).await;
            self.announce_loaded(loaded).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_pool_is_not_listed_verbosely() {
        assert_eq!(lookup_for(50_000, MANY_MISSING), Lookup::Each);
        assert_eq!(lookup_for(LARGE_POOL, 3_000), Lookup::Snapshot);
        assert_eq!(lookup_for(LARGE_POOL + 1, 3_000), Lookup::Batched);
    }
}
