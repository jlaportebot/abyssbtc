//! What the pool says about an address: every figure and every list, also across chains of
//! unconfirmed transactions.

use crate::address::{parse_target, AddrView};
use crate::engine_tests::eventually;
use crate::mempool_feed::entry_from_raw;
use crate::sources::MempoolBootEntry;
use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::api::AddressInfo;
use abyss_core::explorer::Explorer;
use abyss_core::script::script_of;
use abyss_core::{OutPoint, Txid};
use abyss_store::{AddressEntry, AddressScan, FundedOutpoint};
use bitcoin::hashes::Hash;
use bitcoin::{ScriptBuf, Transaction};
use std::collections::BTreeSet;
use std::sync::Arc;

/// An address with no confirmed history.
const ADDRESS: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";

fn address_script() -> ScriptBuf {
    script_of(ADDRESS).expect("address")
}

/// An outpoint that no block of the world creates or spends.
fn coin(n: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    }
}

fn out(tx: &Transaction, vout: u32) -> OutPoint {
    OutPoint {
        txid: tx.compute_txid(),
        vout,
    }
}

async fn harness(pool: &[Transaction]) -> (Harness, Arc<World>) {
    let world = World::synthetic(10);
    for tx in pool {
        world.add_mempool(tx.clone(), 150);
    }
    start(world, pool).await
}

async fn start(world: Arc<World>, pool: &[Transaction]) -> (Harness, Arc<World>) {
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(Arc::clone(&world), cfg);
    eventually("the pool holds them", || async {
        pool.iter()
            .all(|tx| h.core().mempool.contains(&tx.compute_txid()))
    })
    .await;
    (h, world)
}

/// `(funded_count, funded_sum, spent_count, spent_sum, balance, tx_count)` of the pool part.
fn figures(info: &AddressInfo) -> (u32, u64, u32, u64, i64, u32) {
    let m = &info.mempool;
    (
        m.funded_count,
        m.funded_sum,
        m.spent_count,
        m.spent_sum,
        m.balance,
        m.tx_count,
    )
}

/// The txids of the history, how many transactions the flows cover, and the unspent outputs.
async fn lists(h: &Harness) -> (BTreeSet<Txid>, u32, Vec<OutPoint>) {
    let txs = h.chain.address_txs(ADDRESS, None, 100).await.expect("txs");
    let flows = h
        .chain
        .address_flows(ADDRESS, 100, 10)
        .await
        .expect("flows");
    let utxos = h.chain.address_utxos(ADDRESS).await.expect("utxos");
    let unspent = utxos.value.iter().map(|u| OutPoint {
        txid: u.txid,
        vout: u.vout,
    });
    (
        txs.value.txs.iter().map(|t| t.txid).collect(),
        flows.value.txs,
        unspent.collect(),
    )
}

fn ids(txs: &[&Transaction]) -> BTreeSet<Txid> {
    txs.iter().map(|t| t.compute_txid()).collect()
}

#[tokio::test]
async fn an_unconfirmed_spend_of_an_unconfirmed_output_is_seen() {
    let a = pay(&[coin(1)], &[(&address_script(), 1_000)]);
    let b = pay(&[out(&a, 0)], &[(&script(6), 900)]);
    let (h, _world) = harness(&[a.clone(), b.clone()]).await;
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!(figures(&info), (1, 1_000, 1, 1_000, 0, 2));
    let (history, flows, unspent) = lists(&h).await;
    assert_eq!((history, flows), (ids(&[&a, &b]), 2));
    assert_eq!(unspent, []);
}

#[tokio::test]
async fn a_chain_of_three_with_change_back_adds_up() {
    let x = address_script();
    let a = pay(&[coin(1)], &[(&x, 1_000)]);
    let b = pay(&[out(&a, 0)], &[(&script(6), 300), (&x, 600)]);
    let c = pay(&[out(&b, 1)], &[(&script(7), 500)]);
    let (h, _world) = harness(&[a.clone(), b.clone(), c.clone()]).await;
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!(figures(&info), (2, 1_600, 2, 1_600, 0, 3));
    let (history, flows, unspent) = lists(&h).await;
    assert_eq!(history, ids(&[&a, &b, &c]));
    assert_eq!(flows, 3);
    assert_eq!(unspent, []);
}

