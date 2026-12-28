//! Shared application state.

use crate::cache::{Entry, Outcome, Rendered, ResponseCache, SnapshotSlot};
use crate::config::ServerConfig;
use crate::error::ApiError;
use crate::metrics::Metrics;
use crate::routes::{MAX_MEMPOOL_RECENT, ROUTE_LABELS};
use crate::static_files::StaticFiles;
use abyss_chain::pools::PoolTable;
use abyss_core::api::{AddressFlows, AddressInfo};
use abyss_core::api::{Fees, MempoolInfo, MempoolTx, NetworkDay, NetworkEpoch, NetworkInfo, Tip};
use abyss_core::api::{LabelCategory, POOL_LABEL_SOURCE};
use abyss_core::{ChainEvent, Explorer, ExplorerError, ExplorerResult};
use abyss_labels::{LabelSet, LabelStore};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::response::Response;
use serde::Serialize;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, watch, Notify, OwnedSemaphorePermit, Semaphore};

/// How often the label directory is checked for changes.
const LABEL_RELOAD_INTERVAL: Duration = Duration::from_secs(30);

/// Raw blocks and exports that may be streaming at once: each holds some memory until read.
const MAX_DOWNLOADS: usize = 8;

/// Everything handlers share, generic over the chain engine.
pub struct AppState<E> {
    pub(crate) explorer: Arc<E>,
    pub(crate) cache: Arc<ResponseCache>,
    pub(crate) metrics: Arc<Metrics>,
    pub(crate) statics: StaticFiles,
    pub(crate) sse_slots: Arc<Semaphore>,
    pub(crate) trace_slots: Arc<Semaphore>,
    pub(crate) wallet_slots: Arc<Semaphore>,
    pub(crate) tip: SnapshotSlot<Tip>,
    pub(crate) mempool: SnapshotSlot<Arc<MempoolInfo>>,
    pub(crate) fees: SnapshotSlot<Fees>,
    pub(crate) network: SnapshotSlot<Arc<NetworkInfo>>,
    pub(crate) network_epochs: SnapshotSlot<Arc<Vec<NetworkEpoch>>>,
    pub(crate) network_days: SnapshotSlot<Arc<Vec<NetworkDay>>>,
    pub(crate) recent: Vec<SnapshotSlot<Vec<MempoolTx>>>,
    pub(crate) labels: Arc<LabelStore>,
    pub(crate) exposures: crate::exposure::ExposureJobs,
    /// The outpoints of the addresses `/api/events` clients watch.
    pub(crate) watched: crate::watch::WatchSets,
    /// Places for raw blocks and exports being read.
    downloads: Arc<Semaphore>,
    shutdown: watch::Sender<bool>,
}

impl<E: Explorer> AppState<E> {
    /// Build the state, load the static frontend and start the task that
    /// invalidates the cache on chain events. Must run inside a tokio runtime.
    #[must_use]
    pub fn new(explorer: Arc<E>, cfg: &ServerConfig) -> Arc<Self> {
        Self::with_label_sets(explorer, cfg, Vec::new())
    }

    /// [`AppState::new`] with further built-in label sets after the mining pools'.
    #[must_use]
    pub fn with_label_sets(
        explorer: Arc<E>,
        cfg: &ServerConfig,
        extra: Vec<LabelSet>,
    ) -> Arc<Self> {
        let labels = label_store(cfg, extra);
        let shutdown = watch::channel(false).0;
        tokio::spawn(reload_labels(Arc::clone(&labels), shutdown.subscribe()));
        let cache = ResponseCache::new(cfg.cache_bytes);
        let changed = Arc::new(Notify::new());
        tokio::spawn(invalidate_on_chain_events(
            explorer.subscribe(),
            Arc::clone(&cache),
            Arc::clone(&changed),
        ));
        let state = Self {
            explorer,
            cache,
            metrics: Arc::new(Metrics::new(ROUTE_LABELS)),
            statics: load_static(cfg),
            sse_slots: Arc::new(Semaphore::new(cfg.max_sse_clients)),
            trace_slots: Arc::new(Semaphore::new(crate::trace::MAX_CONCURRENT_TRACES)),
            wallet_slots: Arc::new(Semaphore::new(crate::wallet::MAX_CONCURRENT_WALLETS)),
            tip: SnapshotSlot::default(),
            mempool: SnapshotSlot::default(),
            fees: SnapshotSlot::default(),
            network: SnapshotSlot::default(),
            network_epochs: SnapshotSlot::default(),
            network_days: SnapshotSlot::default(),
            recent: (0..=MAX_MEMPOOL_RECENT)
                .map(|_| SnapshotSlot::default())
                .collect(),
            labels,
            exposures: crate::exposure::ExposureJobs::default(),
            watched: crate::watch::WatchSets::default(),
            downloads: Arc::new(Semaphore::new(MAX_DOWNLOADS)),
            shutdown,
        };
        Self::prerendering(state, changed)
    }

