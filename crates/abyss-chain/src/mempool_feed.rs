//! Feeding the mempool model: Core RPC and P2P relay in, published snapshots out.
//!
//! [`MempoolHub`] wraps the (pure, synchronous) [`MempoolModel`] behind a short-held lock plus
//! an atomically swapped, precomputed [`MempoolSnapshot`]. Readers use the snapshot (never
//! blocks) and a few point lookups; one feed task writes.

use crate::audit::{audit_block, AuditInput};
use crate::core::Core;
use crate::fee_floor::poll_fee_floor;
use crate::mempool::replacements::VersionFacts;
use crate::mempool::{facts_of, script_tag, Evicted, Package, Touching};
use crate::mempool::{
    InsertOutcome, MempoolConfig, MempoolEntry, MempoolModel, MempoolSnapshot, ReconcileDiff,
    RemovedSummary,
};
use crate::phases::Phase;
use crate::sources::{MempoolBootEntry, MempoolSource};
use crate::{in_lane, Lane};
use abyss_core::api::{BlockAudit, MempoolCoverage, MempoolStats, SpentBy};
use abyss_core::parse::parse_tx;
use abyss_core::{BlockHash, ChainEvent, OutPoint, ScriptHash, Txid};
use abyss_net::TxInvItem;
use arc_swap::ArcSwap;
use parking_lot::{Mutex, RwLock, RwLockWriteGuard};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::JoinSet;

/// Interval at which derived views are recomputed (and `Mempool` events emitted).
const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(2);
/// Bulk-loaded transactions announced before the event consumers get a turn.
const EVENTS_PER_YIELD: usize = 64;
/// Transactions fetched and resolved concurrently from live announcements.
const LIVE_FETCH_CONCURRENCY: usize = 3;
/// Announced items waiting for a fetch slot; the rest are left to the reconcile pass.
const MAX_PENDING_ANNOUNCEMENTS: usize = 4_000;
/// Remembered wtxid announcements (a repeat announce is skipped).
const SEEN_WTXID_CAPACITY: usize = 50_000;
/// Minimum spacing of the warning about announcements dropped on a full queue.
const DROP_WARN_INTERVAL: Duration = Duration::from_secs(60);

/// Counts announcements dropped on a full queue and rate-limits the warning about them.
#[derive(Default)]
pub(crate) struct DropLog {
    pending: AtomicU64,
    last_warn: Mutex<Option<Instant>>,
}

impl DropLog {
    /// Count `dropped` items; returns the total to report when a warning is due now.
    pub(crate) fn record(&self, dropped: u64, now: Instant) -> Option<u64> {
        self.pending.fetch_add(dropped, Ordering::Relaxed);
        let mut last = self.last_warn.lock();
        if last.is_some_and(|at| now.duration_since(at) < DROP_WARN_INTERVAL) {
            return None;
        }
        *last = Some(now);
        Some(self.pending.swap(0, Ordering::Relaxed))
    }
}

/// Single-flight guard for the reconcile pass: a request made while one runs makes it run again.
#[derive(Default)]
struct ReconcileGate {
    running: AtomicBool,
    again: AtomicBool,
}

impl ReconcileGate {
    /// True when the caller must start the pass task.
    fn request(&self) -> bool {
        self.again.store(true, Ordering::SeqCst);
        !self.running.swap(true, Ordering::SeqCst)
    }

    /// True while the pass must run (again); false once it may stop.
    fn next_pass(&self) -> bool {
        if self.again.swap(false, Ordering::SeqCst) {
            return true;
        }
        self.running.store(false, Ordering::SeqCst);
        self.again.load(Ordering::SeqCst) && !self.running.swap(true, Ordering::SeqCst)
    }
}

