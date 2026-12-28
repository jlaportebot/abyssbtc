//! End-to-end behaviour of the engine over the scriptable [`World`] and a real store.

use crate::digest::block_facts;
use crate::feestats::{avg_fee_rate, exact_stats};
use crate::freshness::MEMPOOL_MAX_AGE;
use crate::mempool::MempoolSnapshot;
use crate::mempool_feed::{now_secs, MempoolHub};
use crate::pools::{coinbase_info, PoolTable};
use crate::sources::{ResolvedTx, TxFacts};
use crate::testing::{fixture, pay, script, test_config, Harness, World};
use abyss_core::api::{
    BalanceAt, BalancePoint, BlockAudit, BlockStats, Fees, MempoolInfo, MempoolStats, PhaseStats,
    SearchKind, SpentState, TxPack,
};
use abyss_core::explorer::{AddressStreamEvent, Explorer};
use abyss_core::script::script_of;
use abyss_core::{
    BlockHash, BlockId, ChainEvent, ExplorerError, Fresh, Freshness, Height, OutPoint, ScriptHash,
    Txid,
};
use abyss_store::{BlockRecord, Prevout};
use bitcoin::hashes::Hash;
use bitcoin::ScriptBuf;
use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const GENESIS_ADDR: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
const PIZZA: &str = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d";
pub(crate) const WAIT: Duration = Duration::from_secs(20);

fn fake(n: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    }
}

pub(crate) async fn eventually<F: std::future::Future<Output = bool>>(
    what: &str,
    mut check: impl FnMut() -> F,
) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while tokio::time::Instant::now() < deadline {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

/// Ten empty blocks, then the history of one script (see the comments on each block).
struct AddrWorld {
    world: Arc<World>,
    script: ScriptBuf,
    c: OutPoint,
}

fn address_world() -> AddrWorld {
    let world = World::synthetic(10);
    let s = script_of(GENESIS_ADDR).expect("address");
    let (o1, o2, o3) = (script(1), script(2), script(3));
    world.push_block(vec![pay(&[fake(1)], &[(&s, 5_000), (&o1, 1_000)])]); // 10: funds A
    world.push_block(Vec::new()); // 11
    world.push_block(vec![pay(&[fake(2)], &[(&s, 7_000)])]); // 12: funds B
    world.push_block(Vec::new());
    world.push_block(Vec::new());
    let a = world.outpoint(10, 1, 0);
    world.push_block(vec![pay(&[a], &[(&s, 1_000), (&o2, 3_900)])]); // 15: spends A, funds C (same tx)
    for _ in 16..20 {
        world.push_block(Vec::new());
    }
    let b = world.outpoint(12, 1, 0);
    world.push_block(vec![pay(&[b], &[(&o3, 6_900)])]); // 20: spends B
    for _ in 21..=30 {
        world.push_block(Vec::new());
    }
    let c = world.outpoint(15, 1, 0);
    AddrWorld {
        world,
        script: s,
        c,
    }
}

// ------------------------------------------------------------------ addresses

#[tokio::test]
async fn address_history_balances_and_utxos_match_the_chain() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    let info = h.chain.address(GENESIS_ADDR).await.expect("address").value;
    assert!(info.scan.complete);
    assert_eq!((info.scan.scanned_heights, info.scan.total_heights), (3, 3));
    assert_eq!(info.confirmed.tx_count, 4);
    assert_eq!(
        (info.confirmed.funded_count, info.confirmed.funded_sum),
        (3, 13_000)
    );
    assert_eq!(
        (info.confirmed.spent_count, info.confirmed.spent_sum),
        (2, 12_000)
    );
    assert_eq!(info.confirmed.balance, 1_000);
    assert_eq!(
        (info.first_seen_height, info.last_seen_height),
        (Some(10), Some(20))
    );
    let txs = h
        .chain
        .address_txs(GENESIS_ADDR, None, 50)
        .await
        .expect("txs")
        .value;
    let rows: Vec<(Option<u32>, i64)> = txs.txs.iter().map(|t| (t.height, t.delta)).collect();
    assert_eq!(
        rows,
        vec![
            (Some(20), -7_000),
            (Some(15), -4_000),
            (Some(12), 7_000),
            (Some(10), 5_000)
        ]
    );
    assert_eq!(txs.next_before, None);
    let utxos = h
        .chain
        .address_utxos(GENESIS_ADDR)
        .await
        .expect("utxos")
        .value;
    assert_eq!(utxos.len(), 1);
    assert_eq!(
        (
            utxos[0].txid,
            utxos[0].vout,
            utxos[0].value,
            utxos[0].height
        ),
        (aw.c.txid, 0, 1_000, Some(15))
    );
}

#[tokio::test]
async fn funding_and_spending_in_one_tx_make_one_row() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    let txs = h
        .chain
        .address_txs(GENESIS_ADDR, None, 50)
        .await
        .expect("txs")
        .value;
    let at_15: Vec<_> = txs.txs.iter().filter(|t| t.height == Some(15)).collect();
    assert_eq!(at_15.len(), 1);
    assert_eq!(at_15[0].delta, 1_000 - 5_000);
    assert_eq!(at_15[0].txid, aw.c.txid);
}

#[tokio::test]
async fn false_positive_funding_heights_are_ignored() {
    let aw = address_world();
    aw.world
        .add_false_funding(ScriptHash::of(aw.script.as_bytes()), 3);
    let h = Harness::start(aw.world.clone(), test_config());
    let info = h.chain.address(GENESIS_ADDR).await.expect("address").value;
    assert_eq!(info.confirmed.balance, 1_000);
    assert_eq!(info.scan.total_heights, 4);
    assert!(info.scan.complete);
}

#[tokio::test]
async fn history_pages_never_split_a_height() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    let first = h
        .chain
        .address_txs(GENESIS_ADDR, None, 2)
        .await
        .expect("page")
        .value;
    assert_eq!(first.txs.len(), 2);
    assert_eq!(first.next_before, Some(15));
    let second = h
        .chain
        .address_txs(GENESIS_ADDR, first.next_before, 2)
        .await
        .expect("page")
        .value;
    let heights: Vec<_> = second.txs.iter().map(|t| t.height).collect();
    assert_eq!(heights, vec![Some(12), Some(10)]);
    assert_eq!(second.next_before, None);
}

#[tokio::test]
async fn invalid_addresses_are_bad_requests() {
    let h = Harness::start(World::synthetic(8), test_config());
    for bad in [
        "",
        "not-an-address",
        "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx",
    ] {
        let err = h.chain.address(bad).await.expect_err("invalid");
        assert!(
            matches!(err, ExplorerError::BadRequest(_)),
            "{bad}: {err:?}"
        );
    }
    assert!(h.chain.address_stream("nope").is_err());
}

#[tokio::test]
async fn completed_address_is_served_without_touching_electrs() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    h.chain.address(GENESIS_ADDR).await.expect("first");
    let (lookups, fetches) = (
        aw.world
            .funding_lookups
            .load(std::sync::atomic::Ordering::SeqCst),
        aw.world.total_fetches(),
    );
    h.core().addr.views.invalidate_all();
    let again = h.chain.address(GENESIS_ADDR).await.expect("second").value;
    assert_eq!(again.confirmed.balance, 1_000);
    assert_eq!(
        aw.world
            .funding_lookups
            .load(std::sync::atomic::Ordering::SeqCst),
        lookups
    );
    assert_eq!(aw.world.total_fetches(), fetches);
}

#[tokio::test]
async fn concurrent_requests_share_one_scan() {
    let single = address_world();
    single
        .world
        .block_delay
        .lock()
        .clone_from(&Duration::from_millis(30));
    let h1 = Harness::start(single.world.clone(), test_config());
    h1.chain.address(GENESIS_ADDR).await.expect("single");
    let baseline = single.world.total_fetches();

    let shared = address_world();
    shared
        .world
        .block_delay
        .lock()
        .clone_from(&Duration::from_millis(30));
    let h = Arc::new(Harness::start(shared.world.clone(), test_config()));
    let calls: Vec<_> = (0..6)
        .map(|_| {
            let h = Arc::clone(&h);
            tokio::spawn(async move { h.chain.address(GENESIS_ADDR).await })
        })
        .collect();
    for call in calls {
        let info = call.await.expect("join").expect("address").value;
        assert_eq!(info.confirmed.balance, 1_000);
    }
    assert_eq!(
        shared
            .world
            .funding_lookups
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(shared.world.total_fetches(), baseline);
}

#[tokio::test]
async fn stream_reports_progress_rows_summary_and_done() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    let mut rx = h.chain.address_stream(GENESIS_ADDR).expect("stream");
    let mut events = Vec::new();
    while let Some(event) = tokio::time::timeout(WAIT, rx.recv())
        .await
        .expect("stream stalled")
    {
        let done = event == AddressStreamEvent::Done;
        events.push(event);
        if done {
            break;
        }
    }
    assert!(matches!(
        events.first(),
        Some(AddressStreamEvent::Progress(_))
    ));
    assert_eq!(events.last(), Some(&AddressStreamEvent::Done));
    // A row is sent again when a spend changes it: clients merge by txid.
    let rows: std::collections::HashSet<_> = events
        .iter()
        .filter_map(|e| match e {
            AddressStreamEvent::Txs(rows) => Some(rows),
            _ => None,
        })
        .flatten()
        .map(|row| row.txid)
        .collect();
    assert_eq!(rows.len(), 4);
    let summary = events
        .iter()
        .find_map(|e| {
            if let AddressStreamEvent::Summary(s) = e {
                Some(s)
            } else {
                None
            }
        })
        .expect("summary");
    assert_eq!(summary.confirmed.balance, 1_000);
    assert!(summary.scan.complete);
}

fn busy_world(heights: u8) -> Arc<World> {
    let world = World::synthetic(5);
    let s = script_of(GENESIS_ADDR).expect("address");
    for n in 0..heights {
        world.push_block(vec![pay(&[fake(100 + n)], &[(&s, 1_000)])]);
    }
    world
}

#[tokio::test]
async fn busy_address_returns_partial_within_budget_and_finishes_in_background() {
    let world = busy_world(150);
    *world.block_delay.lock() = Duration::from_millis(4);
    let mut cfg = test_config();
    cfg.address_budget_heights = 20;
    cfg.address_budget_ms = 10_000;
    cfg.heavy_scan_heights = 1_000;
    let h = Harness::start(world.clone(), cfg);
    let partial = h.chain.address(GENESIS_ADDR).await.expect("partial").value;
    assert!(!partial.scan.complete);
    assert!(
        partial.scan.scanned_heights >= 20 && partial.scan.scanned_heights < 150,
        "{:?}",
        partial.scan
    );
    assert_eq!(partial.scan.total_heights, 150);
    assert!(
        partial.first_seen_height.expect("some rows") >= 100,
        "newest heights come first"
    );
    eventually("the background scan", || async {
        h.chain
            .address(GENESIS_ADDR)
            .await
            .expect("poll")
            .value
            .scan
            .complete
    })
    .await;
    let done = h.chain.address(GENESIS_ADDR).await.expect("done").value;
    assert_eq!(
        (done.confirmed.funded_count, done.confirmed.balance),
        (150, 150_000)
    );
}

