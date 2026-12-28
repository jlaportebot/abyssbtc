use crate::config::EngineConfig;
use crate::engine_tests::eventually;
use crate::sources::{BlockSource, StatsSource};
use crate::testing::{pay, test_config, Harness, World};
use abyss_core::profile::BlockProfile;
use abyss_core::{BlockHash, BlockId, Explorer, ExplorerError};
use abyss_store::{BlockRecord, TxRow};
use bitcoin::ScriptBuf;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const COIN_OUT: u64 = 1_000_000;

fn script(n: u8) -> ScriptBuf {
    ScriptBuf::from_bytes([&[0x00, 0x14][..], &[n; 20]].concat())
}

/// Two funding blocks, then one that spends the first coinbase and pays itself in part.
fn world() -> (Arc<World>, u32, BlockHash) {
    let world = World::synthetic(3);
    let funding = world.outpoint(1, 0, 0);
    let spender = pay(
        &[funding],
        &[(&script(1), COIN_OUT), (&script(2), COIN_OUT)],
    );
    let (height, hash) = world.push_block(vec![spender]);
    (world, height, hash)
}

async fn profile_of_block(h: &Harness, height: u32) -> BlockProfile {
    for _ in 0..200 {
        match h.chain.block_profile(BlockId::Height(height)).await {
            Ok(fresh) => return fresh.value,
            Err(ExplorerError::Pending(_)) => tokio::time::sleep(Duration::from_millis(10)).await,
            Err(e) => panic!("{e}"),
        }
    }
    panic!("block {height} never got a profile");
}

/// Store `hash` as a resolved block of a build that made no profiles.
async fn store_without_profile(h: &Harness, height: u32, hash: BlockHash) {
    let raw = h.world.fetch_block(&hash).await.expect("raw");
    let block = abyss_core::parse_block(&raw).expect("parse");
    let rows: Vec<TxRow> = crate::digest::tx_rows(&block, None);
    let record = BlockRecord {
        height: abyss_core::Height(height),
        size: 1,
        weight: 4,
        tx_count: block.tx_count(),
        median_time: 0,
        stats: None,
        pool: None,
        coinbase: None,
        weighted_avg: true,
        fine_rates: true,
    };
    h.store
        .put_block_bundle(&hash, &record, &rows, &[])
        .expect("put");
}

#[tokio::test]
async fn asking_for_an_unresolved_block_is_pending_and_profiles_it() {
    let (world, height, hash) = world();
    let h = Harness::start(world, test_config());
    let first = h.chain.block_profile(BlockId::Hash(hash)).await;
    assert!(matches!(first, Err(ExplorerError::Pending(_))), "{first:?}");
    let profile = profile_of_block(&h, height).await;
    assert_eq!((profile.height, profile.hash), (height, hash));
    assert_eq!(h.store.block_profile(&hash).expect("read"), Some(profile));
}

#[tokio::test]
async fn profile_totals_agree_with_the_block_statistics() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    let core = h.chain.core();
    core.resolve_block(height, hash).await.expect("exact stats");
    let profile = profile_of_block(&h, height).await;
    let summary = h.chain.block(BlockId::Height(height)).await.expect("block");
    let stats = summary.value.stats.expect("stats");
    let outputs: u64 = profile.outputs.iter().map(|t| t.value).sum();
    let coinbase: u64 = world.coinbase_value(height);
    assert_eq!(outputs, stats.total_out + coinbase);
    let inputs: u32 = profile.inputs.iter().map(|t| t.count).sum();
    assert_eq!(inputs, stats.inputs);
    let aged: u32 = profile.age_bands.iter().map(|b| b.count).sum();
    assert_eq!(aged, inputs);
    let spent: u64 = profile.inputs.iter().map(|t| t.value).sum();
    let aged_value: u64 = profile.age_bands.iter().map(|b| b.value).sum();
    assert_eq!(aged_value, spent);
}

#[tokio::test]
async fn a_reorg_removes_the_profile_from_memory_and_store() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    profile_of_block(&h, height).await;
    world.reorg(height - 1, vec![Vec::new()]);
    h.chain.sync_now().await.expect("sync");
    let core = h.chain.core();
    assert_eq!(h.store.block_profile(&hash).expect("read"), None);
    assert!(core.profile_index.get(height, &hash).is_none());
}