/// The mempool model plus its published views.
pub struct MempoolHub {
    model: RwLock<MempoolModel>,
    pub(crate) snapshot: ArcSwap<MempoolSnapshot>,
    /// True once the pool has finished its initial bootstrap (audits need a loaded mempool).
    pub(crate) bootstrapped: AtomicBool,
    /// When the pool was last filled from or checked against the node; 0 before that.
    pub(crate) confirmed_at: AtomicU32,
    /// What the last reconcile pass saw.
    coverage: Mutex<Option<MempoolCoverage>>,
}

impl Default for MempoolHub {
    fn default() -> Self {
        Self::new()
    }
}

/// Current unix time in seconds.
pub(crate) fn now_secs() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}

/// The oldest snapshot age (s) whose projection may still be audited.
const AUDIT_MAX_SNAPSHOT_AGE_S: u32 = 30;

impl MempoolHub {
    /// An empty mempool.
    #[must_use]
    pub fn new() -> Self {
        let mut model = MempoolModel::new(MempoolConfig::default());
        let snapshot = model.snapshot(now_secs());
        Self {
            model: RwLock::new(model),
            snapshot: ArcSwap::new(snapshot),
            bootstrapped: AtomicBool::new(false),
            confirmed_at: AtomicU32::new(0),
            coverage: Mutex::new(None),
        }
    }

    /// Audit the just-connected block against the latest projected block.
    ///
    /// Returns `None` when the mempool has not finished its bootstrap, when `packs` is empty, or
    /// when the snapshot is older than [`AUDIT_MAX_SNAPSHOT_AGE_S`]. Call this *before*
    /// [`Self::remove_confirmed`] so `in_mempool` reflects the pre-block pool.
    #[must_use]
    pub fn audit(
        &self,
        height: u32,
        hash: BlockHash,
        block_txids: &[Txid],
        now: u32,
    ) -> Option<BlockAudit> {
        if !self.bootstrapped.load(Ordering::Acquire) {
            return None;
        }
        let snap = self.snapshot();
        if snap.info.count == 0 || snap.packs.is_empty() {
            return None;
        }
        let age = now.saturating_sub(snap.info.updated_at);
        if age > AUDIT_MAX_SNAPSHOT_AGE_S {
            return None;
        }
        let input = AuditInput {
            height,
            hash,
            projected_at: snap.info.updated_at,
            audited_at: now,
            template: &snap.packs[0],
            block_txids,
        };
        Some(audit_block(&input, |txid| self.contains(txid)))
    }