    /// Share the state and start rendering the home page's answers after every change.
    fn prerendering(state: Self, changed: Arc<Notify>) -> Arc<Self> {
        let state = Arc::new(state);
        let shutdown = state.shutdown.subscribe();
        tokio::spawn(crate::prerender::run(Arc::clone(&state), changed, shutdown));
        state
    }

    /// The loaded label sets.
    #[must_use]
    pub fn labels(&self) -> &Arc<LabelStore> {
        &self.labels
    }

    /// Ask SSE streams to finish so graceful shutdown can complete.
    pub fn begin_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    pub(crate) fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// The metrics registry.
    #[must_use]
    pub fn metrics(&self) -> &Arc<Metrics> {
        &self.metrics
    }

    /// The response cache.
    #[must_use]
    pub fn cache(&self) -> &Arc<ResponseCache> {
        &self.cache
    }

    /// A place for one streamed download; `503` when all are taken.
    pub(crate) fn download_slot(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        Arc::clone(&self.downloads)
            .try_acquire_owned()
            .map_err(|_| ApiError::too_busy("too many downloads are running"))
    }

    /// Respond with a cache entry and count its outcome.
    pub(crate) async fn finish(
        &self,
        headers: &HeaderMap,
        started: Instant,
        entry: Arc<Entry>,
        outcome: Outcome,
    ) -> Response {
        self.metrics.cache_outcome(outcome);
        entry.respond(headers, outcome, started).await
    }

    /// Serve `compute` through the response cache under `key`.
    pub(crate) async fn serve_cached<F>(
        &self,
        headers: &HeaderMap,
        started: Instant,
        key: String,
        compute: F,
    ) -> Result<Response, ApiError>
    where
        F: Future<Output = Result<Rendered, ExplorerError>> + Send + 'static,
    {
        let compute = async move { compute.await.map(|rendered| (rendered, Vec::new())) };
        self.serve_cached_with_headers(headers, started, key, compute)
            .await
    }

    /// [`Self::serve_cached`] for a response that carries extra headers on a
    /// 200, such as `Content-Disposition` on the CSV exports. The headers are
    /// cached with the body.
    pub(crate) async fn serve_cached_with_headers<F>(
        &self,
        headers: &HeaderMap,
        started: Instant,
        key: String,
        compute: F,
    ) -> Result<Response, ApiError>
    where
        F: Future<Output = Result<(Rendered, Vec<(HeaderName, HeaderValue)>), ExplorerError>>
            + Send
            + 'static,
    {
        let (entry, outcome) = self.cache.get_or_compute(key, compute).await?;
        Ok(self.finish(headers, started, entry, outcome).await)
    }

    /// Serve an explorer answer serialized as JSON through the cache.
    pub(crate) async fn serve_json<T, F>(
        &self,
        headers: &HeaderMap,
        started: Instant,
        key: String,
        answer: F,
    ) -> Result<Response, ApiError>
    where
        T: Serialize + Send + 'static,
        F: Future<Output = ExplorerResult<T>> + Send + 'static,
    {
        let compute = async move {
            let fresh = answer.await?;
            render_json(&fresh.value, fresh.freshness)
        };
        self.serve_cached(headers, started, key, compute).await
    }
}

