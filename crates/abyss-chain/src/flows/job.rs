//! The progressive job behind one address's flows: it analyses the newest transactions in the
//! background lane, for as long as requests keep coming (the grace rule of address scans).

use super::history::{FlowItem, FlowSource};
use super::TxFlow;
use crate::address::{Interest, JobStatus, Subscription, Target};
use crate::core::Core;
use crate::{in_lane, Lane};
use abyss_core::api::DEFAULT_FLOW_TXS;
use abyss_core::{ScriptHash, Txid};
use moka::sync::Cache;
use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;

/// Transactions analysed at once over all flow jobs: the background share of the four RPC slots.
const FLOW_PARALLEL: usize = 3;
/// Transactions taken per look at the address history.
const BATCH_TXS: usize = 12;
/// Bytes of analysed transactions kept for later requests, over all addresses.
const RESULT_CACHE_BYTES: u64 = 32 * 1024 * 1024;

/// Analysed transactions of one address. A txid fixes its amounts, so these never go stale.
pub(crate) type Results = Mutex<FxHashMap<Txid, Arc<TxFlow>>>;

/// Approximate heap size of one address's results.
fn bytes_of(results: &Results) -> u64 {
    results.lock().values().map(|f| f.weight() as u64).sum()
}

/// Running jobs, kept results and the shared concurrency limit.
pub(crate) struct FlowEngine {
    jobs: Mutex<FxHashMap<ScriptHash, Arc<FlowJob>>>,
    kept: Cache<ScriptHash, Arc<Results>>,
    gate: Arc<Semaphore>,
    /// An address weighing more than this cannot be kept and stays with its job.
    pub(super) keepable: AtomicU64,
}

impl FlowEngine {
    pub(crate) fn new() -> Self {
        Self {
            jobs: Mutex::new(FxHashMap::default()),
            kept: Cache::builder()
                .max_capacity(RESULT_CACHE_BYTES)
                .weigher(|_, r: &Arc<Results>| u32::try_from(bytes_of(r)).unwrap_or(u32::MAX))
                .build(),
            gate: Arc::new(Semaphore::new(FLOW_PARALLEL)),
            keepable: AtomicU64::new(RESULT_CACHE_BYTES),
        }
    }

    /// Bytes of the finished flow results kept for reuse.
    pub(crate) fn kept_bytes(&self) -> u64 {
        self.kept.weighted_size()
    }

    /// Jobs running now.
    #[cfg(test)]
    pub(crate) fn running(&self) -> usize {
        self.jobs.lock().len()
    }
}

/// One address's analysis.
pub(crate) struct FlowJob {
    pub target: Target,
    pub results: Arc<Results>,
    interest: Arc<Interest>,
    /// Where the address history comes from, as of the latest request.
    source: Mutex<FlowSource>,
    /// Newest transactions to analyse (the largest any request asked for).
    wanted: AtomicUsize,
    /// Requests seen so far.
    requests: watch::Sender<u64>,
    /// The last request whose work is finished.
    finished: watch::Sender<u64>,
}

/// A request's hold on a job: its interest and its place in line.
pub(crate) struct Ticket {
    pub job: Arc<FlowJob>,
    number: u64,
    _interest: Subscription,
}

impl Ticket {
    /// Wait until everything this request asked for has been tried.
    pub(crate) async fn finished(&self) {
        let mut rx = self.job.finished.subscribe();
        // An error means the job is gone, so there is nothing left to wait for.
        let _ = rx.wait_for(|done| *done >= self.number).await;
    }
}

impl FlowJob {
    fn new(target: Target, results: Arc<Results>, source: FlowSource) -> Self {
        Self {
            target,
            results,
            interest: Interest::new(),
            source: Mutex::new(source),
            wanted: AtomicUsize::new(0),
            requests: watch::channel(0).0,
            finished: watch::channel(0).0,
        }
    }

    /// Record one more request. Called under the engine's jobs lock.
    fn enter(self: &Arc<Self>, source: FlowSource, wanted: usize) -> Ticket {
        *self.source.lock() = source;
        self.wanted.fetch_max(wanted, Ordering::Relaxed);
        let interest = self.interest.join();
        let mut number = 0;
        self.requests.send_modify(|n| {
            *n += 1;
            number = *n;
        });
        Ticket {
            job: Arc::clone(self),
            number,
            _interest: interest,
        }
    }
}

