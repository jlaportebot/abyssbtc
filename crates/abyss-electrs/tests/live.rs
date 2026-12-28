//! Live tests against the real electrs DB on the PS4. Run via `scripts/ps4-test.sh abyss-electrs`.

use abyss_core::{Height, ScriptHash};
use abyss_electrs::{ElectrsIndex, IndexOptions};
use bitcoin::hashes::Hash;
use bitcoin::{OutPoint, Txid};
use std::path::PathBuf;
use std::str::FromStr;
use std::time::{Duration, Instant};

const GENESIS: &str = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";
const BLOCK_57043: &str = "00000000152340ca42227603908689183edc47355204e7aca59383b0aaac1fd8";
const PIZZA_TXID: &str = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d";
const PIZZA_HEIGHT: u32 = 57_043;
/// Genesis coinbase pays this P2PK script (Satoshi's key).
const GENESIS_P2PK: &str = "4104678afdb0fe5548271967f1a67130b7105cd6a828e03909a67962e0ea1f61deb649f6bc3f4cef38c4f35504e51ec112de5c384df7ba0b8d578a4c702b6bf11d5fac";
/// P2PKH of the same key's hash160 (1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa).
const GENESIS_P2PKH: &str = "76a91462e907b15cbf27d5425399ebf6f0fb50ebb88f1888ac";
const MIN_GENESIS_FUNDING_ROWS: usize = 27_000;
/// Upper bound for the first post-genesis payment to the genesis address (observed: 123 723).
const FIRST_GENESIS_ADDRESS_PAYMENT_BOUND: u32 = 200_000;
const TXID_SAMPLES: usize = 1_000;
const FUNDING_SAMPLES: usize = 200;
const SPENDING_SAMPLES: usize = 200;

fn env_path(name: &str) -> PathBuf {
    PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("{name} must be set")))
}

fn open_with(opts: &IndexOptions) -> (ElectrsIndex, Duration) {
    let started = Instant::now();
    let index = ElectrsIndex::open_secondary(
        &env_path("ABYSS_ELECTRS_DB"),
        &env_path("ABYSS_SECONDARY_DIR"),
        opts,
    )
    .expect("open secondary");
    (index, started.elapsed())
}

fn rss_mib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("proc status");
    let kib: u64 = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("VmRSS");
    kib / 1024
}

fn script_hash(script_hex: &str) -> ScriptHash {
    ScriptHash::of(&hex::decode(script_hex).expect("hex"))
}

#[test]
#[ignore = "live: electrs DB"]
fn live_headers_and_known_lookups() {
    let (index, open_time) = open_with(&IndexOptions::default());
    println!("open: {open_time:?}");
    let tip = index.tip_hash().expect("tip").expect("tip row exists");
    let headers = index.load_headers().expect("headers");
    assert_eq!(headers.last().expect("non-empty").block_hash(), tip);
    assert_eq!(headers[0].block_hash().to_string(), GENESIS);
    assert_eq!(
        headers[PIZZA_HEIGHT as usize].block_hash().to_string(),
        BLOCK_57043
    );
    println!(
        "headers: {} (tip height {})",
        headers.len(),
        headers.len() - 1
    );

    let pizza = Txid::from_str(PIZZA_TXID).expect("txid");
    assert!(index
        .txid_heights(&pizza)
        .expect("txid")
        .contains(&Height(PIZZA_HEIGHT)));
    let spent = index.spending_heights_for_tx(&pizza, 1).expect("spending");
    assert_eq!(spent.len(), 1);
    assert!(
        spent[0].iter().any(|h| h.0 > PIZZA_HEIGHT),
        "pizza output is spent later: {:?}",
        spent[0]
    );
    let single = index
        .spending_heights(&OutPoint {
            txid: pizza,
            vout: 0,
        })
        .expect("single");
    assert_eq!(single, spent[0]);

    for script in [GENESIS_P2PK, GENESIS_P2PKH] {
        let rows = index
            .funding_heights(&script_hash(script))
            .expect("funding");
        println!("genesis script funding rows: {}", rows.len());
        if rows.len() >= MIN_GENESIS_FUNDING_ROWS {
            // electrs never indexes the genesis block (its header row is absent too), so the
            // first funding row of the genesis address is its first later payment, not height 0.
            assert!(
                rows[0] > Height(0),
                "genesis block is not indexed by electrs"
            );
            assert!(rows[0] < Height(FIRST_GENESIS_ADDRESS_PAYMENT_BOUND));
            assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
            return;
        }
    }
    panic!("no genesis script reached {MIN_GENESIS_FUNDING_ROWS} funding rows");
}

#[test]
#[ignore = "live: electrs DB"]
fn live_catch_up_cost_20x() {
    let (index, _) = open_with(&IndexOptions::default());
    let mut times: Vec<Duration> = (0..20)
        .map(|_| {
            let started = Instant::now();
            index.catch_up().expect("catch up");
            let elapsed = started.elapsed();
            std::thread::sleep(Duration::from_millis(500));
            elapsed
        })
        .collect();
    times.sort();
    println!(
        "catch_up x20: min {:?} p50 {:?} max {:?}",
        times[0], times[10], times[19]
    );
    let pizza = Txid::from_str(PIZZA_TXID).expect("txid");
    assert!(index
        .txid_heights(&pizza)
        .expect("txid")
        .contains(&Height(PIZZA_HEIGHT)));
}

