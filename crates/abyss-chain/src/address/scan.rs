//! The scan pipeline of one address job.

mod spends;

use super::job::{scan_state, AddrJob, JobEvent, Phase};
use super::lanes::{BulkMember, BulkTurn, Opening, ScanClass, OPENING_HEIGHTS, SHORT_SCAN_HEIGHTS};
use super::state::row_of;
use super::timings::ScanTimings;
use crate::core::Core;
use crate::in_lane;
use crate::phases::{timed, Phase as EnginePhase};
use abyss_core::scan::{scan_inputs, scan_outputs, FundingHit, SpendingHit};
use abyss_core::{parse_block, ExplorerError, OutPoint};
use abyss_store::AddressScan;
use bytes::Bytes;
use rustc_hash::FxHashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

/// Funding heights scanned per pipeline step.
pub(crate) const BATCH_HEIGHTS: usize = 8;
/// Newest funding heights a heavy scan publishes first, so even a busy address shows rows within
/// the request budget.
pub(crate) const FIRST_BATCH_HEIGHTS: usize = 2;
/// A gap of at most this many blocks is scanned wholesale instead of through the index.
pub(super) const GAP_SCAN_MAX: u32 = 24;
/// Minimum time between store writes of a running job.
const FLUSH_INTERVAL: Duration = Duration::from_millis(750);
/// Attempts to fetch one block before the job fails.
const FETCH_ATTEMPTS: u32 = 3;
const FETCH_RETRY_DELAY: Duration = Duration::from_millis(250);

/// What a job still has to do.
struct ScanPlan {
    tip: u32,
    /// `as_of + 1 ..= tip`, scanned block by block.
    gap: Option<(u32, u32)>,
    /// Funding heights above the stored `as_of` (index route), newest first.
    new_heights: Vec<u32>,
    /// Unscanned older funding heights, newest first.
    old_heights: Vec<u32>,
    /// Total candidate heights after planning.
    total: u32,
    /// Check known unspent outpoints through the index (large gap).
    index_catch_up: bool,
    as_of_before: Option<u32>,
    timings: ScanTimings,
}

/// Mutable bookkeeping of one run.
struct Run {
    epoch: u64,
    tip: u32,
    last_flush: Instant,
    run_heights: u32,
    total: u32,
    remaining_old: u32,
    /// Set when the job stopped because nobody wanted it any more.
    paused: bool,
    started: Instant,
    timings: ScanTimings,
    first_batch_pending: bool,
    lanes: Lanes,
}

/// Where a run stands between the urgent and the bulk lane.
struct Lanes {
    /// Held until the newest heights are read (by a short scan: throughout).
    opening: Option<Opening>,
    /// Set once the run takes turns in the bulk lane.
    member: Option<BulkMember>,
    /// A long scan counts against the heavy-scan limit in the bulk lane.
    heavy: bool,
    /// Spender blocks the opening may still fetch as urgent.
    urgent_spends: usize,
}

impl Lanes {
    fn class(&self) -> ScanClass {
        self.opening.as_ref().map_or(ScanClass::Bulk, |o| o.class)
    }

    /// The class for fetching `blocks` spender blocks: urgent while the opening's share lasts.
    fn spend_class(&mut self, blocks: usize) -> ScanClass {
        match self.urgent_spends.checked_sub(blocks) {
            Some(left) => {
                self.urgent_spends = left;
                self.class()
            }
            None => ScanClass::Bulk,
        }
    }
}

/// How a job's run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanEnd {
    Finished,
    Paused,
}

pub(super) type BlockBatch = Vec<(u32, Bytes)>;

impl Core {
    /// Run `job` until it finishes or pauses for lack of interest; the caller records the end.
    pub(crate) async fn run_address_job(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
    ) -> Result<ScanEnd, ExplorerError> {
        let started = Instant::now();
        let epoch = self.load_record(job).await?;
        let plan = self.plan_scan(job).await?;
        let queued = Instant::now();
        // A refresh nobody asked for takes its turns with the bulk scans, behind every reader.
        let opening = if job.was_ever_watched() {
            let entering = self.addr.openings.enter(plan.heights_to_read());
            match self.wait_unless_idle(job, entering).await {
                Some(entered) => Some(entered.ok_or_else(stopped)?),
                None => return Ok(ScanEnd::Paused),
            }
        } else {
            None
        };
        let mut run = self.new_run(job, &plan, epoch, opening, started);
        run.timings.queue_wait = queued.elapsed();
        self.begin_scan(job, &plan, &run);
        match self.drive_plan(job, &plan, &mut run).await {
            Ok(()) => Ok(ScanEnd::Finished),
            Err(_) if run.paused => Ok(ScanEnd::Paused),
            Err(e) => {
                let _ = self.checkpoint(job, &mut run, true).await;
                Err(e)
            }
        }
    }

