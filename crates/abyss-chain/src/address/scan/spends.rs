//! Finding what spent the outputs a scan found: first in the blocks already in hand, then by
//! whichever is cheaper on a slow disk, reading every block above them or probing the index
//! once per output. A scan can be left at every chunk of that work.

use super::{mark_paused, stopped, BlockBatch, Run, BATCH_HEIGHTS};
use crate::address::job::AddrJob;
use crate::core::Core;
use abyss_core::hash::spending_prefix;
use abyss_core::scan::{scan_inputs, SpendingHit};
use abyss_core::{parse_block, ExplorerError, OutPoint};
use bytes::Bytes;
use rustc_hash::FxHashSet;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Reading one cold block and looking through its inputs, in milliseconds. Measured on the PS4:
/// 16 cold blocks, four at a time, took 94 ms each (17 MB/s from the Pi 4). The scan limit of
/// 10 blocks a second comes to the same.
const BLOCK_COST_MS: u64 = 100;
/// One cold probe of the electrs index on a 5 400 rpm disk, in milliseconds (10 to 30 measured).
const PROBE_COST_MS: u64 = 15;
/// Outpoints per probe call: about a second of work, after which the scan can be left.
const PROBE_CHUNK: usize = 64;

/// Outpoints whose spender is still unknown, each with its earliest possible spend height.
type Targets = Vec<(OutPoint, u32)>;

impl Core {
    /// Apply to `job` the spends of `targets` up to the run's tip. `have` are blocks in hand.
    pub(super) async fn resolve_spends(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        run: &mut Run,
        targets: &[(OutPoint, u32)],
        have: &[(u32, Bytes)],
    ) -> Result<(), ExplorerError> {
        let mut wanted: FxHashSet<OutPoint> = targets.iter().map(|(op, _)| *op).collect();
        self.apply_spends_in(job, have.to_vec(), &mut wanted)
            .await?;
        let open: Targets = targets
            .iter()
            .filter(|(op, _)| wanted.contains(op))
            .copied()
            .collect();
        let Some(from) = open.iter().map(|(_, min)| *min).min() else {
            return Ok(());
        };
        if self
            .reading_is_cheaper(open.len(), from, run.tip, have)
            .await
        {
            self.read_up_to_tip(job, run, from, wanted, have).await
        } else {
            self.probe_spends(job, run, open, have).await
        }
    }

    /// Apply the spends of `wanted` that `blocks` hold, and stop wanting those.
    async fn apply_spends_in(
        &self,
        job: &AddrJob,
        blocks: BlockBatch,
        wanted: &mut FxHashSet<OutPoint>,
    ) -> Result<(), ExplorerError> {
        if blocks.is_empty() || wanted.is_empty() {
            return Ok(());
        }
        let looked_for = std::mem::take(wanted);
        let (hits, mut left) = self
            .blocking(move || {
                Ok::<_, ExplorerError>((spends_in(&blocks, &looked_for)?, looked_for))
            })
            .await??;
        let mut shared = job.shared.lock();
        for (height, hit) in &hits {
            shared.state.apply_spend(*height, hit);
            left.remove(&hit.prevout);
        }
        *wanted = left;
        Ok(())
    }

    /// True when the blocks of `from..=tip` that are not in memory cost less to read than
    /// `open` probes.
    async fn reading_is_cheaper(
        &self,
        open: usize,
        from: u32,
        tip: u32,
        have: &[(u32, Bytes)],
    ) -> bool {
        let probing = open as u64 * PROBE_COST_MS;
        let mut reading = 0;
        for height in from..=tip {
            if have.iter().any(|(h, _)| *h == height) || self.in_memory(height).await {
                continue;
            }
            reading += BLOCK_COST_MS;
            if reading >= probing {
                return false;
            }
        }
        true
    }

    async fn in_memory(&self, height: u32) -> bool {
        match self.headers.hash_at(height) {
            Some(hash) => self.blocks.cached(&hash).await.is_some(),
            None => false,
        }
    }

