//! Live mempool relay and unconfirmed-transaction pages against a Core-faithful fake: Core
//! reports no fee and no prevouts for mempool transactions in `getrawtransaction 2`.

use crate::testing::{pay, script, test_config, Harness, ScriptedMempool, World};
use abyss_core::script::script_of;
use abyss_core::{ChainEvent, Explorer, OutPoint, Txid};
use abyss_net::{P2pEvent, TxInvItem};
use bitcoin::hashes::Hash;
use bitcoin::Transaction;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const GENESIS_ADDR: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
const RECONCILE_SECS: u64 = 5;
const SLOW_LISTING: Duration = Duration::from_secs(30);
const RELAYED_AT: u32 = 1_700_000_500;
const PARENT_VALUE: u64 = 10_000;
const SNAPSHOT_WAIT_SECS: u64 = 3;

struct Rig {
    h: Harness,
    world: Arc<World>,
    source: Arc<ScriptedMempool>,
    events: mpsc::Sender<P2pEvent>,
}

fn rig_with(world: Arc<World>, mempool_enabled: bool) -> Rig {
    let source = ScriptedMempool::new(world.clone(), Duration::ZERO, &[]);
    let (events, rx) = mpsc::channel(16);
    let mut cfg = test_config();
    cfg.mempool_enabled = mempool_enabled;
    cfg.mempool_reconcile_secs = RECONCILE_SECS;
    let dyn_source: Arc<dyn crate::sources::MempoolSource> = source.clone();
    let h = Harness::start_with(world.clone(), cfg, dyn_source, Some(rx));
    Rig {
        h,
        world,
        source,
        events,
    }
}

fn rig() -> Rig {
    rig_with(World::synthetic(12), true)
}

fn fake(n: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    }
}

