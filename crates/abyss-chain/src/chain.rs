//! [`Chain`]: the engine handle, startup, and the [`Explorer`] implementation.

use crate::address::{parse_target, spawn_address_stream};
use crate::blockcache::BlockCache;
use crate::config::EngineConfig;
use crate::core::{Core, Upstreams};
use crate::error::EngineError;
use crate::freshness::FEES_MAX_AGE;
use crate::headers::{parse_header, HeaderChain};
use crate::mempool_feed::FeedInputs;
use crate::real::{CoreSources, ElectrsHandle};
use crate::sources::{BlockSource, IndexSource, MempoolSource};
use abyss_core::api::{
    AddressFlows, AddressInfo, AddressTxs, BackfillStats, BalanceAt, BalancePoint, BlockAudit,
    BlockStatsCoverage, BlockStatsSeries, BlockSummary, BlockTxs, ComponentHealth, EngineMemory,
    Fees, Health, MempoolInfo, MempoolTx, NetworkDay, NetworkEpoch, NetworkInfo, Outspend,
    PhaseStats, PoolDetail, PoolsWindow, ResolveSource, SearchResult, Tip, TxDetail, TxPack, Utxo,
    Wallet,
};
use abyss_core::api::{HistoryRange, MempoolHistory};
use abyss_core::api::{MempoolCoverage, STATS_COVERAGE_BLOCKS};
use abyss_core::explorer::{AddressStreamEvent, AddressWatch, BlockBytes, MEMPOOL_PACK_MAX_AGE};
use abyss_core::profile::{BlockProfile, BlockProfileCoverage, BlockProfileSeries};
use abyss_core::transfers::{TransferScope, Transfers};
use abyss_core::unconfirmed::{ReplacementList, TxReplacements};
use abyss_core::wallet::query::WalletQuery;
use abyss_core::{
    BlockId, ChainEvent, Explorer, ExplorerError, ExplorerResult, Fresh, Freshness, Height, Txid,
};
use abyss_electrs::IndexOptions;
use abyss_net::{connect, in_lane, Lane, P2pConfig, RpcClient, RpcConfig, TxInvItem};
use abyss_store::{Store, StoreConfig};
use bitcoin::block::Header;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

/// Headers persisted per store write when seeding an empty store.
const HEADER_SEED_BATCH: usize = 50_000;
/// Capacity of the announcement channel between the follower and the mempool feed.
const ANNOUNCEMENT_QUEUE: usize = 256;

/// Everything [`Chain`] is assembled from. Real wiring is in [`Chain::start`]; tests pass fakes.
pub(crate) struct Parts {
    pub cfg: EngineConfig,
    pub store: Arc<Store>,
    pub headers: HeaderChain,
    pub blocks: Arc<dyn BlockSource>,
    pub up: Upstreams,
    pub mempool_source: Option<Arc<dyn MempoolSource>>,
    pub p2p_events: Option<mpsc::Receiver<abyss_net::P2pEvent>>,
}

/// The query engine: implements [`Explorer`] over electrs, Core and the Abyss store.
pub struct Chain {
    core: Arc<Core>,
}

impl Drop for Chain {
    fn drop(&mut self) {
        self.core.stop();
    }
}

fn open_store(cfg: &EngineConfig) -> Result<Store, EngineError> {
    let config = StoreConfig {
        budget_bytes: cfg.store_budget_bytes(),
        cache_bytes: cfg.store_cache_bytes(),
    };
    Store::open(&cfg.store_path, config).map_err(|source| EngineError::Store {
        path: cfg.store_path.clone(),
        source,
    })
}

fn resolve_p2p(addr: &str) -> Result<SocketAddr, EngineError> {
    addr.to_socket_addrs()
        .map_err(|e| EngineError::Config(format!("p2p_addr {addr}: {e}")))?
        .next()
        .ok_or_else(|| EngineError::Config(format!("p2p_addr {addr} resolves to nothing")))
}

/// Headers from the store, or (empty store) from electrs, persisted for next time.
async fn load_headers(
    store: &Arc<Store>,
    electrs: &ElectrsHandle,
    wait: Duration,
) -> Result<HeaderChain, EngineError> {
    let from_store = Arc::clone(store);
    let stored = tokio::task::spawn_blocking(move || from_store.load_headers())
        .await
        .map_err(|e| EngineError::Task(e.to_string()))?
        .map_err(|e| EngineError::Headers(format!("reading stored headers: {e}")))?;
    let parsed: Vec<Header> = stored.iter().filter_map(parse_header).collect();
    if let Some(chain) = build_chain(&parsed).await? {
        return Ok(chain);
    }
    tracing::info!("store has no headers; loading them from electrs (first run)");
    electrs
        .wait_ready(wait.max(Duration::from_secs(120)))
        .await
        .map_err(|e| EngineError::Index(e.to_string()))?;
    let headers = electrs
        .load_headers()
        .await
        .map_err(|e| EngineError::Headers(e.to_string()))?;
    let chain = build_chain(&headers)
        .await?
        .ok_or_else(|| EngineError::Headers("electrs returned no headers".into()))?;
    persist_seed(store, &chain).await?;
    Ok(chain)
}

