//! Stored records from before rates below 1 sat/vB had 3 digits are brought up to date.

use crate::engine_tests::eventually;
use crate::testing::{test_config, Harness, World};
use abyss_core::BlockHash;
use abyss_core::Explorer;
use abyss_store::BlockRecord;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The stored record of a resolved block.
async fn resolved(h: &Harness, height: u32) -> (BlockHash, BlockRecord) {
    let hash = h.core().headers.hash_at(height).expect("header");
    h.core()
        .resolve_block(height, hash)
        .await
        .expect("resolved");
    (hash, stored(h, &hash))
}

fn stored(h: &Harness, hash: &BlockHash) -> BlockRecord {
    h.store.block(hash).expect("read").expect("stored")
}

/// Rewrite the record as an old release left it: 2 decimals, so 0.0125 reads 0.01.
async fn age(h: &Harness, hash: &BlockHash, avg: f64) {
    let mut record = stored(h, hash);
    record.fine_rates = false;
    let stats = record.stats.as_mut().expect("stats");
    stats.fee_rate_percentiles = [0.01; 5];
    stats.fee_rate_avg = avg;
    h.store.update_block_record(hash, &record).expect("write");
    h.core().block_info.invalidate(hash).await;
}

#[tokio::test]
async fn a_coarse_record_is_recomputed_from_its_rows_without_a_node_call() {
    let world = World::synthetic(10);
    let h = Harness::start(world.clone(), test_config());
    let (hash, _) = resolved(&h, 5).await;
    age(&h, &hash, 1.5).await;
    let calls = || {
        let stats = world.stats_calls.load(Ordering::SeqCst);
        (stats, resolves(&world))
    };
    let before = calls();
    h.core().block_info(5, hash).await.expect("block");
    let healed = stored(&h, &hash);
    let stats = healed.stats.expect("stats");
    assert!(healed.fine_rates);
    assert_eq!(stats.fee_rate_percentiles, [0.0; 5], "from the rows");
    assert_eq!(stats.fee_rate_avg, 1.5, "kept: no raw block was needed");
    assert_eq!(calls(), before);
}

#[tokio::test]
async fn an_average_below_one_is_recomputed_with_the_weight() {
    let world = World::synthetic(10);
    let h = Harness::start(world, test_config());
    let (hash, _) = resolved(&h, 5).await;
    age(&h, &hash, 0.01).await;
    h.core().block_info(5, hash).await.expect("block");
    let stats = stored(&h, &hash).stats.expect("stats");
    assert_eq!(stats.fee_rate_avg, 0.0, "a coinbase-only block pays none");
}

/// The sweep over the newest `blocks` heights, without the pause between blocks.
async fn sweep(h: &Harness, blocks: u32) -> u64 {
    let healed = h.core().rate_progress.healed();
    crate::backfill::walk_window(h.core(), blocks, Duration::ZERO).await;
    h.core().rate_progress.healed() - healed
}

#[tokio::test]
async fn the_sweep_heals_the_window_once_and_a_restart_finds_it_done() {
    let world = World::synthetic(10);
    let h = Harness::start(world, test_config());
    let mut hashes = Vec::new();
    for height in [2, 7, 8] {
        let (hash, _) = resolved(&h, height).await;
        age(&h, &hash, 1.5).await;
        hashes.push(hash);
    }
    h.core().fill_stats_index_from_store().await;
    assert_eq!(sweep(&h, 5).await, 2, "heights 7 and 8");
    assert_eq!(sweep(&h, 5).await, 0, "the sweep ends");
    assert!(!stored(&h, &hashes[0]).fine_rates, "outside the window");
    h.core().fill_stats_index_from_store().await;
    assert_eq!(sweep(&h, 5).await, 0, "what is flagged is done");
}

/// Ten blocks known from `getblockstats` alone, which says 0 for a rate below 1.
fn inexact(refine_ms: u64) -> (Arc<World>, Harness) {
    let world = World::synthetic(10);
    world.low_fee_stats.store(true, Ordering::SeqCst);
    let mut cfg = test_config();
    cfg.stats_backfill_blocks = 5;
    cfg.stats_backfill_interval_ms = 1;
    cfg.stats_refine_interval_ms = refine_ms;
    // Rates only: the profile sweep has its own test below.
    cfg.profile_backfill_blocks = 0;
    (world.clone(), Harness::start(world, cfg))
}

fn resolves(world: &World) -> usize {
    world.rest.calls.load(Ordering::SeqCst)
}

async fn until(what: &str, done: impl Fn() -> bool) {
    eventually(what, || std::future::ready(done())).await;
}

#[tokio::test]
async fn inexact_blocks_of_the_window_are_resolved_one_per_interval() {
    let began = Instant::now();
    let (world, h) = inexact(100);
    until("all five are exact", || {
        h.chain.backfill_stats().refined == 5
    })
    .await;
    assert!(
        began.elapsed() >= Duration::from_millis(500),
        "one per interval"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(resolves(&world), 5, "nothing outside the window");
    assert_eq!(h.chain.backfill_stats().left, 0);
}

#[tokio::test]
async fn no_block_is_resolved_for_rates_while_another_resolve_runs() {
    let (world, h) = inexact(20);
    let busy = Arc::clone(&h.core().v3_gate).acquire_owned().await;
    until("the window is indexed", || {
        h.chain.backfill_stats().left == 5
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(resolves(&world), 0);
    drop(busy);
    until("it goes on", || h.chain.backfill_stats().refined == 5).await;
}

#[tokio::test]
async fn a_block_that_left_the_chain_is_not_resolved() {
    let world = World::synthetic(10);
    let h = Harness::start(world.clone(), test_config());
    let gone = h.core().headers.hash_at(4).expect("header");
    assert!(h.core().refine_block(5, gone).await, "nothing to retry");
    assert_eq!(resolves(&world), 0);
}

#[tokio::test]
async fn a_refine_interval_of_zero_resolves_nothing() {
    let (world, h) = inexact(0);
    until("the window is indexed", || {
        h.chain.backfill_stats().left == 5
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(resolves(&world), 0);
}

#[tokio::test]
async fn a_failed_resolve_is_tried_again() {
    let (world, h) = inexact(20);
    world.rest.failures.store(1, Ordering::SeqCst);
    world.v3_failures.store(1, Ordering::SeqCst);
    until("all five are exact", || {
        h.chain.backfill_stats().refined == 5
    })
    .await;
    assert_eq!(resolves(&world), 6, "one refused, five answered");
}

#[tokio::test]
async fn the_same_loop_profiles_the_window_once_no_rate_is_left() {
    let world = World::synthetic(4);
    let mut cfg = test_config();
    cfg.stats_refine_interval_ms = 20;
    let h = Harness::start(world.clone(), cfg);
    until("every block has a profile", || {
        h.chain.block_profile_coverage().known == 4
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 4, "one v3 per block");
}