#[tokio::test]
async fn a_replaced_spender_no_longer_counts() {
    let a = pay(&[coin(1)], &[(&address_script(), 1_000)]);
    let b = pay(&[out(&a, 0), coin(2)], &[(&script(6), 900)]);
    let (h, world) = harness(&[a.clone(), b.clone()]).await;
    let replacement = pay(&[coin(2)], &[(&script(8), 800)]);
    let txid = world.add_mempool(replacement.clone(), 500);
    world.remove_mempool(&b.compute_txid());
    let boot = MempoolBootEntry {
        txid,
        fee: 500,
        vsize: 100,
        weight: 400,
        time: 1,
    };
    let raw = bitcoin::consensus::serialize(&replacement);
    h.core()
        .mempool
        .insert(entry_from_raw(&boot, &raw).expect("entry"));
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!(figures(&info), (1, 1_000, 0, 0, 1_000, 1));
    let (history, _, unspent) = lists(&h).await;
    assert_eq!((history, unspent), (ids(&[&a]), vec![out(&a, 0)]));
}

#[tokio::test]
async fn parent_and_child_confirmed_together_leave_the_pool_part() {
    let a = pay(&[coin(1)], &[(&address_script(), 1_000)]);
    let b = pay(&[out(&a, 0)], &[(&script(6), 900)]);
    let (h, world) = harness(&[a.clone(), b.clone()]).await;
    h.chain.address(ADDRESS).await.expect("before");
    world.push_block(vec![a.clone(), b.clone()]);
    world.remove_mempool(&a.compute_txid());
    world.remove_mempool(&b.compute_txid());
    h.chain.sync_now().await.expect("sync");
    eventually("the block is applied", || async {
        let info = h.chain.address(ADDRESS).await.expect("address").value;
        info.confirmed.tx_count == 2
    })
    .await;
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!(figures(&info), (0, 0, 0, 0, 0, 0));
    assert_eq!((info.confirmed.balance, info.confirmed.spent_count), (0, 1));
}

/// `count` payments to the address, each a second newer than the one before.
fn payments(count: u32) -> Vec<Transaction> {
    (0..count)
        .map(|n| {
            let mut bytes = [0xcc; 32];
            bytes[..4].copy_from_slice(&n.to_be_bytes());
            let coin = OutPoint {
                txid: Txid::from_byte_array(bytes),
                vout: 0,
            };
            pay(&[coin], &[(&address_script(), 1_000)])
        })
        .collect()
}

/// A harness whose pool holds `pool`, first seen in that order.
async fn timed_harness(pool: &[Transaction]) -> (Harness, Arc<World>) {
    let world = World::synthetic(10);
    for (time, tx) in (1_000u32..).zip(pool) {
        world.add_mempool_at(tx.clone(), 150, time);
    }
    start(world, pool).await
}

async fn row_ids(h: &Harness) -> Vec<Txid> {
    let txs = h.chain.address_txs(ADDRESS, None, 100).await.expect("txs");
    txs.value.txs.iter().map(|t| t.txid).collect()
}

#[tokio::test]
async fn pool_rows_are_listed_newest_first() {
    let pool = payments(8);
    let (h, _world) = timed_harness(&pool).await;
    let newest_first: Vec<Txid> = pool.iter().rev().map(Transaction::compute_txid).collect();
    assert_eq!(row_ids(&h).await, newest_first);
}

#[tokio::test]
async fn a_busy_address_counts_every_pool_transaction_and_says_its_sums_are_partial() {
    let pool = payments(105);
    let (h, _world) = timed_harness(&pool).await;
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!(info.mempool.tx_count, 105);
    assert_eq!(info.mempool.complete, Some(false));
    assert_eq!(info.mempool.funded_count, 100);
    assert_eq!(info.confirmed.complete, None);
    let newest: Vec<Txid> = pool
        .iter()
        .rev()
        .take(100)
        .map(Transaction::compute_txid)
        .collect();
    assert_eq!(row_ids(&h).await, newest);
}