    /// Estimated heap bytes of the model (slab, maps and indexes).
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.model.read_recursive().estimated_bytes()
    }

    /// The latest precomputed views.
    #[must_use]
    pub fn snapshot(&self) -> Arc<MempoolSnapshot> {
        self.snapshot.load_full()
    }

    /// True when the pool holds `txid`.
    #[must_use]
    pub fn contains(&self, txid: &Txid) -> bool {
        self.model.read_recursive().get(txid).is_some()
    }

    /// First-seen time of a pool transaction.
    #[must_use]
    pub fn first_seen(&self, txid: &Txid) -> Option<u32> {
        self.model.read_recursive().get(txid).map(|e| e.time)
    }

    /// The unconfirmed relatives of `txid`; `None` when the pool does not hold it.
    pub(crate) fn package(&self, txid: &Txid) -> Option<Package> {
        self.model.read_recursive().package(txid)
    }

    /// The pool transaction spending `op`.
    #[must_use]
    pub fn spender_of(&self, op: &OutPoint) -> Option<Txid> {
        self.model.read_recursive().spender_of(op)
    }

    /// Pool transactions touching `sh`.
    #[must_use]
    pub fn touching(&self, sh: &ScriptHash, unspent: impl Iterator<Item = OutPoint>) -> Touching {
        self.model.read_recursive().touching(sh, unspent)
    }

    #[cfg(test)]
    pub fn txids_for_script(&self, sh: &ScriptHash) -> SmallVec<[Txid; 4]> {
        self.model.read_recursive().txids_for_script(sh)
    }

    /// Insert one transaction.
    pub fn insert(&self, entry: MempoolEntry) -> InsertOutcome {
        self.model.write().insert(entry)
    }

    /// The pool input that spends `op`.
    pub(crate) fn spending_input(&self, op: &OutPoint) -> Option<SpentBy> {
        let model = self.model.read_recursive();
        let txid = model.spender_of(op)?;
        let vin = model.get(&txid)?.spends.iter().position(|s| s == op)?;
        let vin = u32::try_from(vin).ok()?;
        Some(SpentBy { txid, vin })
    }

    /// Load many transactions at once; returns those that pushed others out, with them.
    pub fn bootstrap(&self, entries: Vec<MempoolEntry>) -> Vec<(VersionFacts, Vec<Evicted>)> {
        let replaced = self.model.write().bootstrap(entries);
        self.confirmed_at.store(now_secs(), Ordering::Release);
        self.bootstrapped.store(true, Ordering::Release);
        replaced
    }

    /// Apply a connected block.
    pub fn remove_confirmed(&self, txids: &[Txid], spent: &[OutPoint]) -> RemovedSummary {
        self.model.write().remove_confirmed(txids, spent)
    }

    /// Make the pool match Core's txid set.
    pub fn reconcile(&self, core_txids: &HashSet<Txid>, as_of: u64) -> ReconcileDiff {
        let diff = self.model.write().reconcile(core_txids, as_of);
        self.confirmed_at.store(now_secs(), Ordering::Release);
        diff
    }

    /// How much of the node's pool was held after the last reconcile pass.
    #[must_use]
    pub fn coverage(&self) -> Option<MempoolCoverage> {
        *self.coverage.lock()
    }

    pub(crate) fn note_coverage(&self, coverage: MempoolCoverage) {
        *self.coverage.lock() = Some(coverage);
    }

    /// Call `visit` with the fee and vsize of every transaction in the pool.
    pub(crate) fn for_each_tx(&self, visit: impl FnMut(u64, u32)) {
        self.model.read_recursive().for_each_tx(visit);
    }

    /// Insertion generation to pass to [`Self::reconcile`]; take it before requesting Core's list.
    pub fn generation(&self) -> u64 {
        self.model.read_recursive().generation()
    }

    /// Set the node's fee floor, sat per 1000 vB.
    pub(crate) fn set_fee_floor(&self, sat_per_kvb: u64) {
        self.model.write().set_fee_floor(sat_per_kvb);
    }

    /// Recompute the published views if the pool changed; returns the new counters. The write
    /// lock is held only to claim the changes, then turns into a read lock without being
    /// released, so nothing slips in between and readers go on while the views are built. Takes
    /// long on a large pool: run it off the async workers.
    pub fn refresh(&self, now: u32) -> Option<MempoolStats> {
        let mut model = self.model.write();
        if !model.claim_changes() {
            return None;
        }
        let model = RwLockWriteGuard::downgrade(model);
        let snapshot = Arc::new(model.build(now));
        drop(model);
        let stats = snapshot.stats;
        self.snapshot.store(snapshot);
        Some(stats)
    }
}

/// Build a model entry from a raw transaction and Core's `getrawmempool true` or
/// `getmempoolentry` row.
///
/// Prevout scripts are not known here, so `scripts` holds the output scripts only; spends of
/// bootstrapped transactions are still found through `spends`.
#[must_use]
pub fn entry_from_raw(boot: &MempoolBootEntry, raw: &[u8]) -> Option<MempoolEntry> {
    let tx = parse_tx(raw).ok()?;
    if tx.txid() != boot.txid {
        return None;
    }
    let mut scripts: FxHashSet<ScriptHash> = FxHashSet::default();
    tx.outputs().for_each(|o| {
        scripts.insert(ScriptHash::of(o.script_pubkey()));
    });
    Some(MempoolEntry {
        txid: boot.txid,
        fee: boot.fee,
        vsize: boot.vsize,
        weight: boot.weight,
        time: boot.time,
        value_out: tx.value_out(),
        parents: SmallVec::new(),
        spends: tx.prevouts().collect(),
        scripts: scripts.into_iter().collect(),
        outputs: tx
            .outputs()
            .map(|o| script_tag(&ScriptHash::of(o.script_pubkey())))
            .collect(),
        rbf: abyss_core::fee::signals_rbf(&tx),
    })
}