    /// Read the job's stored record and return the reorg epoch it belongs to: whatever the job
    /// does with the record is abandoned once a reorg has passed.
    async fn load_record(&self, job: &Arc<AddrJob>) -> Result<u64, ExplorerError> {
        let (epoch, record) = self.current_record(job.target.sh).await?;
        job.resume(record);
        Ok(epoch)
    }

    fn new_run(
        &self,
        job: &AddrJob,
        plan: &ScanPlan,
        epoch: u64,
        opening: Option<Opening>,
        started: Instant,
    ) -> Run {
        let heavy = self.is_heavy(plan);
        if heavy {
            job.status.send_modify(|s| s.heavy = true);
        }
        Run {
            epoch,
            tip: plan.tip,
            last_flush: Instant::now(),
            run_heights: 0,
            total: plan.total,
            remaining_old: plan.old_heights.len() as u32,
            paused: false,
            started,
            timings: plan.timings,
            first_batch_pending: true,
            lanes: Lanes {
                opening,
                member: None,
                heavy,
                urgent_spends: SHORT_SCAN_HEIGHTS,
            },
        }
    }

    /// The first rows of a long new scan in a small batch of their own, then the rest of the plan.
    async fn drive_plan(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        plan: &ScanPlan,
        run: &mut Run,
    ) -> Result<(), ExplorerError> {
        let mut skip = 0;
        if run.lanes.heavy && is_fresh_record_plan(plan) {
            skip = plan.old_heights.len().min(FIRST_BATCH_HEIGHTS);
            self.scan_funding(job, run, &plan.old_heights[..skip], true)
                .await?;
        }
        self.execute_plan(job, plan, run, skip).await
    }

    /// Called before every batch: nothing while the opening lasts, else a turn in the bulk lane.
    async fn next_turn(
        &self,
        job: &Arc<AddrJob>,
        run: &mut Run,
    ) -> Result<Option<BulkTurn>, ExplorerError> {
        if let Some(opening) = &run.lanes.opening {
            if opening.class == ScanClass::Short || run.run_heights < OPENING_HEIGHTS {
                return Ok(None);
            }
            run.lanes.opening = None;
        }
        if run.lanes.member.is_none() {
            run.lanes.member = Some(self.addr.bulk.join());
        }
        let heavy = if run.lanes.heavy {
            Some(self.bulk_permit(job, run, &self.addr.heavy).await?)
        } else {
            None
        };
        let slot = self.bulk_permit(job, run, &self.addr.slots).await?;
        // Others may have queued while this one waited.
        self.pause_if_unwatched(job, run).await?;
        Ok(Some(BulkTurn {
            _heavy: heavy,
            _slot: slot,
        }))
    }

