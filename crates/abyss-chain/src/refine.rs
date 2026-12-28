//! Resolves the blocks of the backfill window whose low fee rates are not exact, then makes the
//! missing profiles of the profile window, newest first.
//!
//! `getblockstats` gives whole sat/vB, so a rate below 1 reads as 0. Only resolving the block
//! gives it exactly. Without the node's REST interface that costs the node about 2 s of CPU,
//! so: one block per
//! `stats_refine_interval_ms`, newest first, and only while no other block is being resolved.
//! Profiles are made in the same turns, when no rate is left to refine.

use crate::core::{Core, RESOLVE_PERMITS, V3_PERMITS};
use abyss_core::BlockHash;
use abyss_net::{in_lane, Lane};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Run until the engine stops. Looks again each interval, so new blocks and reorgs are seen.
pub(crate) async fn run_refine(core: Arc<Core>) {
    let interval = Duration::from_millis(core.cfg.stats_refine_interval_ms);
    if interval.is_zero() {
        return;
    }
    let mut stop = core.stop_signal();
    let mut failed = HashSet::new();
    let mut tip = core.headers.tip().hash;
    let mut working = false;
    loop {
        tokio::select! {
            _ = stop.changed() => return,
            () = tokio::time::sleep(interval) => {}
        }
        // A new tip: leave the node to the new block for one interval.
        let now = core.headers.tip().hash;
        if std::mem::replace(&mut tip, now) != now || core.is_resolving() {
            continue;
        }
        let next = core.next_to_refine(&failed);
        if working != next.is_some() {
            working = next.is_some();
            log_progress(&core, working);
        }
        take_turn(&core, next, &mut failed).await;
    }
}

/// Refine `next`, or else profile the next block that lacks a profile.
async fn take_turn(
    core: &Arc<Core>,
    next: Option<(u32, BlockHash)>,
    failed: &mut HashSet<BlockHash>,
) {
    if let Some((height, hash)) = next {
        if !core.refine_block(height, hash).await {
            failed.insert(hash);
        }
        return;
    }
    let Some((height, hash)) = core.next_to_profile(failed) else {
        return;
    };
    if !core.sweep_profile(height, hash).await {
        failed.insert(hash);
    }
}

fn log_progress(core: &Core, working: bool) {
    let left = core.blocks_to_refine().len();
    let refined = core.rate_progress.refined();
    tracing::info!(
        left,
        refined,
        working,
        "resolving blocks with inexact low rates"
    );
}

impl Core {
    fn is_resolving(&self) -> bool {
        self.v3_gate.available_permits() < V3_PERMITS
            || self.resolve_gate.available_permits() < RESOLVE_PERMITS
    }

    /// The window's blocks whose low rates are not exact, newest first.
    pub(crate) fn blocks_to_refine(&self) -> Vec<(u32, BlockHash)> {
        let blocks = self.cfg.stats_backfill_blocks;
        if blocks == 0 {
            return Vec::new();
        }
        let first = self.headers.tip().height.saturating_sub(blocks - 1);
        self.stats_index.to_refine(first)
    }

    fn next_to_refine(&self, failed: &HashSet<BlockHash>) -> Option<(u32, BlockHash)> {
        let mut blocks = self.blocks_to_refine().into_iter();
        blocks.find(|(_, hash)| !failed.contains(hash))
    }

    /// Resolve one block; `false` when that succeeded and its rates are still not exact, so that
    /// trying again is no use. After an error (the node may be restarting) the block stays next.
    pub(crate) async fn refine_block(self: &Arc<Self>, height: u32, hash: BlockHash) -> bool {
        if self.headers.hash_at(height) != Some(hash) {
            return true;
        }
        let resolved = in_lane(Lane::Background, self.resolve_block(height, hash)).await;
        if let Err(e) = resolved {
            tracing::warn!(height, %hash, error = %e, "block resolve for exact rates failed");
            return true;
        }
        let done = !self.blocks_to_refine().iter().any(|(_, h)| *h == hash);
        if done {
            self.rate_progress.note_refined();
        }
        done
    }
}
