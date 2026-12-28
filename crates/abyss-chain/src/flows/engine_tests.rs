//! Address flows through the whole engine over a fake chain.

use crate::config::EngineConfig;
use crate::freshness::MEMPOOL_MAX_AGE;
use crate::sources::TxFacts;
use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::api::AddressFlows;
use abyss_core::script::address_of;
use abyss_core::{Explorer, ExplorerError, Fresh, Freshness};
use abyss_store::Prevout;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const ME: u8 = 1;
const ALICE: u8 = 2;
const BOB: u8 = 3;
const SHOP: u8 = 4;
/// Every coinbase of the fake chain pays this script.
const MINER: u8 = 0xee;
const SUBSIDY: u64 = 5_000_000_000;
const WAIT: Duration = Duration::from_secs(20);
/// Blocks mined on top of a block that must not be cached as a tip.
const BURIED: u32 = 20;

fn addr(n: u8) -> String {
    address_of(script(n).as_bytes()).expect("address")
}

/// Heights 0..3 are empty. Height 3 funds alice, bob and me; 4 has alice and bob pay me together;
/// 5 has me pay the shop with change.
fn world() -> Arc<World> {
    let world = World::synthetic(3);
    let fund = |height, to| {
        pay(
            &[world.outpoint(height, 0, 0)],
            &[(&script(to), SUBSIDY - 1_000)],
        )
    };
    world.push_block(vec![fund(0, ALICE), fund(1, BOB), fund(2, ME)]);
    let (alice, bob) = (world.outpoint(3, 1, 0), world.outpoint(3, 2, 0));
    let joint = pay(
        &[alice, bob],
        &[
            (&script(ME), 6_000_000),
            (&script(ALICE), 2 * SUBSIDY - 6_010_000),
        ],
    );
    world.push_block(vec![joint]);
    let spend = pay(
        &[world.outpoint(4, 1, 0)],
        &[(&script(SHOP), 4_000_000), (&script(ME), 1_999_000)],
    );
    world.push_block(vec![spend]);
    world
}

async fn flows(h: &Harness, address: &str) -> Fresh<AddressFlows> {
    h.chain
        .address_flows(address, 100, 60)
        .await
        .expect("flows")
}

fn assert_sums(out: &AddressFlows) {
    let from: u64 = out.counterparties.iter().map(|c| c.received_from).sum();
    let to: u64 = out.counterparties.iter().map(|c| c.sent_to).sum();
    assert_eq!(
        from + out.others.received_from + out.coinbase + out.unattributed.received,
        out.received
    );
    assert_eq!(to + out.others.sent_to + out.unattributed.sent, out.sent);
}