async fn build_chain(headers: &[Header]) -> Result<Option<HeaderChain>, EngineError> {
    let owned = headers.to_vec();
    tokio::task::spawn_blocking(move || HeaderChain::from_headers(&owned))
        .await
        .map_err(|e| EngineError::Task(e.to_string()))
}

async fn persist_seed(store: &Arc<Store>, chain: &HeaderChain) -> Result<(), EngineError> {
    let all = chain.raw_headers(0);
    let tip = chain.tip();
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || {
        for batch in all.chunks(HEADER_SEED_BATCH) {
            store.put_headers(batch)?;
        }
        store.set_tip(abyss_store::Tip {
            height: Height(tip.height),
            hash: tip.hash,
        })
    })
    .await
    .map_err(|e| EngineError::Task(e.to_string()))?
    .map_err(|e| EngineError::Headers(format!("persisting headers: {e}")))
}

impl Chain {
    /// Start the engine against the real services. Returns as soon as the store and headers are
    /// ready; electrs, P2P, the follower and the mempool come up in the background.
    ///
    /// # Errors
    /// [`EngineError`] for invalid config, an unusable store, or no header source.
    pub async fn start(cfg: EngineConfig) -> Result<Arc<Self>, EngineError> {
        cfg.validate()?;
        let store_cfg = cfg.clone();
        let store = Arc::new(
            tokio::task::spawn_blocking(move || open_store(&store_cfg))
                .await
                .map_err(|e| EngineError::Task(e.to_string()))??,
        );
        let opts = IndexOptions {
            block_cache_bytes: cfg.electrs_cache_bytes(),
            ..IndexOptions::default()
        };
        let electrs = Arc::new(ElectrsHandle::spawn(
            cfg.electrs_db.clone(),
            cfg.electrs_secondary_dir.clone(),
            opts,
        ));
        let headers = load_headers(&store, &electrs, cfg.electrs_wait()).await?;
        let mut rpc_cfg = RpcConfig::new(
            &cfg.rpc_url,
            &cfg.rpc_user,
            EngineConfig::rpc_password_from_env(),
        );
        rpc_cfg.max_concurrent = cfg.rpc_max_concurrent;
        rpc_cfg.reserved_interactive = cfg.rpc_reserved_interactive;
        let rpc = RpcClient::new(rpc_cfg).map_err(|e| EngineError::Config(format!("rpc: {e}")))?;
        let (p2p, events) = connect(resolve_p2p(&cfg.p2p_addr)?, P2pConfig::default());
        let sources = Arc::new(CoreSources::new(rpc, p2p));
        let up = Upstreams {
            txs: sources.clone(),
            index: electrs,
            stats: sources.clone(),
            chain: sources.clone(),
        };
        let mempool_source: Arc<dyn MempoolSource> = sources.clone();
        let parts = Parts {
            cfg,
            store,
            headers,
            blocks: sources,
            up,
            mempool_source: Some(mempool_source),
            p2p_events: Some(events),
        };
        Ok(Self::from_parts(parts))
    }

    /// Assemble an engine and start its background tasks.
    pub(crate) fn from_parts(parts: Parts) -> Arc<Self> {
        let blocks = BlockCache::new(
            parts.blocks,
            parts.cfg.block_cache_bytes(),
            parts.cfg.pinned_blocks,
        );
        let mempool_enabled = parts.cfg.mempool_enabled;
        let core = Arc::new(Core::new(
            parts.cfg,
            parts.store,
            parts.headers,
            blocks,
            parts.up,
        ));
        let (announce_tx, announce_rx) = mpsc::channel::<Vec<TxInvItem>>(ANNOUNCEMENT_QUEUE);
        // Subscribed before the follower starts: no block is missed.
        tokio::spawn(in_lane(
            Lane::Background,
            crate::network_view::run_network_refresher(Arc::clone(&core), core.events.subscribe()),
        ));
        core.spawn_follower(parts.p2p_events, Some(announce_tx));
        tokio::spawn(in_lane(
            Lane::Background,
            crate::record::run_recorder(Arc::clone(&core)),
        ));
        // Fill the stats index from stored block records, then backfill the rest gently, one block
        // per interval. In this order an old snapshot never overwrites a freshly healed point.
        let backfill_core = Arc::clone(&core);
        tokio::spawn(in_lane(Lane::Background, async move {
            backfill_core.fill_indexes_from_store().await;
            crate::backfill::run_backfill(backfill_core).await;
        }));
        if let (true, Some(source)) = (mempool_enabled, parts.mempool_source) {
            core.spawn_mempool_feed(FeedInputs {
                source,
                announcements: announce_rx,
            });
        }
        Arc::new(Self { core })
    }