#[tokio::test]
async fn busy_address_budget_by_time_returns_what_is_ready() {
    let world = busy_world(60);
    *world.block_delay.lock() = Duration::from_millis(40);
    let mut cfg = test_config();
    cfg.address_budget_ms = 150;
    let h = Harness::start(world, cfg);
    let started = std::time::Instant::now();
    let partial = h.chain.address(GENESIS_ADDR).await.expect("partial").value;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!partial.scan.complete);
}

#[tokio::test]
async fn failed_scan_resumes_from_persisted_progress() {
    let world = busy_world(100);
    *world.fail_fetches_after.lock() = Some(40);
    let mut cfg = test_config();
    cfg.address_budget_ms = 20_000;
    let h = Harness::start(world.clone(), cfg);
    let first = h
        .chain
        .address(GENESIS_ADDR)
        .await
        .expect("partial result")
        .value;
    assert!(!first.scan.complete);
    let before = world.total_fetches();
    *world.fail_fetches_after.lock() = None;
    eventually("resumed scan", || async {
        h.chain
            .address(GENESIS_ADDR)
            .await
            .expect("poll")
            .value
            .scan
            .complete
    })
    .await;
    let done = h.chain.address(GENESIS_ADDR).await.expect("done").value;
    assert_eq!(
        (done.confirmed.funded_count, done.confirmed.balance),
        (100, 100_000)
    );
    let second_run = world.total_fetches() - before;
    assert!(second_run < 100, "resume refetched {second_run} blocks");
}

#[tokio::test]
async fn stale_record_is_brought_to_the_tip_by_scanning_the_gap() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    h.chain.address(GENESIS_ADDR).await.expect("first");
    let lookups = aw
        .world
        .funding_lookups
        .load(std::sync::atomic::Ordering::SeqCst);
    let spend_c = aw.world.outpoint(15, 1, 0);
    let s = aw.script.clone();
    aw.world
        .push_block(vec![pay(&[spend_c], &[(&s, 600), (&script(9), 300)])]); // 31
    h.chain.sync_now().await.expect("sync");
    let info = h.chain.address(GENESIS_ADDR).await.expect("updated").value;
    assert_eq!(info.confirmed.balance, 600);
    assert_eq!(info.last_seen_height, Some(31));
    assert_eq!(info.scan.as_of_height, 31);
    assert_eq!(
        aw.world
            .funding_lookups
            .load(std::sync::atomic::Ordering::SeqCst),
        lookups,
        "small gaps need no index"
    );
    let stored = h
        .store
        .address_all(&ScriptHash::of(aw.script.as_bytes()))
        .expect("read")
        .expect("record");
    assert_eq!(stored.scan.as_of_height, 31);
}

/// A request that finds no job may read the store long before it gets to start one, and the job
/// that ran in between has moved the record on. Holding the jobs lock pins the request there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scan_starts_from_the_record_as_it_is_once_the_job_is_registered() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    h.chain.address(GENESIS_ADDR).await.expect("first");
    aw.world.push_block(Vec::new()); // 31: the stored record is now a block behind
    h.chain.sync_now().await.expect("sync");
    let sh = ScriptHash::of(aw.script.as_bytes());
    let stored = h.store.address_scan(&sh).expect("read").expect("record");
    let core = Arc::clone(h.core());
    let jobs = core.addr.jobs.lock();
    let chain = Arc::clone(&h.chain);
    let request = tokio::spawn(async move { chain.address(GENESIS_ADDR).await });
    // The request reads the store and then waits for the lock.
    std::thread::sleep(Duration::from_millis(300));
    let newer = abyss_store::AddressScan {
        as_of_height: 31,
        ..stored
    };
    let outpoint = abyss_store::FundedOutpoint {
        outpoint: fake(200),
        value: 42,
        height: 31,
        spent: None,
    };
    h.store
        .address_append(&sh, newer, &[], &[outpoint])
        .expect("append");
    drop(jobs);
    let info = request.await.expect("join").expect("address").value;
    assert_eq!(info.confirmed.funded_count, 4, "{info:?}");
}

/// A reorg that passes while a scan waits to write (here for the chain gate) must stop the
/// write: the rows are from before it.
#[tokio::test(start_paused = true)]
async fn a_scan_overtaken_by_a_reorg_writes_nothing() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    let target = crate::address::parse_target(GENESIS_ADDR).expect("address");
    let blocks = aw.world.hold_blocks.lock().await;
    let (job, _watch) = h.core().start_or_join(&target, true);
    // A new record is first stored without rows; only then are blocks asked for.
    eventually("the scan asks for its blocks", || async {
        aw.world.total_fetches() > 0
    })
    .await;
    // Held from before the job has any row to write until after the reorg.
    let gate = h.core().chain_write_gate.lock().await;
    drop(blocks);
    let sh = ScriptHash::of(aw.script.as_bytes());
    let rows = || {
        let record = h.store.address_all(&sh).expect("read");
        record.map_or(0, |r| r.entries.len() + r.outpoints.len())
    };
    eventually("the scan has rows to write", || async {
        job.current().run_heights > 0
    })
    .await;
    assert_eq!(rows(), 0, "nothing is written yet");
    h.core().reorg_epoch.fetch_add(1, Ordering::AcqRel);
    drop(gate);
    let mut status = job.status.subscribe();
    let ended = status
        .wait_for(|s| !matches!(s.phase, crate::address::Phase::Running))
        .await
        .expect("job")
        .clone();
    assert!(matches!(ended.phase, crate::address::Phase::Failed(_)));
    assert_eq!(rows(), 0, "rows from before the reorg were written");
}

#[tokio::test]
async fn new_block_refreshes_stored_complete_addresses_in_the_background() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    h.chain.address(GENESIS_ADDR).await.expect("first");
    let s = aw.script.clone();
    aw.world.push_block(vec![pay(&[fake(77)], &[(&s, 123)])]); // 31
    h.chain.sync_now().await.expect("sync");
    let sh = ScriptHash::of(aw.script.as_bytes());
    eventually(
        "follower to append the block to the stored record",
        || async {
            h.store
                .address_scan(&sh)
                .expect("scan")
                .is_some_and(|scan| scan.as_of_height == 31)
        },
    )
    .await;
    let stored = h.store.address_all(&sh).expect("read").expect("record");
    assert_eq!(stored.entries.last().map(|e| e.funded), Some(123));
}

/// Nobody watches the refresh a new block starts, yet it has nothing left to do after the gap:
/// the record must say so, or the next request goes back to the index for nothing.
#[tokio::test]
async fn an_unwatched_refresh_leaves_a_complete_record_complete() {
    let aw = address_world();
    let h = Harness::start(aw.world.clone(), test_config());
    h.chain.address(GENESIS_ADDR).await.expect("first");
    let s = aw.script.clone();
    aw.world.push_block(vec![pay(&[fake(77)], &[(&s, 123)])]); // 31
    h.chain.sync_now().await.expect("sync");
    let sh = ScriptHash::of(aw.script.as_bytes());
    let stored = || h.store.address_scan(&sh).expect("scan").expect("record");
    eventually("the refresh to end", || async {
        stored().as_of_height == 31 && h.core().addr.jobs.lock().is_empty()
    })
    .await;
    let scan = stored();
    assert_eq!(
        (
            scan.complete,
            scan.as_of_height,
            scan.scanned_heights,
            scan.total_heights
        ),
        (true, 31, 4, 4)
    );
}

#[tokio::test]
async fn electrs_not_ready_is_too_busy_for_a_new_address() {
    let aw = address_world();
    aw.world
        .index_ready
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let h = Harness::start(aw.world.clone(), test_config());
    let err = h
        .chain
        .address(GENESIS_ADDR)
        .await
        .expect_err("electrs closed");
    assert!(matches!(err, ExplorerError::TooBusy(_)), "{err:?}");
}

// ------------------------------------------------------------------ transactions

fn pizza_world() -> (Arc<World>, Txid, Vec<OutPoint>) {
    let raw = fixture("block_57043.bin");
    let world = World::from_fixture(57_043, &raw, 2);
    let pizza = Txid::from_str(PIZZA).expect("txid");
    let tx: bitcoin::Block = bitcoin::consensus::deserialize(&raw).expect("block");
    let pizza_tx = tx
        .txdata
        .iter()
        .find(|t| t.compute_txid() == pizza)
        .expect("pizza in block");
    let value_out: u64 = pizza_tx.output.iter().map(|o| o.value.to_sat()).sum();
    let each = (value_out + 99_000_000) / 131;
    let mut prevouts: Vec<Prevout> = (0..131)
        .map(|_| Prevout {
            value: each,
            script_pubkey: script_of("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa")
                .expect("a")
                .to_bytes(),
        })
        .collect();
    prevouts[0].value += value_out + 99_000_000 - each * 131;
    world.set_facts(
        pizza,
        TxFacts {
            raw: None,
            prevouts: Some(prevouts),
        },
    );
    let outs: Vec<OutPoint> = (0..pizza_tx.output.len() as u32)
        .map(|vout| OutPoint { txid: pizza, vout })
        .collect();
    let sink = script(5);
    world.push_block(vec![pay(&outs, &[(&sink, 1)])]); // spends every pizza output, 3 blocks above
    for _ in 0..12 {
        world.push_block(Vec::new());
    }
    (world, pizza, outs)
}

#[tokio::test]
async fn pizza_tx_detail_has_fee_addresses_and_spend_states() {
    let (world, pizza, outs) = pizza_world();
    let h = Harness::start(world.clone(), test_config());
    let fresh = h.chain.tx(pizza).await.expect("tx");
    let tx = fresh.value;
    assert_eq!(tx.inputs.len(), 131);
    assert_eq!(tx.fee, Some(99_000_000));
    assert_eq!(tx.value_in, tx.value_out + 99_000_000);
    assert!(tx
        .inputs
        .iter()
        .all(|i| i.address.as_deref() == Some(GENESIS_ADDR)));
    assert!(tx.outputs.iter().all(|o| o.address.is_some()));
    assert_eq!(tx.status.height, Some(57_043));
    assert_eq!(tx.status.block_hash, Some(world.hash_at(57_043)));
    assert!(tx
        .outputs
        .iter()
        .all(|o| o.spent == SpentState::Spent && o.spent_height == Some(57_046)));
    assert!(
        tx.outputs.iter().all(|o| o.spent_by.is_none()),
        "spenders resolve only through outspends"
    );
    assert_eq!(outs.len(), tx.outputs.len());
    assert_eq!(fresh.freshness, Freshness::Immutable);
}

