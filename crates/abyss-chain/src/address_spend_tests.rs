//! How a scan finds the spends of what it funds: from blocks it holds, from a run of blocks when
//! that is cheaper than one index probe per output, else by probes in key order. A scan that
//! stops half way must never save an output whose spend it has not looked for.

use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::api::AddressStats;
use abyss_core::explorer::Explorer;
use abyss_core::hash::spending_prefix;
use abyss_core::script::address_of;
use abyss_core::{OutPoint, ScriptHash, Txid};
use bitcoin::hashes::Hash;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const VALUE: u64 = 1_000;
/// Outputs of each of the two funding blocks.
const PER_BLOCK: u32 = 150;
/// Enough blocks above the spends that reading them costs more than probing.
const QUIET_BLOCKS: u32 = 120;
/// Every third output is spent.
const SPENT_EVERY: usize = 3;
const PROBE_DELAY: Duration = Duration::from_secs(1);
const GRACE: Duration = Duration::from_secs(2);

fn address() -> String {
    address_of(script(7).as_bytes()).expect("address")
}

/// An outpoint that no block of the world creates.
fn fake(n: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    }
}

/// Push a block paying the address `outputs` times; returns the new outpoints.
fn fund(world: &World, coin: u8, outputs: u32) -> Vec<OutPoint> {
    let mine = script(7);
    let tx = pay(&[fake(coin)], &vec![(&mine, VALUE); outputs as usize]);
    let txid = tx.compute_txid();
    world.push_block(vec![tx]);
    (0..outputs).map(|vout| OutPoint { txid, vout }).collect()
}

fn quiet(world: &World, blocks: u32) {
    for _ in 0..blocks {
        world.push_block(Vec::new());
    }
}

/// Two old funding blocks, a block spending a third of their outputs, then quiet ones.
/// Returns the world and the outputs left unspent.
fn old_history() -> (Arc<World>, Vec<OutPoint>) {
    let world = World::synthetic(5);
    let mut outputs = fund(&world, 1, PER_BLOCK);
    outputs.extend(fund(&world, 2, PER_BLOCK));
    let spent: Vec<OutPoint> = outputs.iter().copied().step_by(SPENT_EVERY).collect();
    world.push_block(vec![pay(&spent, &[(&script(8), VALUE)])]);
    quiet(&world, QUIET_BLOCKS);
    outputs.retain(|o| !spent.contains(o));
    (world, outputs)
}

fn config() -> crate::EngineConfig {
    let mut cfg = test_config();
    cfg.address_budget_ms = 100;
    cfg.address_idle_grace_secs = GRACE.as_secs();
    cfg
}

/// Ask until the scan is complete; the confirmed counters.
async fn finished(h: &Harness) -> AddressStats {
    for _ in 0..200 {
        if let Ok(info) = h.chain.address(&address()).await {
            if info.value.scan.complete {
                return info.value.confirmed;
            }
        }
        tokio::time::sleep(PROBE_DELAY).await;
    }
    panic!("the scan never completed");
}

fn assert_two_thirds_unspent(stats: &AddressStats) {
    assert_eq!((stats.funded_count, stats.spent_count), (300, 100));
    assert_eq!(stats.balance, 200 * VALUE as i64);
}

fn stored_outputs(h: &Harness) -> usize {
    let sh = ScriptHash::of(script(7).as_bytes());
    let record = h.store.address_all(&sh).expect("read");
    record.map_or(0, |r| r.outpoints.len())
}

#[tokio::test(start_paused = true)]
async fn a_scan_that_fails_between_funding_and_spends_saves_no_unchecked_output() {
    let (world, _) = old_history();
    let h = Harness::start(Arc::clone(&world), config());
    world.probe_fails.store(true, Ordering::SeqCst);
    let _ = h.chain.address(&address()).await;
    tokio::time::sleep(PROBE_DELAY).await;
    assert_eq!(stored_outputs(&h), 0);

    world.probe_fails.store(false, Ordering::SeqCst);
    assert_two_thirds_unspent(&finished(&h).await);
}