/// Run the sweep's turns until none is left; the heights in the order they were taken.
async fn sweep_all(h: &Harness) -> Vec<u32> {
    let core = h.chain.core();
    let mut failed = HashSet::new();
    let mut order = Vec::new();
    while let Some((height, hash)) = core.next_to_profile(&failed) {
        order.push(height);
        if !core.sweep_profile(height, hash).await {
            failed.insert(hash);
        }
    }
    order
}

/// Make the node answer `getblock 3` for `hash` without prevouts, as after pruning undo data.
async fn drop_prevouts(world: &World, hash: BlockHash) {
    let mut resolved = world.block_resolved(&hash).await.expect("v3");
    resolved.iter_mut().for_each(|tx| tx.prevouts = None);
    world.set_resolved(hash, resolved);
    world.v3_calls.store(0, Ordering::SeqCst);
}

#[tokio::test]
async fn the_sweep_fills_the_window_of_unresolved_blocks_newest_first() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    let want: Vec<u32> = (0..=height).rev().collect();
    assert_eq!(sweep_all(&h).await, want);
    assert_eq!(h.chain.block_profile_coverage().known, height + 1);
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), want.len());
    assert!(h.store.block_profile(&hash).expect("read").is_some());
    assert_eq!(
        h.store.block_tx_list(&hash).expect("read"),
        None,
        "only the profile"
    );
}

#[tokio::test]
async fn a_block_that_arrives_during_the_sweep_is_next() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    let core = h.chain.core();
    assert!(core.sweep_profile(height, hash).await);
    let (newer, newer_hash) = world.push_block(Vec::new());
    h.chain.sync_now().await.expect("sync");
    assert_eq!(
        core.next_to_profile(&HashSet::new()),
        Some((newer, newer_hash))
    );
}

#[tokio::test]
async fn choosing_the_next_block_reads_memory_only() {
    let (world, height, hash) = world();
    let h = Harness::start(world, test_config());
    let core = h.chain.core();
    assert!(core.sweep_profile(height, hash).await);
    core.profile_index.forget_above(height - 1);
    // The store has the profile, the index does not: the store is not asked.
    assert_eq!(core.next_to_profile(&HashSet::new()), Some((height, hash)));
}

#[tokio::test]
async fn a_block_without_prevouts_is_tried_once_and_then_refused() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    drop_prevouts(&world, hash).await;
    let order = sweep_all(&h).await;
    assert_eq!(order.iter().filter(|&&taken| taken == height).count(), 1);
    assert_eq!(h.chain.core().next_to_profile(&HashSet::new()), None);
    let calls = world.v3_calls.load(Ordering::SeqCst);
    for _ in 0..2 {
        let refused = h.chain.block_profile(BlockId::Height(height)).await;
        assert!(
            matches!(refused, Err(ExplorerError::Upstream(_))),
            "{refused:?}"
        );
    }
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), calls);
}

/// The first answer that is not `Pending`.
async fn settled_answer(h: &Harness, height: u32) -> Result<BlockProfile, ExplorerError> {
    for _ in 0..200 {
        match h.chain.block_profile(BlockId::Height(height)).await {
            Err(ExplorerError::Pending(_)) => tokio::time::sleep(Duration::from_millis(10)).await,
            other => return other.map(|fresh| fresh.value),
        }
    }
    panic!("block {height} stayed pending");
}

#[tokio::test]
async fn a_requested_block_without_prevouts_does_not_stay_pending() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    drop_prevouts(&world, hash).await;
    let answer = settled_answer(&h, height).await;
    assert!(
        matches!(answer, Err(ExplorerError::Upstream(_))),
        "{answer:?}"
    );
}

#[tokio::test]
async fn a_failed_attempt_is_reported_once_and_tried_again() {
    let (world, height, _) = world();
    let h = Harness::start(world.clone(), test_config());
    world.v3_failures.store(1, Ordering::SeqCst);
    let answer = settled_answer(&h, height).await;
    assert!(
        matches!(answer, Err(ExplorerError::Upstream(_))),
        "{answer:?}"
    );
    assert!(settled_answer(&h, height).await.is_ok());
}

