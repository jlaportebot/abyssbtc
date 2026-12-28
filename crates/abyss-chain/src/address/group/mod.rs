//! One scan for the histories of many addresses: each block they touch is read once, however
//! many of them it concerns. The members are ordinary [`AddrJob`]s, so an address page opened
//! meanwhile joins its job and its streams get rows.
//!
//! Nothing of a member is written before it is settled: until then its history may hold
//! outputs whose spends were not looked for.

mod apply;
pub(crate) mod plan;

#[cfg(test)]
mod tests;

use super::job::{AddrJob, Target};
use super::lanes::{BulkMember, Opening, ScanClass};
use super::scan::{BlockBatch, ScanEnd, GAP_SCAN_MAX};
use super::Subscription;
use crate::core::Core;
use crate::{in_lane, Lane};
use abyss_core::hash::spending_prefix;
use abyss_core::scan::ScriptSet;
use abyss_core::{ExplorerError, OutPoint, ScriptHash};
use abyss_store::{AddressRecord, AddressScan};
use plan::{Member, Plan, Step};
use rustc_hash::FxHashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OwnedSemaphorePermit;

/// A member with more funding heights than this to read is scanned on its own.
const MAX_GROUP_HEIGHTS: usize = 500;
/// Visited blocks fetched in the urgent class; the rest take turns in the bulk lane.
const OPENING_BLOCKS: usize = 32;
/// Outpoints per index call, between which the scan can be left.
const PROBE_CHUNK: usize = 64;
/// Grace kept for a group sharing the bulk lane, so a wallet's own large members do not pause it
/// across a polling gap.
const CONTENDED_GROUP_GRACE: Duration = Duration::from_secs(8);

/// What the group keeps of one member.
struct Slot {
    job: Arc<AddrJob>,
    /// Funding heights of its history: all the index has, or for a recent record its old count
    /// plus the heights of the gap that paid it.
    total: u32,
    /// The record is recent: its `total` grows with the gap.
    near: bool,
    /// The last height counted in `total`.
    grown_at: Option<u32>,
    done: bool,
}

impl Slot {
    /// An output of `height` was added.
    fn grew_at(&mut self, height: u32) {
        if self.near && self.grown_at != Some(height) {
            self.grown_at = Some(height);
            self.total += 1;
        }
    }
}

/// One run over the members that are scanned together.
struct Group {
    epoch: u64,
    tip: u32,
    slots: Vec<Slot>,
    scripts: Arc<ScriptSet>,
    plan: Plan,
    opening: Option<Opening>,
    bulk: Option<BulkMember>,
    visited: usize,
}

/// A member before the run: what the plan needs and what the group keeps.
struct Joining {
    job: Arc<AddrJob>,
    record_scan: Option<AddressScan>,
    member: Member,
    total: u32,
}

impl Core {
    /// The jobs of `targets`, each watched: running ones are joined, and the rest are scanned
    /// together.
    pub(crate) fn start_or_join_all(
        self: &Arc<Self>,
        targets: &[Target],
    ) -> Vec<(Arc<AddrJob>, Subscription)> {
        let mut new = Vec::new();
        let joined = {
            let mut jobs = self.addr.jobs.lock();
            targets
                .iter()
                .map(|target| {
                    let job = jobs.entry(target.sh).or_insert_with(|| {
                        let job = Arc::new(AddrJob::new(target.clone()));
                        new.push(Arc::clone(&job));
                        job
                    });
                    (Arc::clone(job), job.subscribe())
                })
                .collect()
        };
        match new.len() {
            0 => {}
            1 => new.into_iter().for_each(|job| self.spawn_address_job(job)),
            _ => {
                let core = Arc::clone(self);
                tokio::spawn(in_lane(Lane::Background, async move {
                    core.run_group(new).await;
                }));
            }
        }
        joined
    }

    /// Run the group to its end; members it could not finish end failed or paused.
    async fn run_group(self: Arc<Self>, jobs: Vec<Arc<AddrJob>>) {
        let group = match self.join_group(&jobs).await {
            Ok(group) => group,
            Err(e) => {
                tracing::warn!(error = %e, "wallet scan could not start");
                jobs.into_iter()
                    .for_each(|job| self.finish_job(&job, Err(e.clone())));
                return;
            }
        };
        let Some(mut group) = group else { return };
        let result = self.drive_group(&mut group).await;
        if let Err(e) = &result {
            tracing::warn!(error = %e, "wallet scan ended early");
        }
        for slot in group.slots.iter().filter(|s| !s.done) {
            self.finish_job(&slot.job, result.clone());
        }
    }

