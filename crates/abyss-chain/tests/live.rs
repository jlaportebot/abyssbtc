//! Live engine test against the real services (PS4 deployment). Run through
//! `scripts/ps4-test.sh abyss-chain live --nocapture`; it reads its inputs from
//! `ABYSS_ELECTRS_DB`, `ABYSS_SECONDARY_DIR`, `ABYSS_RPC_URL`, `ABYSS_RPC_USER`, `ABYSS_RPC_PASS`
//! and `ABYSS_P2P_ADDR`.

use abyss_chain::{Chain, EngineConfig};
use abyss_core::api::{SearchKind, TxDetail};
use abyss_core::{BlockId, ChainEvent, Explorer, ExplorerResult, Txid};
use abyss_net::rpc::RpcConfig;
use abyss_net::RpcClient;
use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SCRATCH_ROOT: &str = "/tmp/abyss-test/abyss-chain";
const TEST_BLOCK_HEIGHT: u32 = 977_374;
const PIZZA_TXID: &str = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d";
const PIZZA_INPUTS: usize = 131;
const PIZZA_FEE_SATS: u64 = 99_000_000;
const GENESIS_ADDRESS: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
const GENESIS_BUDGET: Duration = Duration::from_secs(10);
const MEMPOOL_BUDGET: Duration = Duration::from_secs(30);
const MEMPOOL_WATCH_POLL: Duration = Duration::from_millis(100);
const BOOTSTRAP_WAIT: Duration = Duration::from_secs(240);
const BATCH_SIZES: [usize; 3] = [500, 2_000, 5_000];
const RESOLVE_WAIT: Duration = Duration::from_secs(90);
const RESOLVE_POLL: Duration = Duration::from_millis(500);
const LOW_ACTIVITY_MAX_TXS: u32 = 20;
const LOW_ACTIVITY_CANDIDATES: usize = 12;
const PAGE_SIZE: u32 = 25;
const OLD_BLOCK_HEIGHT: u32 = 350_000;
const RECENT_BLOCK_DEPTH: u32 = 5;
/// The default `address_idle_grace_secs` plus margin: the genesis scan has paused by then.
/// How long the relay is observed after the engine starts.
const RELAY_WINDOW: Duration = Duration::from_secs(60);
/// Gap between the two `getrawmempool` listings that find a fresh transaction.
const FRESH_TX_GAP: Duration = Duration::from_secs(10);
const NO_EVENT: u64 = u64::MAX;

const PAUSE_WAIT: Duration = Duration::from_secs(35);

/// Deletes the scratch directory when the test ends, pass or fail.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} must be set (run through scripts/ps4-test.sh)"))
}

fn live_config(scratch: &std::path::Path) -> EngineConfig {
    EngineConfig {
        rpc_url: env("ABYSS_RPC_URL"),
        rpc_user: env("ABYSS_RPC_USER"),
        p2p_addr: env("ABYSS_P2P_ADDR"),
        electrs_db: env("ABYSS_ELECTRS_DB").into(),
        electrs_secondary_dir: env("ABYSS_SECONDARY_DIR").into(),
        store_path: scratch.join("store"),
        store_budget_gb: 1,
        ..EngineConfig::default()
    }
}

fn rss_mib() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let kib = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse::<f64>().ok())
        .unwrap_or(0.0);
    kib / 1024.0
}

/// Collects `(name, cold ms, warm ms, note)` rows and prints them as a table.
#[derive(Default)]
struct Report(Vec<(String, f64, Option<f64>, String)>);

impl Report {
    fn row(&mut self, name: &str, cold: Duration, warm: Option<Duration>, note: impl Into<String>) {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        self.0
            .push((name.to_owned(), ms(cold), warm.map(ms), note.into()));
    }