#[tokio::test]
async fn outspends_resolve_the_spender_and_are_remembered() {
    let (world, pizza, _) = pizza_world();
    let h = Harness::start(world.clone(), test_config());
    let spender = world.txid(57_046, 1);
    let spends = h.chain.tx_outspends(pizza).await.expect("outspends");
    assert!(spends
        .value
        .iter()
        .all(|s| s.spent && s.height == Some(57_046) && s.txid == Some(spender)));
    assert_eq!(spends.value[0].vin, Some(0));
    assert_eq!(spends.freshness, Freshness::Immutable);
    let fetched = world.fetches_of(&world.hash_at(57_046));
    h.core().tx_cache.invalidate_all();
    let detail = h.chain.tx(pizza).await.expect("tx").value;
    assert_eq!(detail.outputs[0].spent_by.map(|s| s.txid), Some(spender));
    h.chain.tx_outspends(pizza).await.expect("again");
    assert_eq!(
        world.fetches_of(&world.hash_at(57_046)),
        fetched,
        "persisted outspends need no block scan"
    );
}

#[tokio::test]
async fn unspent_output_keeps_a_confirmed_tx_mutable() {
    let world = World::synthetic(20);
    let (o1, o2) = (script(1), script(2));
    world.push_block(vec![pay(&[fake(1)], &[(&o1, 900), (&o2, 100)])]); // 20
    for _ in 0..10 {
        world.push_block(Vec::new());
    }
    let txid = world.txid(20, 1);
    world.set_facts(
        txid,
        TxFacts {
            raw: None,
            prevouts: Some(vec![Prevout {
                value: 1_200,
                script_pubkey: script(8).to_bytes(),
            }]),
        },
    );
    let h = Harness::start(world, test_config());
    let fresh = h.chain.tx(txid).await.expect("tx");
    assert_eq!(fresh.value.fee, Some(200));
    assert!(fresh
        .value
        .outputs
        .iter()
        .all(|o| o.spent == SpentState::Unspent));
    assert_eq!(fresh.freshness, Freshness::UntilNextBlock);
}

#[tokio::test]
async fn shallow_confirmation_is_not_immutable() {
    let world = World::synthetic(10);
    world.push_block(vec![pay(&[fake(4)], &[(&script(1), 10)])]);
    let txid = world.txid(10, 1);
    let h = Harness::start(world, test_config());
    assert_eq!(
        h.chain.tx(txid).await.expect("tx").freshness,
        Freshness::UntilNextBlock
    );
    assert_eq!(
        h.chain.tx_raw(txid).await.expect("raw").freshness,
        Freshness::UntilNextBlock
    );
}

#[tokio::test]
async fn unknown_tx_is_not_found_and_raw_bytes_roundtrip() {
    let world = World::synthetic(10);
    world.push_block(vec![pay(&[fake(4)], &[(&script(1), 10)])]);
    let txid = world.txid(10, 1);
    let h = Harness::start(world, test_config());
    let missing = h
        .chain
        .tx(Txid::from_byte_array([0xab; 32]))
        .await
        .expect_err("unknown");
    assert!(matches!(missing, ExplorerError::NotFound(_)), "{missing:?}");
    let raw = h.chain.tx_raw(txid).await.expect("raw").value;
    let parsed = abyss_core::parse_tx(&raw).expect("parses");
    assert_eq!(parsed.txid(), txid);
}

// ------------------------------------------------------------------ blocks

fn recent_world() -> (Arc<World>, abyss_core::BlockHash) {
    let raw = fixture("recent.bin");
    let world = World::from_fixture(977_374, &raw, 12);
    let hash = world.hash_at(977_374);
    let block: bitcoin::Block = bitcoin::consensus::deserialize(&raw).expect("block");
    let resolved = block
        .txdata
        .iter()
        .map(|tx| ResolvedTx {
            txid: tx.compute_txid(),
            fee: (!tx.is_coinbase()).then_some(250),
            prevouts: None,
            prevout_heights: Vec::new(),
        })
        .collect();
    world.set_resolved(hash, resolved);
    (world, hash)
}

