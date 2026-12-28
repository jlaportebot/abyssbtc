//! Packages and replacements through a whole engine over the fake world.

use crate::engine_tests::{eventually, WAIT};
use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::api::SpentState;
use abyss_core::unconfirmed::{TxReplacements, VersionState};
use abyss_core::{ChainEvent, Explorer, OutPoint, Txid};
use bitcoin::hashes::Hash;
use bitcoin::Transaction;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// A coin no block holds: enough for a pool transaction whose inputs stay unresolved.
fn coin(n: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    }
}

async fn pool_harness() -> (Harness, Arc<World>) {
    let world = World::synthetic(20);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(world.clone(), cfg);
    // The record is restored before the pool is first loaded.
    // An empty pool marks nothing as loaded: wait for the bootstrap itself to finish.
    eventually("the pool is loaded", || async {
        h.core().boot_stats.lock().is_some()
    })
    .await;
    (h, world)
}

/// Put `tx` into the node's pool and relay it to the engine.
async fn relay(h: &Harness, world: &Arc<World>, tx: Transaction, fee: u64) -> Txid {
    let raw = bitcoin::consensus::serialize(&tx);
    let txid = world.add_mempool(tx, fee);
    h.core().insert_live(world.as_ref(), txid, &raw).await;
    txid
}

#[tokio::test]
async fn an_unconfirmed_transaction_answers_with_its_package() {
    let (h, world) = pool_harness().await;
    let parent = relay(&h, &world, pay(&[coin(9)], &[(&script(3), 900)]), 100).await;
    let spend = OutPoint {
        txid: parent,
        vout: 0,
    };
    let child = relay(&h, &world, pay(&[spend], &[(&script(4), 500)]), 400).await;
    let detail = h.chain.tx(parent).await.expect("parent").value;
    let place = detail.mempool.expect("in the pool");
    assert_eq!(place.descendants.count, 1);
    assert_eq!(place.package[0].txid, child);
    assert_eq!(place.ancestors.count, 0);
    let output = &detail.outputs[0];
    assert_eq!(output.spent, SpentState::Spent);
    let by = output.spent_by.expect("the pool spender is named");
    assert_eq!((by.txid, by.vin), (child, 0));
}

/// A pool transaction spending `spends`, told apart by the amount it pays.
async fn pay_in_pool(h: &Harness, world: &Arc<World>, spends: &[OutPoint], out: u64) -> Txid {
    let tx = pay(spends, &[(&script(3), out)]);
    relay(h, world, tx, 1_000 - out).await
}

async fn history(h: &Harness, txid: Txid) -> TxReplacements {
    h.chain.tx_replacements(txid).await.expect("history").value
}

fn states(answer: &TxReplacements) -> Vec<(Txid, VersionState)> {
    answer.versions.iter().map(|v| (v.txid, v.state)).collect()
}

#[tokio::test]
async fn a_bumped_payment_lists_its_versions_and_tells_subscribers() {
    let (h, world) = pool_harness().await;
    let mut events = h.chain.subscribe();
    let first = pay_in_pool(&h, &world, &[coin(9)], 900).await;
    let second = pay_in_pool(&h, &world, &[coin(9)], 800).await;
    let third = pay_in_pool(&h, &world, &[coin(9)], 700).await;
    let answer = history(&h, first).await;
    assert_eq!(answer.current, third);
    assert_eq!(answer.replaced_by, Some(second));
    let expected = [
        (third, VersionState::Pool),
        (second, VersionState::Replaced),
        (first, VersionState::Replaced),
    ];
    assert_eq!(states(&answer), expected);
    assert_eq!(answer.versions[2].fee, Some(100));
    assert_eq!(history(&h, third).await.versions, answer.versions);
    let middle = history(&h, second).await;
    assert_eq!((middle.current, middle.replaced_by), (third, Some(third)));
    assert_eq!(middle.versions, answer.versions);
    let told = tokio::time::timeout(WAIT, async {
        loop {
            if let Ok(ChainEvent::TxReplaced { txid, by }) = events.recv().await {
                break (txid, by);
            }
        }
    })
    .await
    .expect("event");
    assert_eq!(told, (first, second));
    let list = h.chain.replacements(1).await.expect("list").value;
    assert_eq!(list.replacements.len(), 1);
    assert_eq!(list.replacements[0].old.txid, second);
    assert_eq!(list.replacements[0].new.txid, third);
    assert_eq!(list.replacements[0].new.state, VersionState::Pool);
}

#[tokio::test]
async fn a_valid_txid_nobody_replaced_has_no_versions() {
    let (h, _world) = pool_harness().await;
    let txid = coin(1).txid;
    let answer = history(&h, txid).await;
    assert_eq!((answer.current, answer.replaced_by), (txid, None));
    assert!(answer.versions.is_empty());
}