/// Cold lookups per run of [`live_has_funding_readers`].
const COLD_LOOKUPS: usize = 200;

/// How long `COLD_LOOKUPS` existence probes take with 1, 4 and 8 readers. Each run asks for
/// scripts of its own (nearly all absent), so none is served from the cache of the one before.
#[test]
#[ignore = "live: electrs DB"]
fn live_has_funding_readers() {
    let (index, _) = open_with(&IndexOptions::default());
    let seed = u64::from(std::process::id());
    for (run, readers) in (0u64..).zip([1usize, 4, 8]) {
        let scripts: Vec<ScriptHash> = (0..COLD_LOOKUPS as u64)
            .map(|n| ScriptHash::of(&[seed, run, n].map(u64::to_le_bytes).concat()))
            .collect();
        let started = Instant::now();
        let found = index.has_funding_many(&scripts, readers).expect("lookups");
        println!(
            "has_funding x{COLD_LOOKUPS}, {readers} readers: {:?}",
            started.elapsed()
        );
        assert_eq!(found.len(), COLD_LOOKUPS);
    }
}

fn percentile(sorted: &[Duration], pct: usize) -> Duration {
    sorted[(sorted.len() * pct / 100).min(sorted.len() - 1)]
}

fn timed<T>(label: &str, items: &[T], mut each: impl FnMut(&T)) {
    let mut times: Vec<Duration> = items
        .iter()
        .map(|item| {
            let started = Instant::now();
            each(item);
            started.elapsed()
        })
        .collect();
    times.sort();
    println!(
        "  {label:<10} n={:<5} p50 {:>9.3?} p99 {:>9.3?} max {:>9.3?}  rss {} MiB",
        times.len(),
        percentile(&times, 50),
        percentile(&times, 99),
        times[times.len() - 1],
        rss_mib()
    );
}

fn prefix_txid(prefix: [u8; 8]) -> Txid {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&prefix);
    Txid::from_byte_array(bytes)
}

fn prefix_script(prefix: [u8; 8]) -> ScriptHash {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&prefix);
    ScriptHash(bytes)
}

#[test]
#[ignore = "live: electrs DB"]
fn live_benchmark() {
    let cache_index = std::env::var("ABYSS_CACHE_INDEX").is_ok_and(|v| v == "1");
    let opts = IndexOptions {
        cache_index_and_filter_blocks: cache_index,
        pin_top_level_index: cache_index,
        ..IndexOptions::default()
    };
    println!(
        "== benchmark: cache_index_and_filter_blocks={cache_index} rss at start {} MiB",
        rss_mib()
    );
    let (index, open_time) = open_with(&opts);
    println!("  open       {open_time:?}  rss {} MiB", rss_mib());
    let started = Instant::now();
    let headers = index.load_headers().expect("headers");
    println!(
        "  load_headers {:?} ({} headers) rss {} MiB",
        started.elapsed(),
        headers.len(),
        rss_mib()
    );
    drop(headers);

    println!("-- cold: random (mostly absent) prefixes, blocks never read before");
    let random = |n: usize, seed: u64| -> Vec<[u8; 8]> {
        let mut state = seed | 1;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_be_bytes()
            })
            .collect()
    };
    timed("txid", &random(TXID_SAMPLES, 0xabcd_ef01), |p| {
        index.txid_heights(&prefix_txid(*p)).expect("txid");
    });
    timed("funding", &random(FUNDING_SAMPLES, 0x0bad_cafe), |p| {
        index.funding_heights(&prefix_script(*p)).expect("funding");
    });
    timed("spending", &random(SPENDING_SAMPLES, 0x5eed_5eed), |p| {
        index
            .spending_heights(&OutPoint {
                txid: prefix_txid(*p),
                vout: 0,
            })
            .expect("spending");
    });
    let txids = index
        .sample_row_prefixes("txid", TXID_SAMPLES, 0x9e37_79b9)
        .expect("sample");
    let fundings = index
        .sample_row_prefixes("funding", FUNDING_SAMPLES, 0x7f4a_7c15)
        .expect("sample");
    let spendings = index
        .sample_row_prefixes("spending", SPENDING_SAMPLES, 0x1234_5679)
        .expect("sample");
    for pass in [
        "existing rows, first pass (block cache cold, OS page cache warm)",
        "existing rows, second pass",
    ] {
        println!("-- {pass}");
        timed("txid", &txids, |p| {
            assert!(!index
                .txid_heights(&prefix_txid(*p))
                .expect("txid")
                .is_empty());
        });
        timed("funding", &fundings, |p| {
            assert!(!index
                .funding_heights(&prefix_script(*p))
                .expect("funding")
                .is_empty());
        });
        timed("spending", &spendings, |p| {
            let outpoint = OutPoint {
                txid: prefix_txid(*p),
                vout: 0,
            };
            assert!(!index
                .spending_heights(&outpoint)
                .expect("spending")
                .is_empty());
        });
    }
    let stats = index.approximate_stats();
    println!(
        "  stats: sst_files {} table_readers {} MiB cache {}/{} MiB",
        stats.sst_files,
        stats.table_readers_bytes >> 20,
        stats.block_cache_usage_bytes >> 20,
        stats.block_cache_capacity_bytes >> 20
    );
    for cf in &stats.column_families {
        println!(
            "    {:<9} keys~{:<12} sst {:<5} {} MiB",
            cf.name,
            cf.estimated_keys,
            cf.sst_files,
            cf.sst_bytes >> 20
        );
    }
}
