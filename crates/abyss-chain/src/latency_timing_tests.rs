//! Latency harness for the request paths served from memory and their cold paths. Not pass/fail:
//! it prints numbers to compare before and after a change.
//!
//! `cargo test -p abyss-chain -j 2 --release latency_timing -- --ignored --nocapture --test-threads=1`

use crate::config::EngineConfig;
use crate::engine_tests::{eventually, legacy_exact_record};
use crate::headers::tests::header;
use crate::mempool::MempoolEntry;
use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::explorer::Explorer;
use abyss_core::{BlockHash, BlockId, ChainEvent, Height, OutPoint, Txid};
use bitcoin::block::Header;
use bitcoin::hashes::Hash;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Header count of mainnet.
const MAINNET_HEADERS: u32 = 970_000;
const ARRIVALS: usize = 9;
const POOL_TXS: usize = 300_000;
const FULL_BLOCK_TXS: u64 = 4_500;
const STORED_BLOCKS: u32 = 4_032;

fn millis(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

fn report(what: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!(
        "{what}: median {:.3} ms, max {:.3} ms, n={} (load {})",
        millis(samples[samples.len() / 2]),
        millis(samples[samples.len() - 1]),
        samples.len(),
        load.split(' ').next().unwrap_or("?"),
    );
}

async fn time<T>(work: impl Future<Output = T>) -> Duration {
    let started = Instant::now();
    let _result = work.await;
    started.elapsed()
}

/// The longest the (single-threaded) runtime could not run another task while `work` ran.
async fn stall_during<T>(work: impl Future<Output = T>) -> Duration {
    let done = Arc::new(AtomicBool::new(false));
    let worst = Arc::new(AtomicU64::new(0));
    let (seen, gap) = (Arc::clone(&done), Arc::clone(&worst));
    let ticker = tokio::spawn(async move {
        let mut last = Instant::now();
        while !seen.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
            gap.fetch_max(last.elapsed().as_nanos() as u64, Ordering::AcqRel);
            last = Instant::now();
        }
    });
    tokio::task::yield_now().await;
    let _result = work.await;
    done.store(true, Ordering::Release);
    ticker.await.expect("ticker");
    Duration::from_nanos(worst.load(Ordering::Acquire))
}

fn linked_headers(len: u32) -> Vec<Header> {
    let mut out: Vec<Header> = Vec::with_capacity(len as usize);
    let mut prev = BlockHash::all_zeros();
    for n in 0..len {
        let next = header(prev, 1_231_006_505 + n * 600, n);
        prev = next.block_hash();
        out.push(next);
    }
    out
}

/// Request time of the three network routes, asked a moment after each new block.
#[tokio::test]
#[ignore = "timing: run by hand"]
async fn latency_timing_network_after_a_block() {
    let headers = linked_headers(MAINNET_HEADERS);
    let tip = headers[headers.len() - 1];
    let h = Harness::with_headers(World::synthetic(1), test_config(), &headers);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut samples = Vec::new();
    let mut prev = tip.block_hash();
    for n in 0..ARRIVALS as u32 {
        let next = header(prev, tip.time + (n + 1) * 600, MAINNET_HEADERS + n);
        prev = next.block_hash();
        let height = h.core().headers.connect(next).expect("connect");
        h.core().emit(ChainEvent::Reorg {
            fork_height: height,
        });
        tokio::time::sleep(Duration::from_millis(800)).await;
        samples.push(
            time(async {
                h.chain.network().await.expect("network");
                h.chain.network_epochs().await.expect("epochs");
                h.chain.network_days().await.expect("days");
            })
            .await,
        );
        assert_eq!(h.core().headers.tip_height(), Height(height));
    }
    report("network routes after a new block (970k headers)", samples);
}

fn pool_entry(n: usize) -> MempoolEntry {
    let mut id = [0u8; 32];
    id[..8].copy_from_slice(&(n as u64 + 1).to_le_bytes());
    MempoolEntry {
        txid: Txid::from_byte_array(id),
        fee: 200 + (n as u64 * 7_919) % 50_000,
        vsize: 110 + (n as u32 * 31) % 900,
        weight: 440 + (n as u32 * 124) % 3_600,
        time: 1_700_000_000 + (n as u32) / 100,
        value_out: 100_000,
        parents: Default::default(),
        outputs: Box::default(),
        rbf: false,
        spends: Default::default(),
        scripts: Default::default(),
    }
}