    /// Phase timings of the most recent address scan that finished its first batch.
    #[must_use]
    pub fn last_address_scan_timings(&self) -> Option<crate::ScanTimings> {
        *self.core.addr.last_timings.lock()
    }

    /// Timings of the last cold block-summary load, cleared by reading them.
    #[must_use]
    pub fn take_block_load_timings(&self) -> Option<crate::BlockLoadTimings> {
        self.core.last_block_timings.lock().take()
    }

    /// Outcome of the mempool bootstrap, once it has finished.
    #[must_use]
    pub fn mempool_bootstrap_stats(&self) -> Option<crate::BootstrapStats> {
        *self.core.boot_stats.lock()
    }

    /// Stop background work (also happens when the last handle is dropped).
    pub fn shutdown(&self) {
        self.core.stop();
    }

    #[cfg(test)]
    pub(crate) fn core(&self) -> &Arc<Core> {
        &self.core
    }

    /// Sync headers and connect new blocks now (used by tests and the follower).
    #[cfg(test)]
    pub(crate) async fn sync_now(&self) -> Result<(), ExplorerError> {
        self.core.sync_chain().await
    }
}

/// Lifetime of the block series: newly backfilled blocks show up within this.
const SERIES_MAX_AGE: Duration = Duration::from_secs(5);

impl Explorer for Chain {
    fn tip(&self) -> Fresh<Tip> {
        Fresh::new(
            self.core.headers.tip().api.clone(),
            Freshness::UntilNextBlock,
        )
    }

    async fn blocks(&self, start: Option<u32>, limit: u32) -> ExplorerResult<Vec<BlockSummary>> {
        self.core.blocks_query(start, limit).await
    }

    async fn block_stats_series(&self, from: u32, to: u32) -> ExplorerResult<BlockStatsSeries> {
        let max_age = if self.core.stats_index.holds_stale(from, to) {
            crate::freshness::MEMPOOL_MAX_AGE
        } else {
            SERIES_MAX_AGE
        };
        Ok(Fresh::new(
            self.core.stats_index.series(from, to),
            Freshness::MaxAge(max_age),
        ))
    }

    async fn block_profile(&self, id: BlockId) -> ExplorerResult<BlockProfile> {
        self.core.block_profile_query(id).await
    }

    async fn block_profile_series(&self, from: u32, to: u32) -> ExplorerResult<BlockProfileSeries> {
        let series = self.core.block_profile_series_query(from, to).await?;
        Ok(Fresh::new(series, Freshness::MaxAge(SERIES_MAX_AGE)))
    }

    fn resolve_source(&self) -> ResolveSource {
        self.core.rest.source()
    }

    fn block_profile_coverage(&self) -> BlockProfileCoverage {
        let tip = self.core.headers.tip().height;
        self.core.profile_index.coverage(tip)
    }

    async fn transfers(
        &self,
        min_value: u64,
        scope: TransferScope,
        limit: u32,
    ) -> ExplorerResult<Transfers> {
        let core = Arc::clone(&self.core);
        let read = self
            .core
            .blocking(move || core.transfers(min_value, scope, limit));
        let max_age = crate::freshness::MEMPOOL_MAX_AGE;
        Ok(Fresh::new(read.await?, Freshness::MaxAge(max_age)))
    }

    async fn block(&self, id: BlockId) -> ExplorerResult<BlockSummary> {
        self.core.block_query(id).await
    }

    async fn block_txs(&self, id: BlockId, page: u32, per_page: u32) -> ExplorerResult<BlockTxs> {
        self.core.block_txs_query(id, page, per_page).await
    }

    async fn block_header(&self, id: BlockId) -> ExplorerResult<BlockBytes> {
        self.core.block_header_query(id)
    }

    async fn block_raw(&self, id: BlockId) -> ExplorerResult<BlockBytes> {
        self.core.block_raw_query(id).await
    }