async fn advance(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

async fn announce(rig: &Rig, txid: Txid) {
    rig.events
        .send(P2pEvent::TxInv(vec![TxInvItem::Txid(txid)]))
        .await
        .expect("engine is listening");
}

fn relayed_tx(n: u8) -> Transaction {
    pay(&[fake(n)], &[(&script(n), 700)])
}

#[tokio::test(start_paused = true)]
async fn relayed_tx_is_inserted_with_core_fee_and_listed_first() {
    let rig = rig();
    let mut events = rig.h.chain.subscribe();
    advance(1).await;
    let txid = rig.world.add_mempool_at(relayed_tx(1), 300, RELAYED_AT);
    announce(&rig, txid).await;
    advance(SNAPSHOT_WAIT_SECS).await;
    assert!(rig.h.core().mempool.contains(&txid), "relayed tx missing");
    let recent = rig.h.chain.mempool_recent(5).value;
    let first = recent.first().expect("recent is not empty");
    assert_eq!((first.txid, first.fee, first.time), (txid, 300, RELAYED_AT));
    assert!(first.vsize > 0);
    let seen = loop {
        if let Ok(ChainEvent::MempoolTx { txid: seen, .. }) = events.recv().await {
            break seen;
        }
    };
    assert_eq!(seen, txid);
}

#[tokio::test(start_paused = true)]
async fn reconcile_inserts_a_tx_that_was_never_announced() {
    let rig = rig();
    advance(1).await;
    let txid = rig.world.add_mempool_at(relayed_tx(2), 250, RELAYED_AT);
    advance(RECONCILE_SECS + 2).await;
    assert!(rig.h.core().mempool.contains(&txid), "reconcile missed it");
    assert_eq!(rig.h.core().mempool.first_seen(&txid), Some(RELAYED_AT));
}

#[tokio::test(start_paused = true)]
async fn announcements_are_processed_while_a_slow_reconcile_runs() {
    let rig = rig();
    rig.source.delay_listing(SLOW_LISTING);
    advance(RECONCILE_SECS + 1).await;
    let txid = rig.world.add_mempool_at(relayed_tx(3), 300, RELAYED_AT);
    announce(&rig, txid).await;
    advance(1).await;
    assert!(rig.h.core().mempool.contains(&txid), "relay starved");
}

struct PageWorld {
    rig: Rig,
    parent_out: OutPoint,
}

fn page_world(mempool_enabled: bool) -> PageWorld {
    let world = World::synthetic(10);
    world.push_block(vec![pay(&[fake(1)], &[(&script(1), PARENT_VALUE)])]);
    let parent_out = world.outpoint(10, 1, 0);
    PageWorld {
        rig: rig_with(world, mempool_enabled),
        parent_out,
    }
}

#[tokio::test(start_paused = true)]
async fn unconfirmed_tx_page_resolves_a_confirmed_parent_through_gettxout() {
    let pw = page_world(false);
    let txid = pw
        .rig
        .world
        .add_mempool(pay(&[pw.parent_out], &[(&script(2), 9_000)]), 1_000);
    let detail = pw.rig.h.chain.tx(txid).await.expect("page").value;
    assert_eq!((detail.fee, detail.value_in), (Some(1_000), PARENT_VALUE));
    assert_eq!(detail.inputs[0].value, Some(PARENT_VALUE));
    assert!(!detail.status.confirmed);
    assert_eq!(*pw.rig.world.txout_calls.lock(), vec![pw.parent_out]);
}

/// A mempool parent and its child, both in Core's mempool; returns the child's input.
fn add_parent_and_child(pw: &PageWorld) -> (Txid, OutPoint) {
    let parent = pay(&[pw.parent_out], &[(&script(2), 9_000)]);
    let parent_id = pw.rig.world.add_mempool(parent, 1_000);
    let child_in = OutPoint {
        txid: parent_id,
        vout: 0,
    };
    let child = pay(&[child_in], &[(&script(3), 8_500)]);
    (pw.rig.world.add_mempool(child, 500), child_in)
}

#[tokio::test(start_paused = true)]
async fn unconfirmed_tx_page_takes_prevouts_from_a_mempool_parent_in_the_model() {
    let pw = page_world(true);
    let (child, child_in) = add_parent_and_child(&pw);
    advance(RECONCILE_SECS + 2).await;
    assert!(pw.rig.h.core().mempool.contains(&child_in.txid));
    let detail = pw.rig.h.chain.tx(child).await.expect("page").value;
    assert_eq!((detail.fee, detail.value_in), (Some(500), 9_000));
    assert!(
        !pw.rig.world.txout_calls.lock().contains(&child_in),
        "a mempool parent must not be asked through gettxout"
    );
}

#[tokio::test(start_paused = true)]
async fn unconfirmed_tx_page_finds_a_mempool_parent_the_model_lacks() {
    let pw = page_world(false);
    let (child, _) = add_parent_and_child(&pw);
    let detail = pw.rig.h.chain.tx(child).await.expect("page").value;
    assert_eq!((detail.fee, detail.value_in), (Some(500), 9_000));
}

#[tokio::test(start_paused = true)]
async fn unconfirmed_tx_with_an_unresolvable_prevout_is_served_without_fee() {
    let pw = page_world(false);
    let spends = [pw.parent_out, fake(77)];
    let txid = pw
        .rig
        .world
        .add_mempool(pay(&spends, &[(&script(2), 9_000)]), 1_000);
    let detail = pw
        .rig
        .h
        .chain
        .tx(txid)
        .await
        .expect("served, not 404")
        .value;
    assert_eq!(detail.fee, None);
    assert_eq!(detail.inputs.len(), 2);
    assert!(!detail.status.confirmed);
}

#[tokio::test(start_paused = true)]
async fn address_view_sees_a_relayed_mempool_spend_of_its_utxo() {
    let world = World::synthetic(10);
    let owner = script_of(GENESIS_ADDR).expect("address");
    world.push_block(vec![pay(&[fake(1)], &[(&owner, 5_000)])]);
    let utxo = world.outpoint(10, 1, 0);
    let rig = rig_with(world, true);
    advance(1).await;
    let txid = rig
        .world
        .add_mempool_at(pay(&[utxo], &[(&script(6), 4_000)]), 1_000, RELAYED_AT);
    announce(&rig, txid).await;
    advance(SNAPSHOT_WAIT_SECS).await;
    let info = rig.h.chain.address(GENESIS_ADDR).await.expect("address");
    assert_eq!(info.value.mempool.tx_count, 1);
    let utxos = rig
        .h
        .chain
        .address_utxos(GENESIS_ADDR)
        .await
        .expect("utxos");
    assert!(utxos.value.is_empty(), "the utxo is spent in the mempool");
}

#[tokio::test(start_paused = true)]
async fn reconcile_dropping_a_txid_also_drops_its_cached_tx_data() {
    let world = World::synthetic(12);
    let txid = world.add_mempool(relayed_tx(5), 300);
    let rig = rig_with(world, true);
    advance(1).await;
    rig.h.chain.tx(txid).await.expect("page");
    assert!(rig.h.core().tx_cache.contains_key(&txid));
    rig.world.remove_mempool(&txid);
    advance(RECONCILE_SECS + 2).await;
    assert!(!rig.h.core().mempool.contains(&txid));
    assert!(!rig.h.core().tx_cache.contains_key(&txid));
}

#[tokio::test]
async fn unconfirmed_cache_entries_expire_after_the_ttl_but_confirmed_ones_stay() {
    let world = World::synthetic(10);
    world.push_block(vec![pay(&[fake(1)], &[(&script(1), PARENT_VALUE)])]);
    let confirmed = world.txid(10, 1);
    let unconfirmed = world.add_mempool(relayed_tx(6), 300);
    let source: Arc<dyn crate::sources::MempoolSource> = world.clone();
    let mut cfg = test_config();
    cfg.unconfirmed_tx_ttl_ms = 50;
    let h = Harness::start_with(world, cfg, source, None);
    h.chain.tx(confirmed).await.expect("confirmed");
    h.chain.tx(unconfirmed).await.expect("unconfirmed");
    assert!(h.core().tx_cache.contains_key(&unconfirmed));
    tokio::time::sleep(Duration::from_millis(200)).await;
    h.core().tx_cache.run_pending_tasks().await;
    assert!(!h.core().tx_cache.contains_key(&unconfirmed));
    assert!(h.core().tx_cache.contains_key(&confirmed));
}
