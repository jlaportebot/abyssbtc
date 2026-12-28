//! Resolving a block from the node's REST interface, and without it.

use crate::engine_tests::eventually;
use crate::rest_state::{MAX_FAILURES_IN_ROW, REST_RETRY};
use crate::sources::StatsSource;
use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::api::ResolveSource;
use abyss_core::{BlockHash, BlockId, Explorer, OutPoint};
use abyss_store::{BlockRecord, Prevout, TxRecord, TxRow};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const SMALL: u64 = 1_000_000;

/// A block with two spenders: one of two inputs, one spending the first within the block.
fn world() -> (Arc<World>, u32, BlockHash) {
    let world = World::synthetic(3);
    let first = pay(
        &[world.outpoint(1, 0, 0), world.outpoint(2, 0, 0)],
        &[(&script(1), SMALL), (&script(2), SMALL)],
    );
    let child = OutPoint {
        txid: first.compute_txid(),
        vout: 0,
    };
    let second = pay(&[child], &[(&script(3), SMALL / 2)]);
    let (height, hash) = world.push_block(vec![first, second]);
    (world, height, hash)
}

/// Everything a resolve stores about a block.
type Stored = (BlockRecord, Vec<TxRow>, Vec<TxRecord>);

async fn stored(h: &Harness, height: u32, hash: BlockHash) -> Stored {
    h.core().resolve_block(height, hash).await.expect("resolve");
    let record = h.store.block(&hash).expect("read").expect("record");
    let rows = h.store.block_tx_list(&hash).expect("read").expect("rows");
    let txs: Vec<_> = rows
        .iter()
        .map(|row| h.store.get_tx(&row.txid).expect("read").expect("tx"))
        .collect();
    (record, rows, txs)
}

#[tokio::test]
async fn the_bundle_from_rest_equals_the_bundle_from_v3() {
    let (world, height, hash) = world();
    let by_rest = Harness::start(world.clone(), test_config());
    let from_rest = stored(&by_rest, height, hash).await;
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 0);
    assert_eq!(world.rest.calls.load(Ordering::SeqCst), 1);

    world.rest.off.store(true, Ordering::SeqCst);
    let by_v3 = Harness::start(world.clone(), test_config());
    let from_v3 = stored(&by_v3, height, hash).await;
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 1);
    assert_eq!(from_rest, from_v3);
}

/// The fake node's true REST answer for `hash`.
async fn truth(world: &World, hash: BlockHash) -> Vec<Vec<Prevout>> {
    let answer = world.block_spent(&hash).await.expect("rest");
    answer.expect("on")
}

/// What a resolve with a working node stores.
async fn expected(world: &Arc<World>, height: u32, hash: BlockHash) -> Stored {
    let h = Harness::start(world.clone(), test_config());
    stored(&h, height, hash).await
}

/// Resolve with `change` applied to the node's answer: `getblock 3` is used for this block, the
/// stored figures are the true ones and REST stays on.
async fn falls_back(change: impl FnOnce(&mut Vec<Vec<Prevout>>)) {
    let (world, height, hash) = world();
    let want = expected(&world, height, hash).await;
    let mut answer = truth(&world, hash).await;
    change(&mut answer);
    world.rest.answers.lock().insert(hash, answer);
    let h = Harness::start(world.clone(), test_config());
    assert_eq!(stored(&h, height, hash).await, want);
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 1);
    assert_eq!(h.chain.resolve_source(), ResolveSource::Rest);
}

#[tokio::test]
async fn an_answer_for_another_number_of_transactions_is_not_used() {
    falls_back(|a| drop(a.pop())).await;
}

#[tokio::test]
async fn an_answer_with_another_number_of_inputs_is_not_used() {
    falls_back(|a| drop(a[1].pop())).await;
}

#[tokio::test]
async fn an_answer_with_coins_for_the_coinbase_is_not_used() {
    falls_back(|a| {
        let coin = a[1][0].clone();
        a[0].push(coin);
    })
    .await;
}