    fn print(&self) {
        eprintln!(
            "\n{:<34} {:>10} {:>10}  note",
            "query", "cold ms", "warm ms"
        );
        for (name, cold, warm, note) in &self.0 {
            let warm = warm.map_or_else(|| "-".to_owned(), |w| format!("{w:.2}"));
            eprintln!("{name:<34} {cold:>10.2} {warm:>10}  {note}");
        }
        eprintln!("process RSS: {:.1} MiB\n", rss_mib());
    }
}

async fn timed<T>(fut: impl Future<Output = ExplorerResult<T>>, what: &str) -> (T, Duration) {
    let started = Instant::now();
    let fresh = fut.await.unwrap_or_else(|e| panic!("{what} failed: {e}"));
    (fresh.value, started.elapsed())
}

async fn wait_for_resolved_page(chain: &Chain) -> Duration {
    let started = Instant::now();
    while started.elapsed() < RESOLVE_WAIT {
        let page = chain
            .block_txs(BlockId::Height(TEST_BLOCK_HEIGHT), 0, PAGE_SIZE)
            .await;
        if page.is_ok_and(|p| p.value.txs.iter().skip(1).all(|t| t.fee.is_some())) {
            return started.elapsed();
        }
        tokio::time::sleep(RESOLVE_POLL).await;
    }
    panic!("block {TEST_BLOCK_HEIGHT} tx list did not resolve within {RESOLVE_WAIT:?}");
}

/// Row with the per-source split of the cold summary just served.
fn block_timing_row(chain: &Chain, report: &mut Report, name: &str, total: Duration) {
    let Some(t) = chain.take_block_load_timings() else {
        report.row(
            &format!("{name} sources"),
            total,
            None,
            "served from store, no upstream call",
        );
        return;
    };
    let note = format!(
        "raw block {:.0} ms ({} KB, {:.1} MB/s) | getblockstats {:.0} ms",
        t.raw_block.as_secs_f64() * 1000.0,
        t.raw_bytes / 1024,
        t.raw_bytes as f64 / 1e6 / t.raw_block.as_secs_f64().max(1e-6),
        t.block_stats.as_secs_f64() * 1000.0
    );
    report.row(&format!("{name} sources"), total, None, note);
}

async fn other_block_rows(chain: &Chain, report: &mut Report) {
    let recent = chain.tip().value.height - RECENT_BLOCK_DEPTH;
    for (label, height) in [
        ("recent block", recent),
        ("2015-era block", OLD_BLOCK_HEIGHT),
    ] {
        let _ = chain.take_block_load_timings();
        let (summary, cold) = timed(chain.block(BlockId::Height(height)), "block").await;
        block_timing_row(
            chain,
            report,
            &format!("{label} {height} ({} txs)", summary.tx_count),
            cold,
        );
    }
}

async fn block_rows(chain: &Chain, report: &mut Report) {
    let id = BlockId::Height(TEST_BLOCK_HEIGHT);
    let _ = chain.take_block_load_timings();
    let (summary, cold) = timed(chain.block(id), "block").await;
    block_timing_row(chain, report, "block 977374", cold);
    let (_, warm) = timed(chain.block(id), "block").await;
    assert_eq!(summary.height, TEST_BLOCK_HEIGHT);
    report.row(
        "block 977374 summary",
        cold,
        Some(warm),
        format!("{} txs", summary.tx_count),
    );
    let (page, cold) = timed(chain.block_txs(id, 0, PAGE_SIZE), "block_txs").await;
    let (_, warm) = timed(chain.block_txs(id, 0, PAGE_SIZE), "block_txs").await;
    assert_eq!(page.total, summary.tx_count);
    report.row(
        "block_txs page 0 (pre-resolve)",
        cold,
        Some(warm),
        format!("{} rows", page.txs.len()),
    );
    let landed = wait_for_resolved_page(chain).await;
    let (_, after) = timed(chain.block_txs(id, 0, PAGE_SIZE), "block_txs").await;
    report.row(
        "block_txs page 0 (post-v3)",
        landed,
        Some(after),
        "cold = time until fees landed",
    );
}