/// What one look at the job's state decided.
enum Step {
    Analyse(Vec<FlowItem>),
    /// The address scan is still running: more transactions may appear.
    AwaitScan(watch::Receiver<JobStatus>),
    Idle,
}

impl Core {
    /// Join the flow job of `target`, starting it if none is running.
    pub(crate) fn join_flow_job(
        self: &Arc<Self>,
        target: &Target,
        source: FlowSource,
        wanted: usize,
    ) -> Ticket {
        let mut jobs = self.flows.jobs.lock();
        if let Some(job) = jobs.get(&target.sh) {
            return job.enter(source, wanted);
        }
        let results = self.flow_results(&target.sh);
        let job = Arc::new(FlowJob::new(target.clone(), results, source.clone()));
        let ticket = job.enter(source, wanted);
        jobs.insert(target.sh, Arc::clone(&job));
        drop(jobs);
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            core.run_flow_job(&job).await;
        }));
        ticket
    }

    /// The analysed transactions of an address, shared with its running job.
    pub(crate) fn flow_results(&self, sh: &ScriptHash) -> Arc<Results> {
        self.flows.kept.get_with(*sh, Arc::default)
    }

    async fn run_flow_job(self: &Arc<Self>, job: &Arc<FlowJob>) {
        let grace = self.cfg.address_idle_grace();
        let mut failed = FxHashSet::default();
        // Failures are retried once per newer request, and only when nothing untried is left,
        // so that transactions that keep failing cannot hold up the others.
        let mut retried_for = *job.requests.borrow();
        while !self.stopped() && (!job.interest.idle_beyond(grace) || !self.drop_if_idle(job)) {
            let seen = *job.requests.borrow();
            match self.next_step(job, &failed) {
                Step::Analyse(batch) => {
                    self.analyse_batch(job, batch, &mut failed).await;
                    // Inserted again so that the cache weighs what was added.
                    self.keep(job);
                }
                Step::AwaitScan(progress) => self.await_progress(job, progress, seen).await,
                Step::Idle if !failed.is_empty() && seen != retried_for => {
                    retried_for = seen;
                    failed.clear();
                }
                Step::Idle if self.too_big_to_keep(job) => self.hold(job, seen).await,
                Step::Idle => {
                    if self.finish_flow_job(job, seen) {
                        break;
                    }
                }
            }
        }
        self.prune(job);
        self.keep(job);
    }

    fn keep(&self, job: &FlowJob) {
        self.flows
            .kept
            .insert(job.target.sh, Arc::clone(&job.results));
    }

    fn too_big_to_keep(&self, job: &FlowJob) -> bool {
        bytes_of(&job.results) > self.flows.keepable.load(Ordering::Relaxed)
    }

    /// Everything asked for is done, but the results only live as long as the job: answer the
    /// waiting requests and stay until the next one or the end of the grace period.
    async fn hold(&self, job: &FlowJob, seen: u64) {
        job.finished.send_replace(seen);
        let mut requests = job.requests.subscribe();
        tokio::select! {
            _ = requests.wait_for(|n| *n != seen) => {}
            () = job.interest.idle_expired(self.cfg.address_idle_grace()) => {}
        }
    }

    /// Drop results that fell out of the largest window requested on this job.
    fn prune(&self, job: &FlowJob) {
        let most = job
            .wanted
            .load(Ordering::Relaxed)
            .max(DEFAULT_FLOW_TXS as usize);
        if job.results.lock().len() > most {
            let source = job.source.lock().clone();
            let history = self.flow_history(&job.target, &source, most);
            let covered: FxHashSet<Txid> = history.items.iter().map(|i| i.txid).collect();
            job.results.lock().retain(|txid, _| covered.contains(txid));
        }
    }

    fn next_step(&self, job: &FlowJob, failed: &FxHashSet<Txid>) -> Step {
        let source = job.source.lock().clone();
        let wanted = job.wanted.load(Ordering::Relaxed);
        let scan = source.running_scan();
        let history = self.flow_history(&job.target, &source, wanted);
        let results = job.results.lock();
        let batch: Vec<FlowItem> = history
            .items
            .into_iter()
            .filter(|i| !results.contains_key(&i.txid) && !failed.contains(&i.txid))
            .take(BATCH_TXS)
            .collect();
        match scan {
            _ if !batch.is_empty() => Step::Analyse(batch),
            Some(progress) => Step::AwaitScan(progress),
            None => Step::Idle,
        }
    }

    /// Analyse `batch`, newest first, starting nothing more once nobody is interested.
    async fn analyse_batch(
        self: &Arc<Self>,
        job: &Arc<FlowJob>,
        batch: Vec<FlowItem>,
        failed: &mut FxHashSet<Txid>,
    ) {
        let grace = self.cfg.address_idle_grace();
        let mut tasks = JoinSet::new();
        for item in batch {
            let Ok(permit) = Arc::clone(&self.flows.gate).acquire_owned().await else {
                break;
            };
            if self.stopped() || job.interest.idle_beyond(grace) {
                break;
            }
            let (core, job) = (Arc::clone(self), Arc::clone(job));
            tasks.spawn(in_lane(Lane::Background, async move {
                let _permit = permit;
                core.analyse_one(&job, item).await
            }));
        }
        while let Some(done) = tasks.join_next().await {
            match done {
                Ok(Ok(())) => {}
                Ok(Err((txid, error))) => {
                    tracing::debug!(%txid, %error, "flow analysis of a transaction failed");
                    failed.insert(txid);
                }
                Err(e) => tracing::warn!(error = %e, "flow analysis task failed"),
            }
        }
    }

    /// Sleep until the scan moves, a request arrives or interest runs out.
    async fn await_progress(
        &self,
        job: &FlowJob,
        mut progress: watch::Receiver<JobStatus>,
        seen: u64,
    ) {
        let mut requests = job.requests.subscribe();
        tokio::select! {
            _ = requests.wait_for(|n| *n != seen) => {}
            // An error means the scan's job is gone: that is progress too.
            _ = progress.changed() => {}
            () = job.interest.idle_expired(self.cfg.address_idle_grace()) => {}
        }
    }

    /// Nothing is left to do: leave the jobs map, unless a request arrived since `seen`.
    fn finish_flow_job(&self, job: &Arc<FlowJob>, seen: u64) -> bool {
        let mut jobs = self.flows.jobs.lock();
        if *job.requests.borrow() != seen {
            return false;
        }
        jobs.remove(&job.target.sh);
        job.finished.send_replace(seen);
        true
    }

    /// Take a job nobody wants out of the map. False when somebody joined meanwhile.
    fn drop_if_idle(&self, job: &Arc<FlowJob>) -> bool {
        let mut jobs = self.flows.jobs.lock();
        if !job.interest.idle_beyond(self.cfg.address_idle_grace()) {
            return false;
        }
        jobs.remove(&job.target.sh);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flows::FlowPart;
    use abyss_core::script::ScriptType;
    use bitcoin::hashes::Hash;

    /// The most kept results may hold.
    const LIMIT: usize = 32 * 1024 * 1024;
    const PARTS_PER_TX: usize = 1_000;
    const TXS_PER_ADDRESS: u8 = 100;

    /// The results of a busy address: about 13 MB.
    fn heavy_results() -> Arc<Results> {
        let part = FlowPart {
            address: "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq".to_owned(),
            script_type: ScriptType::P2wpkh,
            received_from: 1,
            sent_to: 0,
            change: 0,
        };
        let flow = Arc::new(TxFlow {
            parts: vec![part; PARTS_PER_TX],
            ..TxFlow::default()
        });
        let results =
            (0..TXS_PER_ADDRESS).map(|i| (Txid::from_byte_array([i; 32]), Arc::clone(&flow)));
        Arc::new(Mutex::new(results.collect()))
    }

    fn bytes_of(results: &Results) -> usize {
        results.lock().values().map(|f| f.weight()).sum()
    }

    #[test]
    fn kept_results_stay_within_the_memory_limit() {
        let engine = FlowEngine::new();
        for n in 0..12u8 {
            engine.kept.insert(ScriptHash::of(&[n]), heavy_results());
            engine.kept.run_pending_tasks();
        }
        let held: usize = engine.kept.iter().map(|(_, r)| bytes_of(&r)).sum();
        assert!(held > 0 && held <= LIMIT, "{held}");
    }
}