#[tokio::test(start_paused = true)]
async fn leaving_inside_a_batch_stops_at_the_next_chunk_and_reopening_counts_right() {
    let (world, _) = old_history();
    let h = Harness::start(Arc::clone(&world), config());
    *world.probe_delay.lock() = PROBE_DELAY;
    let _ = h.chain.address(&address()).await;
    tokio::time::sleep(PROBE_DELAY * 30).await;
    let asked = world.probes.lock().len();
    assert!((1..=4).contains(&asked), "{asked} chunks");
    assert!(h.core().addr.jobs.lock().is_empty(), "the job has paused");
    assert_eq!(stored_outputs(&h), 0);

    assert_two_thirds_unspent(&finished(&h).await);
}

#[tokio::test(start_paused = true)]
async fn a_reorg_inside_a_batch_writes_nothing() {
    let (world, _) = old_history();
    let h = Harness::start(Arc::clone(&world), config());
    *world.probe_delay.lock() = PROBE_DELAY;
    let _ = h.chain.address(&address()).await;
    let below_tip = h.core().headers.tip().height - 1;
    world.reorg(below_tip, vec![Vec::new(), Vec::new()]);
    h.chain.sync_now().await.expect("reorg");
    tokio::time::sleep(PROBE_DELAY * 30).await;
    assert_eq!(stored_outputs(&h), 0);
    assert_eq!(
        world.probes.lock().len(),
        1,
        "stopped after the chunk in hand"
    );
}

#[tokio::test(start_paused = true)]
async fn thousands_of_outputs_in_the_newest_block_need_no_probe() {
    let world = World::synthetic(5);
    let mine = script(7);
    let funding = pay(&[fake(1)], &vec![(&mine, VALUE); 5_000]);
    let spent: Vec<OutPoint> = (0..10)
        .map(|vout| OutPoint {
            txid: funding.compute_txid(),
            vout,
        })
        .collect();
    world.push_block(vec![funding, pay(&spent, &[(&script(8), VALUE)])]);
    let h = Harness::start(Arc::clone(&world), config());
    let stats = finished(&h).await;
    assert_eq!((stats.funded_count, stats.spent_count), (5_000, 10));
    assert!(world.probes.lock().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_few_old_outputs_are_probed_and_cost_no_extra_block() {
    let world = World::synthetic(5);
    let outputs = fund(&world, 1, 2);
    world.push_block(vec![pay(&outputs[..1], &[(&script(8), VALUE)])]);
    quiet(&world, QUIET_BLOCKS);
    let h = Harness::start(Arc::clone(&world), config());
    let stats = finished(&h).await;
    assert_eq!((stats.funded_count, stats.spent_count), (2, 1));
    assert_eq!(world.probes.lock().len(), 1);
    assert_eq!(
        world.total_fetches(),
        2,
        "the funding and the spending block"
    );
}

#[tokio::test(start_paused = true)]
async fn probes_go_in_key_order_and_each_answer_reaches_its_output() {
    let (world, mut unspent) = old_history();
    let h = Harness::start(Arc::clone(&world), config());
    assert_two_thirds_unspent(&finished(&h).await);
    let asked: Vec<OutPoint> = world.probes.lock().concat();
    assert_eq!(asked.len(), 300);
    assert!(
        asked.is_sorted_by_key(spending_prefix),
        "one way over the disk"
    );
    let utxos = h
        .chain
        .address_utxos(&address())
        .await
        .expect("utxos")
        .value;
    let mut left: Vec<OutPoint> = utxos
        .iter()
        .map(|u| OutPoint {
            txid: u.txid,
            vout: u.vout,
        })
        .collect();
    left.sort_unstable();
    unspent.sort_unstable();
    assert_eq!(left, unspent);
}

#[tokio::test(start_paused = true)]
async fn rows_are_published_before_their_spends_are_looked_up() {
    let (world, _) = old_history();
    let h = Harness::start(Arc::clone(&world), config());
    *world.probe_delay.lock() = PROBE_DELAY;
    let info = h.chain.address(&address()).await.expect("so far").value;
    assert_eq!(info.confirmed.funded_count, 300);
    assert!(!info.scan.complete);
    let phases = h.chain.phase_stats();
    let first_rows = phases.iter().find(|(n, _)| *n == "address.first_rows");
    assert_eq!(first_rows.map(|(_, s)| s.count), Some(1));
}