async fn pizza_rows(chain: &Chain, report: &mut Report) {
    let txid = Txid::from_str(PIZZA_TXID).expect("pizza txid");
    let (tx, cold) = timed(chain.tx(txid), "tx").await;
    let (_, warm) = timed(chain.tx(txid), "tx").await;
    assert_eq!(tx.inputs.len(), PIZZA_INPUTS);
    assert_eq!(tx.fee, Some(PIZZA_FEE_SATS));
    report.row(
        "pizza tx (131 in, fee 99M)",
        cold,
        Some(warm),
        format!("fee {} sats", PIZZA_FEE_SATS),
    );
    let (spends, cold) = timed(chain.tx_outspends(txid), "outspends").await;
    let (_, warm) = timed(chain.tx_outspends(txid), "outspends").await;
    assert_eq!(spends.len(), tx.outputs.len());
    report.row(
        "pizza outspends",
        cold,
        Some(warm),
        format!("{} outputs", spends.len()),
    );
}

/// Addresses of non-coinbase outputs in the test block's first page.
async fn candidate_addresses(chain: &Chain) -> Vec<String> {
    let id = BlockId::Height(TEST_BLOCK_HEIGHT);
    let page = chain.block_txs(id, 0, PAGE_SIZE).await.expect("page").value;
    let mut found = Vec::new();
    for row in page.txs.iter().skip(1) {
        let detail: TxDetail = chain.tx(row.txid).await.expect("tx").value;
        found.extend(detail.outputs.into_iter().filter_map(|o| o.address));
        if found.len() >= LOW_ACTIVITY_CANDIDATES {
            break;
        }
    }
    found
}

async fn address_rows(chain: &Chain, report: &mut Report) {
    for address in candidate_addresses(chain).await {
        let (info, cold) = timed(chain.address(&address), "address").await;
        if !info.scan.complete || info.confirmed.tx_count > LOW_ACTIVITY_MAX_TXS {
            continue;
        }
        let (_, warm) = timed(chain.address(&address), "address").await;
        let note = format!("{} txs, complete", info.confirmed.tx_count);
        report.row("low-activity address", cold, Some(warm), note);
        let (txs, cold) = timed(chain.address_txs(&address, None, PAGE_SIZE), "address_txs").await;
        let (_, warm) = timed(chain.address_txs(&address, None, PAGE_SIZE), "address_txs").await;
        report.row(
            "low-activity address_txs",
            cold,
            Some(warm),
            format!("{} rows", txs.txs.len()),
        );
        return;
    }
    panic!("no low-activity address found in block {TEST_BLOCK_HEIGHT}");
}

async fn genesis_row(chain: &Chain, report: &mut Report) {
    let rss_before = rss_mib();
    let (info, cold) = timed(chain.address(GENESIS_ADDRESS), "genesis address").await;
    let (_, warm) = timed(chain.address(GENESIS_ADDRESS), "genesis address").await;
    assert!(
        cold < GENESIS_BUDGET,
        "busy address blew the budget: {cold:?}"
    );
    assert!(
        info.scan.total_heights > 0,
        "total heights not published: {:?}",
        info.scan
    );
    let (page, page_took) = timed(
        chain.address_txs(GENESIS_ADDRESS, None, PAGE_SIZE),
        "genesis txs",
    )
    .await;
    assert!(
        !page.txs.is_empty(),
        "no newest-first rows within the budget"
    );
    let note = format!(
        "complete={} {}/{} heights, {} rows",
        info.scan.complete,
        info.scan.scanned_heights,
        info.scan.total_heights,
        page.txs.len()
    );
    report.row("busy genesis address", cold, Some(warm), note);
    report.row(
        "busy genesis address_txs",
        page_took,
        None,
        "first page after the budget",
    );
    scan_phase_rows(chain, report);
    rss_rows(report, rss_before).await;
}

