//! Performance measurements (`cargo test -p abyss-store --release --test bench -- --ignored --nocapture`).
//! On the PS4: `scripts/ps4-test.sh abyss-store bench --nocapture`.

mod common;

use abyss_core::Height;
use abyss_store::{Store, StoreConfig};
use common::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BUNDLES: u32 = 12;
const TXS_PER_BUNDLE: u64 = 5_000;
const AVG_RAW_LEN: usize = 600;
const HISTORY_ENTRIES: u32 = 150_000;
const HEADER_COUNT: u32 = 977_000;
const GET_SAMPLES: usize = 3_000;
const PAGE_SAMPLES: usize = 400;
const PAGE_LIMIT: usize = 50;

struct BenchDir(PathBuf);

impl BenchDir {
    fn new() -> Self {
        let parent = std::env::var_os("ABYSS_SECONDARY_DIR")
            .and_then(|p| PathBuf::from(p).parent().map(PathBuf::from))
            .unwrap_or_else(std::env::temp_dir);
        let dir = parent.join(format!("bench-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create bench dir");
        Self(dir)
    }
}

impl Drop for BenchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

fn report(name: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let pick = |q: f64| samples[((samples.len() as f64 * q) as usize).min(samples.len() - 1)];
    println!(
        "BENCH {name:<40} n={:<5} p50={:>10.3?} p99={:>10.3?} max={:>10.3?}",
        samples.len(),
        pick(0.5),
        pick(0.99),
        samples[samples.len() - 1]
    );
}

fn timed<T>(f: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let value = f();
    (value, start.elapsed())
}

fn random_txids(rng: &mut Lcg, count: usize) -> Vec<abyss_core::Txid> {
    (0..count)
        .map(|_| {
            let height = 1 + (rng.next() % u64::from(BUNDLES)) as u32;
            txid((u64::from(height) << 20) + rng.next() % TXS_PER_BUNDLE)
        })
        .collect()
}

fn bench_bundles(store: &Store) {
    let mut samples = Vec::new();
    for height in 1..=BUNDLES {
        let (_, took) = timed(|| put_bundle(store, height, TXS_PER_BUNDLE, AVG_RAW_LEN));
        samples.push(took);
    }
    report("put_block_bundle (5000 txs)", samples);
    let stats = store.stats().expect("stats");
    println!(
        "BENCH logical bytes after bundles: {} ({} txs)",
        stats.bytes, stats.txs
    );
}

fn bench_get_tx(store: &Store, label: &str, rng: &mut Lcg) {
    let ids = random_txids(rng, GET_SAMPLES);
    let samples = ids
        .iter()
        .map(|id| timed(|| store.get_tx(id).expect("get").expect("present")).1)
        .collect();
    report(label, samples);
}

fn bench_address(store: &Store) {
    let sh = script(1);
    for start in (0..HISTORY_ENTRIES).step_by(10_000) {
        let batch: Vec<_> = (start..start + 10_000)
            .map(|i| entry(i / 3, i % 3))
            .collect();
        let scan = abyss_store::AddressScan {
            as_of_height: start / 3,
            complete: true,
            scanned_heights: 1,
            total_heights: 1,
        };
        store
            .address_append(&sh, scan, &batch, &[])
            .expect("append");
    }
    let mut rng = Lcg(7);
    let mut samples = Vec::new();
    for _ in 0..PAGE_SAMPLES {
        let cursor = (rng.next() % u64::from(HISTORY_ENTRIES / 3)) as u32;
        samples.push(
            timed(|| {
                store
                    .address_newest_page(&sh, Some((cursor, 0)), PAGE_LIMIT)
                    .expect("page")
            })
            .1,
        );
    }
    report("address newest_page (150k, random cursor)", samples);
    let newest = (0..PAGE_SAMPLES)
        .map(|_| {
            timed(|| {
                store
                    .address_newest_page(&sh, None, PAGE_LIMIT)
                    .expect("page")
            })
            .1
        })
        .collect();
    report("address newest_page (150k, newest)", newest);
}

fn bench_headers(path: &std::path::Path, config: &StoreConfig) {
    let store = Store::open(path, config.clone()).expect("open");
    let headers: Vec<_> = (0..HEADER_COUNT)
        .map(|h| (Height(h), header_bytes(h)))
        .collect();
    for chunk in headers.chunks(50_000) {
        store.put_headers(chunk).expect("put headers");
    }
    drop(store);
    let store = Store::open(path, config.clone()).expect("reopen");
    let (loaded, took) = timed(|| store.load_headers().expect("load"));
    assert_eq!(loaded.len(), HEADER_COUNT as usize);
    println!("BENCH load_headers ({HEADER_COUNT} headers, after reopen)  {took:.3?}");
}

fn header_bytes(h: u32) -> [u8; 80] {
    let mut raw = [0u8; 80];
    let mut state = u64::from(h).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    for byte in &mut raw {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = state as u8;
    }
    raw
}

#[test]
#[ignore = "benchmark: run explicitly with --ignored --nocapture"]
fn bench_store() {
    let dir = BenchDir::new();
    let config = StoreConfig::default();
    let db = dir.0.join("main");
    let store = Store::open(&db, config.clone()).expect("open");
    let mut rng = Lcg(42);
    bench_bundles(&store);
    bench_get_tx(&store, "get_tx (hot, same process)", &mut rng);
    bench_address(&store);
    drop(store);
    let store = Store::open(&db, config.clone()).expect("reopen");
    bench_get_tx(&store, "get_tx (after reopen, cold block cache)", &mut rng);
    drop(store);
    bench_headers(&dir.0.join("headers"), &config);
}