    /// Load the records, hand over the members that are scanned alone, and plan the rest.
    /// `None` when nobody is left. A failure leaves every job to the caller.
    async fn join_group(
        self: &Arc<Self>,
        jobs: &[Arc<AddrJob>],
    ) -> Result<Option<Group>, ExplorerError> {
        let shs: Vec<ScriptHash> = jobs.iter().map(|j| j.target.sh).collect();
        let (epoch, records) = self
            .read_unmoved(move |s| {
                let records = shs.iter().map(|sh| s.address_all(sh));
                records.collect::<abyss_store::Result<Vec<_>>>()
            })
            .await?;
        let tip = self.headers.tip().height;
        let (mut alone, joining) = load_members(jobs, records, tip);
        let joining = self.add_funding(joining, tip, &mut alone).await?;
        alone
            .into_iter()
            .for_each(|job| self.spawn_address_job(job));
        if joining.is_empty() {
            return Ok(None);
        }
        Ok(Some(new_group(epoch, tip, joining)))
    }

    /// Read the funding heights of the members that need the index, in one call. Members with
    /// too many go to `alone`.
    async fn add_funding(
        &self,
        mut joining: Vec<Joining>,
        tip: u32,
        alone: &mut Vec<Arc<AddrJob>>,
    ) -> Result<Vec<Joining>, ExplorerError> {
        let asked: Vec<ScriptHash> = joining
            .iter()
            .filter(|j| !j.member.near)
            .map(|j| j.job.target.sh)
            .collect();
        if asked.is_empty() {
            return Ok(joining);
        }
        self.up
            .index
            .wait_ready(self.cfg.electrs_wait())
            .await
            .map_err(|e| ExplorerError::TooBusy(format!("electrs index: {e}")))?;
        let mut answers = self
            .up
            .index
            .funding_heights_many(&asked)
            .await?
            .into_iter();
        for joining in joining.iter_mut().filter(|j| !j.member.near) {
            let heights = answers.next().unwrap_or_default();
            joining.set_funding(heights.into_iter().map(|h| h.0), tip);
        }
        let (large, rest): (Vec<_>, Vec<_>) = joining
            .into_iter()
            .partition(|j| j.member.funding.len() > MAX_GROUP_HEIGHTS);
        alone.extend(large.into_iter().map(|j| j.job));
        Ok(rest)
    }

    /// Take steps until every member is settled, or nobody wants the rest any more.
    async fn drive_group(self: &Arc<Self>, group: &mut Group) -> Result<ScanEnd, ExplorerError> {
        let heights = group.plan.queued_heights();
        let entering = self.addr.openings.enter(heights);
        match self.wait_for_group(group, entering).await {
            Some(opening) => group.opening = Some(opening.ok_or_else(stopped)?),
            None => return Ok(ScanEnd::Paused),
        }
        loop {
            if self.stopped() || self.epoch() != group.epoch {
                return Err(stopped());
            }
            let step = group.plan.next();
            // Members that are whole are saved even when nobody is left waiting.
            let reads = matches!(step, Step::Visit(_) | Step::Probe(_));
            if reads && self.pause_group_if_unwanted(group) {
                return Ok(ScanEnd::Paused);
            }
            match step {
                Step::Visit(heights) => {
                    if !self.visit_step(group, &heights).await? {
                        return Ok(ScanEnd::Paused);
                    }
                }
                Step::Probe(outpoints) => self.probe_step(group, outpoints).await?,
                Step::Settled(members) => self.settle_step(group, &members).await?,
                Step::Done => return Ok(ScanEnd::Finished),
            }
        }
    }

