//! One shared scan job per address: its live state, progress events and completion status.

use super::interest::{Interest, Subscription};
use super::state::{AddrState, AddrView};
use abyss_core::api::{AddressTx, ScanState};
use abyss_core::ExplorerError;
use abyss_core::ScriptHash;
use abyss_store::{AddressRecord, AddressScan};
use bitcoin::ScriptBuf;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, watch};

/// Capacity of a job's event channel; a lagging subscriber resynchronizes from the snapshot.
const JOB_EVENT_CAPACITY: usize = 256;

/// An address as the user typed it plus its script.
#[derive(Debug, Clone)]
pub(crate) struct Target {
    pub address: String,
    pub script: ScriptBuf,
    pub sh: ScriptHash,
}

/// Something a job published.
#[derive(Debug, Clone)]
pub(crate) enum JobEvent {
    /// New or changed history rows.
    Rows(Vec<AddressTx>),
    /// Scan progress.
    Progress(ScanState),
}

/// Where a job is in its life.
#[derive(Debug, Clone)]
pub(crate) enum Phase {
    Running,
    Done,
    /// Stopped for lack of interest; progress is persisted and a later request resumes it.
    Paused,
    Failed(ExplorerError),
}

/// Observable job status.
#[derive(Debug, Clone)]
pub(crate) struct JobStatus {
    /// Funding heights scanned by this run (resumed work not counted).
    pub run_heights: u32,
    pub phase: Phase,
    /// True once the stored record is in the job's state: only then is its view worth reading.
    pub loaded: bool,
    /// True once the scan is known to be heavy (queued for the heavy-scan permit).
    pub heavy: bool,
}

/// Mutable job state guarded by one short-held lock.
#[derive(Debug, Default)]
pub(crate) struct JobShared {
    pub state: AddrState,
    pub scan: AddressScan,
    /// The state holds outputs whose spends were not looked for yet: it must not be saved.
    pub open_spends: bool,
}

/// A running (or finished) scan of one address.
pub(crate) struct AddrJob {
    pub target: Target,
    pub shared: Mutex<JobShared>,
    pub events: broadcast::Sender<JobEvent>,
    pub status: watch::Sender<JobStatus>,
    interest: Arc<Interest>,
    ever_watched: AtomicBool,
}

/// The wire form of a stored scan.
pub(crate) fn scan_state(scan: &AddressScan) -> ScanState {
    ScanState {
        complete: scan.complete,
        scanned_heights: scan.scanned_heights,
        total_heights: scan.total_heights,
        as_of_height: scan.as_of_height,
    }
}

impl AddrJob {
    /// A job that has not read its stored record yet ([`Self::resume`]).
    pub(crate) fn new(target: Target) -> Self {
        Self {
            target,
            shared: Mutex::new(JobShared::default()),
            events: broadcast::channel(JOB_EVENT_CAPACITY).0,
            status: watch::channel(JobStatus {
                run_heights: 0,
                phase: Phase::Running,
                loaded: false,
                heavy: false,
            })
            .0,
            interest: Interest::new(),
            ever_watched: AtomicBool::new(false),
        }
    }

    /// Continue from `stored`, the record as no other job can change it any more.
    pub(crate) fn resume(&self, stored: Option<AddressRecord>) {
        if let Some(record) = stored {
            let mut shared = self.shared.lock();
            shared.scan = record.scan;
            shared.state = AddrState::from_record(record);
        }
        self.status.send_modify(|s| s.loaded = true);
    }

    /// Resolves once the stored record is in, or the job has ended without it.
    pub(crate) async fn loaded(&self) {
        let mut rx = self.status.subscribe();
        // An error means the job is gone, so there is nothing left to wait for.
        let _ = rx
            .wait_for(|s| s.loaded || !matches!(s.phase, Phase::Running))
            .await;
    }

    /// Register interest in this job. Callers hold the engine's jobs lock so a pause cannot slip in.
    pub(crate) fn subscribe(self: &Arc<Self>) -> Subscription {
        self.ever_watched.store(true, Ordering::Relaxed);
        self.interest.join()
    }

    /// True when somebody has ever waited on this job (a background refresh never does).
    pub(crate) fn was_ever_watched(&self) -> bool {
        self.ever_watched.load(Ordering::Relaxed)
    }

    /// True when nobody is interested and `grace` has passed since the last subscriber left.
    pub(crate) fn idle_beyond(&self, grace: Duration) -> bool {
        self.interest.idle_beyond(grace)
    }

    /// Resolves once the job has had no subscriber for `grace`.
    pub(crate) async fn idle_expired(&self, grace: Duration) {
        self.interest.idle_expired(grace).await;
    }

    /// A consistent copy of the history so far.
    pub(crate) fn view(&self) -> AddrView {
        let shared = self.shared.lock();
        shared.state.view(shared.scan)
    }

    /// Current status.
    pub(crate) fn current(&self) -> JobStatus {
        self.status.borrow().clone()
    }

    /// Wait until the job finishes, scans `heights` more heights, or `budget` elapses. A heavy
    /// job also returns as soon as its first rows exist, since it cannot reach `heights` in time.
    pub(crate) async fn wait_budget(&self, budget: Duration, heights: u32) -> JobStatus {
        let mut rx = self.status.subscribe();
        let waited = tokio::time::timeout(
            budget,
            rx.wait_for(|s| {
                !matches!(s.phase, Phase::Running)
                    || s.run_heights >= heights
                    || (s.heavy && s.run_heights > 0)
            }),
        )
        .await;
        match waited {
            Ok(Ok(status)) => status.clone(),
            _ => self.current(),
        }
    }

    /// Finish with `phase`.
    pub(crate) fn finish(&self, phase: Phase) {
        self.status.send_modify(|s| s.phase = phase);
    }
}