    /// Look through every block from `from` to the tip, a chunk in memory at a time.
    async fn read_up_to_tip(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        run: &mut Run,
        from: u32,
        mut wanted: FxHashSet<OutPoint>,
        have: &[(u32, Bytes)],
    ) -> Result<(), ExplorerError> {
        let heights: Vec<u32> = (from..=run.tip).collect();
        for chunk in heights.chunks(BATCH_HEIGHTS) {
            if wanted.is_empty() {
                break;
            }
            self.stop_if_unwanted(job, run)?;
            let class = run.lanes.spend_class(chunk.len());
            let blocks = self.blocks_with(chunk, have, run.epoch, class).await?;
            self.apply_spends_in(job, blocks, &mut wanted).await?;
        }
        Ok(())
    }

    /// Ask the index about `open`, then read the blocks it names.
    async fn probe_spends(
        self: &Arc<Self>,
        job: &Arc<AddrJob>,
        run: &mut Run,
        open: Targets,
        have: &[(u32, Bytes)],
    ) -> Result<(), ExplorerError> {
        let mut by_height = self.spend_heights(job, run, open).await?;
        let heights: Vec<u32> = by_height.keys().rev().copied().collect();
        for chunk in heights.chunks(BATCH_HEIGHTS) {
            self.stop_if_unwanted(job, run)?;
            let class = run.lanes.spend_class(chunk.len());
            let blocks = self.blocks_with(chunk, have, run.epoch, class).await?;
            let mut wanted: FxHashSet<OutPoint> = chunk
                .iter()
                .flat_map(|h| by_height.remove(h).unwrap_or_default())
                .collect();
            self.apply_spends_in(job, blocks, &mut wanted).await?;
        }
        Ok(())
    }

    /// The blocks the index names for spends of `open`, each with the outpoints to look for.
    /// Asked in key order, so that the disk head moves one way.
    async fn spend_heights(
        &self,
        job: &Arc<AddrJob>,
        run: &mut Run,
        mut open: Targets,
    ) -> Result<BTreeMap<u32, Vec<OutPoint>>, ExplorerError> {
        open.sort_by_cached_key(|(op, _)| spending_prefix(op));
        let mut by_height: BTreeMap<u32, Vec<OutPoint>> = BTreeMap::new();
        for chunk in open.chunks(PROBE_CHUNK) {
            self.stop_if_unwanted(job, run)?;
            let outpoints: Vec<OutPoint> = chunk.iter().map(|(op, _)| *op).collect();
            let candidates = self.up.index.spending_heights(&outpoints).await?;
            for ((op, min), heights) in chunk.iter().zip(candidates) {
                let possible = heights.into_iter().map(|h| h.0);
                for height in possible.filter(|h| *h >= *min && *h <= run.tip) {
                    by_height.entry(height).or_default().push(*op);
                }
            }
        }
        Ok(by_height)
    }

    /// Between chunks of work: stop on shutdown, after a reorg, or when nobody has wanted the
    /// scan for the grace period. Nothing of the unfinished batch is saved.
    fn stop_if_unwanted(&self, job: &Arc<AddrJob>, run: &mut Run) -> Result<(), ExplorerError> {
        if self.stopped() || self.epoch() != run.epoch {
            return Err(stopped());
        }
        let grace = self.cfg.address_idle_grace();
        if job.idle_beyond(grace) && self.try_pause(job, grace) {
            return Err(mark_paused(job, run));
        }
        Ok(())
    }
}

/// Every spend of `wanted` in `blocks`, with its height.
fn spends_in(
    blocks: &BlockBatch,
    wanted: &FxHashSet<OutPoint>,
) -> Result<Vec<(u32, SpendingHit)>, ExplorerError> {
    let mut hits = Vec::new();
    for (height, raw) in blocks {
        let block = parse_block(raw)
            .map_err(|e| ExplorerError::Upstream(format!("block {height}: {e}")))?;
        hits.extend(
            scan_inputs(&block, wanted)
                .into_iter()
                .map(|h| (*height, h)),
        );
    }
    Ok(hits)
}