    async fn block_txids(&self, id: BlockId) -> ExplorerResult<Vec<Txid>> {
        self.core.block_txids_query(id).await
    }

    async fn block_tx_pack(&self, id: BlockId) -> ExplorerResult<Arc<TxPack>> {
        self.core.block_tx_pack(id).await
    }

    async fn block_tx_pack_linked(&self, id: BlockId) -> ExplorerResult<Arc<TxPack>> {
        self.core.block_tx_pack_linked(id).await
    }

    /// How the mined block differed from Abyss' projection, if an audit was stored for it.
    async fn block_audit(&self, id: BlockId) -> ExplorerResult<Option<BlockAudit>> {
        self.core.block_audit_query(id).await
    }

    async fn tx(&self, txid: Txid) -> ExplorerResult<TxDetail> {
        self.core.tx_query(txid).await
    }

    async fn tx_outspends(&self, txid: Txid) -> ExplorerResult<Vec<Outspend>> {
        self.core.outspends_query(txid).await
    }

    async fn tx_raw(&self, txid: Txid) -> ExplorerResult<Arc<[u8]>> {
        self.core.tx_raw_query(txid).await
    }

    async fn address(&self, address: &str) -> ExplorerResult<AddressInfo> {
        self.core.address_query(address).await
    }

    async fn address_txs(
        &self,
        address: &str,
        before: Option<u32>,
        limit: u32,
    ) -> ExplorerResult<AddressTxs> {
        self.core.address_txs_query(address, before, limit).await
    }

    async fn address_utxos(&self, address: &str) -> ExplorerResult<Vec<Utxo>> {
        self.core.address_utxos_query(address).await
    }

    async fn address_watch(&self, address: &str) -> Result<AddressWatch, ExplorerError> {
        self.core.address_watch_query(address).await
    }

    fn address_stream(
        &self,
        address: &str,
    ) -> Result<mpsc::Receiver<AddressStreamEvent>, ExplorerError> {
        let target = parse_target(address)?;
        Ok(spawn_address_stream(&self.core, target))
    }

    fn mempool(&self) -> Fresh<Arc<MempoolInfo>> {
        Fresh::new(
            Arc::clone(&self.core.mempool.snapshot().info),
            Freshness::MaxAge(crate::freshness::MEMPOOL_MAX_AGE),
        )
    }

    async fn tx_replacements(&self, txid: Txid) -> ExplorerResult<TxReplacements> {
        Ok(self.core.tx_replacements_query(txid).await)
    }

    async fn replacements(&self, limit: u32) -> ExplorerResult<ReplacementList> {
        Ok(self.core.replacements_query(limit).await)
    }

    async fn mempool_history(&self, range: HistoryRange) -> ExplorerResult<Arc<MempoolHistory>> {
        let now = crate::mempool_feed::now_secs();
        Ok(self.core.mempool_history_query(range, now))
    }

    fn mempool_recent(&self, limit: u32) -> Fresh<Vec<MempoolTx>> {
        let snapshot = self.core.mempool.snapshot();
        let rows = snapshot
            .recent
            .iter()
            .take(limit as usize)
            .cloned()
            .collect();
        Fresh::new(rows, Freshness::MaxAge(crate::freshness::MEMPOOL_MAX_AGE))
    }

    fn fees(&self) -> Fresh<Fees> {
        Fresh::new(
            self.core.mempool.snapshot().fees,
            Freshness::MaxAge(FEES_MAX_AGE),
        )
    }

    async fn network(&self) -> ExplorerResult<Arc<NetworkInfo>> {
        let snap = self.core.network_snapshot().await?;
        Ok(Fresh::new(Arc::clone(&snap.value.info), snap.freshness))
    }

    async fn network_epochs(&self) -> ExplorerResult<Arc<Vec<NetworkEpoch>>> {
        let snap = self.core.network_snapshot().await?;
        Ok(Fresh::new(Arc::clone(&snap.value.epochs), snap.freshness))
    }

    async fn network_days(&self) -> ExplorerResult<Arc<Vec<NetworkDay>>> {
        let snap = self.core.network_snapshot().await?;
        Ok(Fresh::new(Arc::clone(&snap.value.days), snap.freshness))
    }

    /// Transactions of projected mempool block `index` in selection order,
    /// with ancestor-package fee rates; `None` past the last projected block.
    /// Precomputed with the mempool snapshot, never blocks.
    fn mempool_block_txs(&self, index: u32) -> Fresh<Option<Arc<TxPack>>> {
        let snapshot = self.core.mempool.snapshot();
        Fresh::new(
            snapshot.packs.get(index as usize).cloned(),
            Freshness::MaxAge(MEMPOOL_PACK_MAX_AGE),
        )
    }