/// Poll until the answer is complete, checking the sums of every answer on the way.
async fn complete_flows(h: &Harness, address: &str) -> Fresh<AddressFlows> {
    tokio::time::timeout(WAIT, async {
        loop {
            let fresh = flows(h, address).await;
            assert_sums(&fresh.value);
            if fresh.value.complete {
                return fresh;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("flows complete in time")
}

fn amounts(out: &AddressFlows) -> Vec<(String, u64, u64)> {
    out.counterparties
        .iter()
        .map(|c| (c.address.clone(), c.received_from, c.sent_to))
        .collect()
}

#[tokio::test]
async fn address_flows_attribute_every_sat_of_the_history() {
    let h = Harness::start(world(), test_config());
    let fresh = complete_flows(&h, &addr(ME)).await;
    let out = &fresh.value;
    // A new unconfirmed payment must show as soon as it does on the address page.
    assert_eq!(fresh.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
    assert_eq!((out.txs, out.resolved), (3, 3));
    let funded = SUBSIDY - 1_000;
    assert_eq!(out.received, funded + 6_000_000);
    assert_eq!((out.sent, out.fees), (4_000_000, 1_000));
    let balance = funded + 1_999_000;
    assert_eq!(out.received - out.sent - out.fees, balance);
    let mut joint = [addr(ALICE), addr(BOB)];
    joint.sort();
    let [first, second] = joint;
    assert_eq!(
        amounts(out),
        [
            (addr(MINER), funded, 0),
            (addr(SHOP), 0, 4_000_000),
            (first, 3_000_000, 0),
            (second, 3_000_000, 0),
        ]
    );
    assert_eq!(out.links.len(), 1);
    assert_eq!(out.first_time, out.counterparties[0].first_time);
    let info = h.chain.address(&addr(ME)).await.expect("info").value;
    assert_eq!(
        info.confirmed.balance,
        i64::try_from(balance).expect("fits")
    );
}

#[tokio::test]
async fn address_flows_of_a_miner_are_coinbase_income() {
    let h = Harness::start(world(), test_config());
    let out = complete_flows(&h, &addr(MINER)).await.value;
    assert_eq!(out.coinbase, 6 * SUBSIDY);
    assert_eq!(out.received, out.coinbase);
    assert_eq!(out.sent + out.fees, 3 * SUBSIDY);
}

#[tokio::test]
async fn address_flows_cover_only_the_newest_transactions_asked_for() {
    let h = Harness::start(world(), test_config());
    complete_flows(&h, &addr(ME)).await;
    let out = h
        .chain
        .address_flows(&addr(ME), 1, 60)
        .await
        .expect("one")
        .value;
    assert_eq!((out.txs, out.resolved, out.complete), (1, 1, true));
    assert_eq!((out.received, out.sent, out.fees), (0, 4_000_000, 1_000));
}

#[tokio::test]
async fn address_flows_include_mempool_transactions_first() {
    let world = world();
    let pending = pay(&[world.outpoint(5, 1, 1)], &[(&script(BOB), 1_998_500)]);
    let txid = world.add_mempool(pending, 500);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(world, cfg);
    tokio::time::timeout(WAIT, async {
        while !h.core().mempool.contains(&txid) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("mempool loaded");
    let fresh = complete_flows(&h, &addr(ME)).await;
    let out = &fresh.value;
    assert_eq!((out.txs, out.resolved), (4, 4));
    assert_eq!((out.sent, out.fees), (4_000_000 + 1_998_500, 1_500));
    assert!(matches!(fresh.freshness, Freshness::MaxAge(age) if !age.is_zero()));
    let newest = h.chain.address_flows(&addr(ME), 1, 60).await.expect("one");
    assert_eq!(newest.value.sent, 1_998_500);
}

#[tokio::test]
async fn address_flows_of_an_unused_address_are_empty_and_complete() {
    let h = Harness::start(world(), test_config());
    let out = complete_flows(&h, &addr(77)).await.value;
    assert_eq!((out.txs, out.resolved, out.received), (0, 0, 0));
    assert!(out.counterparties.is_empty());
}

#[tokio::test]
async fn address_flows_reject_an_invalid_address() {
    let h = Harness::start(world(), test_config());
    let err = h
        .chain
        .address_flows("junk", 100, 60)
        .await
        .expect_err("invalid");
    assert!(matches!(err, ExplorerError::BadRequest(_)), "{err}");
}

/// A world with `n` payments to me, one per block.
fn busy(n: u8) -> Arc<World> {
    let world = World::synthetic(u32::from(n));
    for height in 0..u32::from(n) {
        let coin = world.outpoint(height, 0, 0);
        world.push_block(vec![pay(&[coin], &[(&script(ME), SUBSIDY - 1_000)])]);
    }
    world
}

fn slow_config(grace_secs: u64) -> EngineConfig {
    let mut cfg = test_config();
    cfg.address_budget_ms = 400;
    cfg.address_idle_grace_secs = grace_secs;
    cfg.address_scan_blocks_per_sec = 10_000;
    cfg.address_scan_burst = 10_000;
    cfg
}

#[tokio::test]
async fn address_flows_answer_within_the_budget_and_grow_while_polled() {
    let world = busy(40);
    *world.facts_delay.lock() = Duration::from_millis(80);
    let h = Harness::start(world, slow_config(30));
    let started = std::time::Instant::now();
    let first = flows(&h, &addr(ME)).await;
    assert!(started.elapsed() < Duration::from_secs(1));
    let out = &first.value;
    assert_sums(out);
    assert!(out.resolved > 0 && out.resolved < 40, "{}", out.resolved);
    assert!(!out.complete && !out.counterparties.is_empty());
    assert_eq!(first.freshness, Freshness::MaxAge(Duration::ZERO));
    let done = complete_flows(&h, &addr(ME)).await.value;
    assert_eq!((done.txs, done.resolved), (40, 40));
    assert_eq!(done.received, 40 * (SUBSIDY - 1_000));
    assert_eq!(h.world.facts_calls.load(Ordering::SeqCst), 40);
    assert_eq!(h.core().flows.running(), 0);
}

#[tokio::test]
async fn address_flows_stop_working_when_nobody_asks() {
    let world = busy(40);
    *world.facts_delay.lock() = Duration::from_millis(80);
    let h = Harness::start(world, slow_config(0));
    let partial = flows(&h, &addr(ME)).await.value;
    assert!(!partial.complete);
    // Calls already sent to Core finish; nothing new may start.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let calls = h.world.facts_calls.load(Ordering::SeqCst);
    let fetches = h.world.total_fetches();
    assert!(calls < 40, "{calls}");
    assert_eq!(h.core().flows.running(), 0);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.world.facts_calls.load(Ordering::SeqCst), calls);
    assert_eq!(h.world.total_fetches(), fetches);
    let done = complete_flows(&h, &addr(ME)).await.value;
    assert_eq!(done.resolved, 40);
}

#[tokio::test]
async fn address_flows_retry_a_failed_transaction_on_the_next_request() {
    let world = busy(3);
    let txid = world.txid(4, 1);
    let coin = Prevout {
        value: SUBSIDY,
        script_pubkey: script(MINER).to_bytes(),
    };
    world.set_facts(txid, TxFacts::default());
    let h = Harness::start(world, test_config());
    let out = flows(&h, &addr(ME)).await.value;
    assert_sums(&out);
    assert_eq!((out.txs, out.resolved, out.complete), (3, 2, false));
    assert_eq!(out.received, 2 * (SUBSIDY - 1_000));
    h.world.set_facts(
        txid,
        TxFacts {
            raw: None,
            prevouts: Some(vec![coin]),
        },
    );
    let done = complete_flows(&h, &addr(ME)).await.value;
    assert_eq!((done.resolved, done.received), (3, 3 * (SUBSIDY - 1_000)));
}

/// One block holding `n` payments to me, buried deep enough not to be a kept tip block.
fn packed(n: u32) -> Arc<World> {
    let world = World::synthetic(n);
    let payments = (0..n)
        .map(|height| {
            let coin = world.outpoint(height, 0, 0);
            pay(&[coin], &[(&script(ME), SUBSIDY - 1_000)])
        })
        .collect();
    world.push_block(payments);
    for _ in 0..BURIED {
        world.push_block(Vec::new());
    }
    world
}

#[tokio::test]
async fn address_flows_of_cold_confirmed_transactions_cost_one_call_each_and_no_block() {
    let h = Harness::start(packed(10), test_config());
    h.chain.address(&addr(ME)).await.expect("scan");
    let fetches = h.world.total_fetches();
    let out = complete_flows(&h, &addr(ME)).await.value;
    assert_eq!((out.resolved, out.received), (10, 10 * (SUBSIDY - 1_000)));
    assert_eq!(h.world.facts_calls.load(Ordering::SeqCst), 10);
    assert_eq!(h.world.total_fetches(), fetches);
}

#[tokio::test]
async fn address_flows_of_a_cold_coinbase_cost_one_call_and_no_block() {
    let world = World::synthetic(1);
    let coinbase_only = Arc::clone(&world);
    for _ in 0..BURIED {
        world.push_block(Vec::new());
    }
    let h = Harness::start(coinbase_only, test_config());
    h.chain.address(&addr(MINER)).await.expect("scan");
    let fetches = h.world.total_fetches();
    let out = h
        .chain
        .address_flows(&addr(MINER), 1, 60)
        .await
        .expect("one");
    assert_eq!((out.value.resolved, out.value.coinbase), (1, SUBSIDY));
    assert_eq!(h.world.facts_calls.load(Ordering::SeqCst), 1);
    assert_eq!(h.world.total_fetches(), fetches);
}

#[tokio::test]
async fn address_flows_retry_failures_without_holding_up_older_transactions() {
    let world = busy(20);
    // The newest twelve (a whole batch) never get their input values.
    for height in 28..40 {
        world.set_facts(world.txid(height, 1), TxFacts::default());
    }
    *world.facts_delay.lock() = Duration::from_millis(50);
    let mut cfg = slow_config(30);
    cfg.address_budget_ms = 40;
    let h = Harness::start(world, cfg);
    let older = tokio::time::timeout(WAIT, async {
        loop {
            let out = flows(&h, &addr(ME)).await.value;
            assert_sums(&out);
            if out.resolved == 8 {
                return out;
            }
        }
    })
    .await
    .expect("the older transactions are analysed while polls keep arriving");
    assert!(!older.complete);
    assert_eq!(older.received, 8 * (SUBSIDY - 1_000));
}

/// A coinjoin I take part in, a payment to an output without an address and one to myself.
#[tokio::test]
async fn address_flows_account_coinjoins_unnamed_outputs_and_self_payments() {
    let world = World::synthetic(4);
    let coin = |height| world.outpoint(height, 0, 0);
    let fund = |height, to| pay(&[coin(height)], &[(&script(to), SUBSIDY - 1_000)]);
    world.push_block(vec![fund(0, ME), fund(1, ALICE), fund(2, BOB), fund(3, ME)]);
    let out_of = |pos| world.outpoint(4, pos, 0);
    let mixed = |n| (script(n), 1_000_000_000);
    let change = |n: u8| (script(n), SUBSIDY - 1_000 - 1_000_010_000);
    let denominations = [mixed(10), mixed(11), mixed(12)];
    let rest = [change(ME), change(ALICE), change(BOB)];
    let outputs: Vec<_> = denominations
        .iter()
        .chain(&rest)
        .map(|(s, v)| (s, *v))
        .collect();
    let coinjoin = pay(&[out_of(1), out_of(2), out_of(3)], &outputs);
    let unnamed = bitcoin::ScriptBuf::new_op_return([0u8; 4]);
    let burn = pay(
        &[out_of(4)],
        &[(&unnamed, 5_000), (&script(ME), SUBSIDY - 8_000)],
    );
    world.push_block(vec![coinjoin, burn]);
    let to_self = pay(
        &[world.outpoint(5, 2, 1)],
        &[(&script(ME), SUBSIDY - 8_700)],
    );
    world.push_block(vec![to_self]);
    let h = Harness::start(world, test_config());
    let out = complete_flows(&h, &addr(ME)).await.value;
    assert_eq!((out.txs, out.resolved), (5, 5));
    assert_eq!(out.received, 2 * (SUBSIDY - 1_000));
    // The coinjoin's loss and the unnamed output; no counterparty for either.
    assert_eq!(out.unattributed.sent, 1_000_000_000 + 5_000);
    assert_eq!(out.sent, out.unattributed.sent);
    assert_eq!(out.fees, 10_000 + 2_000 + 700);
    assert_eq!(out.counterparties.len(), 1, "only the miner funded me");
    let info = h.chain.address(&addr(ME)).await.expect("info").value;
    let net = out.received - out.sent - out.fees;
    assert_eq!(info.confirmed.balance, i64::try_from(net).expect("fits"));
}