#[tokio::test]
async fn a_window_of_nothing_is_not_swept() {
    let (world, _, _) = world();
    let cfg = EngineConfig {
        profile_backfill_blocks: 0,
        ..test_config()
    };
    let h = Harness::start(world.clone(), cfg);
    assert!(sweep_all(&h).await.is_empty());
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_index_fills_from_the_store_and_the_coverage_counts_it() {
    let (world, height, _) = world();
    let h = Harness::start(world, test_config());
    profile_of_block(&h, height).await;
    let core = h.chain.core();
    core.profile_index.forget_above(0);
    core.fill_profile_index_from_store().await;
    let coverage = h.chain.block_profile_coverage();
    assert_eq!((coverage.from, coverage.to, coverage.known), (0, height, 1));
    let series = h
        .chain
        .block_profile_series(0, height)
        .await
        .expect("series");
    assert_eq!(series.value.height, vec![height]);
}

#[tokio::test]
async fn a_block_resolved_without_rest_has_its_profile_from_the_same_call() {
    let (world, height, hash) = world();
    world.rest.off.store(true, Ordering::SeqCst);
    let h = Harness::start(world.clone(), test_config());
    let core = h.chain.core();
    core.resolve_block(height, hash).await.expect("resolve");
    assert!(core.profile_index.get(height, &hash).is_some());
    assert!(h.store.block_profile(&hash).expect("read").is_some());
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn asking_for_a_stored_block_without_a_profile_makes_it() {
    let (world, height, hash) = world();
    let h = Harness::start(world, test_config());
    let core = h.chain.core();
    core.resolve_block(height, hash).await.expect("resolve");
    let made = profile_of_block(&h, height).await;
    h.store
        .rollback_above(abyss_core::Height(height - 1))
        .expect("drop");
    core.profile_index.forget_above(height - 1);
    store_without_profile(&h, height, hash).await;
    let resolved_again = profile_of_block(&h, height).await;
    assert_eq!(resolved_again, made);
}

#[tokio::test]
async fn a_block_resolved_from_rest_has_no_profile_until_it_is_asked_for() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    h.chain
        .core()
        .resolve_block(height, hash)
        .await
        .expect("resolve");
    assert_eq!(h.store.block_profile(&hash).expect("read"), None);
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 0);
    // Not known to be without one: the sweep and a request still make it.
    assert_eq!(profile_of_block(&h, height).await.hash, hash);
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 1);
}

/// Ask for everything a block page shows and wait for its transaction list.
async fn open_block_page(h: &Harness, height: u32, hash: BlockHash) {
    let id = BlockId::Height(height);
    h.chain.block(id).await.expect("summary");
    h.chain.block_txs(id, 0, 25).await.expect("page");
    let _ = h.chain.block_tx_pack(id).await;
    eventually("the tx list", || async {
        h.chain.core().resolving.lock().is_empty()
            && h.store.block_tx_list(&hash).expect("read").is_some()
    })
    .await;
}

#[tokio::test]
async fn opening_a_block_page_starts_no_v3() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    open_block_page(&h, height, hash).await;
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 0);
    assert_eq!(h.store.block_profile(&hash).expect("read"), None);
}

#[tokio::test]
async fn asking_for_a_profile_makes_only_the_profile() {
    let (world, height, hash) = world();
    let h = Harness::start(world.clone(), test_config());
    profile_of_block(&h, height).await;
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 1);
    assert_eq!(world.rest.calls.load(Ordering::SeqCst), 0);
    assert_eq!(h.store.block_tx_list(&hash).expect("read"), None);
}

#[tokio::test]
async fn requests_while_a_profile_is_made_share_one_v3() {
    let (world, height, _) = world();
    *world.v3_delay.lock() = Duration::from_millis(100);
    let h = Harness::start(world.clone(), test_config());
    let id = BlockId::Height(height);
    for _ in 0..3 {
        let first = h.chain.block_profile(id).await;
        assert!(matches!(first, Err(ExplorerError::Pending(_))), "{first:?}");
    }
    profile_of_block(&h, height).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_resolve_does_not_refuse_the_next_profile_request() {
    let (world, height, hash) = world();
    world.rest.failures.store(1, Ordering::SeqCst);
    world.v3_failures.store(1, Ordering::SeqCst);
    let h = Harness::start(world, test_config());
    let core = h.chain.core();
    core.spawn_resolve(height, hash);
    eventually("the failed resolve", || async {
        core.resolving.lock().is_empty()
    })
    .await;
    assert!(settled_answer(&h, height).await.is_ok());
}