#[tokio::test]
async fn a_transaction_that_cannot_be_resolved_leaves_the_pool_part_partial() {
    let a = pay(&[coin(1)], &[(&address_script(), 1_000)]);
    let (h, world) = harness(std::slice::from_ref(&a)).await;
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!(info.mempool.complete, Some(true));
    let unknown = pay(&[coin(2)], &[(&address_script(), 500)]);
    let boot = MempoolBootEntry {
        txid: unknown.compute_txid(),
        fee: 500,
        vsize: 100,
        weight: 400,
        time: 1,
    };
    let raw = bitcoin::consensus::serialize(&unknown);
    h.core()
        .mempool
        .insert(entry_from_raw(&boot, &raw).expect("entry"));
    drop(world);
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!(
        (info.mempool.tx_count, info.mempool.complete),
        (2, Some(false))
    );
}

#[tokio::test]
async fn every_unspent_output_is_checked_for_a_pool_spend() {
    let script = address_script();
    let outputs: Vec<(&ScriptBuf, u64)> = vec![(&script, 10); 5_100];
    let world = World::synthetic(10);
    let funding = pay(&[coin(1)], &outputs);
    world.push_block(vec![funding.clone()]);
    let spend = pay(&[out(&funding, 5_099)], &[(&self::script(6), 5)]);
    world.add_mempool(spend.clone(), 150);
    let (h, _world) = start(world, std::slice::from_ref(&spend)).await;
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!((info.mempool.spent_count, info.mempool.spent_sum), (1, 10));
}

#[tokio::test]
async fn a_transaction_already_confirmed_in_the_history_is_not_counted_from_the_pool() {
    let a = pay(&[coin(1)], &[(&address_script(), 1_000)]);
    let (h, world) = harness(std::slice::from_ref(&a)).await;
    world.push_block(vec![a.clone()]);
    world.remove_mempool(&a.compute_txid());
    h.chain.sync_now().await.expect("sync");
    eventually("the block is applied", || async {
        !h.core().mempool.contains(&a.compute_txid())
    })
    .await;
    // The pool may still name it: an announcement can arrive after the block connected.
    let boot = MempoolBootEntry {
        txid: a.compute_txid(),
        fee: 500,
        vsize: 100,
        weight: 400,
        time: 1,
    };
    let raw = bitcoin::consensus::serialize(&a);
    h.core()
        .mempool
        .insert(entry_from_raw(&boot, &raw).expect("entry"));
    let info = h.chain.address(ADDRESS).await.expect("address").value;
    assert_eq!(figures(&info), (0, 0, 0, 0, 0, 0));
    assert_eq!(info.mempool.complete, Some(true));
    assert_eq!(row_ids(&h).await, vec![a.compute_txid()]);
    assert_eq!(
        h.chain
            .address_utxos(ADDRESS)
            .await
            .expect("utxos")
            .value
            .len(),
        1
    );
}

/// A history of `entries` rows of which the first `unspent` also left an output unspent.
fn big_view(entries: u32, unspent: u32) -> AddrView {
    let txid = |n: u32| {
        let mut bytes = [0xee; 32];
        bytes[..4].copy_from_slice(&n.to_be_bytes());
        Txid::from_byte_array(bytes)
    };
    let entry = |n: u32| AddressEntry {
        height: n,
        tx_pos: 0,
        txid: txid(n),
        funded: 5,
        spent: 0,
    };
    let output = |n: u32| FundedOutpoint {
        outpoint: OutPoint {
            txid: txid(n),
            vout: 0,
        },
        value: 5,
        height: n,
        spent: None,
    };
    AddrView::new(
        (0..entries).map(entry).collect(),
        (0..unspent).map(output).collect(),
        AddressScan::default(),
    )
}

/// How long the pool part of a very long history takes; run with `--ignored --nocapture`.
#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn time_the_pool_part_of_a_long_history() {
    let pool = payments(3);
    let (h, _world) = timed_harness(&pool).await;
    let view = big_view(250_000, 100_000);
    let other = abyss_core::script::address_of(script(1).as_bytes()).expect("address");
    for (label, address) in [("no pool match", other.as_str()), ("3 matches", ADDRESS)] {
        let target = parse_target(address).expect("target");
        h.core().mempool_part(&target, &view).await;
        let started = std::time::Instant::now();
        for _ in 0..5 {
            h.core().mempool_part(&target, &view).await;
        }
        println!("{label}: {:?} each", started.elapsed() / 5);
    }
}
