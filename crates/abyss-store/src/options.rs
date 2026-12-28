//! RocksDB tuning for the PS4: AMD Jaguar 1.6 GHz, ~5 GB shared RAM, a spinning disk.
//!
//! Choices and why:
//! * **Bloom filters (10 bits/key)** on every point-lookup CF: a cache miss
//!   (the common first probe for a tx or outspend) must cost zero disk seeks.
//! * **16 KiB blocks + LZ4, ZSTD only at the bottommost level**: fewer, larger
//!   reads per seek; LZ4 is nearly free on the weak CPU, ZSTD squeezes the
//!   ~90 % of data that sits in the last level and is rewritten rarely.
//! * **Index and filter blocks live in the table readers, not the block cache**
//!   (`max_open_files = -1` keeps every reader open): they stay resident
//!   (~100 MB at the 20 GiB budget) and a data-block eviction can never turn
//!   into an extra seek to re-read a filter. The shared LRU cache holds data only.
//! * **`optimize_filters_for_hits`** only on CFs that are read after a
//!   directory lookup proves existence (block tx chunks, address chunks): it
//!   skips bottommost filters (~10x less filter memory). It is deliberately
//!   off for `txs`, `blocks`, `outspends` and `addr_state`, where misses are
//!   the normal case.
//! * **Fixed 32-byte prefix extractor** on chunked CFs (`hash ‖ index`): range
//!   reads of one owner's chunks skip every SST whose prefix bloom misses.
//! * **Headers**: uncompressed (hashes do not compress), no bloom, readahead
//!   scan for the 977 k-row startup load.
//! * **Compaction readahead 2 MiB, 3 background jobs, 64 MiB total memtables**:
//!   sequential compaction reads on an HDD, few threads on 8 slow cores.
//! * **WAL without fsync per write**: this is a cache; a crash loses at most
//!   the last unflushed writes, which the engine simply refetches.

use rocksdb::{BlockBasedOptions, Cache, DBCompressionType, Options, SliceTransform};

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;
const BLOCK_SIZE: usize = 16 * KIB;
const BLOOM_BITS_PER_KEY: f64 = 10.0;
const WRITE_BUFFER_BYTES: usize = 16 * MIB;
const MAX_WRITE_BUFFERS: i32 = 3;
const TARGET_FILE_BYTES: u64 = 64 * MIB as u64;
const LEVEL_BASE_BYTES: u64 = 256 * MIB as u64;
const ZSTD_LEVEL: i32 = 3;
const ZSTD_WINDOW_BITS: i32 = -14;
const OWNER_PREFIX_LEN: usize = 32;
const DB_WRITE_BUFFER_BYTES: usize = 64 * MIB;
const MAX_WAL_BYTES: u64 = 128 * MIB as u64;
const COMPACTION_READAHEAD: usize = 2 * MIB;
const BACKGROUND_JOBS: i32 = 3;
const SYNC_EVERY_BYTES: u64 = MIB as u64;
const KEPT_LOG_FILES: usize = 4;

/// Store configuration.
#[derive(Debug, Clone)]
pub struct StoreConfig {
    /// Byte budget of evictable records (default 20 GiB).
    pub budget_bytes: u64,
    /// Shared block cache size (default 256 MiB).
    pub cache_bytes: usize,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            budget_bytes: 20 * 1024 * MIB as u64,
            cache_bytes: 256 * MIB,
        }
    }
}

/// How a column family is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Profile {
    /// Point lookups where misses are common.
    Point,
    /// `owner ‖ index` chunks read after existence is known, or range-read per owner.
    Chunked { hit_only: bool },
    /// Sequentially scanned, incompressible.
    Scan,
    /// Small ordered index, iterated only.
    Index,
}

pub(crate) fn db_options() -> Options {
    let mut o = Options::default();
    o.create_if_missing(true);
    o.create_missing_column_families(true);
    o.set_max_open_files(-1);
    o.set_max_background_jobs(BACKGROUND_JOBS);
    o.set_bytes_per_sync(SYNC_EVERY_BYTES);
    o.set_db_write_buffer_size(DB_WRITE_BUFFER_BYTES);
    o.set_max_total_wal_size(MAX_WAL_BYTES);
    o.set_compaction_readahead_size(COMPACTION_READAHEAD);
    o.set_keep_log_file_num(KEPT_LOG_FILES);
    o
}

pub(crate) fn cf_options(profile: Profile, cache: &Cache) -> Options {
    let mut o = Options::default();
    let mut table = BlockBasedOptions::default();
    table.set_block_size(BLOCK_SIZE);
    table.set_block_cache(cache);
    table.set_cache_index_and_filter_blocks(false);
    o.set_write_buffer_size(WRITE_BUFFER_BYTES);
    o.set_max_write_buffer_number(MAX_WRITE_BUFFERS);
    o.set_target_file_size_base(TARGET_FILE_BYTES);
    o.set_max_bytes_for_level_base(LEVEL_BASE_BYTES);
    o.set_level_compaction_dynamic_level_bytes(true);
    match profile {
        Profile::Scan => o.set_compression_type(DBCompressionType::None),
        _ => compress(&mut o),
    }
    match profile {
        Profile::Point => table.set_bloom_filter(BLOOM_BITS_PER_KEY, false),
        Profile::Chunked { hit_only } => {
            table.set_bloom_filter(BLOOM_BITS_PER_KEY, false);
            o.set_prefix_extractor(SliceTransform::create_fixed_prefix(OWNER_PREFIX_LEN));
            o.set_optimize_filters_for_hits(hit_only);
        }
        Profile::Scan | Profile::Index => {}
    }
    o.set_block_based_table_factory(&table);
    o
}

fn compress(o: &mut Options) {
    o.set_compression_type(DBCompressionType::Lz4);
    o.set_bottommost_compression_type(DBCompressionType::Zstd);
    o.set_compression_options(ZSTD_WINDOW_BITS, ZSTD_LEVEL, 0, 0);
}
