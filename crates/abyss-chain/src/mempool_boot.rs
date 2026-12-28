//! Mempool bootstrap: Core's `getrawmempool true` plus the raw transactions over P2P.
//!
//! Runs as its own task beside the live relay loop. Core answers a `getdata` for a pool
//! transaction only after it has trickled an `inv` to this peer that covers it, so the first
//! `getdata` waits for the peer's first transaction `inv` (bounded). Entries are inserted per
//! batch so they become visible within seconds; items answered `notfound` get one more try
//! after a later `inv`, then are left to the reconcile pass.

use crate::core::Core;
use crate::mempool::MempoolEntry;
use crate::mempool_feed::{entry_from_raw, output_scripts};
use crate::sources::{MempoolBootEntry, MempoolSource};
use abyss_core::{ChainEvent, Txid};
use abyss_net::TxInvItem;
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// Outcome of the mempool bootstrap, for diagnostics and the live latency table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootstrapStats {
    /// Transactions in Core's `getrawmempool true`.
    pub listed: usize,
    /// Transactions fetched and inserted by the bootstrap.
    pub loaded: usize,
    /// Duration of `getrawmempool true`.
    pub snapshot: Duration,
    /// Time from the end of that call to the first `getdata` (waiting for the first `inv`).
    pub inv_wait: Duration,
    /// Time from engine start to the end of the bootstrap.
    pub finished_after_start: Duration,
}

/// Counter of transaction `inv` messages seen from the peer (published by the live loop).
pub(crate) type InvCounter = watch::Receiver<u64>;

impl Core {
    /// Load the pool Core reports now; see the module docs for the protocol.
    pub(crate) async fn bootstrap_mempool(&self, source: &dyn MempoolSource, mut inv: InvCounter) {
        let began = Instant::now();
        let boot = match source.mempool_snapshot().await {
            Ok(boot) => boot,
            Err(e) => {
                tracing::warn!(error = %e, "mempool bootstrap failed; the reconcile pass will retry");
                return;
            }
        };
        let snapshot = began.elapsed();
        let listed_at = *inv.borrow();
        let wait = Duration::from_millis(self.cfg.mempool_first_inv_wait_ms);
        wait_for_inv(&mut inv, 0, wait).await;
        let inv_wait = began.elapsed().saturating_sub(snapshot);
        let mut loaded = self.bootstrap_pass(source, &boot).await;
        let missing = self.unloaded(&boot);
        if !missing.is_empty() && !self.stopped() {
            wait_for_inv(&mut inv, listed_at, wait).await;
            loaded += self.bootstrap_pass(source, &missing).await;
        }
        let stats = BootstrapStats {
            listed: boot.len(),
            loaded,
            snapshot,
            inv_wait,
            finished_after_start: self.started.elapsed(),
        };
        tracing::info!(?stats, "mempool bootstrapped");
        *self.boot_stats.lock() = Some(stats);
    }

    /// Entries of `boot` the pool does not hold (mined, evicted or refused by the peer).
    fn unloaded(&self, boot: &[MempoolBootEntry]) -> Vec<MempoolBootEntry> {
        boot.iter()
            .filter(|b| !self.mempool.contains(&b.txid))
            .cloned()
            .collect()
    }

    /// Fetch and insert `boot` in batches; returns how many entries were inserted.
    async fn bootstrap_pass(&self, source: &dyn MempoolSource, boot: &[MempoolBootEntry]) -> usize {
        let mut loaded = 0usize;
        for chunk in boot.chunks(self.cfg.mempool_bootstrap_batch.max(1)) {
            if self.stopped() {
                break;
            }
            loaded += self.bootstrap_batch(source, chunk).await.len();
        }
        loaded
    }

    /// Fetch and insert the entries of `chunk` not yet held; returns the event of each arrival.
    pub(crate) async fn bootstrap_batch(
        &self,
        source: &dyn MempoolSource,
        chunk: &[MempoolBootEntry],
    ) -> Vec<ChainEvent> {
        let wanted: Vec<&MempoolBootEntry> = chunk
            .iter()
            .filter(|b| !self.mempool.contains(&b.txid))
            .collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        let items: Vec<TxInvItem> = wanted.iter().map(|b| TxInvItem::Txid(b.txid)).collect();
        let raws: FxHashMap<Txid, Vec<u8>> =
            source.fetch_announced(&items).await.into_iter().collect();
        let (entries, arrived): (Vec<_>, Vec<_>) = wanted
            .iter()
            .filter_map(|b| raws.get(&b.txid).and_then(|raw| loaded_entry(b, raw)))
            .unzip();
        let replaced = self.mempool.bootstrap(entries);
        self.announce_replaced(replaced).await;
        arrived
    }
}

/// The model entry of `raw` and the event that announces its arrival.
fn loaded_entry(boot: &MempoolBootEntry, raw: &[u8]) -> Option<(MempoolEntry, ChainEvent)> {
    let entry = entry_from_raw(boot, raw)?;
    let event = ChainEvent::MempoolTx {
        txid: entry.txid,
        outputs: output_scripts(raw)?,
        spends: Arc::new(entry.spends.to_vec()),
    };
    Some((entry, event))
}

/// Wait (at most `limit`) until the counter exceeds `floor`.
async fn wait_for_inv(inv: &mut InvCounter, floor: u64, limit: Duration) {
    let reached = tokio::time::timeout(limit, inv.wait_for(|count| *count > floor)).await;
    if reached.is_err() {
        tracing::debug!(?limit, "no tx inv from the peer in time; fetching anyway");
    }
}