#[tokio::test]
async fn an_answer_that_makes_a_fee_negative_is_not_used() {
    falls_back(|a| a[2][0].value = 1).await;
}

/// Resolve the block `times` times.
async fn resolve(h: &Harness, height: u32, hash: BlockHash, times: u32) {
    for _ in 0..times {
        h.core().resolve_block(height, hash).await.expect("resolve");
    }
}

fn calls(world: &World) -> (usize, usize) {
    let rest = world.rest.calls.load(Ordering::SeqCst);
    (rest, world.v3_calls.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_failed_rest_answer_uses_v3_for_that_block_and_leaves_rest_on() {
    let (world, height, hash) = world();
    world.rest.failures.store(1, Ordering::SeqCst);
    let h = Harness::start(world.clone(), test_config());
    resolve(&h, height, hash, 2).await;
    assert_eq!(calls(&world), (2, 1));
    assert_eq!(h.chain.resolve_source(), ResolveSource::Rest);
}

#[tokio::test]
async fn several_failures_in_a_row_turn_rest_off() {
    let (world, height, hash) = world();
    let failures = MAX_FAILURES_IN_ROW as usize;
    world.rest.failures.store(failures, Ordering::SeqCst);
    let h = Harness::start(world.clone(), test_config());
    resolve(&h, height, hash, MAX_FAILURES_IN_ROW + 1).await;
    assert_eq!(calls(&world), (failures, failures + 1));
    assert_eq!(h.chain.resolve_source(), ResolveSource::Rpc);
}

#[tokio::test]
async fn blocks_missing_from_rest_never_turn_it_off() {
    let (world, height, hash) = world();
    world.rest.missing.lock().insert(hash);
    let h = Harness::start(world.clone(), test_config());
    let times = MAX_FAILURES_IN_ROW + 1;
    resolve(&h, height, hash, times).await;
    assert_eq!(calls(&world), (times as usize, times as usize));
    assert_eq!(h.chain.resolve_source(), ResolveSource::Rest);
}

#[tokio::test]
async fn a_node_without_rest_is_asked_again_only_after_ten_minutes() {
    let (world, height, hash) = world();
    world.rest.off.store(true, Ordering::SeqCst);
    let h = Harness::start(world.clone(), test_config());
    resolve(&h, height, hash, 2).await;
    assert_eq!(calls(&world), (1, 2));
    assert_eq!(h.chain.resolve_source(), ResolveSource::Rpc);
    world.rest.off.store(false, Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(REST_RETRY).await;
    tokio::time::resume();
    resolve(&h, height, hash, 1).await;
    assert_eq!(calls(&world), (2, 2));
    assert_eq!(h.chain.resolve_source(), ResolveSource::Rest);
}

#[tokio::test]
async fn without_rest_a_profile_request_resolves_the_block_with_the_same_v3() {
    let (world, height, hash) = world();
    world.rest.off.store(true, Ordering::SeqCst);
    let h = Harness::start(world.clone(), test_config());
    // Any resolve finds out that there is no REST.
    let other = h.core().headers.hash_at(1).expect("header");
    resolve(&h, 1, other, 1).await;
    eventually("the profile", || async {
        h.chain.block_profile(BlockId::Height(height)).await.is_ok()
    })
    .await;
    assert!(h.store.block_tx_list(&hash).expect("read").is_some());
    assert_eq!(calls(&world), (1, 2));
}

#[tokio::test]
async fn a_rest_resolve_does_not_wait_for_a_running_v3() {
    let (world, height, hash) = world();
    let h = Harness::start(world, test_config());
    let _busy = Arc::clone(&h.core().v3_gate).acquire_owned().await;
    let resolved = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        h.core().resolve_block(height, hash),
    )
    .await;
    assert!(resolved.expect("not held back").is_ok());
}