    /// Read one step's blocks; false when the group paused while waiting for its turn.
    async fn visit_step(
        self: &Arc<Self>,
        group: &mut Group,
        heights: &[u32],
    ) -> Result<bool, ExplorerError> {
        let Ok(turn) = self.group_turn(group).await? else {
            return Ok(false);
        };
        let class = group.opening.as_ref().map_or(ScanClass::Bulk, |o| o.class);
        let blocks = self.fetch_blocks(heights, group.epoch, class).await?;
        drop(turn);
        self.apply_blocks(group, blocks).await?;
        group.visited += heights.len();
        Ok(true)
    }

    async fn apply_blocks(
        &self,
        group: &mut Group,
        blocks: BlockBatch,
    ) -> Result<(), ExplorerError> {
        let scripts = Arc::clone(&group.scripts);
        let wanted: FxHashSet<OutPoint> = group.plan.open_outpoints().copied().collect();
        let found = self
            .blocking(move || apply::scan_group(&blocks, &scripts, wanted))
            .await??;
        let applied = group.apply(&found);
        group.plan.visited(&applied.funded, &applied.spent);
        for member in applied.touched {
            let job = &group.slots[member].job;
            job.status.send_modify(|s| s.run_heights += 1);
            self.publish(job);
        }
        Ok(())
    }

    /// Nothing while the opening lasts, else a turn in the bulk lane. `Err(())` inside: the
    /// group paused while waiting.
    async fn group_turn(
        &self,
        group: &mut Group,
    ) -> Result<Result<Option<OwnedSemaphorePermit>, ()>, ExplorerError> {
        // Unlike a single short scan, a group that turns out long does not stay urgent.
        if group.visited < OPENING_BLOCKS {
            return Ok(Ok(None));
        }
        group.opening = None;
        if group.bulk.is_none() {
            group.bulk = Some(self.addr.bulk.join());
        }
        let waiting = Arc::clone(&self.addr.slots).acquire_owned();
        match self.wait_for_group(group, waiting).await {
            Some(permit) => Ok(Ok(Some(permit.map_err(|_| stopped())?))),
            None => Ok(Err(())),
        }
    }

    /// Ask the index about `outpoints`, in key order so that the disk head moves one way.
    async fn probe_step(
        &self,
        group: &mut Group,
        mut outpoints: Vec<OutPoint>,
    ) -> Result<(), ExplorerError> {
        outpoints.sort_by_cached_key(spending_prefix);
        let mut answers = Vec::with_capacity(outpoints.len());
        for chunk in outpoints.chunks(PROBE_CHUNK) {
            if self.stopped() || self.epoch() != group.epoch {
                return Err(stopped());
            }
            let candidates = self.up.index.spending_heights(chunk).await?;
            answers.extend(
                chunk.iter().zip(candidates).map(|(op, heights)| {
                    (*op, heights.into_iter().map(|h| h.0).collect::<Vec<_>>())
                }),
            );
        }
        group.plan.probed(&answers);
        Ok(())
    }

    /// Save and finish the members whose histories are whole.
    async fn settle_step(&self, group: &mut Group, members: &[usize]) -> Result<(), ExplorerError> {
        for &member in members {
            let slot = &mut group.slots[member];
            {
                let mut shared = slot.job.shared.lock();
                shared.open_spends = false;
                shared.scan = AddressScan {
                    as_of_height: group.tip,
                    complete: true,
                    scanned_heights: slot.total,
                    total_heights: slot.total,
                };
            }
            self.flush_job(&slot.job, group.epoch).await?;
            self.publish(&slot.job);
            slot.done = true;
            self.finish_job(&slot.job, Ok(ScanEnd::Finished));
        }
        Ok(())
    }

    /// How long the unfinished members may stay unwatched. Capped while others share the bulk lane.
    fn group_grace(&self, group: &Group) -> Duration {
        let grace = self.cfg.address_idle_grace();
        if group.bulk.is_some() && self.addr.bulk.contended() {
            grace.min(CONTENDED_GROUP_GRACE)
        } else {
            grace
        }
    }

    /// Take the unfinished members out of the jobs map if none of them is wanted: decided and
    /// done under one lock, so no subscriber can slip in between. While one is watched, the
    /// group goes on.
    fn pause_group_if_unwanted(&self, group: &Group) -> bool {
        let grace = self.group_grace(group);
        let unfinished = || group.slots.iter().filter(|s| !s.done);
        let mut jobs = self.addr.jobs.lock();
        if !unfinished().all(|s| s.job.idle_beyond(grace)) {
            return false;
        }
        for slot in unfinished() {
            jobs.remove(&slot.job.target.sh);
        }
        tracing::info!("wallet scan paused: no subscriber");
        true
    }

