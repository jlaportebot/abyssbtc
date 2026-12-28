//! Records stored before the average used weights: how they are served while still wrong, and
//! healed without slowing a list.

use crate::engine_tests::{big_fee_world, eventually, legacy_exact_record};
use crate::freshness::MEMPOOL_MAX_AGE;
use crate::testing::{test_config, Harness, World};
use abyss_core::explorer::Explorer;
use abyss_core::{BlockHash, BlockId, Freshness};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEEP: u32 = 977_374;
const STALE_AVG: f64 = 999.0;

/// The recent fixture's block stored as a legacy record whose raw block cannot be fetched.
fn unhealable() -> (Harness, BlockHash) {
    let (world, hash, _) = big_fee_world();
    let h = Harness::start(world.clone(), test_config());
    h.store
        .put_block_bundle(&hash, &legacy_exact_record(DEEP, 5_000), &[], &[])
        .expect("store");
    *world.fail_fetches_after.lock() = Some(0);
    (h, hash)
}

#[tokio::test]
async fn unhealed_block_is_never_immutable() {
    let (h, hash) = unhealable();
    let block = h.chain.block(BlockId::Hash(hash)).await.expect("block");
    assert_eq!(block.value.stats.expect("stats").fee_rate_avg, STALE_AVG);
    assert_eq!(block.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
}

#[tokio::test]
async fn list_holding_an_unhealed_block_is_not_immutable() {
    let (h, _) = unhealable();
    let list = h.chain.blocks(Some(DEEP), 1).await.expect("blocks");
    assert_eq!(list.value.len(), 1);
    assert_eq!(list.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
}

#[tokio::test]
async fn series_holding_an_unhealed_block_expires_quickly() {
    let (h, _) = unhealable();
    h.core().fill_stats_index_from_store().await;
    let series = h
        .chain
        .block_stats_series(DEEP, DEEP)
        .await
        .expect("series");
    assert_eq!(series.value.height, vec![DEEP]);
    assert_eq!(series.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
}

const HEIGHTS: u32 = 12;

/// Twelve blocks all stored as legacy records, behind a slow raw-block source.
fn slow_legacy_world() -> (Arc<World>, Harness) {
    let world = World::synthetic(HEIGHTS);
    let mut cfg = test_config();
    cfg.blocks_budget_ms = 200;
    let h = Harness::start(world.clone(), cfg);
    for height in 0..HEIGHTS {
        h.store
            .put_block_bundle(
                &world.hash_at(height),
                &legacy_exact_record(height, 5_000),
                &[],
                &[],
            )
            .expect("store");
    }
    *world.block_delay.lock() = Duration::from_millis(500);
    (world, h)
}

#[tokio::test]
async fn list_serves_stored_records_at_once_and_heals_them_behind() {
    let (world, h) = slow_legacy_world();
    let started = Instant::now();
    let list = h.chain.blocks(None, HEIGHTS).await.expect("blocks");
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        list.value.len(),
        HEIGHTS as usize,
        "no block may be dropped"
    );
    assert!(list.value.iter().all(|b| b
        .stats
        .as_ref()
        .is_some_and(|s| s.fee_rate_avg == STALE_AVG)));
    assert_eq!(list.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
    let (hash, store) = (world.hash_at(0), Arc::clone(&h.store));
    eventually("every listed record to be healed", || async {
        store
            .block(&hash)
            .expect("read")
            .is_some_and(|r| r.weighted_avg)
    })
    .await;
}