fn scan_phase_rows(chain: &Chain, report: &mut Report) {
    let Some(t) = chain.last_address_scan_timings() else {
        return;
    };
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let note = format!(
        "electrs wait_ready {:.0} | funding read+sort {:.0} ({} heights) | queue {:.0} | first blocks {:.0} | first spends {:.0} (ms)",
        ms(t.electrs_ready), ms(t.funding_read), t.funding_heights, ms(t.queue_wait),
        ms(t.first_blocks), ms(t.first_spends)
    );
    report.row("genesis scan phases", t.first_rows_after, None, note);
}

/// RSS before the genesis step, right after it, and after its job paused for lack of subscribers.
async fn rss_rows(report: &mut Report, before: f64) {
    let after = rss_mib();
    tokio::time::sleep(PAUSE_WAIT).await;
    let paused = rss_mib();
    let note = format!("RSS MiB: before genesis {before:.0}, after {after:.0}, {PAUSE_WAIT:?} after the request {paused:.0}");
    report.row("genesis RSS", Duration::ZERO, None, note);
}

async fn search_rows(chain: &Chain, report: &mut Report, block_hash: &str, address: &str) {
    let cases = [
        (
            "search height",
            TEST_BLOCK_HEIGHT.to_string(),
            SearchKind::Block,
        ),
        (
            "search block hash",
            block_hash.to_owned(),
            SearchKind::Block,
        ),
        ("search txid", PIZZA_TXID.to_owned(), SearchKind::Tx),
        ("search address", address.to_owned(), SearchKind::Address),
    ];
    for (name, query, kind) in cases {
        let (found, cold) = timed(chain.search(&query), name).await;
        let (_, warm) = timed(chain.search(&query), name).await;
        assert_eq!(found.kind, kind, "{name}");
        report.row(name, cold, Some(warm), "");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live: needs ABYSS_ELECTRS_DB, ABYSS_SECONDARY_DIR, ABYSS_RPC_*, ABYSS_P2P_ADDR (scripts/ps4-test.sh)"]
async fn live_engine_serves_real_chain_data() {
    let scratch = Scratch(PathBuf::from(SCRATCH_ROOT).join(format!("run-{}", std::process::id())));
    let begun = Instant::now();
    let chain: Arc<Chain> = Chain::start(live_config(&scratch.0))
        .await
        .expect("engine start");
    let started = Instant::now();
    let first_nonempty = watch_mempool(&chain, started);
    let relay = watch_relay(&chain, started);
    let mut report = Report::default();
    report.row(
        "startup (seed headers)",
        begun.elapsed(),
        None,
        "Chain::start",
    );

    let (tip, cold) = timed(async { Ok(chain.tip()) }, "tip").await;
    let (_, warm) = timed(async { Ok(chain.tip()) }, "tip").await;
    assert!(tip.height >= TEST_BLOCK_HEIGHT);
    report.row("tip", cold, Some(warm), format!("height {}", tip.height));

    block_rows(&chain, &mut report).await;
    other_block_rows(&chain, &mut report).await;
    pizza_rows(&chain, &mut report).await;
    address_rows(&chain, &mut report).await;
    genesis_row(&chain, &mut report).await;

    let block = chain
        .block(BlockId::Height(TEST_BLOCK_HEIGHT))
        .await
        .expect("block")
        .value;
    let sample = candidate_addresses(&chain).await.remove(0);
    search_rows(&chain, &mut report, &block.hash.to_string(), &sample).await;

    mempool_rows(&chain, &mut report, started, &first_nonempty).await;
    relay_rows(&chain, started, &relay).await;
    chain.shutdown();
}

/// Live-relay inserts seen as `MempoolTx` events (the bootstrap emits none).
struct RelayWatch {
    inserts: Arc<AtomicU64>,
    first_ms: Arc<AtomicU64>,
}

fn watch_relay(chain: &Arc<Chain>, started: Instant) -> RelayWatch {
    let watch = RelayWatch {
        inserts: Arc::new(AtomicU64::new(0)),
        first_ms: Arc::new(AtomicU64::new(NO_EVENT)),
    };
    let mut events = chain.subscribe();
    let (inserts, first_ms) = (Arc::clone(&watch.inserts), Arc::clone(&watch.first_ms));
    tokio::spawn(async move {
        while let Ok(event) = events.recv().await {
            if !matches!(event, ChainEvent::MempoolTx { .. }) {
                continue;
            }
            let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(NO_EVENT - 1);
            let _ =
                first_ms.compare_exchange(NO_EVENT, elapsed, Ordering::SeqCst, Ordering::SeqCst);
            inserts.fetch_add(1, Ordering::SeqCst);
        }
    });
    watch
}

fn core_rpc() -> RpcClient {
    let cfg = RpcConfig::new(
        env("ABYSS_RPC_URL"),
        env("ABYSS_RPC_USER"),
        env("ABYSS_RPC_PASS"),
    );
    RpcClient::new(cfg).expect("rpc client")
}

/// A txid that entered Core's mempool during `FRESH_TX_GAP`.
async fn fresh_core_txid(rpc: &RpcClient) -> Txid {
    let before: HashSet<Txid> = rpc
        .getrawmempool_txids()
        .await
        .expect("getrawmempool")
        .into_iter()
        .collect();
    tokio::time::sleep(FRESH_TX_GAP).await;
    let after = rpc.getrawmempool_txids().await.expect("getrawmempool");
    after
        .into_iter()
        .find(|t| !before.contains(t))
        .expect("no new transaction entered Core's mempool during the gap")
}

/// Relay inserts within `RELAY_WINDOW` of the start, and the page of a just-announced tx.
async fn relay_rows(chain: &Chain, started: Instant, relay: &RelayWatch) {
    let rpc = core_rpc();
    let txid = fresh_core_txid(&rpc).await;
    let (detail, cold) = timed(chain.tx(txid), "unconfirmed tx").await;
    let (_, warm) = timed(chain.tx(txid), "unconfirmed tx (again)").await;
    let resolved = detail.inputs.iter().filter(|i| i.value.is_some()).count();
    tokio::time::sleep((started + RELAY_WINDOW).saturating_duration_since(Instant::now())).await;
    let inserts = relay.inserts.load(Ordering::SeqCst);
    let first = relay.first_ms.load(Ordering::SeqCst);
    let mut report = Report::default();
    report.row(
        "live relay inserts (60 s)",
        Duration::from_millis(if first == NO_EVENT { 0 } else { first }),
        None,
        format!("{inserts} inserted; cold = first insert after start"),
    );
    report.row(
        "unconfirmed tx page",
        cold,
        Some(warm),
        format!(
            "fee {:?}, prevouts {resolved}/{} resolved, in model: {}",
            detail.fee,
            detail.inputs.len(),
            chain
                .mempool_recent(100)
                .value
                .iter()
                .any(|t| t.txid == txid)
        ),
    );
    report.print();
    assert!(
        inserts > 0,
        "no transaction reached the pool by live relay in {RELAY_WINDOW:?}"
    );
    assert!(
        resolved == detail.inputs.len() && detail.fee.is_some(),
        "prevouts or fee unresolved"
    );
}

/// Records when the mempool snapshot first held a transaction, measured from `started`.
fn watch_mempool(chain: &Arc<Chain>, started: Instant) -> Arc<Mutex<Option<Duration>>> {
    let first = Arc::new(Mutex::new(None));
    let (chain, slot) = (Arc::clone(chain), Arc::clone(&first));
    tokio::spawn(async move {
        while chain.mempool().value.count == 0 {
            tokio::time::sleep(MEMPOOL_WATCH_POLL).await;
        }
        *slot.lock().expect("watch slot") = Some(started.elapsed());
    });
    first
}

/// `started` is the moment `Chain::start` returned: the engine is up and the mempool feed runs.
async fn mempool_rows(
    chain: &Chain,
    report: &mut Report,
    started: Instant,
    first_nonempty: &Mutex<Option<Duration>>,
) {
    let deadline = started + MEMPOOL_BUDGET;
    while first_nonempty.lock().expect("watch slot").is_none() && Instant::now() < deadline {
        tokio::time::sleep(MEMPOOL_WATCH_POLL).await;
    }
    let first = *first_nonempty.lock().expect("watch slot");
    let mempool = chain.mempool().value;
    let note = format!("{} txs, {} vB", mempool.count, mempool.vsize);
    report.row(
        "mempool first non-empty",
        first.unwrap_or_default(),
        None,
        note,
    );
    match chain.mempool_bootstrap_stats() {
        Some(b) => report.row(
            "mempool bootstrap finished",
            b.finished_after_start,
            None,
            format!(
                "{}/{} txs, getrawmempool {:.0} ms, inv wait {:.1} s",
                b.loaded,
                b.listed,
                b.snapshot.as_secs_f64() * 1000.0,
                b.inv_wait.as_secs_f64()
            ),
        ),
        None => report.row(
            "mempool bootstrap finished",
            Duration::ZERO,
            None,
            format!("NOT finished yet, {} txs loaded so far", mempool.count),
        ),
    }
    report.print();
    assert!(
        first.is_some_and(|t| t <= MEMPOOL_BUDGET),
        "mempool snapshot still empty {MEMPOOL_BUDGET:?} after engine start"
    );
}

/// Bootstrap throughput for several batch sizes (one engine start each).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live: needs ABYSS_ELECTRS_DB, ABYSS_SECONDARY_DIR, ABYSS_RPC_*, ABYSS_P2P_ADDR (scripts/ps4-test.sh)"]
async fn live_mempool_bootstrap_throughput_by_batch_size() {
    eprintln!("\nbatch  listed  loaded  getrawmempool  inv wait  first tx  total   tx/s  RSS MiB");
    for batch in BATCH_SIZES {
        let scratch = Scratch(
            PathBuf::from(SCRATCH_ROOT).join(format!("boot-{batch}-{}", std::process::id())),
        );
        let mut cfg = live_config(&scratch.0);
        cfg.mempool_bootstrap_batch = batch;
        cfg.warm_blocks = 0;
        cfg.warm_resolve_blocks = 0;
        let chain = Chain::start(cfg).await.expect("engine start");
        let started = Instant::now();
        let first = watch_mempool(&chain, started);
        let stats = wait_for_bootstrap(&chain).await;
        print_bootstrap_line(batch, &stats, *first.lock().expect("watch slot"));
        chain.shutdown();
    }
}

async fn wait_for_bootstrap(chain: &Chain) -> abyss_chain::BootstrapStats {
    let started = Instant::now();
    while started.elapsed() < BOOTSTRAP_WAIT {
        if let Some(stats) = chain.mempool_bootstrap_stats() {
            return stats;
        }
        tokio::time::sleep(RESOLVE_POLL).await;
    }
    panic!("mempool bootstrap did not finish within {BOOTSTRAP_WAIT:?}");
}

fn print_bootstrap_line(batch: usize, b: &abyss_chain::BootstrapStats, first: Option<Duration>) {
    let fetch =
        b.finished_after_start.as_secs_f64() - b.snapshot.as_secs_f64() - b.inv_wait.as_secs_f64();
    eprintln!(
        "{batch:>5} {:>7} {:>7} {:>11.0} ms {:>7.1} s {:>7.1} s {:>6.1} s {:>6.0} {:>8.1}",
        b.listed,
        b.loaded,
        b.snapshot.as_secs_f64() * 1000.0,
        b.inv_wait.as_secs_f64(),
        first.map_or(f64::NAN, |d| d.as_secs_f64()),
        b.finished_after_start.as_secs_f64(),
        b.loaded as f64 / fetch.max(0.001),
        rss_mib()
    );
}