#[tokio::test]
async fn a_block_that_mines_an_unseen_spend_records_it_and_a_reorg_unmines_it() {
    let (h, world) = pool_harness().await;
    let spent = world.outpoint(5, 0, 0);
    let pooled = pay(&[spent], &[(&script(3), 700)]);
    let old = relay(&h, &world, pooled, 100).await;
    let winner = pay(&[spent], &[(&script(4), 600)]);
    let new = winner.compute_txid();
    world.remove_mempool(&old);
    let (height, _) = world.push_block(vec![winner]);
    h.chain.sync_now().await.expect("sync");
    eventually("the conflict is recorded", || async {
        !history(&h, old).await.versions.is_empty()
    })
    .await;
    let answer = history(&h, old).await;
    let expected = [(new, VersionState::Mined), (old, VersionState::Replaced)];
    assert_eq!(states(&answer), expected);
    let mined = &answer.versions[0];
    assert!(mined.fee.is_some_and(|fee| fee > 0), "{mined:?}");
    world.reorg(height - 1, vec![Vec::new(), Vec::new()]);
    h.chain.sync_now().await.expect("reorg");
    let after = history(&h, old).await;
    let expected = [(new, VersionState::Gone), (old, VersionState::Replaced)];
    assert_eq!(states(&after), expected);
    let asked = upstream_calls(&world);
    assert_eq!(states(&history(&h, old).await), expected);
    assert_eq!(upstream_calls(&world), asked, "the block left: asked once");
}

/// Index lookups and node calls so far.
fn upstream_calls(world: &World) -> (usize, usize) {
    let index = world.txid_lookups.load(Ordering::SeqCst);
    (index, world.facts_calls.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_list_of_25_asks_upstream_once() {
    let (h, world) = pool_harness().await;
    for n in 0..26 {
        pay_in_pool(&h, &world, &[coin(9)], 900 - n).await;
    }
    let before = upstream_calls(&world);
    let first = h.chain.replacements(25).await.expect("list").value;
    assert_eq!(first.replacements.len(), 25);
    let after = upstream_calls(&world);
    assert_eq!((after.0 - before.0, after.1 - before.1), (25, 0));
    let second = h.chain.replacements(25).await.expect("list").value;
    assert_eq!(second.replacements, first.replacements);
    assert_eq!(upstream_calls(&world), after);
}

#[tokio::test]
async fn a_replaced_transaction_that_is_mined_anyway_is_mined() {
    let (h, world) = pool_harness().await;
    let spent = world.outpoint(5, 0, 0);
    let original = pay(&[spent], &[(&script(3), 700)]);
    let old = relay(&h, &world, original.clone(), 100).await;
    let new = relay(&h, &world, pay(&[spent], &[(&script(4), 600)]), 200).await;
    world.remove_mempool(&new);
    world.push_block(vec![original]);
    h.chain.sync_now().await.expect("sync");
    eventually("the loser is recorded", || async {
        history(&h, old).await.replaced_by.is_none()
    })
    .await;
    let answer = history(&h, old).await;
    assert_eq!(answer.current, old);
    let expected = [(old, VersionState::Mined), (new, VersionState::Replaced)];
    assert_eq!(states(&answer), expected);
    // A lookup that began before the block can report absent afterwards.
    h.core().replaced.lock().note_absent(old);
    assert_eq!(states(&history(&h, old).await), expected);
}

#[tokio::test]
async fn confirmed_store_hits_are_memoized_in_the_replacement_recorder() {
    let (h, world) = pool_harness().await;
    let spent = world.outpoint(5, 0, 0);
    let first = pay(&[spent], &[(&script(3), 700)]);
    let old = relay(&h, &world, first, 100).await;
    let second = pay(&[spent], &[(&script(4), 600)]);
    let new = relay(&h, &world, second.clone(), 200).await;
    world.remove_mempool(&new);
    let (height, hash) = world.push_block(vec![second.clone()]);
    h.chain.sync_now().await.expect("sync");
    // Resolve `new` into Abyss' own store, then clear in-memory `mined`/`absent` caches.
    h.chain.tx(new).await.expect("tx persisted");
    assert!(h
        .store
        .get_tx(&new)
        .expect("store")
        .is_some_and(|r| r.confirmation.is_some()));
    {
        let mut recorder = h.core().replaced.lock();
        let edges: Vec<_> = recorder.record.newest(10).copied().collect();
        *recorder = crate::recorder::Recorder::restored(edges, 0, None);
        assert_eq!(recorder.mined_in(&new), None);
    }
    let before = upstream_calls(&world);
    let answer = history(&h, old).await;
    assert_eq!(
        states(&answer),
        [(new, VersionState::Mined), (old, VersionState::Replaced)]
    );
    assert_eq!(
        h.core().replaced.lock().mined_in(&new),
        Some((height, hash)),
        "confirmed store hit memoized in self.replaced"
    );
    // Only `old` missed the store and asked the index; `new` hit the store and was memoized.
    assert_eq!(upstream_calls(&world).0 - before.0, 1);
}

#[tokio::test]
async fn the_record_is_restored_from_the_store() {
    let (h, world) = pool_harness().await;
    let first = pay_in_pool(&h, &world, &[coin(9)], 900).await;
    let second = pay_in_pool(&h, &world, &[coin(9)], 800).await;
    let now = crate::mempool_feed::now_secs();
    h.core().record_heartbeat(now).await;
    let before = h.chain.replacements(10).await.expect("list").value;
    *h.core().replaced.lock() = Default::default();
    assert!(history(&h, first).await.versions.is_empty());
    h.core().load_replacements().await;
    let after = h.chain.replacements(10).await.expect("list").value;
    assert_eq!(after, before);
    assert_eq!(history(&h, first).await.current, second);
}