/// The built-in label sets and the files of the configured directory.
fn label_store(cfg: &ServerConfig, extra: Vec<LabelSet>) -> Arc<LabelStore> {
    let mut builtin = vec![pool_label_set()];
    builtin.extend(extra);
    let store = LabelStore::new(cfg.labels_dir.clone(), builtin);
    log_label_sets(&store);
    Arc::new(store)
}

/// Every payout address of the compiled pool table, named after its pool.
fn pool_label_set() -> LabelSet {
    let entries = PoolTable::builtin().pools().iter().flat_map(|pool| {
        pool.addresses
            .iter()
            .map(|a| (a.clone(), pool.name.clone(), LabelCategory::MiningPool))
    });
    let loaded_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    LabelSet::builtin(
        POOL_LABEL_SOURCE,
        "Mining pool payout addresses (mempool/mining-pools)",
        entries,
        loaded_at,
    )
}

fn log_label_sets(store: &LabelStore) {
    for set in store.index().sources() {
        tracing::info!(
            set = %set.name,
            addresses = set.addresses,
            skipped = set.skipped,
            errors = set.errors.len(),
            "label set loaded"
        );
    }
}

/// Re-scan the label directory every [`LABEL_RELOAD_INTERVAL`] until shutdown.
async fn reload_labels(labels: Arc<LabelStore>, mut shutdown: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            () = tokio::time::sleep(LABEL_RELOAD_INTERVAL) => {}
            _ = shutdown.wait_for(|stop| *stop) => return,
        }
        let store = Arc::clone(&labels);
        let reload = tokio::task::spawn_blocking(move || {
            if store.reload_if_changed() {
                log_label_sets(&store);
            }
        });
        if let Err(e) = reload.await {
            tracing::warn!(error = %e, "label reload failed");
        }
    }
}

/// Serialize `value` into a cacheable JSON body.
pub(crate) fn render_json<T: Serialize>(
    value: &T,
    freshness: abyss_core::Freshness,
) -> Result<Rendered, ExplorerError> {
    serde_json::to_vec(value)
        .map(|body| Rendered::json(body, freshness))
        .map_err(|e| ExplorerError::Upstream(format!("failed to serialize response: {e}")))
}

fn load_static(cfg: &ServerConfig) -> StaticFiles {
    let Some(dir) = &cfg.static_dir else {
        tracing::warn!("no static_dir configured: serving the API only");
        return StaticFiles::default();
    };
    match StaticFiles::load(dir) {
        Ok(files) if !files.is_empty() => {
            tracing::info!(dir = %dir.display(), files = files.len(), "static frontend loaded");
            files
        }
        Ok(_) => {
            tracing::warn!(dir = %dir.display(), "static dir is empty: serving the API only");
            StaticFiles::default()
        }
        Err(err) => {
            tracing::warn!(error = %err, "static dir unavailable: serving the API only");
            StaticFiles::default()
        }
    }
}

async fn invalidate_on_chain_events(
    mut events: broadcast::Receiver<ChainEvent>,
    cache: Arc<ResponseCache>,
    changed: Arc<Notify>,
) {
    loop {
        match events.recv().await {
            Ok(ChainEvent::Block { .. }) => cache.bump_generation(),
            Ok(ChainEvent::Reorg { .. }) => cache.clear(),
            Ok(
                ChainEvent::Mempool(_)
                | ChainEvent::MempoolTx { .. }
                | ChainEvent::MempoolGone { .. }
                | ChainEvent::TxReplaced { .. },
            ) => continue,
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "chain event stream lagged; clearing response cache");
                cache.clear();
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
        // Only after the old answers are gone.
        changed.notify_one();
    }
}

/// `info` with the labels of its address. Every `AddressInfo` the server sends goes through
/// here: the engine leaves `labels` empty.
pub(crate) fn with_labels(labels: &LabelStore, mut info: AddressInfo) -> AddressInfo {
    info.labels = labels.index().labels_for_address(&info.address);
    info
}

/// `flows` with the labels of every listed counterparty; the engine leaves them empty.
pub(crate) fn with_flow_labels(labels: &LabelStore, mut flows: AddressFlows) -> AddressFlows {
    let index = labels.index();
    for counterparty in &mut flows.counterparties {
        counterparty.labels = index.labels_for_address(&counterparty.address);
    }
    flows
}