/// The script of every output of a raw transaction, in output order.
pub(crate) fn output_scripts(raw: &[u8]) -> Option<Arc<Vec<ScriptHash>>> {
    let tx = parse_tx(raw).ok()?;
    let scripts = tx.outputs().map(|o| ScriptHash::of(o.script_pubkey()));
    Some(Arc::new(scripts.collect()))
}

/// Handles the engine keeps for the feed tasks.
pub(crate) struct FeedInputs {
    pub source: Arc<dyn MempoolSource>,
    pub announcements: mpsc::Receiver<Vec<TxInvItem>>,
}

impl Core {
    /// Start the bootstrap, live feed, reconcile and snapshot tasks.
    pub(crate) fn spawn_mempool_feed(self: &Arc<Self>, inputs: FeedInputs) {
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            core.snapshot_loop().await
        }));
        let core = Arc::clone(self);
        let source = Arc::clone(&inputs.source);
        tokio::spawn(in_lane(Lane::Background, async move {
            poll_fee_floor(&core.mempool, source.as_ref(), core.stop_signal()).await
        }));
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            core.feed_loop(inputs).await
        }));
    }

    async fn snapshot_loop(self: Arc<Self>) {
        let mut stop = self.stop_signal();
        let mut tick = tokio::time::interval(SNAPSHOT_INTERVAL);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stop.changed() => return,
            }
            self.publish_snapshot().await;
        }
    }

    /// Build the pool's views off the async workers and announce them if the pool changed.
    async fn publish_snapshot(self: &Arc<Self>) {
        let pool = Arc::clone(&self.mempool);
        let started = Instant::now();
        match self.blocking(move || pool.refresh(now_secs())).await {
            Ok(Some(stats)) => {
                self.phases
                    .record(Phase::MempoolSnapshot, started.elapsed());
                self.emit(ChainEvent::Mempool(stats));
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "mempool snapshot failed"),
        }
    }

    async fn feed_loop(self: Arc<Self>, mut inputs: FeedInputs) {
        // Before anything can be replaced: restoring overwrites what is in memory.
        self.start_recording().await;
        let (inv_seen, inv_rx) = watch::channel(0u64);
        let core = Arc::clone(&self);
        let source = Arc::clone(&inputs.source);
        tokio::spawn(in_lane(Lane::Background, async move {
            core.bootstrap_mempool(source.as_ref(), inv_rx).await
        }));
        let permits = Arc::new(Semaphore::new(LIVE_FETCH_CONCURRENCY));
        let mut seen: FxHashSet<abyss_core::Wtxid> = FxHashSet::default();
        let mut work: JoinSet<()> = JoinSet::new();
        let gate = Arc::new(ReconcileGate::default());
        let mut reconcile =
            tokio::time::interval(Duration::from_secs(self.cfg.mempool_reconcile_secs));
        reconcile.tick().await;
        let mut stop = self.stop_signal();
        loop {
            tokio::select! {
                _ = stop.changed() => return,
                Some(items) = inputs.announcements.recv() => {
                    inv_seen.send_modify(|count| *count += 1);
                    let fresh = self.filter_announced(items, &mut seen, work.len());
                    if !fresh.is_empty() {
                        self.spawn_fetch(&mut work, &inputs.source, &permits, fresh);
                    }
                }
                _ = reconcile.tick() => self.spawn_reconcile(&mut work, &inputs.source, &gate),
                () = self.reconcile_now.notified() => self.spawn_reconcile(&mut work, &inputs.source, &gate),
                Some(_) = work.join_next(), if !work.is_empty() => {}
            }
        }
    }

    fn filter_announced(
        &self,
        items: Vec<TxInvItem>,
        seen: &mut FxHashSet<abyss_core::Wtxid>,
        pending: usize,
    ) -> Vec<TxInvItem> {
        if pending >= MAX_PENDING_ANNOUNCEMENTS {
            return Vec::new();
        }
        if seen.len() > SEEN_WTXID_CAPACITY {
            seen.clear();
        }
        items
            .into_iter()
            .filter(|item| match item {
                TxInvItem::Txid(txid) => !self.mempool.contains(txid),
                TxInvItem::Wtxid(wtxid) => seen.insert(*wtxid),
            })
            .collect()
    }

    fn spawn_fetch(
        self: &Arc<Self>,
        work: &mut JoinSet<()>,
        source: &Arc<dyn MempoolSource>,
        permits: &Arc<Semaphore>,
        items: Vec<TxInvItem>,
    ) {
        let (core, source, permits) = (Arc::clone(self), Arc::clone(source), Arc::clone(permits));
        work.spawn(in_lane(Lane::Background, async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            for (txid, raw) in source.fetch_announced(&items).await {
                core.insert_live(source.as_ref(), txid, &raw).await;
            }
        }));
    }

    /// Add a relayed transaction: Core's `getmempoolentry` for the fee, the P2P bytes for the rest.
    pub(crate) async fn insert_live(&self, source: &dyn MempoolSource, txid: Txid, raw: &[u8]) {
        if self.mempool.contains(&txid) {
            return;
        }
        let boot = match source.mempool_entry(&txid).await {
            Ok(boot) => boot,
            Err(e) => {
                tracing::debug!(%txid, error = %e, "mempool tx no longer available");
                return;
            }
        };
        let Some(entry) = entry_from_raw(&boot, raw) else {
            tracing::debug!(%txid, "relayed bytes do not match the mempool entry");
            return;
        };
        let Some(outputs) = output_scripts(raw) else {
            return;
        };
        let spends = Arc::new(entry.spends.to_vec());
        let new = facts_of(&entry);
        if let InsertOutcome::Inserted { evicted } = self.mempool.insert(entry) {
            self.announce_replaced(vec![(new, evicted)]).await;
            self.emit(ChainEvent::MempoolTx {
                txid,
                outputs,
                spends,
            });
        }
    }

    /// Announce as gone and record what newer transactions pushed out of the pool.
    pub(crate) async fn announce_replaced(&self, mut replaced: Vec<(VersionFacts, Vec<Evicted>)>) {
        replaced.retain(|(_, evicted)| !evicted.is_empty());
        let evicted = replaced.iter().flat_map(|(_, evicted)| evicted);
        let txids: Vec<Txid> = evicted.map(|e| e.facts.txid).collect();
        for txid in &txids {
            self.tx_cache.invalidate(txid).await;
        }
        self.announce_gone(txids);
        self.note_replaced(replaced).await;
    }

    /// Tell the event stream of transactions that left the pool without being mined.
    pub(crate) fn announce_gone(&self, txids: Vec<Txid>) {
        if !txids.is_empty() {
            self.emit(ChainEvent::MempoolGone {
                txids: Arc::new(txids),
            });
        }
    }

    /// Tell subscribers about transactions loaded in bulk, letting them drain as they go.
    pub(crate) async fn announce_loaded(&self, arrived: Vec<ChainEvent>) {
        for (sent, event) in arrived.into_iter().enumerate() {
            self.emit(event);
            if sent % EVENTS_PER_YIELD == EVENTS_PER_YIELD - 1 {
                tokio::task::yield_now().await;
            }
        }
    }

    fn spawn_reconcile(
        self: &Arc<Self>,
        work: &mut JoinSet<()>,
        source: &Arc<dyn MempoolSource>,
        gate: &Arc<ReconcileGate>,
    ) {
        if !gate.request() {
            return;
        }
        let (core, source, gate) = (Arc::clone(self), Arc::clone(source), Arc::clone(gate));
        work.spawn(in_lane(Lane::Background, async move {
            while gate.next_pass() {
                core.reconcile_until_caught_up(source.as_ref()).await;
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abyss_core::hash::Txid;
    use bitcoin::hashes::Hash;

    fn txid(n: u8) -> Txid {
        Txid::from_byte_array([n; 32])
    }

    fn entry(n: u8, spends: &[OutPoint], scripts: &[ScriptHash]) -> MempoolEntry {
        MempoolEntry {
            txid: txid(n),
            fee: 1_000,
            vsize: 200,
            weight: 800,
            time: 1_700_000_000,
            value_out: 50_000,
            parents: SmallVec::new(),
            spends: spends.iter().copied().collect(),
            scripts: scripts.iter().copied().collect(),
            outputs: Box::default(),
            rbf: true,
        }
    }

    #[test]
    fn lookups_follow_inserts_and_block_removal() {
        let hub = MempoolHub::new();
        let op = OutPoint {
            txid: txid(9),
            vout: 1,
        };
        let sh = ScriptHash::of(b"script");
        hub.insert(entry(1, &[op], &[sh]));
        assert!(hub.contains(&txid(1)));
        assert_eq!(hub.spender_of(&op), Some(txid(1)));
        assert_eq!(hub.txids_for_script(&sh).as_slice(), &[txid(1)]);
        hub.remove_confirmed(&[txid(1)], &[]);
        assert!(!hub.contains(&txid(1)));
        assert_eq!(hub.spender_of(&op), None);
    }

    #[test]
    fn refresh_publishes_only_after_a_change() {
        let hub = MempoolHub::new();
        assert!(hub.refresh(10).is_none() || hub.snapshot().stats.count == 0);
        hub.insert(entry(2, &[], &[]));
        let stats = hub.refresh(11).expect("changed");
        assert_eq!(stats.count, 1);
        assert_eq!(hub.snapshot().stats.count, 1);
        assert!(hub.refresh(12).is_none());
    }

    #[test]
    fn raw_entry_requires_matching_txid() {
        let raw = crate::testing::fixture("pizza.hex");
        let raw = hex::decode(String::from_utf8(raw).expect("utf8").trim()).expect("hex");
        let real = parse_tx(&raw).expect("tx").txid();
        let good = MempoolBootEntry {
            txid: real,
            fee: 5,
            vsize: 10,
            weight: 40,
            time: 1,
        };
        let bad = MempoolBootEntry {
            txid: txid(3),
            ..good.clone()
        };
        let entry = entry_from_raw(&good, &raw).expect("matches");
        assert_eq!(entry.spends.len(), 131);
        assert!(entry_from_raw(&bad, &raw).is_none());
    }

    #[test]
    fn drop_log_warns_at_most_once_per_interval_with_the_accumulated_count() {
        let log = DropLog::default();
        let start = Instant::now();
        assert_eq!(log.record(3, start), Some(3));
        assert_eq!(log.record(2, start + Duration::from_secs(10)), None);
        assert_eq!(log.record(4, start + Duration::from_secs(30)), None);
        assert_eq!(log.record(1, start + DROP_WARN_INTERVAL), Some(7));
    }

    #[test]
    fn reconcile_gate_runs_one_pass_task_and_repeats_after_a_request_mid_pass() {
        let gate = ReconcileGate::default();
        assert!(gate.request(), "the first request starts the task");
        assert!(!gate.request(), "a second request joins the running task");
        assert!(gate.next_pass(), "the coalesced requests run one pass");
        assert!(!gate.next_pass(), "no more work: the task stops");
        assert!(gate.request(), "a new request starts a new task");
    }
}
