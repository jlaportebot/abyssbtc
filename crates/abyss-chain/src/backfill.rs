//! Gentle background backfill of per-block statistics.
//!
//! Walks the most recent `stats_backfill_blocks` heights, newest first, fetching any block
//! that is not yet in the stats index or was stored without its coinbase data, one block per
//! `stats_backfill_interval_ms`. Runs in [`Lane::Background`](abyss_net::Lane::Background)
//! so it never crowds out a user's interactive RPC calls.

use crate::core::Core;
use abyss_core::BlockHash;
use abyss_net::{in_lane, Lane};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

/// Run the backfill loop until the engine stops.
pub(crate) async fn run_backfill(core: Arc<Core>) {
    let blocks = core.cfg.stats_backfill_blocks;
    if blocks == 0 {
        // No statistics to walk: the refine loop still makes the block profiles.
        crate::refine::run_refine(core).await;
        return;
    }
    let interval = Duration::from_millis(core.cfg.stats_backfill_interval_ms);
    let mut refining = false;
    loop {
        if core.stopped() {
            return;
        }
        let tip = core.headers.tip();
        tracing::info!(window = blocks, "stats backfill started");
        let healed_before = core.rate_progress.healed();
        let fetched = walk_window(&core, blocks, interval).await;
        if core.stopped() {
            return;
        }
        let healed = core.rate_progress.healed() - healed_before;
        tracing::info!(done = fetched, healed, "stats backfill finished");
        if !std::mem::replace(&mut refining, true) {
            let refine = crate::refine::run_refine(Arc::clone(&core));
            tokio::spawn(in_lane(Lane::Background, refine));
        }
        wait_for_stop_or_tip(&core, tip.hash).await;
    }
}

/// Walk the latest-window heights once, backfilling every block missing from
/// the index, one block per `interval`. Returns how many blocks were fetched.
pub(crate) async fn walk_window(core: &Arc<Core>, blocks: u32, interval: Duration) -> u64 {
    let tip = core.headers.tip();
    let window_start = tip.height.saturating_sub(blocks.saturating_sub(1));
    let total = u64::from(tip.height.saturating_sub(window_start) + 1);
    let mut position = 0u64;
    let mut fetched = 0u64;
    for height in (window_start..=tip.height).rev() {
        if core.stopped() {
            return fetched;
        }
        position += 1;
        let Some(hash) = core.headers.hash_at(height) else {
            continue;
        };
        if core.stats_index.has(height, &hash) && !core.stats_index.needs_coinbase(height) {
            continue;
        }
        backfill_one(core, height, hash).await;
        fetched += 1;
        if fetched % 100 == 0 {
            tracing::info!(
                done = fetched,
                left = total.saturating_sub(position),
                "stats backfill"
            );
        }
        sleep(interval).await;
    }
    fetched
}

/// Fetch or heal one block of the window.
async fn backfill_one(core: &Arc<Core>, height: u32, hash: BlockHash) {
    let was_stale = core.stats_index.is_stale(height);
    if let Err(e) = in_lane(Lane::Background, Core::block_info(core, height, hash)).await {
        tracing::warn!(height, %hash, error = %e, "stats backfill failed");
    }
    in_lane(Lane::Background, core.reread_coinbase(height, hash)).await;
    if was_stale && !core.stats_index.is_stale(height) {
        core.rate_progress.note_healed();
    }
}

/// Wait until the engine stops or the tip advances, then let `run_backfill`
/// walk the window again.
async fn wait_for_stop_or_tip(core: &Core, last_tip: BlockHash) {
    loop {
        if core.stopped() {
            return;
        }
        let current = core.headers.tip();
        if current.hash != last_tip {
            return;
        }
        sleep(Duration::from_secs(5)).await;
    }
}