    /// Wait for `admission`; `None` when the group lost all interest meanwhile (and paused).
    async fn wait_for_group<T>(
        &self,
        group: &Group,
        admission: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        tokio::pin!(admission);
        loop {
            tokio::select! {
                admitted = &mut admission => return Some(admitted),
                () = idle_group(group, self.group_grace(group)) => {
                    if self.pause_group_if_unwanted(group) {
                        return None;
                    }
                }
            }
        }
    }
}

/// Resolves once every unfinished member has been unwatched for `grace`, one after another.
async fn idle_group(group: &Group, grace: Duration) {
    for slot in group.slots.iter().filter(|s| !s.done) {
        slot.job.idle_expired(grace).await;
    }
}

/// Resume every job from its record and sort them: those with an unfinished record are scanned
/// alone (their bookkeeping is newest first).
fn load_members(
    jobs: &[Arc<AddrJob>],
    records: Vec<Option<AddressRecord>>,
    tip: u32,
) -> (Vec<Arc<AddrJob>>, Vec<Joining>) {
    let mut alone = Vec::new();
    let mut joining = Vec::new();
    for (job, record) in jobs.iter().zip(records) {
        let scan = record
            .as_ref()
            .map(|r| r.scan)
            .filter(|s| *s != AddressScan::default());
        job.resume(record);
        if scan.is_some_and(|s| !s.complete) {
            alone.push(Arc::clone(job));
        } else {
            joining.push(Joining::new(Arc::clone(job), scan, tip));
        }
    }
    (alone, joining)
}

impl Joining {
    fn new(job: Arc<AddrJob>, record_scan: Option<AddressScan>, tip: u32) -> Self {
        let near = record_scan.is_some_and(|s| tip.saturating_sub(s.as_of_height) <= GAP_SCAN_MAX);
        let member = Member {
            since: record_scan.map(|s| s.as_of_height),
            funding: Vec::new(),
            near,
            unspent: job.shared.lock().state.unspent_with_height(),
        };
        Self {
            job,
            record_scan,
            member,
            total: record_scan.map_or(0, |s| s.total_heights),
        }
    }

    /// Take the index's funding heights: all count, those since the record are to be read.
    fn set_funding(&mut self, heights: impl Iterator<Item = u32>, tip: u32) {
        let mut all: Vec<u32> = heights.filter(|h| *h <= tip).collect();
        all.sort_unstable();
        all.dedup();
        self.total = u32::try_from(all.len()).unwrap_or(u32::MAX);
        let since = self.member.since;
        all.retain(|h| since.is_none_or(|s| *h > s));
        self.member.funding = all;
    }

    /// Say that the job is being scanned, as `begin_scan` does for a single one.
    fn begin(&self, tip: u32) {
        let mut shared = self.job.shared.lock();
        shared.open_spends = true;
        shared.scan.total_heights = self.total;
        shared.scan.complete = false;
        shared.scan.scanned_heights = 0;
        if self.record_scan.is_none() {
            shared.scan.as_of_height = tip;
        }
    }
}

fn new_group(epoch: u64, tip: u32, joining: Vec<Joining>) -> Group {
    joining.iter().for_each(|j| j.begin(tip));
    let scripts = ScriptSet::new(joining.iter().map(|j| j.job.target.script.as_bytes()));
    let members: Vec<Member> = joining.iter().map(|j| j.member.clone()).collect();
    let plan = Plan::new(tip, &members);
    let slots = joining
        .into_iter()
        .map(|j| Slot {
            near: j.member.near,
            total: j.total,
            job: j.job,
            grown_at: None,
            done: false,
        })
        .collect();
    Group {
        epoch,
        tip,
        slots,
        scripts: Arc::new(scripts),
        plan,
        opening: None,
        bulk: None,
        visited: 0,
    }
}

fn stopped() -> ExplorerError {
    ExplorerError::Upstream("address scan aborted (reorg or shutdown)".into())
}
