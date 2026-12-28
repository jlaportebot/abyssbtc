//! `/api/pools` and `/api/pool/:slug` through the engine.

use crate::engine_tests::{eventually, legacy_exact_record};
use crate::pools::coinbase_info;
use crate::testing::{fixture, test_config, Harness, World};
use abyss_core::api::{BlockStats, PoolDetail};
use abyss_core::explorer::Explorer;
use abyss_core::{ExplorerError, Height};
use abyss_store::{BlockRecord, CoinbaseInfo};
use std::sync::atomic::Ordering;
use std::time::Duration;

fn foundry_coinbase() -> CoinbaseInfo {
    let raw = fixture("recent.bin");
    let block = abyss_core::parse_block(&raw).expect("parses");
    block.tx(0).map(|cb| coinbase_info(&cb)).expect("coinbase")
}

fn record(height: u32, coinbase: Option<CoinbaseInfo>, pool: Option<&str>) -> BlockRecord {
    let legacy = legacy_exact_record(height, 4_000);
    BlockRecord {
        stats: legacy.stats.clone().map(|s| BlockStats {
            fee_rate_avg: 2.0,
            ..s
        }),
        weighted_avg: true,
        fine_rates: true,
        coinbase,
        pool: pool.map(str::to_owned),
        ..legacy
    }
}

fn store(h: &Harness, world: &World, record: &BlockRecord) {
    let Height(height) = record.height;
    h.store
        .put_block_bundle(&world.hash_at(height), record, &[], &[])
        .expect("store");
}

/// Ten stored blocks: 6..10 mined by Foundry (by coinbase), 4..6 by nobody known, 0..4 stored
/// before coinbase data was kept and without a name.
async fn mixed() -> (std::sync::Arc<World>, Harness) {
    let world = World::synthetic(10);
    let h = Harness::start(world.clone(), test_config());
    for height in 6..10 {
        // The stored name is out of date: the table decides.
        store(
            &h,
            &world,
            &record(height, Some(foundry_coinbase()), Some("Old Name")),
        );
    }
    for height in 4..6 {
        store(
            &h,
            &world,
            &record(height, Some(CoinbaseInfo::default()), None),
        );
    }
    for height in 0..4 {
        store(&h, &world, &record(height, None, None));
    }
    h.core().fill_stats_index_from_store().await;
    (world, h)
}

#[tokio::test]
async fn pools_leave_out_blocks_whose_miner_is_not_determined() {
    let (_, h) = mixed().await;
    let window = h.chain.pools(1_008).await.expect("pools").value;
    assert_eq!((window.from, window.to, window.blocks), (0, 9, 6));
    let shares: Vec<(&str, u32)> = window
        .pools
        .iter()
        .map(|p| (p.slug.as_str(), p.blocks))
        .collect();
    assert_eq!(shares, [("foundry-usa", 4), ("unknown", 2)]);
    let newest = h.chain.pools(5).await.expect("pools").value;
    assert_eq!((newest.from, newest.to, newest.blocks), (5, 9, 5));
}

#[tokio::test]
async fn pool_detail_lists_blocks_with_their_audited_match_rate() {
    let (world, h) = mixed().await;
    let mut audit = empty_audit(9, world.hash_at(9));
    audit.match_rate = 98.4;
    h.store
        .put_block_audit(Height(9), &world.hash_at(9), &audit)
        .expect("audit");
    let detail: PoolDetail = h
        .chain
        .pool("foundry-usa".into(), 2)
        .await
        .expect("pool")
        .value;
    let rows: Vec<(u32, Option<f64>)> = detail
        .blocks
        .iter()
        .map(|b| (b.height, b.match_rate))
        .collect();
    assert_eq!(rows, [(9, Some(98.4)), (8, None)]);
    assert_eq!(
        (detail.avg_match_rate, detail.audited_blocks),
        (Some(98.4), 1)
    );
    assert_eq!(detail.windows[0].blocks, 4);
}

fn empty_audit(height: u32, hash: abyss_core::BlockHash) -> abyss_core::api::BlockAudit {
    abyss_core::api::BlockAudit {
        height,
        hash,
        projected_at: 0,
        audited_at: 0,
        projected_txs: 0,
        projected_vsize: 0,
        projected_fees: 0,
        mined_txs: 0,
        matched_txs: 0,
        match_rate: 0.0,
        missing_count: 0,
        missing: Vec::new(),
        not_projected: Vec::new(),
        unseen: Vec::new(),
    }
}

#[tokio::test]
async fn an_unknown_slug_is_not_found() {
    let h = Harness::start(World::synthetic(2), test_config());
    let answer = h.chain.pool("no-such-pool".into(), 5).await;
    assert!(matches!(answer, Err(ExplorerError::NotFound(_))));
}

