//! The address engine: shared, resumable, budgeted scans of an address' history.
//!
//! Pipeline (docs/ARCHITECTURE.md §5): electrs funding heights, newest first, through the raw
//! block cache, `scan_outputs`, funded outpoints, electrs spending heights, spender blocks,
//! `scan_inputs`, history rows. Progress is persisted so a scan resumes where it stopped.

mod balance;
mod group;
mod interest;
mod job;
mod lanes;
mod scan;
mod state;
mod stream;
mod throttle;
mod timings;
mod views;

pub(crate) use balance::totals_through;
pub(crate) use interest::{Interest, Subscription};
pub(crate) use job::{scan_state, AddrJob, JobStatus, Phase, Target};
pub(crate) use lanes::ScanClass;
#[cfg(test)]
pub(crate) use scan::{BATCH_HEIGHTS, FIRST_BATCH_HEIGHTS};
pub(crate) use state::AddrView;
pub(crate) use stream::spawn_address_stream;
pub(crate) use throttle::ScanThrottle;
pub use timings::ScanTimings;

use crate::phases::Phases;
use lanes::{BulkScans, Openings};

use abyss_core::script::script_of;
use abyss_core::{BlockHash, ExplorerError, ScriptHash};
use moka::sync::Cache;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::sync::Arc;
use tokio::sync::Semaphore;

/// Bytes of address views kept for repeated requests within one block.
const VIEW_CACHE_BYTES: u64 = 24 * 1024 * 1024;

/// A view computed at a given tip.
#[derive(Clone)]
pub(crate) struct CachedView {
    pub tip: BlockHash,
    pub view: Arc<AddrView>,
}

/// Running jobs and the heavy-job limiter.
pub(crate) struct AddressEngine {
    pub(crate) jobs: Mutex<FxHashMap<ScriptHash, Arc<AddrJob>>>,
    pub(crate) heavy: Arc<Semaphore>,
    /// Bulk batches running at once; waiters queue first-come first-served.
    pub(crate) slots: Arc<Semaphore>,
    /// Admission to the urgent lane.
    pub(crate) openings: Arc<Openings>,
    /// Long scans past their opening.
    pub(crate) bulk: Arc<BulkScans>,
    /// Concurrent block fetches of short scans and of openings; bulk uses the engine's own.
    pub(crate) short_gate: Semaphore,
    pub(crate) opening_gate: Semaphore,
    /// Shared rate limit of scan block fetches.
    pub(crate) throttle: ScanThrottle,
    /// Phase timings of the most recent scan that finished its first batch.
    pub(crate) last_timings: Mutex<Option<ScanTimings>>,
    /// Per-phase duration histograms, shared with Core.
    pub(crate) phases: Arc<Phases>,
    pub(crate) views: Cache<ScriptHash, CachedView>,
}

impl AddressEngine {
    pub(crate) fn new(cfg: &crate::config::EngineConfig, phases: Arc<Phases>) -> Self {
        Self {
            jobs: Mutex::new(FxHashMap::default()),
            heavy: Arc::new(Semaphore::new(cfg.max_heavy_address_jobs)),
            slots: Arc::new(Semaphore::new(cfg.address_max_active_scans)),
            openings: Arc::default(),
            bulk: Arc::default(),
            short_gate: Semaphore::new(cfg.fetch_concurrency),
            opening_gate: Semaphore::new(cfg.fetch_concurrency),
            throttle: ScanThrottle::new(cfg.address_scan_blocks_per_sec, cfg.address_scan_burst),
            last_timings: Mutex::new(None),
            phases,
            views: Cache::builder()
                .max_capacity(VIEW_CACHE_BYTES)
                .weigher(|_, v: &CachedView| v.view.weight())
                .build(),
        }
    }
}

/// Validate an address string.
///
/// # Errors
/// [`ExplorerError::BadRequest`] for an invalid or non-mainnet address.
pub(crate) fn parse_target(address: &str) -> Result<Target, ExplorerError> {
    let address = address.trim();
    let script = script_of(address).map_err(|e| ExplorerError::BadRequest(e.to_string()))?;
    let sh = ScriptHash::of(script.as_bytes());
    Ok(Target {
        address: address.to_owned(),
        script,
        sh,
    })
}
