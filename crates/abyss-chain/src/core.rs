//! The shared engine state. [`crate::Chain`] is a thin handle around an `Arc<Core>`; every
//! background task and query plan works on the same `Core`.

use crate::address::AddressEngine;
use crate::blockcache::BlockCache;
use crate::blocks::BlockInfo;
use crate::config::EngineConfig;
use crate::digest::BlockFacts;
use crate::error::{join_err, store_err};
use crate::flows::FlowEngine;
use crate::headers::HeaderChain;
use crate::mempool_feed::MempoolHub;
use crate::network_view::NetworkView;
use crate::phases::Phases;
use crate::profile_index::ProfileIndex;
use crate::profiles::ProfileFailures;
use crate::rate_progress::RateProgress;
use crate::rest_state::RestState;
use crate::sources::{ChainSource, IndexSource, StatsSource, TxSource};
use crate::stats_index::StatsIndex;
use crate::txbuild::TxData;
use abyss_core::{BlockHash, ChainEvent, ExplorerError, Txid};
use abyss_store::Store;
use moka::future::Cache;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch, Semaphore};

/// Capacity of the chain-event broadcast channel.
const EVENT_CAPACITY: usize = 1024;
/// Concurrent `getblock v3` calls allowed (Core on the Pi 4 spends ~1.4 s of CPU on each).
pub(crate) const V3_PERMITS: usize = 1;
/// Block resolves running at once. One from REST takes well under a second and does not queue
/// behind a `getblock 3`.
pub(crate) const RESOLVE_PERMITS: usize = 2;

/// The upstreams of an engine.
#[derive(Clone)]
pub struct Upstreams {
    /// Single transactions and mempool facts.
    pub txs: Arc<dyn TxSource>,
    /// electrs index.
    pub index: Arc<dyn IndexSource>,
    /// Block stats and bulk resolution.
    pub stats: Arc<dyn StatsSource>,
    /// Header-level chain info.
    pub chain: Arc<dyn ChainSource>,
}

/// Cache expiry: unconfirmed transactions live for the TTL, confirmed ones until evicted.
struct UnconfirmedExpiry(Duration);

impl UnconfirmedExpiry {
    fn ttl_of(&self, data: &Arc<TxData>) -> Option<Duration> {
        data.confirmation.is_none().then_some(self.0)
    }
}

impl moka::Expiry<Txid, Arc<TxData>> for UnconfirmedExpiry {
    fn expire_after_create(
        &self,
        _key: &Txid,
        value: &Arc<TxData>,
        _created_at: Instant,
    ) -> Option<Duration> {
        self.ttl_of(value)
    }

    fn expire_after_update(
        &self,
        _key: &Txid,
        value: &Arc<TxData>,
        _updated_at: Instant,
        _duration_until_expiry: Option<Duration>,
    ) -> Option<Duration> {
        self.ttl_of(value)
    }
}