#[tokio::test]
async fn backfill_rereads_blocks_stored_without_coinbase_data() {
    let world = World::synthetic(3);
    let mut cfg = test_config();
    cfg.stats_backfill_blocks = 10;
    cfg.stats_backfill_interval_ms = 5;
    let h = Harness::start(world.clone(), cfg);
    // The walk is newest first: height 0 comes last.
    eventually("the first walk to finish", || async {
        h.core().stats_index.has(0, &world.hash_at(0))
    })
    .await;
    let hash = world.hash_at(1);
    let overwritten = h
        .store
        .update_block_record(&hash, &record(1, None, Some("Legacy")))
        .expect("overwrite");
    assert!(overwritten);
    h.core().block_info.invalidate(&hash).await;
    h.core().fill_stats_index_from_store().await;
    world.push_block(Vec::new());
    h.chain.sync_now().await.expect("sync");
    eventually("the backfill to keep the coinbase data", || async {
        let record = h.store.block(&hash).expect("read").expect("stored");
        record.coinbase.is_some() && record.pool.is_none()
    })
    .await;
    let stored = h.store.block(&hash).expect("read").expect("stored");
    assert_eq!(
        stored.stats.expect("stats").fee_rate_avg,
        2.0,
        "statistics are kept"
    );
}

/// Exact statistics as a resolve of the block stores them.
fn resolved(height: u32) -> BlockRecord {
    let mut record = record(height, Some(foundry_coinbase()), None);
    if let Some(stats) = &mut record.stats {
        stats.fee_rate_avg = 7.0;
        stats.fee_rate_percentiles = [7.0; 5];
        stats.exact = true;
    }
    record.weighted_avg = true;
    record
}

/// Store `old` for block 1, run `rewrite` against a slow raw-block source, and let a resolve
/// finish while the block is being fetched. Returns what the store holds afterwards.
async fn resolve_during<F, Fut>(old: Option<BlockRecord>, rewrite: F) -> BlockRecord
where
    F: FnOnce(std::sync::Arc<crate::core::Core>, abyss_core::BlockHash) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let world = World::synthetic(3);
    let h = Harness::start(world.clone(), test_config());
    let hash = world.hash_at(1);
    if let Some(old) = old {
        h.store
            .put_block_bundle(&hash, &old, &[], &[])
            .expect("store");
    }
    let before = world.raw_started_seq.load(Ordering::SeqCst);
    *world.block_delay.lock() = Duration::from_millis(500);
    let running = tokio::spawn(rewrite(std::sync::Arc::clone(h.core()), hash));
    eventually("the raw-block fetch to start", || async {
        world.raw_started_seq.load(Ordering::SeqCst) != before
    })
    .await;
    h.store
        .put_block_bundle(&hash, &resolved(1), &[], &[])
        .expect("the resolve");
    running.await.expect("rewrite");
    h.store.block(&hash).expect("read").expect("stored")
}

#[tokio::test]
async fn rereading_a_coinbase_never_overwrites_a_resolve_that_finished_meanwhile() {
    let mut old = record(1, None, Some("Legacy"));
    old.stats.iter_mut().for_each(|s| s.exact = false);
    let stored = resolve_during(Some(old), |core, hash| async move {
        core.reread_coinbase(1, hash).await;
    })
    .await;
    assert_eq!(stored.stats, resolved(1).stats);
    assert_eq!(stored.coinbase, resolved(1).coinbase);
}

#[tokio::test]
async fn healing_an_average_never_overwrites_a_resolve_that_finished_meanwhile() {
    let stored = resolve_during(
        Some(legacy_exact_record(1, 4_000)),
        |core, hash| async move {
            core.block_info(1, hash).await.expect("block");
        },
    )
    .await;
    assert_eq!(stored.stats, resolved(1).stats);
}

#[tokio::test]
async fn a_first_load_never_overwrites_a_resolve_that_finished_meanwhile() {
    let stored = resolve_during(None, |core, hash| async move {
        core.block_info(1, hash).await.expect("block");
    })
    .await;
    assert_eq!(stored.stats, resolved(1).stats);
}

#[tokio::test]
async fn average_match_rate_covers_1008_blocks_whatever_the_limit() {
    let (world, h) = mixed().await;
    for (height, rate) in [(9, 90.0), (6, 60.0)] {
        let hash = world.hash_at(height);
        let mut audit = empty_audit(height, hash);
        audit.match_rate = rate;
        h.store
            .put_block_audit(Height(height), &hash, &audit)
            .expect("audit");
    }
    for limit in [1, 25] {
        let detail = h
            .chain
            .pool("foundry-usa".into(), limit)
            .await
            .expect("pool")
            .value;
        assert_eq!(
            (detail.avg_match_rate, detail.audited_blocks),
            (Some(75.0), 2),
            "limit {limit}"
        );
    }
}