#[tokio::test]
async fn block_summary_has_header_facts_stats_and_links() {
    let (world, hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    let fresh = h
        .chain
        .block(BlockId::Height(977_374))
        .await
        .expect("block");
    let b = fresh.value;
    assert_eq!(b.hash, hash);
    assert_eq!(
        (b.tx_count, b.size, b.weight),
        (5_418, 1_589_306, 3_992_786)
    );
    assert_eq!(b.next_hash, Some(world.hash_at(977_375)));
    assert!(b.stats.is_some());
    assert_eq!(b.bits, "17021673");
    // Core's stats are whole-number and not exact: not immutable until resolved.
    assert_eq!(fresh.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
    let by_hash = h
        .chain
        .block(BlockId::Hash(hash))
        .await
        .expect("by hash")
        .value;
    assert_eq!(by_hash, b);
    assert_eq!(world.fetches_of(&hash), 1);
    assert!(matches!(
        h.chain.block(BlockId::Height(1_000_000)).await,
        Err(ExplorerError::NotFound(_))
    ));
}

#[tokio::test]
async fn tip_block_is_not_immutable() {
    let (world, _) = recent_world();
    let (tip, _) = world.tip();
    let h = Harness::start(world, test_config());
    assert_eq!(h.chain.tip().value.height, tip);
    assert_eq!(
        h.chain
            .block(BlockId::Height(tip))
            .await
            .expect("tip block")
            .freshness,
        Freshness::MaxAge(MEMPOOL_MAX_AGE)
    );
}

#[tokio::test]
async fn block_txs_fall_back_to_summaries_then_resolve_once() {
    let (world, hash) = recent_world();
    // The three calls below must all be answered before the resolve they start has finished.
    *world.v3_delay.lock() = Duration::from_secs(2);
    let h = Harness::start(world.clone(), test_config());
    let calls: Vec<_> = (0..3)
        .map(|_| h.chain.block_txs(BlockId::Height(977_374), 0, 100))
        .collect();
    let pages: Vec<_> = futures_join(calls).await;
    for page in &pages {
        let page = page.as_ref().expect("page");
        assert_eq!((page.value.total, page.value.txs.len()), (5_418, 100));
        assert!(page.value.txs[0].coinbase && page.value.txs[1..].iter().all(|t| t.fee.is_none()));
        assert_eq!(page.freshness, Freshness::MaxAge(Duration::from_secs(2)));
    }
    eventually("the v3 resolve", || async {
        h.store
            .block_tx_page(&hash, 0, 1)
            .expect("read")
            .is_some_and(|r| !r.is_empty())
    })
    .await;
    let resolved = h
        .chain
        .block_txs(BlockId::Height(977_374), 54, 100)
        .await
        .expect("last page");
    assert_eq!(resolved.value.txs.len(), 18);
    assert!(resolved.value.txs.iter().all(|t| t.fee == Some(250)));
    assert_eq!(resolved.freshness, Freshness::Immutable);
    assert_eq!(world.v3_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let past_end = h
        .chain
        .block_txs(BlockId::Height(977_374), 55, 100)
        .await
        .expect("empty page");
    assert!(past_end.value.txs.is_empty());
}

/// A caller that saw no transaction list may ask for a resolve just after another one stored it.
#[tokio::test]
async fn a_late_resolve_request_for_a_resolved_block_asks_core_nothing() {
    let (world, hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    let core = h.chain.core();
    core.spawn_resolve(977_374, hash);
    eventually("the first resolve", || async {
        core.resolving.lock().is_empty()
    })
    .await;
    let calls = world.v3_calls.load(std::sync::atomic::Ordering::SeqCst);
    core.spawn_resolve(977_374, hash);
    eventually("the late request", || async {
        core.resolving.lock().is_empty()
    })
    .await;
    assert_eq!(
        world.v3_calls.load(std::sync::atomic::Ordering::SeqCst),
        calls
    );
}

async fn futures_join<T>(calls: Vec<impl std::future::Future<Output = T>>) -> Vec<T> {
    let mut out = Vec::new();
    for call in calls {
        out.push(call.await);
    }
    out
}

#[tokio::test]
async fn resolved_block_serves_its_transactions_from_the_store() {
    let (world, hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    h.chain
        .block_txs(BlockId::Height(977_374), 0, 10)
        .await
        .expect("page");
    eventually("resolve", || async {
        h.store
            .block_tx_page(&hash, 0, 1)
            .expect("read")
            .is_some_and(|r| !r.is_empty())
    })
    .await;
    let txid = world.txid(977_374, 3);
    let before = world.total_fetches();
    let detail = h.chain.tx(txid).await.expect("tx from the store").value;
    assert_eq!(detail.status.height, Some(977_374));
    assert_eq!(
        world.total_fetches(),
        before,
        "a stored tx needs no block fetch"
    );
}

#[tokio::test]
async fn blocks_lists_newest_first_with_stats() {
    let world = World::synthetic(40);
    let h = Harness::start(world.clone(), test_config());
    let list = h.chain.blocks(None, 10).await.expect("blocks");
    let heights: Vec<u32> = list.value.iter().map(|b| b.height).collect();
    assert_eq!(heights, (30..40).rev().collect::<Vec<_>>());
    assert!(list.value.iter().all(|b| b.stats.is_some()));
    // Core-style stats are not exact: lists are never immutable.
    assert_eq!(list.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
    let older = h.chain.blocks(Some(20), 5).await.expect("older");
    assert_eq!(older.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
    assert_eq!(older.value.len(), 5);
    let clamped = h.chain.blocks(Some(1_000), 500).await.expect("clamped");
    assert_eq!(clamped.value.len(), 40);
}

#[tokio::test]
async fn blocks_does_not_wait_for_cold_stats() {
    let world = World::synthetic(30);
    *world.block_delay.lock() = Duration::from_millis(600);
    let mut cfg = test_config();
    cfg.blocks_budget_ms = 100;
    let h = Harness::start(world, cfg);
    let started = std::time::Instant::now();
    let list = h.chain.blocks(None, 10).await.expect("blocks");
    assert!(
        started.elapsed() < Duration::from_millis(450),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        list.value.len(),
        10,
        "every row asked for, from the headers"
    );
    assert!(list.value.iter().any(|b| b.stats.is_none()));
    assert_eq!(list.freshness, Freshness::MaxAge(Duration::ZERO));
    eventually("the background fetches to finish", || async {
        h.chain
            .blocks(None, 10)
            .await
            .is_ok_and(|l| l.value.iter().all(|b| b.stats.is_some()))
    })
    .await;
}

#[tokio::test]
async fn a_slow_tip_keeps_its_row_and_the_others_keep_their_statistics() {
    let world = World::synthetic(30);
    let mut cfg = test_config();
    cfg.blocks_budget_ms = 500;
    let h = Harness::start(Arc::clone(&world), cfg);
    let tip = h.core().headers.hash_at(29).expect("tip");
    *world.slow_stats.lock() = Some((tip, Duration::from_millis(1_500)));
    let list = h.chain.blocks(None, 12).await.expect("blocks").value;
    assert_eq!(list.len(), 12);
    assert_eq!(list.iter().filter(|b| b.stats.is_some()).count(), 11);
    assert_eq!((list[0].height, list[0].stats.is_some()), (29, false));
    eventually("the tip to have been loaded", || async {
        let list = h.chain.blocks(None, 12).await.expect("blocks").value;
        list.len() == 12 && list.iter().all(|b| b.stats.is_some())
    })
    .await;
}

#[tokio::test]
async fn a_block_just_connected_keeps_its_counts_while_its_statistics_load() {
    let world = World::synthetic(30);
    let mut cfg = test_config();
    cfg.blocks_budget_ms = 100;
    let h = Harness::start(Arc::clone(&world), cfg);
    let (_, hash) = world.push_block(Vec::new());
    *world.slow_stats.lock() = Some((hash, Duration::from_secs(2)));
    h.chain.sync_now().await.expect("sync");
    let tip = h
        .chain
        .blocks(None, 1)
        .await
        .expect("blocks")
        .value
        .remove(0);
    assert!(tip.stats.is_none());
    assert_eq!(tip.tx_count, 1);
}

#[tokio::test]
async fn a_block_is_resolved_while_electrs_is_still_indexing_it() {
    let world = World::synthetic(30);
    let h = Harness::start(Arc::clone(&world), test_config());
    *world.index_lag.lock() = Duration::from_secs(5);
    let (_, hash) = world.push_block(Vec::new());
    let connected = std::time::Instant::now();
    h.chain.sync_now().await.expect("sync");
    eventually("the block to be resolved", || async {
        h.store
            .block(&hash)
            .expect("read")
            .is_some_and(|r| r.stats.is_some_and(|s| s.exact))
    })
    .await;
    assert!(
        connected.elapsed() < Duration::from_secs(4),
        "resolved after {:?}",
        connected.elapsed()
    );
    eventually("the wait to be recorded", || async {
        h.chain
            .phase_stats()
            .iter()
            .any(|(name, stats)| *name == "electrs.catch_up" && stats.count == 1)
    })
    .await;
}

#[tokio::test]
async fn a_record_behind_the_tip_is_read_once() {
    let h = Harness::start(World::synthetic(10), test_config());
    h.chain.address(GENESIS_ADDR).await.expect("first");
    h.world.push_block(Vec::new());
    h.chain.sync_now().await.expect("sync");
    let reads = || h.core().faults.record_reads.load(Ordering::SeqCst);
    let before = reads();
    h.chain.address(GENESIS_ADDR).await.expect("behind the tip");
    assert_eq!(reads() - before, 1, "full reads of the record");
}

#[tokio::test]
async fn new_headers_fit_in_the_room_reserved_at_start() {
    let h = Harness::start(World::synthetic(30), test_config());
    let before = h.core().headers.estimated_bytes();
    for _ in 0..40 {
        h.world.push_block(Vec::new());
    }
    h.chain.sync_now().await.expect("sync");
    assert_eq!(h.core().headers.tip_height().0, 69);
    assert_eq!(h.core().headers.estimated_bytes(), before);
}

#[tokio::test]
async fn a_pool_snapshot_is_timed() {
    let world = World::synthetic(10);
    world.add_mempool(pay(&[fake(1)], &[(&script(1), 5)]), 150);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(world, cfg);
    eventually("a timed snapshot holding the transaction", || async {
        let timed = h
            .chain
            .phase_stats()
            .iter()
            .any(|(name, _)| *name == "mempool.snapshot");
        timed && h.core().mempool.snapshot().stats.count == 1
    })
    .await;
}

#[tokio::test]
async fn resolved_block_serves_exact_stats_and_is_immutable() {
    let (world, hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    h.chain
        .block_txs(BlockId::Height(977_374), 0, 100)
        .await
        .expect("page");
    eventually("the resolve to store exact stats", || async {
        h.store
            .block(&hash)
            .expect("read")
            .is_some_and(|r| r.stats.is_some_and(|s| s.exact))
    })
    .await;
    let rec = h.store.block(&hash).expect("read").unwrap();
    assert!(rec.stats.is_some_and(|s| s.exact));
    // The summary cache may still hold the Core-stats entry; poll until the
    // exact stats are served, then the block must be immutable (12 deep).
    eventually("the block query to serve exact stats", || async {
        h.chain
            .block(BlockId::Hash(hash))
            .await
            .expect("block")
            .value
            .stats
            .is_some_and(|s| s.exact)
    })
    .await;
    let fresh = h.chain.block(BlockId::Hash(hash)).await.expect("block");
    assert!(fresh.value.stats.is_some_and(|s| s.exact));
    assert_eq!(fresh.freshness, Freshness::Immutable);
}

#[tokio::test]
async fn pre_resolve_avg_is_exact_from_weights() {
    let (world, _hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    let fresh = h
        .chain
        .block(BlockId::Height(977_374))
        .await
        .expect("block");
    let s = fresh.value.stats.expect("stats");
    assert!(!s.exact);
    assert_eq!(fresh.freshness, Freshness::MaxAge(MEMPOOL_MAX_AGE));
    // Core truncates its rates to whole sat/vB; Abyss' avg comes from the raw block's weights.
    let raw = fixture("recent.bin");
    let block = abyss_core::parse_block(&raw).expect("parses");
    let weight: u64 = block.txs().skip(1).map(|(_, tx)| tx.weight()).sum();
    assert_eq!(s.fee_rate_avg, avg_fee_rate(1_000 + 977_374, weight));
}

#[tokio::test]
async fn upgrade_path_recomputes_stats_from_stored_rows() {
    let (world, hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    let raw = fixture("recent.bin");
    let block = abyss_core::parse_block(&raw).expect("parses");
    let resolved: Vec<_> = block
        .txs()
        .enumerate()
        .map(|(i, (_, tx))| ResolvedTx {
            txid: tx.txid(),
            fee: (!tx.is_coinbase()).then_some(1_000 + i as u64),
            prevouts: None,
            prevout_heights: Vec::new(),
        })
        .collect();
    let rows = crate::digest::tx_rows(&block, Some(&resolved));
    assert!(rows.iter().skip(1).all(|r| r.fee.is_some()));
    let weight = crate::digest::noncoinbase_weight(&block);
    let expected = exact_stats(&rows, 977_374, weight).expect("stats");
    let facts = block_facts(&block);
    let record = BlockRecord {
        height: Height(977_374),
        size: facts.size,
        weight: facts.weight,
        tx_count: facts.tx_count,
        median_time: block.header().time,
        stats: Some(BlockStats {
            exact: false,
            ..expected.clone()
        }),
        pool: facts.pool.clone(),
        coinbase: None,
        weighted_avg: false,
        fine_rates: true,
    };
    h.store
        .put_block_bundle(&hash, &record, &rows, &[])
        .expect("bundle");

    let fresh = h.chain.block(BlockId::Hash(hash)).await.expect("block");
    let s = fresh.value.stats.expect("stats");
    assert!(s.exact);
    assert_eq!(s, expected);
    let stored = h.store.block(&hash).expect("read").unwrap();
    assert_eq!(stored.stats, Some(expected));
    // The tx list survives the record rewrite.
    assert_eq!(h.store.block_tx_list(&hash).expect("read").unwrap(), rows);
}

// A stored block's pool is re-identified with the built-in table when the
// record kept its coinbase data; otherwise the name stored with the record wins.
#[tokio::test]
async fn stored_block_pool_is_reidentified() {
    let (world, hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    let raw = fixture("recent.bin");
    let block = abyss_core::parse_block(&raw).expect("parses");
    let coinbase = block.tx(0).map(|cb| coinbase_info(&cb)).expect("coinbase");
    let foundry = PoolTable::builtin()
        .identify(&coinbase)
        .expect("fixture identifies as Foundry USA")
        .name
        .clone();
    assert_eq!(foundry, "Foundry USA");

    let record = BlockRecord {
        height: Height(977_374),
        size: 1_589_306,
        weight: 3_992_786,
        tx_count: 5_418,
        median_time: block.header().time,
        stats: None,
        pool: Some("Old Name".into()),
        coinbase: Some(coinbase),
        weighted_avg: false,
        fine_rates: true,
    };
    h.store
        .put_block_bundle(&hash, &record, &[], &[])
        .expect("bundle stored");
    let summary = h
        .chain
        .block(BlockId::Hash(hash))
        .await
        .expect("block served");
    assert_eq!(summary.value.pool.as_deref(), Some(foundry.as_str()));

    let stale = BlockRecord {
        coinbase: None,
        pool: Some("Legacy".into()),
        ..record
    };
    h.core().block_info.invalidate(&hash).await;
    h.store
        .put_block_bundle(&hash, &stale, &[], &[])
        .expect("bundle stored");
    let summary = h
        .chain
        .block(BlockId::Hash(hash))
        .await
        .expect("block served");
    assert_eq!(summary.value.pool.as_deref(), Some("Legacy"));
}

// ------------------------------------------------------------------ follower

#[tokio::test]
async fn follower_connects_new_blocks_and_emits_events() {
    let world = World::synthetic(20);
    let h = Harness::start(world.clone(), test_config());
    let mut events = h.chain.subscribe();
    let coin = world.outpoint(1, 0, 0);
    let (height, hash) = world.push_block(vec![pay(&[coin], &[(&script(1), 10)])]);
    h.chain.sync_now().await.expect("sync");
    assert_eq!(h.chain.tip().value.hash, hash);
    let ChainEvent::Block { summary, digest } = events.recv().await.expect("event") else {
        panic!("expected a block event")
    };
    assert_eq!((summary.height, summary.hash), (height, hash));
    assert!(digest.txids.contains(&world.txid(height, 1)));
    assert!(digest.spent.contains(&coin), "the block's inputs");
    assert!(digest
        .scripts
        .contains(&ScriptHash::of(script(1).as_bytes())));
    assert_eq!(
        h.store.tip().expect("tip").map(|t| (t.height.0, t.hash)),
        Some((height, hash))
    );
    assert!(h
        .store
        .header(abyss_core::Height(height))
        .expect("header")
        .is_some());
    eventually("post-connect stats and tx list", || async {
        h.store
            .block_tx_page(&hash, 0, 1)
            .expect("read")
            .is_some_and(|r| !r.is_empty())
    })
    .await;
    assert!(world.stats_calls.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

#[tokio::test]
async fn follower_catches_up_over_several_blocks_and_ignores_repeats() {
    let world = World::synthetic(20);
    let h = Harness::start(world.clone(), test_config());
    for _ in 0..5 {
        world.push_block(Vec::new());
    }
    h.chain.sync_now().await.expect("sync");
    h.chain.sync_now().await.expect("sync again");
    assert_eq!(h.chain.tip().value.height, 24);
}

#[tokio::test]
async fn overlapping_syncs_connect_each_block_once() {
    let world = World::synthetic(20);
    let h = Harness::start(world.clone(), test_config());
    for _ in 0..8 {
        world.push_block(Vec::new());
    }
    let (a, b, c) = tokio::join!(h.chain.sync_now(), h.chain.sync_now(), h.chain.sync_now());
    a.expect("first sync");
    b.expect("second sync");
    c.expect("third sync");
    assert_eq!(h.chain.tip().value.height, 27);
    assert_eq!(h.store.tip().expect("tip").map(|t| t.height.0), Some(27));
}

#[tokio::test]
async fn reorg_rolls_back_store_and_caches_and_connects_the_new_branch() {
    let world = World::synthetic(20);
    let h = Harness::start(world.clone(), test_config());
    world.push_block(Vec::new()); // 20
    world.push_block(vec![pay(&[fake(8)], &[(&script(1), 10)])]); // 21
    h.chain.sync_now().await.expect("sync");
    let doomed = world.txid(21, 1);
    h.chain.tx(doomed).await.expect("tx before the reorg");
    let old_tip = h.chain.tip().value.hash;
    let mut events = h.chain.subscribe();
    world.reorg(19, vec![Vec::new(), Vec::new(), Vec::new()]);
    h.chain.sync_now().await.expect("sync after reorg");
    let (new_height, new_hash) = world.tip();
    assert_eq!(
        (h.chain.tip().value.height, h.chain.tip().value.hash),
        (new_height, new_hash)
    );
    assert_ne!(new_hash, old_tip);
    let ChainEvent::Reorg { fork_height } = events.recv().await.expect("event") else {
        panic!("expected a reorg first")
    };
    assert_eq!(fork_height, 19);
    assert!(matches!(events.recv().await, Ok(ChainEvent::Block { .. })));
    assert!(matches!(
        h.chain.tx(doomed).await,
        Err(ExplorerError::NotFound(_))
    ));
    assert_eq!(h.store.tip().expect("tip").map(|t| t.hash), Some(new_hash));
    assert_eq!(h.core().headers.hash_at(21), Some(world.hash_at(21)));
}

// ------------------------------------------------------------------ search

#[tokio::test]
async fn search_classifies_queries() {
    let world = World::synthetic(10);
    world.push_block(vec![pay(&[fake(4)], &[(&script(1), 10)])]);
    let txid = world.txid(10, 1);
    let h = Harness::start(world.clone(), test_config());
    let kind = |q: &'static str| {
        let chain = Arc::clone(&h.chain);
        async move { chain.search(q).await.expect("search").value }
    };
    let by_height = kind("5").await;
    assert_eq!(
        (by_height.kind, by_height.id),
        (SearchKind::Block, Some(world.hash_at(5).to_string()))
    );
    assert_eq!(kind("99999").await.kind, SearchKind::None);
    let block_hash: &'static str = Box::leak(world.hash_at(7).to_string().into_boxed_str());
    assert_eq!(kind(block_hash).await.kind, SearchKind::Block);
    let tx_hex: &'static str = Box::leak(txid.to_string().into_boxed_str());
    let tx = kind(tx_hex).await;
    assert_eq!((tx.kind, tx.id), (SearchKind::Tx, Some(txid.to_string())));
    assert_eq!(
        kind("00000000000000000000000000000000000000000000000000000000000000aa")
            .await
            .kind,
        SearchKind::None
    );
    assert_eq!(kind(GENESIS_ADDR).await.kind, SearchKind::Address);
    assert_eq!(kind("hello world").await.kind, SearchKind::None);
    assert_eq!(kind("   ").await.kind, SearchKind::None);
}

// ------------------------------------------------------------------ mempool

fn mempool_world() -> (AddrWorld, Txid) {
    let aw = address_world();
    let s = aw.script.clone();
    let txid = aw
        .world
        .add_mempool(pay(&[aw.c], &[(&s, 400), (&script(6), 450)]), 150);
    (aw, txid)
}

async fn mempool_harness() -> (Harness, AddrWorld, Txid) {
    let (aw, txid) = mempool_world();
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(aw.world.clone(), cfg);
    eventually("mempool bootstrap", || async {
        h.core().mempool.contains(&txid)
    })
    .await;
    (h, aw, txid)
}

#[tokio::test]
async fn mempool_tx_is_served_with_short_lifetime_and_fee() {
    let (h, _aw, txid) = mempool_harness().await;
    let fresh = h.chain.tx(txid).await.expect("mempool tx");
    assert!(!fresh.value.status.confirmed);
    assert_eq!(fresh.value.fee, Some(150));
    assert_eq!(fresh.value.status.replaceable, Some(true));
    assert_eq!(fresh.freshness, Freshness::MaxAge(Duration::from_secs(2)));
}

#[tokio::test]
async fn the_pool_transactions_of_an_address_are_fetched_side_by_side() {
    let aw = address_world();
    let ids: Vec<Txid> = (40..52)
        .map(|n| {
            let tx = pay(&[fake(n)], &[(&aw.script, 500)]);
            aw.world.add_mempool(tx, 150)
        })
        .collect();
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(aw.world.clone(), cfg);
    eventually("the pool holds them", || async {
        ids.iter().all(|id| h.core().mempool.contains(id))
    })
    .await;
    aw.world.raw_tx_peak.store(0, Ordering::SeqCst);
    let txs = h
        .chain
        .address_txs(GENESIS_ADDR, None, 100)
        .await
        .expect("history");
    let listed: Vec<Txid> = txs.value.txs.iter().map(|t| t.txid).collect();
    assert!(ids.iter().all(|id| listed.contains(id)), "{listed:?}");
    let peak = aw.world.raw_tx_peak.load(Ordering::SeqCst);
    assert!(
        (2..=4).contains(&peak),
        "{peak} raw transactions were fetched at once"
    );
}

#[tokio::test]
async fn an_address_watch_keeps_outputs_the_pool_is_spending() {
    let (h, aw, txid) = mempool_harness().await;
    let known = h.chain.address_watch(GENESIS_ADDR).await.expect("watch");
    assert!(known.outpoints.contains(&aw.c), "spent by a pool tx only");
    let change = OutPoint { txid, vout: 0 };
    assert!(known.outpoints.contains(&change), "{known:?}");
    assert_eq!(known.pool_txids, [txid]);
}

#[tokio::test]
async fn a_replaced_pool_transaction_is_announced_as_gone() {
    let world = World::synthetic(20);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(world.clone(), cfg);
    let mut events = h.chain.subscribe();
    let mut ids = Vec::new();
    for (out, fee) in [(700, 300), (600, 400)] {
        let tx = pay(&[fake(9)], &[(&script(3), out)]);
        let raw = bitcoin::consensus::serialize(&tx);
        ids.push(world.add_mempool(tx, fee));
        h.core()
            .insert_live(world.as_ref(), ids[ids.len() - 1], &raw)
            .await;
    }
    let gone = tokio::time::timeout(WAIT, async {
        loop {
            if let Ok(ChainEvent::MempoolGone { txids }) = events.recv().await {
                break txids;
            }
        }
    })
    .await
    .expect("event");
    assert_eq!(gone.as_slice(), &ids[..1]);
}

#[tokio::test]
async fn mempool_activity_shows_in_address_views() {
    let (h, aw, txid) = mempool_harness().await;
    let info = h.chain.address(GENESIS_ADDR).await.expect("address").value;
    assert_eq!(info.mempool.tx_count, 1);
    assert_eq!(
        (
            info.mempool.funded_sum,
            info.mempool.spent_sum,
            info.mempool.balance
        ),
        (400, 1_000, -600)
    );
    let txs = h
        .chain
        .address_txs(GENESIS_ADDR, None, 10)
        .await
        .expect("txs")
        .value;
    assert_eq!(
        (txs.txs[0].txid, txs.txs[0].height, txs.txs[0].delta),
        (txid, None, -600)
    );
    let utxos = h
        .chain
        .address_utxos(GENESIS_ADDR)
        .await
        .expect("utxos")
        .value;
    assert_eq!(
        utxos.len(),
        1,
        "C is spent in the mempool; the mempool output replaces it"
    );
    assert_eq!(
        (utxos[0].txid, utxos[0].height, utxos[0].value),
        (txid, None, 400)
    );
    let spends = h
        .chain
        .tx_outspends(aw.c.txid)
        .await
        .expect("outspends")
        .value;
    assert_eq!(
        (spends[0].spent, spends[0].txid, spends[0].height),
        (true, Some(txid), None)
    );
}

#[tokio::test]
async fn mempool_views_publish_after_the_snapshot_tick() {
    let (h, _aw, _txid) = mempool_harness().await;
    eventually("the mempool snapshot", || async {
        h.chain.mempool().value.count == 1
    })
    .await;
    assert_eq!(h.chain.mempool_recent(10).value.len(), 1);
    assert_eq!(h.chain.fees().value.minimum, 0.1, "the node gave no floor");
}

#[tokio::test]
async fn confirmed_block_removes_transactions_from_the_pool() {
    let (h, aw, txid) = mempool_harness().await;
    let s = aw.script.clone();
    let tx = pay(&[aw.c], &[(&s, 400), (&script(6), 450)]);
    assert_eq!(tx.compute_txid(), txid);
    aw.world.remove_mempool(&txid);
    aw.world.push_block(vec![tx]);
    h.chain.sync_now().await.expect("sync");
    assert!(!h.core().mempool.contains(&txid));
    assert_eq!(
        h.chain
            .tx(txid)
            .await
            .expect("now confirmed")
            .value
            .status
            .height,
        Some(31)
    );
}

#[tokio::test]
async fn announced_transactions_are_added_and_announced() {
    let world = World::synthetic(12);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(world.clone(), cfg);
    let mut events = h.chain.subscribe();
    let tx = pay(&[fake(9)], &[(&script(3), 700)]);
    let raw = bitcoin::consensus::serialize(&tx);
    let txid = world.add_mempool(tx, 300);
    h.core().insert_live(world.as_ref(), txid, &raw).await;
    assert!(h.core().mempool.contains(&txid));
    let event = tokio::time::timeout(WAIT, async {
        loop {
            if let Ok(ChainEvent::MempoolTx {
                txid: seen,
                outputs,
                ..
            }) = events.recv().await
            {
                break (seen, outputs);
            }
        }
    })
    .await
    .expect("event");
    assert_eq!(event.0, txid);
    assert!(event.1.contains(&ScriptHash::of(script(3).as_bytes())));
}

// ------------------------------------------------------------------ health

#[tokio::test]
async fn health_reports_each_component() {
    let h = Harness::start(World::synthetic(12), test_config());
    let health = h.chain.health().await;
    assert!(health.rpc.ok && health.electrs_db.ok);
    assert_eq!(health.electrs_db.height, Some(11));
    assert!(!health.p2p.ok);
    assert_eq!(health.version, env!("CARGO_PKG_VERSION"));
}

// ------------------------------------------------------------------ block tx packs

/// A resolved block's pack matches its `block_txs` rows in order, with each
/// row's own fee rate; coinbase rows rate `0.0`. A block 6 deep is immutable.
#[tokio::test]
async fn block_tx_pack_matches_block_txs_rows() {
    let (world, hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    let err = h
        .chain
        .block_tx_pack(BlockId::Height(977_374))
        .await
        .expect_err("cold block");
    assert!(matches!(err, ExplorerError::Pending(_)));
    eventually("the resolve to store the tx list", || async {
        h.store
            .block_tx_page(&hash, 0, 1)
            .expect("read")
            .is_some_and(|r| !r.is_empty())
    })
    .await;
    let fresh = h
        .chain
        .block_tx_pack(BlockId::Height(977_374))
        .await
        .expect("pack");
    assert_eq!(fresh.freshness, Freshness::Immutable);
    let pack = fresh.value;
    assert_eq!(pack.txids.len(), 5_418);
    assert!(!pack.effective_rates);
    let mut rows = Vec::new();
    let mut page = 0;
    loop {
        let fresh = h
            .chain
            .block_txs(BlockId::Height(977_374), page, 100)
            .await
            .expect("page");
        if fresh.value.txs.is_empty() {
            break;
        }
        rows.extend(fresh.value.txs);
        page += 1;
    }
    assert_eq!(rows.len(), 5_418);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(pack.txids[i], row.txid, "txid {i}");
        assert_eq!(pack.vsizes[i], row.vsize, "vsize {i}");
        let want = row
            .fee
            .map(|fee| fee as f32 / row.vsize as f32)
            .unwrap_or(0.0);
        assert_eq!(
            pack.fee_rates[i], want,
            "rate {i}: {} vs {want}",
            pack.fee_rates[i]
        );
    }
    assert_eq!(pack.fee_rates[0], 0.0, "coinbase row rates zero");
}

/// A cold block returns `Pending` and starts exactly one resolve, even when
/// asked twice while it resolves.
#[tokio::test]
async fn block_tx_pack_unresolved_starts_one_resolve() {
    let world = World::synthetic(8);
    let (height, _hash) =
        world.push_block(vec![pay(&[world.outpoint(0, 0, 0)], &[(&script(2), 500)])]);
    let h = Harness::start(world.clone(), test_config());
    let calls: Vec<_> = (0..2)
        .map(|_| h.chain.block_tx_pack(BlockId::Height(height)))
        .collect();
    let results = futures_join(calls).await;
    for result in results {
        let err = result.expect_err("cold block");
        assert!(matches!(err, ExplorerError::Pending(_)), "{err:?}");
    }
    eventually("the block resolve to start exactly once", || async {
        world.rest.calls.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(
        world.rest.calls.load(Ordering::SeqCst),
        1,
        "exactly one resolve of the block"
    );
    assert_eq!(world.v3_calls.load(Ordering::SeqCst), 0);
}

/// Once the resolve has stored the tx list, the pack is served; the tip block
/// is not immutable.
#[tokio::test]
async fn block_tx_pack_served_after_resolve() {
    let world = World::synthetic(8);
    let (height, hash) =
        world.push_block(vec![pay(&[world.outpoint(0, 0, 0)], &[(&script(2), 500)])]);
    *world.v3_delay.lock() = Duration::from_millis(50);
    let h = Harness::start(world.clone(), test_config());
    let err = h
        .chain
        .block_tx_pack(BlockId::Height(height))
        .await
        .expect_err("cold");
    assert!(matches!(err, ExplorerError::Pending(_)));
    eventually("the resolve to store the tx list", || async {
        h.store
            .block_tx_page(&hash, 0, 1)
            .expect("read")
            .is_some_and(|r| !r.is_empty())
    })
    .await;
    let fresh = h
        .chain
        .block_tx_pack(BlockId::Height(height))
        .await
        .expect("pack");
    assert_eq!(fresh.freshness, Freshness::UntilNextBlock);
    let pack = fresh.value;
    assert_eq!(pack.txids.len(), 2);
    assert_eq!(pack.fee_rates[0], 0.0, "coinbase row rates zero");
    assert!(pack.fee_rates[1] > 0.0, "paid row rates positive");
    assert_eq!(pack.txids[1], world.txid(height, 1));
}

/// A block 6 deep serves its pack as `immutable`.
#[tokio::test]
async fn block_tx_pack_deep_block_is_immutable() {
    let (world, hash) = recent_world();
    let h = Harness::start(world.clone(), test_config());
    let err = h
        .chain
        .block_tx_pack(BlockId::Height(977_374))
        .await
        .expect_err("cold block");
    assert!(matches!(err, ExplorerError::Pending(_)));
    eventually("the resolve to store the tx list", || async {
        h.store
            .block_tx_page(&hash, 0, 1)
            .expect("read")
            .is_some_and(|r| !r.is_empty())
    })
    .await;
    let fresh = h
        .chain
        .block_tx_pack(BlockId::Height(977_374))
        .await
        .expect("pack");
    assert_eq!(fresh.freshness, Freshness::Immutable);
}

// ------------------------------------------------------------------ stats index and backfill

#[tokio::test]
async fn stats_index_startup_fills_from_stored_records() {
    let world = World::synthetic(10);
    let h = Harness::start(world.clone(), test_config());
    for height in 0..10 {
        let hash = world.hash_at(height);
        let record = BlockRecord {
            height: Height(height),
            size: 1_000_000 + 100 * height,
            weight: 3_990_000,
            tx_count: 10,
            median_time: 1_700_000_000 + height * 600,
            stats: Some(BlockStats {
                fees: 5_000 + 100 * height as u64,
                subsidy: 312_500_000,
                fee_rate_avg: 1.25,
                fee_rate_percentiles: [0.5, 1.0, 1.5, 2.0, 3.0],
                fee_rate_min: 0.5,
                fee_rate_max: 3.0,
                total_out: 0,
                inputs: 0,
                outputs: 0,
                exact: true,
            }),
            pool: Some("Miner A".to_owned()),
            coinbase: None,
            weighted_avg: true,
            fine_rates: true,
        };
        h.store
            .put_block_bundle(&hash, &record, &[], &[])
            .expect("store record");
    }
    // The start-up fill ran once on an empty store at construction; re-run it now.
    h.core().fill_stats_index_from_store().await;
    let series = h
        .chain
        .block_stats_series(0, 20)
        .await
        .expect("series")
        .value;
    assert_eq!(series.height, (0..10).collect::<Vec<_>>());
    assert_eq!(
        series.fees,
        (0..10).map(|h| 5_000 + 100 * h).collect::<Vec<_>>()
    );
    assert!(series.exact.iter().all(|&e| e));
    assert_eq!(series.pool, vec![0; 10]);
    assert_eq!(series.pools, vec!["Miner A"]);
}

#[tokio::test]
async fn newly_connected_block_appears_in_series() {
    let world = World::synthetic(5);
    let h = Harness::start(world.clone(), test_config());
    // The index behaviour under test does not involve electrs catch-up; disable
    // the wait so post-connect block stats are applied without delay.
    world.index_ready.store(false, Ordering::SeqCst);
    for _ in 5..10 {
        world.push_block(Vec::new());
    }
    h.chain.sync_now().await.expect("sync");
    eventually("the new blocks enter the stats series", || async {
        h.chain
            .block_stats_series(0, 30)
            .await
            .expect("series")
            .value
            .height
            .contains(&9)
    })
    .await;
    let series = h
        .chain
        .block_stats_series(0, 30)
        .await
        .expect("series")
        .value;
    assert_eq!(series.height, (5..10).collect::<Vec<_>>());
}

#[tokio::test]
async fn reorg_drops_heights_above_fork_from_series() {
    let world = World::synthetic(20);
    let h = Harness::start(world.clone(), test_config());
    // The index behaviour under test does not involve electrs catch-up; disable
    // the wait so post-connect block stats are applied without delay.
    world.index_ready.store(false, Ordering::SeqCst);
    for _ in 20..25 {
        world.push_block(Vec::new());
    }
    h.chain.sync_now().await.expect("sync");
    eventually("heights 20..24 enter the series", || async {
        let series = h
            .chain
            .block_stats_series(0, 30)
            .await
            .expect("series")
            .value;
        series.height == (20..=24).collect::<Vec<_>>()
    })
    .await;
    world.reorg(19, vec![Vec::new(), Vec::new(), Vec::new()]);
    h.chain.sync_now().await.expect("sync after reorg");
    eventually("the reorg drops heights above the fork", || async {
        let series = h
            .chain
            .block_stats_series(0, 30)
            .await
            .expect("series")
            .value;
        series.height == (20..=22).collect::<Vec<_>>()
    })
    .await;
    let series = h
        .chain
        .block_stats_series(0, 30)
        .await
        .expect("series")
        .value;
    assert_eq!(series.height.last(), Some(&22));
    assert!(!series.height.contains(&23));
    assert!(!series.height.contains(&24));
}

#[tokio::test]
async fn backfill_fetches_missing_heights_in_window_once() {
    let world = World::synthetic(10);
    let mut cfg = test_config();
    cfg.stats_backfill_blocks = 10;
    cfg.stats_backfill_interval_ms = 5;
    let h = Harness::start(world.clone(), cfg);
    // The backfill walks heights 9..0; none are in the index, so it fetches
    // each exactly once and then stops (no tip changes, no retries).
    eventually("the backfill fetches every missing height", || async {
        world.stats_calls.load(std::sync::atomic::Ordering::SeqCst) >= 10
    })
    .await;
    assert_eq!(
        world.stats_calls.load(std::sync::atomic::Ordering::SeqCst),
        10,
        "the backfill must call block_stats once per missing height"
    );
    // After the window is walked the index covers every height (the last block is indexed just
    // after its stats call).
    eventually("the index covers every height", || async {
        let series = h.chain.block_stats_series(0, 30).await.expect("series");
        series.value.height == (0..10).collect::<Vec<_>>()
    })
    .await;
}

#[tokio::test]
async fn stats_backfill_blocks_zero_disables_backfill() {
    let world = World::synthetic(10);
    let mut cfg = test_config();
    cfg.stats_backfill_blocks = 0;
    cfg.stats_backfill_interval_ms = 5;
    let h = Harness::start(world.clone(), cfg);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        world.stats_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "stats_backfill_blocks = 0 disables the backfill"
    );
    let _ = h;
}

// ------------------------------------------------------------------ phases

mod phases {
    use super::*;

    fn snapshot(h: &Harness) -> BTreeMap<&'static str, PhaseStats> {
        h.core().phases.snapshot().into_iter().collect()
    }

    #[tokio::test]
    async fn phases_block_resolve_records_all_phases() {
        let h = Harness::start(World::synthetic(1), test_config());
        let (_, hash) = h.world.tip();
        let before = snapshot(&h);
        h.core()
            .resolve_block(0, hash)
            .await
            .expect("resolve genesis");
        let after = snapshot(&h);
        for phase in [
            "block.resolve",
            "block.resolve.rest",
            "block.resolve.build",
            "block.resolve.persist",
        ] {
            assert_eq!(
                after[phase].count,
                before[phase].count + 1,
                "{phase} must be recorded exactly once"
            );
        }
    }

    #[tokio::test]
    async fn phases_tx_cold_records_tx_resolve_and_tx_rpc_warm_records_nothing() {
        let (h, _aw, txid) = mempool_harness().await;
        let before = snapshot(&h);
        h.core()
            .resolve_tx(&txid)
            .await
            .expect("resolve mempool tx cold");
        let after_cold = snapshot(&h);
        assert_eq!(
            after_cold["tx.resolve"].count,
            before["tx.resolve"].count + 1,
            "cold tx resolve must record tx.resolve"
        );
        assert_eq!(
            after_cold["tx.rpc"].count,
            before["tx.rpc"].count + 1,
            "cold tx resolve must record tx.rpc once"
        );
        h.core()
            .resolve_tx(&txid)
            .await
            .expect("resolve mempool tx warm");
        let after_warm = snapshot(&h);
        assert_eq!(
            after_warm["tx.resolve"].count, after_cold["tx.resolve"].count,
            "warm tx resolve must not record tx.resolve again"
        );
        assert_eq!(
            after_warm["tx.rpc"].count, after_cold["tx.rpc"].count,
            "warm tx resolve must not record tx.rpc again"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn phases_resolve_block_overlaps_v3_with_raw_fetch() {
        let h = Harness::start(World::synthetic(1), test_config());
        let (_, hash) = h.world.tip();
        h.world.rest.off.store(true, Ordering::SeqCst);
        *h.world.v3_delay.lock() = Duration::from_millis(200);
        let core = Arc::clone(h.core());
        let handle = tokio::spawn(async move { core.resolve_block(0, hash).await });
        // Wait for the raw-block fetch to START while the v3 call (200 ms on the paused
        // clock) is still pending.
        for _ in 0..200 {
            tokio::task::yield_now().await;
            if h.world.raw_started_seq.load(Ordering::SeqCst) > 0 {
                break;
            }
        }
        assert!(
            h.world.raw_started_seq.load(Ordering::SeqCst) > 0,
            "raw-block fetch must start while v3 is still pending"
        );
        // The v3 call must not have finished while the clock is paused.
        assert_eq!(
            h.world.v3_finished_seq.load(Ordering::SeqCst),
            0,
            "v3 must not finish while the clock is paused"
        );
        tokio::time::advance(Duration::from_millis(201)).await;
        handle
            .await
            .expect("resolve block task joined")
            .expect("resolve block succeeded");
        assert!(
            h.world.raw_started_seq.load(Ordering::SeqCst)
                < h.world.v3_finished_seq.load(Ordering::SeqCst),
            "raw-block fetch ({}) must start before v3 finishes ({})",
            h.world.raw_started_seq.load(Ordering::SeqCst),
            h.world.v3_finished_seq.load(Ordering::SeqCst),
        );
    }
}

// ------------------------------------------------------------------ block audit

async fn wait_for_snapshot(h: &Harness) {
    eventually("mempool snapshot has a pack", || async {
        !h.core().mempool.snapshot().packs.is_empty()
    })
    .await;
}

/// Wait until the background persist task has stored the block's audit.
async fn wait_for_audit(h: &Harness, hash: &BlockHash) -> BlockAudit {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(Some(audit)) = h.store.block_audit(hash) {
            return audit;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("block audit for {hash} was not persisted");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn block_audit_records_matched_missing_and_unseen() {
    let world = World::synthetic(10);
    let s = script(1);
    world.add_mempool(pay(&[fake(1)], &[(&s, 500)]), 150);
    let txid_b = world.add_mempool(pay(&[fake(2)], &[(&s, 700)]), 300);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(world.clone(), cfg);
    wait_for_snapshot(&h).await;
    let tx_c = pay(&[fake(9)], &[(&s, 900)]);
    let (height, hash) = world.push_block(vec![tx_c, pay(&[fake(1)], &[(&s, 500)])]);
    h.chain.sync_now().await.expect("sync");
    let audit = wait_for_audit(&h, &hash).await;
    assert_eq!(audit.height, height);
    assert_eq!(audit.hash, hash);
    assert_eq!(audit.mined_txs, 2);
    assert_eq!(audit.matched_txs, 1);
    assert_eq!(audit.not_projected, vec![1]);
    assert_eq!(audit.unseen, vec![1]);
    assert_eq!(audit.missing_count, 1);
    assert_eq!(audit.missing.len(), 1);
    assert_eq!(audit.missing[0].txid, txid_b);
    assert!(audit.match_rate > 0.0);
    assert!(audit.match_rate <= 100.0);
    let stored = h
        .store
        .block_audit(&hash)
        .expect("read stored audit")
        .expect("audit persisted");
    assert_eq!(stored.matched_txs, 1);
    assert_eq!(stored.missing_count, 1);
    assert_eq!(stored.not_projected, vec![1]);
    assert_audit_identities(&stored);
    let matched_vsize = stored.projected_vsize - u64::from(stored.missing[0].vsize);
    let rate = matched_vsize as f64 / stored.projected_vsize as f64 * 100.0;
    assert!((stored.match_rate - rate).abs() < 1e-9);
}

/// The identities every audit satisfies (`docs/API.md`, "Block audit").
fn assert_audit_identities(audit: &BlockAudit) {
    assert_eq!(audit.projected_txs, audit.matched_txs + audit.missing_count);
    let not_projected = u32::try_from(audit.not_projected.len()).expect("fits");
    assert_eq!(audit.mined_txs, audit.matched_txs + not_projected);
    assert!(audit.unseen.iter().all(|p| audit.not_projected.contains(p)));
}

#[tokio::test]
async fn block_audit_absent_before_mempool_is_ready() {
    let world = World::synthetic(5);
    let h = Harness::start(world.clone(), test_config());
    let (height, hash) = world.push_block(vec![pay(&[fake(1)], &[(&script(1), 10)])]);
    h.chain.sync_now().await.expect("sync");
    assert!(h
        .chain
        .block_audit(BlockId::Height(height))
        .await
        .expect("block query")
        .value
        .is_none());
    assert!(h.store.block_audit(&hash).expect("read").is_none());
}

#[tokio::test]
async fn block_audit_removed_by_reorg() {
    let world = World::synthetic(5);
    let s = script(1);
    world.add_mempool(pay(&[fake(2)], &[(&s, 700)]), 300);
    world.add_mempool(pay(&[fake(1)], &[(&s, 500)]), 150);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(world.clone(), cfg);
    wait_for_snapshot(&h).await;
    let (height, hash) = world.push_block(vec![pay(&[fake(9)], &[(&s, 900)])]);
    h.chain.sync_now().await.expect("sync");
    wait_for_audit(&h, &hash).await;
    assert!(h
        .chain
        .block_audit(BlockId::Height(height))
        .await
        .expect("block query")
        .value
        .is_some());
    world.reorg(height - 1, vec![vec![pay(&[fake(5)], &[(&s, 110)])]]);
    h.chain.sync_now().await.expect("sync");
    assert!(h.store.block_audit(&hash).expect("read").is_none());
    assert!(
        h.store.block(&hash).expect("read").is_none(),
        "the record with its stats and coinbase data goes with the audit"
    );
    assert!(!h.core().stats_index.has(height, &hash));
    let new_hash = world.hash_at(height);
    let _ = wait_for_audit(&h, &new_hash).await;
}

/// Runs of which the audit timing test takes the best.
const AUDIT_RUNS: usize = 8;

#[test]
fn block_audit_hub_is_fast_for_6000_tx_block() {
    let hub = MempoolHub::new();
    let now = now_secs();
    let mut template_txids = Vec::with_capacity(6000);
    let mut template_vsizes = Vec::with_capacity(6000);
    let mut template_rates = Vec::with_capacity(6000);
    let txid_of = |i: u32| {
        let mut a = [0u8; 32];
        a[..4].copy_from_slice(&i.to_le_bytes());
        Txid::from_byte_array(a)
    };
    for i in 0..6000u32 {
        template_txids.push(txid_of(i));
        template_vsizes.push(250 + (i % 400));
        template_rates.push(1.0 + (i % 50) as f32);
    }
    // Block order: the coinbase (never audited), then every second template tx and 3 000 strangers.
    let mined_txids: Vec<Txid> = std::iter::once(txid_of(u32::MAX))
        .chain((0..6000u32).map(|i| txid_of(i * 2)))
        .collect();
    hub.bootstrapped.store(true, Ordering::Release);
    hub.snapshot.store(Arc::new(MempoolSnapshot {
        large: Vec::new(),
        positions: Default::default(),
        info: Arc::new(MempoolInfo {
            count: 6000,
            vsize: template_vsizes.iter().map(|v| u64::from(*v)).sum(),
            total_fee: 0,
            min_fee_rate: 1.0,
            purge_fee_rate: 1.0,
            fee_histogram: vec![],
            projected_blocks: vec![],
            updated_at: now,
        }),
        fees: Fees {
            fastest: 1.0,
            half_hour: 1.0,
            hour: 1.0,
            economy: 1.0,
            minimum: 1.0,
        },
        stats: MempoolStats {
            count: 6000,
            vsize: template_vsizes.iter().map(|v| u64::from(*v)).sum(),
            total_fee: 0,
            min_fee_rate: 1.0,
        },
        recent: vec![],
        packs: vec![Arc::new(TxPack {
            txids: template_txids,
            vsizes: template_vsizes,
            fee_rates: template_rates,
            effective_rates: false,
            ..TxPack::default()
        })],
    }));
    let audit = || {
        let start = Instant::now();
        let out = hub
            .audit(1, BlockHash::all_zeros(), &mined_txids, now)
            .expect("audit for a ready mempool");
        (start.elapsed(), out)
    };
    // The best of a few runs: a single one also measures whatever else the machine is doing.
    let (elapsed, out) = (0..AUDIT_RUNS)
        .map(|_| audit())
        .min_by_key(|(elapsed, _)| *elapsed)
        .expect("at least one run");
    println!("block audit of a 6 000-tx block took {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(100),
        "audit took {elapsed:?}, expected well under 100 ms"
    );
    assert_eq!(out.matched_txs, 3000);
    assert_eq!(out.mined_txs, 6000);
    assert_eq!(out.unseen.len(), 3000);
    assert_eq!(out.missing_count, 3000);
}

// ------------------------------------------------------------------ exact average fee rate

/// Fee every non-coinbase transaction of the fixture pays in these tests: large enough that
/// `fees / sum(vsize)` and `fees * 4 / sum(weight)` differ after rounding.
const BIG_FEE: u64 = 100_000;

/// The recent fixture with [`BIG_FEE`] on every transaction, its hash, and the contract's
/// average rate `fees * 4 / sum(non-coinbase weight)`.
pub(crate) fn big_fee_world() -> (Arc<World>, BlockHash, f64) {
    let (world, hash) = recent_world();
    let raw = fixture("recent.bin");
    let block = abyss_core::parse_block(&raw).expect("parses");
    let resolved = block
        .txs()
        .map(|(_, tx)| ResolvedTx {
            txid: tx.txid(),
            fee: (!tx.is_coinbase()).then_some(BIG_FEE),
            prevouts: None,
            prevout_heights: Vec::new(),
        })
        .collect();
    world.set_resolved(hash, resolved);
    let weight: u64 = block.txs().skip(1).map(|(_, tx)| tx.weight()).sum();
    let fees = BIG_FEE * u64::from(block.tx_count() - 1);
    (world, hash, avg_fee_rate(fees, weight))
}

/// An exact record as written before the average used weights: no flag, a wrong average.
pub(crate) fn legacy_exact_record(height: u32, fees: u64) -> BlockRecord {
    BlockRecord {
        height: Height(height),
        size: 1_000,
        weight: 4_000,
        tx_count: 2,
        median_time: 1_700_000_000,
        stats: Some(BlockStats {
            fees,
            subsidy: 312_500_000,
            fee_rate_avg: 999.0,
            fee_rate_percentiles: [1.0; 5],
            fee_rate_min: 1.0,
            fee_rate_max: 1.0,
            total_out: 0,
            inputs: 1,
            outputs: 2,
            exact: true,
        }),
        pool: None,
        coinbase: None,
        weighted_avg: false,
        fine_rates: true,
    }
}

#[tokio::test]
async fn resolved_block_keeps_the_weight_based_average() {
    let (world, hash, expected) = big_fee_world();
    let h = Harness::start(world, test_config());
    h.core()
        .resolve_block(977_374, hash)
        .await
        .expect("resolve");
    let record = h.store.block(&hash).expect("read").expect("stored");
    assert!(record.weighted_avg);
    assert_eq!(record.stats.expect("stats").fee_rate_avg, expected);
}

#[tokio::test]
async fn legacy_exact_record_heals_its_average_when_read() {
    let (world, hash, expected) = big_fee_world();
    let h = Harness::start(world, test_config());
    let fees = BIG_FEE * 5_417;
    h.store
        .put_block_bundle(&hash, &legacy_exact_record(977_374, fees), &[], &[])
        .expect("store");
    let block = h.chain.block(BlockId::Hash(hash)).await.expect("block");
    let stats = block.value.stats.expect("stats");
    assert!(stats.exact);
    assert_eq!(stats.fee_rate_avg, expected);
    let record = h.store.block(&hash).expect("read").expect("stored");
    assert!(record.weighted_avg);
    assert!(record.coinbase.is_some(), "healing keeps the coinbase data");
}

#[tokio::test]
async fn backfill_heals_legacy_exact_records() {
    let world = World::synthetic(3);
    let (height, hash) =
        world.push_block(vec![pay(&[world.outpoint(0, 0, 0)], &[(&script(2), 500)])]);
    let mut cfg = test_config();
    cfg.stats_backfill_blocks = 10;
    cfg.stats_backfill_interval_ms = 5;
    let h = Harness::start(world.clone(), cfg);
    eventually("the first walk to finish", || async {
        h.core().stats_index.has(height, &hash)
    })
    .await;
    let legacy = legacy_exact_record(height, 0);
    h.store
        .update_block_record(&hash, &legacy)
        .expect("overwrite");
    h.core().block_info.invalidate(&hash).await;
    h.core().fill_stats_index_from_store().await;
    world.push_block(Vec::new());
    h.chain.sync_now().await.expect("sync");
    eventually("the backfill to heal the record", || async {
        h.store
            .block(&hash)
            .expect("read")
            .is_some_and(|r| r.weighted_avg)
    })
    .await;
}

// ------------------------------------------------------------------ reorg consistency

#[tokio::test]
async fn summary_of_a_block_off_the_best_chain_is_not_recorded() {
    let world = World::synthetic(5);
    let h = Harness::start(world.clone(), test_config());
    // Height 3 now holds another block, as after a reorg raced the load.
    let off_chain = world.hash_at(4);
    h.core()
        .block_info(3, off_chain)
        .await
        .expect("the block still loads");
    assert!(h.store.block(&off_chain).expect("read").is_none());
    assert!(!h.core().stats_index.has(3, &off_chain));
}

#[tokio::test]
async fn audit_of_a_block_off_the_best_chain_is_not_stored() {
    let world = World::synthetic(5);
    let h = Harness::start(world.clone(), test_config());
    // Height 3 now holds another block, as after a reorg raced the audit write.
    let off_chain = world.hash_at(4);
    let audit = BlockAudit {
        height: 3,
        hash: off_chain,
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
    };
    h.core().store_block_audit(3, off_chain, audit).await;
    assert!(h.store.block_audit(&off_chain).expect("read").is_none());
}

/// Heights 0..3 are empty; the address is funded at 3 and 5 and spends the first coin at 7.
fn balance_world() -> Arc<World> {
    let world = World::synthetic(3);
    let me = script(1);
    let fund = |height| pay(&[world.outpoint(height, 0, 0)], &[(&me, 4_000)]);
    world.push_block(vec![fund(0)]);
    world.push_block(Vec::new());
    world.push_block(vec![fund(1)]);
    world.push_block(Vec::new());
    let spend = pay(&[world.outpoint(3, 1, 0)], &[(&script(2), 3_500)]);
    world.push_block(vec![spend]);
    for _ in 0..3 {
        world.push_block(Vec::new());
    }
    world
}

fn balance_address() -> String {
    abyss_core::script::address_of(script(1).as_bytes()).expect("address")
}

async fn balance_at(h: &Harness, at: BalancePoint) -> Fresh<BalanceAt> {
    let answer = h.chain.address_balance(&balance_address(), at).await;
    answer.expect("balance")
}

#[tokio::test]
async fn address_balance_after_each_block_counts_what_was_confirmed_by_then() {
    let h = Harness::start(balance_world(), test_config());
    let expected = [
        (2, 0, 0, 0),
        (3, 4_000, 0, 1),
        (6, 8_000, 0, 2),
        (7, 8_000, 4_000, 3),
        (10, 8_000, 4_000, 3),
    ];
    for (height, funded, spent, txs) in expected {
        let out = balance_at(&h, BalancePoint::Height(height)).await.value;
        assert_eq!(out.height, height);
        assert_eq!(
            (out.funded_sum, out.spent_sum, out.tx_count),
            (funded, spent, txs)
        );
        assert_eq!(out.balance, funded - spent, "after {height}");
        assert!(out.scan.complete);
    }
    let tip = balance_at(&h, BalancePoint::Tip).await.value;
    assert_eq!((tip.height, tip.balance), (10, 4_000));
}

#[tokio::test]
async fn address_balance_is_immutable_only_once_the_block_is_buried() {
    let h = Harness::start(balance_world(), test_config());
    let buried = balance_at(&h, BalancePoint::Height(5)).await;
    assert_eq!(buried.freshness, Freshness::Immutable);
    let recent = balance_at(&h, BalancePoint::Height(6)).await;
    assert_eq!(recent.freshness, Freshness::UntilNextBlock);
}

#[tokio::test]
async fn address_balance_at_a_time_picks_that_block() {
    let h = Harness::start(balance_world(), test_config());
    let at_five = balance_at(&h, BalancePoint::Height(5)).await.value;
    let by_time = balance_at(&h, BalancePoint::Time(at_five.time)).await.value;
    assert_eq!(by_time, at_five);
    let just_before = balance_at(&h, BalancePoint::Time(at_five.time - 1))
        .await
        .value;
    assert_eq!((just_before.height, just_before.balance), (4, 4_000));
}

#[tokio::test]
async fn address_balance_rejects_heights_and_times_outside_the_chain() {
    let h = Harness::start(balance_world(), test_config());
    for at in [BalancePoint::Height(11), BalancePoint::Time(1)] {
        let err = h.chain.address_balance(&balance_address(), at).await;
        assert!(matches!(err, Err(ExplorerError::BadRequest(_))), "{at:?}");
    }
    let err = h.chain.address_balance("junk", BalancePoint::Tip).await;
    assert!(matches!(err, Err(ExplorerError::BadRequest(_))));
}

/// A scan too slow to finish within the answer budget.
fn slow_balance_harness() -> Harness {
    let world = busy_world(150);
    *world.block_delay.lock() = Duration::from_millis(40);
    let mut cfg = test_config();
    cfg.address_budget_ms = 100;
    cfg.heavy_scan_heights = 1_000;
    Harness::start(world, cfg)
}

#[tokio::test]
async fn address_balance_of_a_partial_scan_is_never_kept() {
    let h = slow_balance_harness();
    let partial = h
        .chain
        .address_balance(GENESIS_ADDR, BalancePoint::Tip)
        .await;
    let partial = partial.expect("partial");
    assert!(!partial.value.scan.complete);
    assert_eq!(partial.freshness, Freshness::MaxAge(Duration::ZERO));
}

#[tokio::test]
async fn block_tx_pack_linked_lists_in_block_spends_and_values() {
    let world = World::synthetic(8);
    let parent = pay(
        &[world.outpoint(0, 0, 0)],
        &[(&script(2), 600), (&script(3), 700)],
    );
    let spend = |vout| OutPoint {
        txid: parent.compute_txid(),
        vout,
    };
    let other = pay(&[world.outpoint(1, 0, 0)], &[(&script(4), 800)]);
    // Spends both outputs of the parent: still one pair.
    let child = pay(&[spend(0), spend(1)], &[(&script(5), 900)]);
    let (height, _) = world.push_block(vec![parent.clone(), other, child]);
    let h = Harness::start(world, test_config());
    let id = BlockId::Height(height);
    eventually("the block resolve", || async {
        h.chain.block_tx_pack_linked(id).await.is_ok()
    })
    .await;
    let pack = h.chain.block_tx_pack_linked(id).await.expect("pack").value;
    assert_eq!(pack.spends, [(1, 3)]);
    assert_eq!(&pack.values[1..], [1_300, 800, 900]);
}

#[tokio::test]
async fn projected_block_packs_carry_values_and_spends() {
    let (aw, parent) = mempool_world();
    let out = OutPoint {
        txid: parent,
        vout: 0,
    };
    let child = aw.world.add_mempool(pay(&[out], &[(&script(9), 300)]), 100);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    let h = Harness::start(aw.world.clone(), cfg);
    eventually("both in a projected block", || async {
        let pack = h.chain.mempool_block_txs(0).value;
        pack.is_some_and(|p| p.txids.contains(&child) && p.txids.contains(&parent))
    })
    .await;
    let pack = h.chain.mempool_block_txs(0).value.expect("block 0");
    let at = |txid| pack.txids.iter().position(|t| *t == txid).expect("listed");
    let (p, c) = (at(parent), at(child));
    assert_eq!(pack.spends, [(p as u32, c as u32)]);
    assert_eq!((pack.values[p], pack.values[c]), (850, 300));
}