/// Shared engine state.
pub(crate) struct Core {
    pub cfg: EngineConfig,
    pub store: Arc<Store>,
    pub headers: HeaderChain,
    pub blocks: BlockCache,
    pub up: Upstreams,
    pub mempool: Arc<MempoolHub>,
    /// The recorded mempool history.
    pub history: Mutex<crate::history::History>,
    /// Which unconfirmed transaction replaced which.
    pub replaced: Mutex<crate::recorder::Recorder>,
    /// Per-phase duration histograms, shared with the mempool feed and exposed via
    /// `Explorer::phase_stats` (/api/stats -> `phases`).
    pub phases: Arc<Phases>,
    pub events: broadcast::Sender<ChainEvent>,
    pub block_info: Cache<BlockHash, Arc<BlockInfo>>,
    /// Counts of the block connected last, for a list asked before its statistics arrive.
    pub newest_facts: Mutex<Option<(BlockHash, BlockFacts)>>,
    pub tx_cache: Cache<Txid, Arc<TxData>>,
    /// Network analytics of the latest tip.
    pub network: NetworkView,
    pub addr: AddressEngine,
    /// Running address-flow jobs and their results.
    pub flows: FlowEngine,
    pub v3_gate: Arc<Semaphore>,
    pub resolve_gate: Arc<Semaphore>,
    /// Whether resolves ask the REST interface.
    pub rest: RestState,
    pub fetch_gate: Arc<Semaphore>,
    /// Height-ordered index of per-block statistics for `/api/blocks/stats`.
    pub stats_index: StatsIndex,
    /// The newest blocks' profiles.
    pub profile_index: ProfileIndex,
    /// Blocks whose profile could not be made.
    pub profile_failures: ProfileFailures,
    pub rate_progress: RateProgress,
    pub resolving: Mutex<HashSet<BlockHash>>,
    /// Blocks whose profile a request is having made.
    pub profiling: Mutex<HashSet<BlockHash>>,
    /// Stored blocks being healed, and the gate that paces them (see [`crate::heal`]).
    pub healing: Mutex<HashSet<BlockHash>>,
    pub heal_gate: Semaphore,
    /// Match rates of audited blocks, as read for the pool views.
    pub audit_rates: Mutex<std::collections::HashMap<BlockHash, Option<f64>>>,
    /// Serializes header sync and reorg handling (follower, safety poll and P2P announcements overlap).
    pub sync_lock: tokio::sync::Mutex<()>,
    pub reorg_epoch: AtomicU64,
    /// Timings of the most recent cold block-summary load (diagnostics).
    pub last_block_timings: Mutex<Option<crate::blocks::BlockLoadTimings>>,
    /// Held while a reorg rewrites memory and store, and while a resolved block is persisted, so a
    /// stale block bundle can never land after the rollback that should have removed it.
    pub chain_write_gate: tokio::sync::Mutex<()>,
    /// Lowest fork height whose store rollback has not succeeded yet.
    pub pending_rollback: Mutex<Option<u32>>,
    /// Lowest connected height whose header/tip write failed and must be written again.
    pub unpersisted_from: Mutex<Option<u32>>,
    /// Wakes the mempool reconcile pass outside its interval (after a reorg).
    pub reconcile_now: tokio::sync::Notify,
    /// Announcements dropped because the feed queue was full.
    pub announce_drops: crate::mempool_feed::DropLog,
    /// Failures injected into store writes by tests.
    #[cfg(test)]
    pub faults: crate::testing::Faults,
    pub p2p_up: AtomicBool,
    pub post: Mutex<Option<tokio::sync::mpsc::Sender<crate::follower::PostConnect>>>,
    pub started: Instant,
    pub boot_stats: Mutex<Option<crate::mempool_boot::BootstrapStats>>,
    shutdown: watch::Sender<bool>,
}

fn build_tx_cache(cfg: &EngineConfig) -> Cache<Txid, Arc<TxData>> {
    Cache::builder()
        .max_capacity(cfg.tx_cache_bytes())
        .expire_after(UnconfirmedExpiry(Duration::from_millis(
            cfg.unconfirmed_tx_ttl_ms,
        )))
        .weigher(|_, data: &Arc<TxData>| data.weight_bytes())
        .build()
}