    async fn wallet(&self, query: WalletQuery) -> ExplorerResult<Wallet> {
        self.core.wallet_query(query).await
    }

    async fn address_balance(&self, address: &str, at: BalancePoint) -> ExplorerResult<BalanceAt> {
        self.address_balance_within(address, at, Duration::MAX)
            .await
    }

    async fn address_balance_within(
        &self,
        address: &str,
        at: BalancePoint,
        wait: Duration,
    ) -> ExplorerResult<BalanceAt> {
        self.core.address_balance_query(address, at, wait).await
    }

    async fn address_flows(
        &self,
        address: &str,
        txs: u32,
        top: u32,
    ) -> ExplorerResult<AddressFlows> {
        self.core.address_flows_query(address, txs, top).await
    }

    async fn search(&self, query: &str) -> ExplorerResult<SearchResult> {
        self.core.search_query(query).await
    }

    fn subscribe(&self) -> broadcast::Receiver<ChainEvent> {
        self.core.events.subscribe()
    }

    async fn health(&self) -> Health {
        self.core.health_report().await
    }

    async fn prepare_block_views(&self) {
        if let Err(e) = self.core.refresh_network().await {
            tracing::debug!(error = %e, "network analytics not prepared");
        }
    }

    async fn memory_stats(&self) -> EngineMemory {
        let core = Arc::clone(&self.core);
        let report = self.core.blocking(move || core.memory_report()).await;
        report.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "memory figures unavailable");
            EngineMemory::default()
        })
    }

    fn block_stats_coverage(&self) -> BlockStatsCoverage {
        self.core.stats_index.coverage(STATS_COVERAGE_BLOCKS)
    }

    fn backfill_stats(&self) -> BackfillStats {
        BackfillStats {
            healed: self.core.rate_progress.healed(),
            refined: self.core.rate_progress.refined(),
            left: self.core.blocks_to_refine().len() as u64,
        }
    }

    /// The node's mempool against ours, as of the last reconcile pass (`/api/stats`).
    fn mempool_coverage(&self) -> Option<MempoolCoverage> {
        self.core.mempool.coverage()
    }

    /// Duration summaries of the engine's internal phases, by phase name (`/api/stats`).
    fn phase_stats(&self) -> Vec<(&'static str, PhaseStats)> {
        self.core.phases.snapshot()
    }

    async fn pools(&self, blocks: u32) -> ExplorerResult<PoolsWindow> {
        Ok(self.core.pools_query(blocks))
    }

    async fn pool(&self, slug: String, limit: u32) -> ExplorerResult<PoolDetail> {
        self.core.pool_query(&slug, limit).await
    }
}

impl Core {
    /// Upstream health for `/api/health`.
    pub(crate) async fn health_report(&self) -> Health {
        let tip = self.headers.tip();
        let electrs_db = self.electrs_health().await;
        let rpc = match self.up.chain.ping().await {
            Ok((height, latency)) => ComponentHealth {
                ok: true,
                height: Some(height),
                latency_ms: Some(latency.as_secs_f64() * 1000.0),
                detail: None,
            },
            Err(e) => ComponentHealth {
                ok: false,
                height: None,
                latency_ms: None,
                detail: Some(e.to_string()),
            },
        };
        let p2p_ok = self.p2p_up.load(std::sync::atomic::Ordering::Acquire);
        let p2p = ComponentHealth {
            ok: p2p_ok,
            height: p2p_ok.then_some(tip.height),
            latency_ms: None,
            detail: (!p2p_ok).then(|| "not connected".to_owned()),
        };
        let stats = self.store_call(|s| s.stats()).await.ok();
        Health {
            electrs_db,
            p2p,
            rpc,
            store_bytes: stats.map_or(0, |s| s.disk_bytes),
            store_entries: stats.map_or(0, |s| s.blocks + s.txs + s.addresses + s.outspends),
            uptime_s: self.started.elapsed().as_secs(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    async fn electrs_health(&self) -> ComponentHealth {
        if !self.up.index.is_ready() {
            return ComponentHealth {
                ok: false,
                height: None,
                latency_ms: None,
                detail: Some("opening".into()),
            };
        }
        match self.up.index.tip_hash().await {
            Ok(hash) => ComponentHealth {
                ok: true,
                height: hash.and_then(|h| self.headers.height_of(&h)),
                latency_ms: None,
                detail: None,
            },
            Err(e) => ComponentHealth {
                ok: false,
                height: None,
                latency_ms: None,
                detail: Some(e.to_string()),
            },
        }
    }
}
