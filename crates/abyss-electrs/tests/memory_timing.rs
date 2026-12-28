//! Allocator memory and read latency of an electrs-shaped workload. Not a
//! pass/fail test: it prints numbers, and glibc reads its arena settings at
//! process start, so compare runs with different environments:
//!
//! `MALLOC_ARENA_MAX=2 cargo test -p abyss-electrs -j 2 --release
//!  --test memory_timing -- --ignored --nocapture`
//!
//! `ABYSS_MEM_DIR` keeps the generated database between runs.

use abyss_electrs::{ElectrsIndex, IndexOptions};
use rocksdb::{ColumnFamilyDescriptor, Options, SliceTransform, WriteBatch, DB};
use std::path::{Path, PathBuf};
use std::time::Instant;

const CFS: [&str; 6] = [
    "default", "config", "headers", "txid", "funding", "spending",
];
/// Rows per column family: about 250 MiB of tables, larger than the block cache.
const ROWS: u64 = 4_000_000;
const ROWS_PER_BATCH: u64 = 10_000;
/// Smaller than the data, so the caches evict all the time as they do on a full index.
const CACHE_BYTES: usize = 24 << 20;
const STORE_CACHE_BYTES: usize = 64 << 20;
/// Records of the store-like database, from a small tx to a large block's tx list.
const RECORDS: u64 = 12_000;
const MAX_RECORD_BYTES: u64 = 96 << 10;
/// Every n-th lookup rewrites a record, which churns memtables and compactions.
const WRITE_EVERY: u64 = 64;
/// Threads reading at once, like a busy tokio blocking pool on an 8-core box.
const THREADS: usize = 64;
const LOOKUPS_PER_THREAD: usize = 6_000;

fn scramble(n: u64) -> [u8; 8] {
    n.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_be_bytes()
}

fn cf_options(name: &str) -> Options {
    let mut opts = Options::default();
    if name != "default" && name != "config" {
        opts.set_prefix_extractor(SliceTransform::create_fixed_prefix(8));
    }
    opts
}

fn build(path: &Path) {
    let mut db_opts = Options::default();
    db_opts.create_if_missing(true);
    db_opts.create_missing_column_families(true);
    let cfs = CFS.map(|name| ColumnFamilyDescriptor::new(name, cf_options(name)));
    let db = DB::open_cf_descriptors(&db_opts, path, cfs).expect("primary");
    let handle = db.cf_handle("txid").expect("cf");
    for start in (0..ROWS).step_by(ROWS_PER_BATCH as usize) {
        let mut batch = WriteBatch::default();
        for n in start..start + ROWS_PER_BATCH {
            let mut key = scramble(n).to_vec();
            key.extend_from_slice(&(n as u32).to_le_bytes());
            batch.put_cf(handle, key, b"");
        }
        db.write(batch).expect("write");
    }
    db.flush_cf(handle).expect("flush");
    db.compact_range_cf(handle, None::<&[u8]>, None::<&[u8]>);
}

/// A record of the store-like database; its size and bytes follow from its number.
fn record(n: u64) -> Vec<u8> {
    let len = 200 + u64::from_be_bytes(scramble(n + 7)) % MAX_RECORD_BYTES;
    let mut state = n | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

fn open_store(path: &Path) -> DB {
    let cache = rocksdb::Cache::new_lru_cache(STORE_CACHE_BYTES);
    let mut table = rocksdb::BlockBasedOptions::default();
    table.set_block_cache(&cache);
    table.set_block_size(16 << 10);
    let mut opts = Options::default();
    opts.create_if_missing(true);
    opts.set_max_open_files(-1);
    opts.set_write_buffer_size(32 << 20);
    opts.set_block_based_table_factory(&table);
    let db = DB::open(&opts, path).expect("store");
    if db.get(0u64.to_be_bytes()).expect("get").is_none() {
        for n in 0..RECORDS {
            db.put(n.to_be_bytes(), record(n)).expect("put");
        }
        db.flush().expect("flush");
    }
    db
}

fn status_kib(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("proc status");
    status
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|rest| rest.split_whitespace().nth(1))
        .and_then(|kib| kib.parse().ok())
        .unwrap_or(0)
}

/// Random lookups from one thread; returns their durations in nanoseconds.
fn lookups(index: &ElectrsIndex, store: &DB, seed: u64) -> Vec<u64> {
    use abyss_core::Txid;
    use bitcoin::hashes::Hash;
    let mut state = seed | 1;
    (0..LOOKUPS_PER_THREAD)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let mut txid = [0u8; 32];
            txid[..8].copy_from_slice(&scramble(state % ROWS));
            let started = Instant::now();
            let found = index
                .txid_heights(&Txid::from_byte_array(txid))
                .expect("lookup");
            assert!(!found.is_empty());
            let elapsed = started.elapsed().as_nanos() as u64;
            touch_store(store, state);
            elapsed
        })
        .collect()
}

/// Read one record, now and then rewrite it: allocations of very different sizes.
fn touch_store(store: &DB, state: u64) {
    let n = (state >> 8) % RECORDS;
    let value = store.get(n.to_be_bytes()).expect("get").expect("record");
    if state % WRITE_EVERY == 0 {
        store.put(n.to_be_bytes(), value).expect("put");
    }
}

fn database_dir(scratch: &tempfile::TempDir) -> PathBuf {
    let dir = std::env::var_os("ABYSS_MEM_DIR")
        .map_or_else(|| scratch.path().to_path_buf(), PathBuf::from);
    if !dir.join("primary/CURRENT").exists() {
        std::fs::create_dir_all(&dir).expect("dir");
        build(&dir.join("primary"));
    }
    dir
}

#[test]
#[ignore = "timing: run by hand, one environment per process"]
fn reports_memory_and_lookup_latency() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let dir = database_dir(&scratch);
    let opts = IndexOptions {
        block_cache_bytes: CACHE_BYTES,
        ..IndexOptions::default()
    };
    let index = ElectrsIndex::open_secondary(&dir.join("primary"), &dir.join("secondary"), &opts)
        .expect("secondary");
    let store = open_store(&dir.join("store"));
    let before = status_kib("RssAnon");
    let started = Instant::now();
    let mut nanos: Vec<u64> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..THREADS)
            .map(|t| {
                let (index, store) = (&index, &store);
                scope.spawn(move || {
                    lookups(index, store, scramble(t as u64 + 1)[0] as u64 + t as u64)
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("join"))
            .collect()
    });
    let wall = started.elapsed();
    nanos.sort_unstable();
    let at = |q: f64| nanos[((nanos.len() - 1) as f64 * q) as usize] as f64 / 1_000.0;
    let stats = index.approximate_stats();
    println!(
        "MALLOC_ARENA_MAX={} rss_anon_before={} MiB after={} MiB swap={} MiB cache={} MiB readers={} MiB \
         p50={:.1}us p99={:.1}us p999={:.1}us wall={:.1}s",
        std::env::var("MALLOC_ARENA_MAX").unwrap_or_else(|_| "default".into()),
        before / 1024,
        status_kib("RssAnon") / 1024,
        status_kib("VmSwap") / 1024,
        stats.block_cache_usage_bytes >> 20,
        stats.table_readers_bytes >> 20,
        at(0.50),
        at(0.99),
        at(0.999),
        wall.as_secs_f64(),
    );
}