impl Core {
    pub(crate) fn new(
        cfg: EngineConfig,
        store: Arc<Store>,
        headers: HeaderChain,
        blocks: BlockCache,
        up: Upstreams,
    ) -> Self {
        let block_info = Cache::builder()
            .max_capacity(cfg.summary_cache_entries)
            .build();
        let tx_cache = build_tx_cache(&cfg);
        let phases = Arc::new(Phases::new());
        Self {
            addr: AddressEngine::new(&cfg, Arc::clone(&phases)),
            flows: FlowEngine::new(),
            fetch_gate: Arc::new(Semaphore::new(cfg.fetch_concurrency)),
            v3_gate: Arc::new(Semaphore::new(V3_PERMITS)),
            resolve_gate: Arc::new(Semaphore::new(RESOLVE_PERMITS)),
            rest: RestState::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
            mempool: Arc::new(MempoolHub::new()),
            history: Mutex::default(),
            replaced: Mutex::default(),
            phases: Arc::clone(&phases),
            resolving: Mutex::new(HashSet::new()),
            profiling: Mutex::default(),
            healing: Mutex::new(HashSet::new()),
            heal_gate: Semaphore::new(crate::heal::HEAL_CONCURRENCY),
            audit_rates: Mutex::default(),
            sync_lock: tokio::sync::Mutex::new(()),
            reorg_epoch: AtomicU64::new(0),
            last_block_timings: Mutex::new(None),
            chain_write_gate: tokio::sync::Mutex::new(()),
            pending_rollback: Mutex::new(None),
            unpersisted_from: Mutex::new(None),
            reconcile_now: tokio::sync::Notify::new(),
            announce_drops: crate::mempool_feed::DropLog::default(),
            #[cfg(test)]
            faults: crate::testing::Faults::default(),
            stats_index: StatsIndex::new(),
            profile_index: ProfileIndex::new(cfg.profile_backfill_blocks),
            profile_failures: ProfileFailures::default(),
            rate_progress: RateProgress::default(),
            p2p_up: AtomicBool::new(false),
            post: Mutex::new(None),
            started: Instant::now(),
            boot_stats: Mutex::new(None),
            shutdown: watch::channel(false).0,
            cfg,
            store,
            headers,
            blocks,
            up,
            block_info,
            newest_facts: Mutex::new(None),
            tx_cache,
            network: NetworkView::default(),
        }
    }

    /// Fan an event out to subscribers (no subscribers is fine).
    pub(crate) fn emit(&self, event: ChainEvent) {
        let _ = self.events.send(event);
    }

    /// True once [`Self::stop`] was called.
    pub(crate) fn stopped(&self) -> bool {
        *self.shutdown.borrow()
    }

    /// Ask every background task to finish.
    pub(crate) fn stop(&self) {
        let _ = self.shutdown.send(true);
    }

    /// A receiver that resolves when the engine stops.
    pub(crate) fn stop_signal(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// Fill the statistics and profile indexes, once at start-up.
    pub(crate) async fn fill_indexes_from_store(&self) {
        self.fill_stats_index_from_store().await;
        self.fill_profile_index_from_store().await;
    }

    /// Fill the stats index from every stored block record whose hash is still
    /// the best-chain hash at its height (header time from the header chain).
    /// Called once at start-up; idempotent, so a test or the backfill may run
    /// it again later.
    pub(crate) async fn fill_stats_index_from_store(&self) {
        let records = match self.store_call(|s| s.block_records()).await {
            Ok(records) => records,
            Err(e) => {
                tracing::warn!(error = %e, "stats index start-up fill failed");
                return;
            }
        };
        for (hash, record) in records {
            let Some(entry) = self.headers.entry(record.height.0) else {
                continue;
            };
            if entry.hash != hash {
                continue;
            }
            self.stats_index
                .note(record.height.0, hash, entry.header.time, &record);
        }
    }

    /// Current reorg generation; jobs started earlier must abort when it moves.
    pub(crate) fn epoch(&self) -> u64 {
        self.reorg_epoch.load(Ordering::Acquire)
    }

    /// Run blocking work off the async workers.
    pub(crate) async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ExplorerError> {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|e| join_err(&e))
    }

    /// Run a store call on the blocking pool and map its error.
    pub(crate) async fn store_call<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Store) -> abyss_store::Result<T> + Send + 'static,
    ) -> Result<T, ExplorerError> {
        let store = Arc::clone(&self.store);
        self.blocking(move || work(&store))
            .await?
            .map_err(|e| store_err(&e))
    }
}