    async fn bulk_permit(
        &self,
        job: &Arc<AddrJob>,
        run: &mut Run,
        limiter: &Arc<tokio::sync::Semaphore>,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, ExplorerError> {
        let waiting = Arc::clone(limiter).acquire_owned();
        match self.wait_unless_idle(job, waiting).await {
            Some(permit) => permit.map_err(|_| stopped()),
            None => Err(mark_paused(job, run)),
        }
    }

    /// Wait for `admission`; `None` when the job lost all interest meanwhile (and paused).
    async fn wait_unless_idle<T>(
        &self,
        job: &Arc<AddrJob>,
        admission: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        let grace = self.cfg.address_idle_grace();
        tokio::pin!(admission);
        loop {
            tokio::select! {
                admitted = &mut admission => return Some(admitted),
                () = job.idle_expired(grace) => {
                    if self.try_pause(job, grace) {
                        return None;
                    }
                }
            }
        }
    }

    fn is_heavy(&self, plan: &ScanPlan) -> bool {
        plan.new_heights.len() + plan.old_heights.len() > self.cfg.heavy_scan_heights
    }

    async fn execute_plan(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        plan: &ScanPlan,
        run: &mut Run,
        skip_old: usize,
    ) -> Result<(), ExplorerError> {
        if let Some((from, to)) = plan.gap {
            self.scan_gap(job, run, from, to).await?;
        }
        if plan.index_catch_up {
            let _turn = self.next_turn(job, run).await?;
            let as_of = plan.as_of_before.unwrap_or(0);
            self.catch_up_known(job, run, as_of).await?;
        }
        if !plan.new_heights.is_empty() {
            self.scan_funding(job, run, &plan.new_heights, false)
                .await?;
        }
        job.shared.lock().scan.as_of_height = plan.tip;
        self.checkpoint(job, run, true).await?;
        if skip_old < plan.old_heights.len() {
            self.pause_if_never_watched(job, run)?;
        }
        self.scan_funding(job, run, &plan.old_heights[skip_old..], true)
            .await?;
        self.complete_scan(job, run).await
    }

    fn begin_scan(&self, job: &AddrJob, plan: &ScanPlan, run: &Run) {
        let mut shared = job.shared.lock();
        let fresh_record = plan.as_of_before.is_none();
        shared.scan.total_heights = plan.total;
        shared.scan.scanned_heights = plan.total.saturating_sub(run.remaining_old);
        shared.scan.complete = false;
        if fresh_record {
            shared.scan.as_of_height = plan.tip;
        }
        let _ = job
            .events
            .send(JobEvent::Progress(scan_state(&shared.scan)));
    }

    async fn complete_scan(&self, job: &Arc<AddrJob>, run: &mut Run) -> Result<(), ExplorerError> {
        {
            let mut shared = job.shared.lock();
            shared.scan = AddressScan {
                as_of_height: run.tip,
                complete: true,
                scanned_heights: run.total,
                total_heights: run.total,
            };
        }
        self.checkpoint(job, run, true).await
    }

    async fn plan_scan(self: &Arc<Self>, job: &Arc<AddrJob>) -> Result<ScanPlan, ExplorerError> {
        let tip = self.headers.tip().height;
        let (stored, has_record) = {
            let shared = job.shared.lock();
            (shared.scan, shared.scan != AddressScan::default())
        };
        let mut timings = ScanTimings::default();
        if !has_record {
            let heights = self.funding_heights_desc(job, tip, &mut timings).await?;
            let total = heights.len() as u32;
            return Ok(ScanPlan {
                tip,
                gap: None,
                new_heights: Vec::new(),
                old_heights: heights,
                total,
                index_catch_up: false,
                as_of_before: None,
                timings,
            });
        }
        let gap = tip.saturating_sub(stored.as_of_height);
        let remaining_old = if stored.complete {
            0
        } else {
            stored.total_heights.saturating_sub(stored.scanned_heights)
        };
        if gap <= GAP_SCAN_MAX && remaining_old == 0 {
            let range = (gap > 0).then_some((stored.as_of_height + 1, tip));
            return Ok(ScanPlan {
                tip,
                gap: range,
                new_heights: Vec::new(),
                old_heights: Vec::new(),
                total: stored.total_heights,
                index_catch_up: false,
                as_of_before: Some(stored.as_of_height),
                timings,
            });
        }
        let all = self.funding_heights_desc(job, tip, &mut timings).await?;
        let as_of = stored.as_of_height;
        let small_gap = gap <= GAP_SCAN_MAX;
        let new_heights: Vec<u32> = if small_gap {
            Vec::new()
        } else {
            all.iter().copied().filter(|h| *h > as_of).collect()
        };
        let older: Vec<u32> = all.iter().copied().filter(|h| *h <= as_of).collect();
        let keep = (remaining_old as usize).min(older.len());
        let old_heights = older[older.len() - keep..].to_vec();
        Ok(ScanPlan {
            tip,
            gap: (small_gap && gap > 0).then_some((as_of + 1, tip)),
            new_heights,
            old_heights,
            total: all.len() as u32,
            index_catch_up: !small_gap,
            as_of_before: Some(as_of),
            timings,
        })
    }

    async fn funding_heights_desc(
        &self,
        job: &AddrJob,
        tip: u32,
        timings: &mut ScanTimings,
    ) -> Result<Vec<u32>, ExplorerError> {
        let waited = Instant::now();
        self.up
            .index
            .wait_ready(self.cfg.electrs_wait())
            .await
            .map_err(|e| ExplorerError::TooBusy(format!("electrs index: {e}")))?;
        timings.electrs_ready = waited.elapsed();
        let read = Instant::now();
        let mut heights: Vec<u32> = self
            .up
            .index
            .funding_heights(&job.target.sh)
            .await?
            .into_iter()
            .map(|h| h.0)
            .filter(|h| *h <= tip)
            .collect();
        heights.sort_unstable_by(|a, b| b.cmp(a));
        timings.funding_read = read.elapsed();
        timings.funding_heights = heights.len() as u32;
        Ok(heights)
    }

    /// Scan `from..=to` ascending for outputs and spends of known outpoints.
    async fn scan_gap(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        run: &mut Run,
        from: u32,
        to: u32,
    ) -> Result<(), ExplorerError> {
        let heights: Vec<u32> = (from..=to).collect();
        let mut grown = 0u32;
        for chunk in heights.chunks(BATCH_HEIGHTS) {
            let _turn = self.next_turn(job, run).await?;
            let class = run.lanes.class();
            let blocks = self.fetch_blocks(chunk, run.epoch, class).await?;
            let script = job.target.script.to_bytes();
            let wanted: FxHashSet<OutPoint> =
                job.shared.lock().state.unspent().into_iter().collect();
            let found = self
                .blocking(move || scan_both(&blocks, &script, wanted))
                .await??;
            grown += apply_gap_hits(job, &found);
            self.checkpoint(job, run, false).await?;
        }
        // The new heights are scanned already: counting them only in the total would leave a
        // complete record looking unfinished.
        run.total += grown;
        let mut shared = job.shared.lock();
        shared.scan.total_heights = run.total;
        shared.scan.scanned_heights += grown;
        Ok(())
    }

    /// Big gap: look up spends of every known unspent outpoint in the index.
    async fn catch_up_known(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        run: &mut Run,
        as_of: u32,
    ) -> Result<(), ExplorerError> {
        let known = job.shared.lock().state.unspent_with_height();
        let min_height = as_of.saturating_add(1);
        let targets: Vec<(OutPoint, u32)> = known
            .into_iter()
            .map(|(op, h)| (op, h.max(min_height)))
            .collect();
        self.resolve_spends(job, run, &targets, &[]).await
    }

    /// Scan funding heights (newest first) in batches, resolving the spends of what they fund.
    async fn scan_funding(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        run: &mut Run,
        heights: &[u32],
        old_phase: bool,
    ) -> Result<(), ExplorerError> {
        for chunk in heights.chunks(BATCH_HEIGHTS) {
            let _turn = self.next_turn(job, run).await?;
            let (blocks_took, spends_took) = timed(
                &self.addr.phases,
                EnginePhase::AddressBatch,
                self.scan_chunk(job, run, chunk, old_phase),
            )
            .await?;
            run.run_heights += chunk.len() as u32;
            self.note_first_batch(run, blocks_took, spends_took);
            self.checkpoint(job, run, false).await?;
        }
        Ok(())
    }

    /// Fetch and scan one chunk of funding heights; returns the time spent on blocks and on spends.
    async fn scan_chunk(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        run: &mut Run,
        chunk: &[u32],
        old_phase: bool,
    ) -> Result<(Duration, Duration), ExplorerError> {
        let began = Instant::now();
        let class = run.lanes.class();
        let blocks = self.fetch_blocks(chunk, run.epoch, class).await?;
        let script = job.target.script.to_bytes();
        let scanned = blocks.clone();
        let found = self
            .blocking(move || scan_outputs_batch(&scanned, &script))
            .await??;
        if found.iter().any(|(_, hits)| !hits.is_empty()) {
            self.flush_settled(job, run.epoch).await?;
        }
        let fresh = self.apply_funding_hits(job, &found);
        if old_phase {
            count_scanned(job, run, chunk.len());
        }
        let blocks_took = began.elapsed();
        if !fresh.is_empty() {
            self.publish_funding(job, run, chunk.len());
            self.resolve_spends(job, run, &fresh, &blocks).await?;
            job.shared.lock().open_spends = false;
        }
        Ok((blocks_took, began.elapsed() - blocks_took))
    }

    /// Save what earlier batches found before this one adds outputs not yet checked for spends:
    /// from then until they are checked nothing may be written.
    async fn flush_settled(&self, job: &Arc<AddrJob>, epoch: u64) -> Result<(), ExplorerError> {
        if job.shared.lock().state.is_dirty() {
            self.flush_job(job, epoch).await?;
        }
        Ok(())
    }

    /// Show the outputs a batch found while their spends are still being looked for.
    fn publish_funding(&self, job: &AddrJob, run: &mut Run, heights: usize) {
        self.publish(job);
        if run.lanes.heavy {
            let run_heights = run.run_heights + heights as u32;
            job.status.send_modify(|s| s.run_heights = run_heights);
        }
        if run.first_batch_pending {
            run.timings.first_rows_after = run.started.elapsed();
            self.addr
                .phases
                .record(EnginePhase::AddressFirstRows, run.timings.first_rows_after);
        }
    }

    /// Send the changed rows and the progress to the job's streams.
    pub(super) fn publish(&self, job: &AddrJob) {
        let (changed, scan) = {
            let mut shared = job.shared.lock();
            (shared.state.take_changed(), shared.scan)
        };
        if !changed.is_empty() {
            let rows = changed
                .iter()
                .map(|e| row_of(e, self.headers.entry(e.height).map(|h| h.header.time)))
                .collect();
            let _ = job.events.send(JobEvent::Rows(rows));
        }
        let _ = job.events.send(JobEvent::Progress(scan_state(&scan)));
    }

    /// Remember where the time of a run's first batch went (read by the live test and the logs).
    fn note_first_batch(&self, run: &mut Run, blocks_took: Duration, spends_took: Duration) {
        if !std::mem::take(&mut run.first_batch_pending) {
            return;
        }
        run.timings.first_blocks = blocks_took;
        run.timings.first_spends = spends_took;
        tracing::debug!(timings = ?run.timings, "address scan first batch");
        *self.addr.last_timings.lock() = Some(run.timings);
    }

    fn apply_funding_hits(
        &self,
        job: &AddrJob,
        found: &[(u32, Vec<FundingHit>)],
    ) -> Vec<(OutPoint, u32)> {
        let mut shared = job.shared.lock();
        let mut fresh = Vec::new();
        for (height, hits) in found {
            for hit in hits {
                if shared.state.apply_funding(*height, hit) {
                    fresh.push((
                        OutPoint {
                            txid: hit.txid,
                            vout: hit.vout,
                        },
                        *height,
                    ));
                }
            }
        }
        shared.open_spends = !fresh.is_empty();
        fresh
    }

    /// Like [`Self::fetch_blocks`] but reuses blocks the caller already holds.
    async fn blocks_with(
        self: &Arc<Self>,
        heights: &[u32],
        have: &[(u32, Bytes)],
        epoch: u64,
        class: ScanClass,
    ) -> Result<BlockBatch, ExplorerError> {
        let missing: Vec<u32> = heights
            .iter()
            .copied()
            .filter(|h| !have.iter().any(|(x, _)| x == h))
            .collect();
        let fetched = self.fetch_blocks(&missing, epoch, class).await?;
        Ok(heights
            .iter()
            .filter_map(|h| {
                have.iter()
                    .chain(fetched.iter())
                    .find(|(x, _)| x == h)
                    .cloned()
            })
            .collect())
    }

    /// Fetch blocks at `heights` with bounded concurrency; results keep the input order.
    pub(crate) async fn fetch_blocks(
        self: &Arc<Self>,
        heights: &[u32],
        epoch: u64,
        class: ScanClass,
    ) -> Result<BlockBatch, ExplorerError> {
        let mut tasks = JoinSet::new();
        for (slot, height) in heights.iter().enumerate() {
            let (core, height) = (Arc::clone(self), *height);
            tasks.spawn(in_lane(class.rpc_lane(), async move {
                core.fetch_one(height, epoch, class)
                    .await
                    .map(|bytes| (slot, height, bytes))
            }));
        }
        let mut out: Vec<Option<(u32, Bytes)>> = vec![None; heights.len()];
        while let Some(joined) = tasks.join_next().await {
            let (slot, height, bytes) = joined.map_err(|e| crate::error::join_err(&e))??;
            out[slot] = Some((height, bytes));
        }
        Ok(out.into_iter().flatten().collect())
    }

    async fn fetch_one(
        &self,
        height: u32,
        epoch: u64,
        class: ScanClass,
    ) -> Result<Bytes, ExplorerError> {
        let hash = self
            .headers
            .hash_at(height)
            .ok_or_else(|| ExplorerError::NotFound(format!("block {height}")))?;
        let mut last = ExplorerError::Upstream("no attempt".into());
        for attempt in 0..FETCH_ATTEMPTS {
            if self.stopped() || self.epoch() != epoch {
                return Err(stopped());
            }
            let fetched = self.fetch_throttled(&hash, class).await;
            match fetched {
                Ok(bytes) => return Ok(bytes),
                Err(e) => last = e,
            }
            tokio::time::sleep(FETCH_RETRY_DELAY * (attempt + 1)).await;
        }
        Err(last)
    }

    /// A cached block is free; a miss waits for the shared scan rate limit and a fetch slot.
    async fn fetch_throttled(
        &self,
        hash: &abyss_core::BlockHash,
        class: ScanClass,
    ) -> Result<Bytes, ExplorerError> {
        if let Some(hit) = self.blocks.cached(hash).await {
            return Ok(hit);
        }
        self.addr.throttle.acquire(class).await;
        let gate = match class {
            ScanClass::Short => &self.addr.short_gate,
            ScanClass::Opening => &self.addr.opening_gate,
            ScanClass::Bulk => &*self.fetch_gate,
        };
        let permit = gate.acquire().await.map_err(|_| stopped())?;
        let fetched = self.blocks.fetch_for_scan(hash).await;
        drop(permit);
        fetched
    }

    /// Publish new rows and progress; persist when due (or `force`).
    async fn checkpoint(
        &self,
        job: &Arc<AddrJob>,
        run: &mut Run,
        force: bool,
    ) -> Result<(), ExplorerError> {
        if self.stopped() || self.epoch() != run.epoch {
            return Err(stopped());
        }
        self.publish(job);
        let run_heights = run.run_heights;
        job.status.send_modify(|s| s.run_heights = run_heights);
        if force || run.last_flush.elapsed() >= FLUSH_INTERVAL {
            run.last_flush = Instant::now();
            self.flush_job(job, run.epoch).await?;
        }
        self.pause_if_unwatched(job, run).await
    }

    /// At a batch boundary (state consistent): stop when nobody has wanted the job for the grace.
    async fn pause_if_unwatched(
        &self,
        job: &Arc<AddrJob>,
        run: &mut Run,
    ) -> Result<(), ExplorerError> {
        // A bulk scan others are waiting behind gets no grace.
        // (A refresh nobody ever watched ends by itself once the new blocks are applied.)
        let contended = run.lanes.member.is_some() && self.addr.bulk.contended();
        let grace = if contended && job.was_ever_watched() {
            Duration::ZERO
        } else {
            self.cfg.address_idle_grace()
        };
        if !job.idle_beyond(grace) {
            return Ok(());
        }
        self.flush_job(job, run.epoch).await?;
        if !self.try_pause(job, grace) {
            return Ok(());
        }
        Err(mark_paused(job, run))
    }

    /// A background refresh that nobody ever watched stops once the new blocks are applied: it must
    /// not walk old heights (hundreds of blocks) on its own.
    fn pause_if_never_watched(
        &self,
        job: &Arc<AddrJob>,
        run: &mut Run,
    ) -> Result<(), ExplorerError> {
        if job.was_ever_watched() || !self.try_pause(job, Duration::ZERO) {
            return Ok(());
        }
        Err(mark_paused(job, run))
    }

    /// Persist what changed, unless a reorg has passed: under the chain gate, so that no
    /// rollback can run between that check and the write.
    pub(super) async fn flush_job(
        &self,
        job: &Arc<AddrJob>,
        epoch: u64,
    ) -> Result<(), ExplorerError> {
        let _gate = self.chain_write_gate.lock().await;
        if self.epoch() != epoch {
            return Err(stopped());
        }
        let (entries, outs, scan) = {
            let mut shared = job.shared.lock();
            if shared.open_spends {
                return Ok(());
            }
            let (entries, outs) = shared.state.take_dirty();
            (entries, outs, shared.scan)
        };
        let sh = job.target.sh;
        let result = self
            .store_call(move |s| s.address_append(&sh, scan, &entries, &outs))
            .await;
        if let Err(e) = &result {
            tracing::warn!(address = %job.target.address, error = %e, "failed to persist address progress");
        }
        result
    }
}

/// Apply a gap batch to the job state; returns how many heights gained a funding output.
fn apply_gap_hits(job: &AddrJob, found: &[GapBlock]) -> u32 {
    let mut shared = job.shared.lock();
    let mut grown = 0;
    for (height, funding, spending) in found {
        let applied = funding
            .iter()
            .filter(|hit| shared.state.apply_funding(*height, hit))
            .count();
        grown += u32::from(applied > 0);
        spending.iter().for_each(|hit| {
            shared.state.apply_spend(*height, hit);
        });
    }
    grown
}

/// `heights` more of the older funding heights are read.
fn count_scanned(job: &AddrJob, run: &mut Run, heights: usize) {
    run.remaining_old = run.remaining_old.saturating_sub(heights as u32);
    job.shared.lock().scan.scanned_heights = run.total.saturating_sub(run.remaining_old);
}

fn mark_paused(job: &AddrJob, run: &mut Run) -> ExplorerError {
    run.paused = true;
    tracing::info!(script_hash = ?job.target.sh, "address scan paused: no subscriber");
    stopped()
}

fn stopped() -> ExplorerError {
    ExplorerError::Upstream("address scan aborted (reorg or shutdown)".into())
}

type FundingBatch = Vec<(u32, Vec<FundingHit>)>;

fn scan_outputs_batch(blocks: &BlockBatch, script: &[u8]) -> Result<FundingBatch, ExplorerError> {
    blocks
        .iter()
        .map(|(height, raw)| {
            let block = parse_block(raw)
                .map_err(|e| ExplorerError::Upstream(format!("block {height}: {e}")))?;
            Ok((*height, scan_outputs(&block, script)))
        })
        .collect()
}

type GapBlock = (u32, Vec<FundingHit>, Vec<SpendingHit>);

/// Ascending whole-block scan: funding first (so same-block chains resolve), then spends of
/// everything wanted so far.
fn scan_both(
    blocks: &BlockBatch,
    script: &[u8],
    mut wanted: FxHashSet<OutPoint>,
) -> Result<Vec<GapBlock>, ExplorerError> {
    let mut out = Vec::with_capacity(blocks.len());
    for (height, raw) in blocks {
        let block = parse_block(raw)
            .map_err(|e| ExplorerError::Upstream(format!("block {height}: {e}")))?;
        let funding = scan_outputs(&block, script);
        wanted.extend(funding.iter().map(|h| OutPoint {
            txid: h.txid,
            vout: h.vout,
        }));
        let spending = scan_inputs(&block, &wanted);
        out.push((*height, funding, spending));
    }
    Ok(out)
}

impl Core {
    /// Record how a job ended. A paused job already left the jobs map in [`Self::try_pause`].
    pub(crate) fn finish_job(&self, job: &Arc<AddrJob>, result: Result<ScanEnd, ExplorerError>) {
        let phase = match result {
            Ok(ScanEnd::Paused) => return job.finish(Phase::Paused),
            Ok(ScanEnd::Finished) => Phase::Done,
            Err(e) => Phase::Failed(e),
        };
        job.finish(phase);
        self.addr.jobs.lock().remove(&job.target.sh);
    }

    /// Take an unwatched job out of the jobs map (dropping its in-memory history once the run
    /// returns). False when somebody subscribed meanwhile.
    pub(crate) fn try_pause(&self, job: &Arc<AddrJob>, grace: Duration) -> bool {
        let mut jobs = self.addr.jobs.lock();
        if !job.idle_beyond(grace) {
            return false;
        }
        if jobs
            .get(&job.target.sh)
            .is_some_and(|j| Arc::ptr_eq(j, job))
        {
            jobs.remove(&job.target.sh);
        }
        true
    }
}

impl ScanPlan {
    /// Heights this run has to read, which decides whether it is a short scan.
    fn heights_to_read(&self) -> usize {
        let gap = self.gap.map_or(0, |(from, to)| (to + 1 - from) as usize);
        gap + self.new_heights.len() + self.old_heights.len()
    }
}

/// A plan that only walks the old funding heights of a script scanned for the first time.
fn is_fresh_record_plan(plan: &ScanPlan) -> bool {
    plan.gap.is_none() && !plan.index_catch_up && plan.new_heights.is_empty()
}