/// How long one 10 s history sample of a full mempool keeps an async worker busy.
#[tokio::test]
#[ignore = "timing: run by hand"]
async fn latency_timing_mempool_history_sample() {
    let h = Harness::start(World::synthetic(2), test_config());
    h.core()
        .mempool
        .bootstrap((0..POOL_TXS).map(pool_entry).collect());
    let now = crate::mempool_feed::now_secs();
    let mut stalls = Vec::new();
    let mut totals = Vec::new();
    for n in 0..20 {
        totals.push(time(h.core().record_mempool(now + n)).await);
        stalls.push(stall_during(h.core().record_mempool(now + n)).await);
    }
    report("history sample, 300k txs: total", totals);
    report("history sample, 300k txs: worker stall", stalls);
}

/// A chain of spends inside one block, so the linked pack has as many links as transactions.
fn full_block(world: &World) -> Vec<bitcoin::Transaction> {
    let mut spend = OutPoint::new(world.txid(1, 0), 0);
    (0..FULL_BLOCK_TXS)
        .map(|n| {
            let tx = pay(&[spend], &[(&script((n % 200) as u8), 1_000_000 - n)]);
            spend = OutPoint::new(tx.compute_txid(), 0);
            tx
        })
        .collect()
}

#[tokio::test]
#[ignore = "timing: run by hand"]
async fn latency_timing_linked_pack_of_a_full_block() {
    let world = World::synthetic(2);
    let txs = full_block(&world);
    let (height, hash) = world.push_block(txs);
    let h = Harness::start(world, test_config());
    h.core().resolve_block(height, hash).await.expect("resolve");
    let pack = || h.chain.block_tx_pack_linked(BlockId::Hash(hash));
    report("txs.bin?with=links, first", vec![time(pack()).await]);
    let mut again = Vec::new();
    let mut stalls = Vec::new();
    for _ in 0..20 {
        again.push(time(pack()).await);
        stalls.push(stall_during(pack()).await);
    }
    let mut raw_reads = Vec::new();
    let mut copies = Vec::new();
    for _ in 0..20 {
        raw_reads.push(time(h.core().blocks.get(&hash)).await);
        let listed = h
            .chain
            .block_tx_pack(BlockId::Hash(hash))
            .await
            .expect("pack");
        let started = Instant::now();
        std::hint::black_box((*listed.value).clone());
        copies.push(started.elapsed());
    }
    report("  of which raw block read", raw_reads);
    report("  of which pack copy (on the worker)", copies);
    report("txs.bin?with=links, engine repeat", again);
    report("txs.bin?with=links, worker stall", stalls);
}

async fn harness_with_stored_blocks(cfg: EngineConfig) -> Harness {
    let world = World::synthetic(STORED_BLOCKS);
    let h = Harness::start(world.clone(), cfg);
    for height in 0..STORED_BLOCKS {
        let record = legacy_exact_record(height, 4_000);
        h.store
            .put_block_bundle(&world.hash_at(height), &record, &[], &[])
            .expect("store");
    }
    h
}

/// The first request of every home page route on a fresh engine, after the start-up fill.
#[tokio::test]
#[ignore = "timing: run by hand"]
async fn latency_timing_first_home_requests() {
    let h = harness_with_stored_blocks(test_config()).await;
    report(
        "stats index fill, 4032 stored blocks",
        vec![time(h.core().fill_stats_index_from_store()).await],
    );
    let pools = || async {
        let window = h.chain.pools(STORED_BLOCKS).await.expect("pools");
        serde_json::to_vec(&window.value).expect("json")
    };
    report("first pools?blocks=4032 + JSON", vec![time(pools()).await]);
    let blocks = time(h.chain.blocks(None, 12)).await;
    report("first blocks?limit=12", vec![blocks]);
    let network = time(h.chain.network()).await;
    report("first network (4k headers)", vec![network]);
    let memory = time(async {
        h.chain.tip();
        h.chain.fees();
        h.chain.mempool();
        h.chain.mempool_block_txs(0);
    })
    .await;
    report("first tip+fees+mempool+pack", vec![memory]);
}

/// Not timing: the analytics follow the tip without any request asking for them.
#[tokio::test]
async fn network_analytics_are_recomputed_when_a_block_arrives() {
    let headers = linked_headers(3_000);
    let tip = headers[headers.len() - 1];
    let h = Harness::with_headers(World::synthetic(1), test_config(), &headers);
    let computed_at = || h.core().network.snapshot().map(|snap| snap.info.height);
    eventually("the first computation", || async {
        computed_at() == Some(2_999)
    })
    .await;
    let next = header(tip.block_hash(), tip.time + 600, 3_000);
    let height = h.core().headers.connect(next).expect("connect");
    h.core().emit(ChainEvent::Reorg {
        fork_height: height,
    });
    eventually("the refresh", || async { computed_at() == Some(3_000) }).await;
}
