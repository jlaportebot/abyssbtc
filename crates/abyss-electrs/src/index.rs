//! The read-only secondary view.

use crate::error::IndexError;
use crate::headers::order_chain;
use crate::keys::{prefix_successor, row_height, ROW_LEN};
use crate::options::IndexOptions;
use crate::stats::{CfStats, IndexStats};
use abyss_core::hash::{spending_prefix, txid_prefix, HASH_PREFIX_LEN};
use abyss_core::{Height, ScriptHash};
use bitcoin::block::Header;
use bitcoin::hashes::Hash;
use bitcoin::{BlockHash, OutPoint, Txid};
use rocksdb::{
    BlockBasedOptions, Cache, ColumnFamily, ColumnFamilyDescriptor, DBRawIteratorWithThreadMode,
    Options, ReadOptions, SliceTransform, DB,
};
use smallvec::SmallVec;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use tracing::{debug, warn};

const CF_DEFAULT: &str = "default";
const CF_CONFIG: &str = "config";
const CF_HEADERS: &str = "headers";
const CF_TXID: &str = "txid";
const CF_FUNDING: &str = "funding";
const CF_SPENDING: &str = "spending";
const ALL_CFS: [&str; 6] = [
    CF_DEFAULT,
    CF_CONFIG,
    CF_HEADERS,
    CF_TXID,
    CF_FUNDING,
    CF_SPENDING,
];
/// Column families electrs gave a fixed 8-byte prefix extractor.
const PREFIXED_CFS: [&str; 4] = [CF_HEADERS, CF_TXID, CF_FUNDING, CF_SPENDING];
/// Key of the tip hash row in the `headers` CF.
const TIP_KEY: &[u8] = b"T";
const HEADER_LEN: usize = 80;
/// RocksDB's `max_open_files = -1`: keep every SST open so files the primary compacts
/// away stay readable until the next `catch_up`.
const UNLIMITED_OPEN_FILES: i32 = -1;
/// Upper bound on outputs per transaction accepted by `spending_heights_for_tx`
/// (a 4 MB block cannot hold more than ~120k).
const MAX_TX_OUTPUTS: u32 = 1 << 20;
const LSM_LEVELS: usize = 7;

/// Heights of candidate rows for one 8-byte prefix.
pub type Heights = SmallVec<[Height; 2]>;

/// Read-only secondary instance of electrs' RocksDB. Blocking; call from `spawn_blocking`.
pub struct ElectrsIndex {
    db: DB,
    cache: Cache,
    cache_capacity: usize,
    scan_readahead_bytes: usize,
}

impl ElectrsIndex {
    /// Open `primary` (electrs' DB dir, never modified) as a secondary instance whose
    /// private state lives in `secondary`.
    pub fn open_secondary(
        primary: &Path,
        secondary: &Path,
        opts: &IndexOptions,
    ) -> Result<Self, IndexError> {
        if primary == secondary {
            return Err(IndexError::SecondaryIsPrimary(secondary.to_path_buf()));
        }
        std::fs::create_dir_all(secondary).map_err(|source| IndexError::CreateDir {
            path: secondary.to_path_buf(),
            source,
        })?;
        let cache = Cache::new_lru_cache(opts.block_cache_bytes);
        let db_opts = db_options();
        let cfs =
            ALL_CFS.map(|name| ColumnFamilyDescriptor::new(name, cf_options(name, opts, &cache)));
        let db = DB::open_cf_descriptors_as_secondary(&db_opts, primary, secondary, cfs).map_err(
            |source| IndexError::Open {
                primary: primary.to_path_buf(),
                secondary: secondary.to_path_buf(),
                source,
            },
        )?;
        Ok(Self {
            db,
            cache,
            cache_capacity: opts.block_cache_bytes,
            scan_readahead_bytes: opts.scan_readahead_bytes,
        })
    }

    /// Pick up everything the primary wrote since the last call (new rows, new SSTs).
    pub fn catch_up(&self) -> Result<(), IndexError> {
        let started = Instant::now();
        self.db
            .try_catch_up_with_primary()
            .map_err(IndexError::CatchUp)?;
        debug!(
            elapsed_ms = started.elapsed().as_millis(),
            "caught up with electrs primary"
        );
        Ok(())
    }

    /// Hash of the best block electrs has indexed (row `T` of `headers`).
    pub fn tip_hash(&self) -> Result<Option<BlockHash>, IndexError> {
        let cf = self.cf(CF_HEADERS)?;
        let value = self
            .db
            .get_pinned_cf(cf, TIP_KEY)
            .map_err(rocks("tip read"))?;
        let Some(value) = value else { return Ok(None) };
        let bytes: [u8; 32] = value
            .as_ref()
            .try_into()
            .map_err(|_| IndexError::CorruptTip(value.len()))?;
        Ok(Some(BlockHash::from_byte_array(bytes)))
    }

    /// Candidate heights of transactions whose txid starts with `txid`'s 8-byte prefix, ascending.
    pub fn txid_heights(&self, txid: &Txid) -> Result<Heights, IndexError> {
        self.prefix_heights(CF_TXID, txid_prefix(txid))
    }

    /// Candidate heights of outputs paying `script_hash`'s prefix, ascending and deduplicated.
    pub fn funding_heights(&self, script_hash: &ScriptHash) -> Result<Vec<Height>, IndexError> {
        let mut out = Vec::new();
        self.scan_prefix(
            CF_FUNDING,
            script_hash.prefix(),
            self.scan_readahead_bytes,
            |h| out.push(h),
        )?;
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// Whether any output pays `script_hash`'s prefix. Reads the first row only, so it costs the
    /// same for an address paid once and one paid a million times. A prefix collision can make
    /// it true for a script never paid; only a block scan settles that.
    pub fn has_funding(&self, script_hash: &ScriptHash) -> Result<bool, IndexError> {
        let prefix = script_hash.prefix();
        let mut iter = self.iterator(CF_FUNDING, prefix_read_options(prefix, 0))?;
        iter.seek(prefix);
        while iter.valid() {
            if iter.key().and_then(row_height).is_some() {
                return Ok(true);
            }
            warn!(cf = CF_FUNDING, "skipping malformed index row");
            iter.next();
        }
        iter.status().map_err(rocks("funding probe"))?;
        Ok(false)
    }

    /// [`Self::has_funding`] for many scripts, answered in the order given. Up to `readers`
    /// threads take them in key order, so that the disk head moves one way.
    pub fn has_funding_many(
        &self,
        script_hashes: &[ScriptHash],
        readers: usize,
    ) -> Result<Vec<bool>, IndexError> {
        let mut order: Vec<usize> = (0..script_hashes.len()).collect();
        order.sort_unstable_by_key(|i| script_hashes[*i]);
        let next = AtomicUsize::new(0);
        let read = || -> Result<Vec<(usize, bool)>, IndexError> {
            let mut found = Vec::new();
            while let Some(&slot) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
                found.push((slot, self.has_funding(&script_hashes[slot])?));
            }
            Ok(found)
        };
        let mut answers = vec![false; script_hashes.len()];
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..readers.clamp(1, order.len().max(1)))
                .map(|_| scope.spawn(read))
                .collect();
            for thread in threads {
                let found = thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
                found
                    .into_iter()
                    .for_each(|(slot, hit)| answers[slot] = hit);
            }
            Ok(answers)
        })
    }

    /// Candidate heights of inputs spending `outpoint`, ascending.
    pub fn spending_heights(&self, outpoint: &OutPoint) -> Result<Heights, IndexError> {
        self.prefix_heights(CF_SPENDING, spending_prefix(outpoint))
    }

    /// Spending candidates for outputs `0..n_outputs` of `txid` in one forward iteration;
    /// element `i` belongs to vout `i`.
    pub fn spending_heights_for_tx(
        &self,
        txid: &Txid,
        n_outputs: u32,
    ) -> Result<Vec<Heights>, IndexError> {
        if n_outputs > MAX_TX_OUTPUTS {
            return Err(IndexError::TooManyOutputs(n_outputs, MAX_TX_OUTPUTS));
        }
        let base_prefix = spending_prefix(&OutPoint {
            txid: *txid,
            vout: 0,
        });
        let base = u64::from_be_bytes(base_prefix);
        let mut out = vec![Heights::new(); n_outputs as usize];
        let Some(end) = base.checked_add(u64::from(n_outputs)) else {
            return self.spending_wrapped(txid, out);
        };
        let mut read = ReadOptions::default();
        read.set_total_order_seek(true);
        read.set_iterate_upper_bound(end.to_be_bytes());
        let mut iter = self.iterator(CF_SPENDING, read)?;
        iter.seek(base_prefix);
        while iter.valid() {
            collect_spending_row(iter.key(), base, &mut out);
            iter.next();
        }
        iter.status().map_err(rocks("spending range scan"))?;
        out.iter_mut().for_each(sort_dedup);
        Ok(out)
    }

    /// All headers of the best chain, genesis first (electrs omits genesis; it is supplied from the known networks): every header row is read and hashed,
    /// then `prev_blockhash` is walked back from the tip so stale forks drop out.
    pub fn load_headers(&self) -> Result<Vec<Header>, IndexError> {
        let tip = self.tip_hash()?.ok_or(IndexError::MissingTip)?;
        let mut read = ReadOptions::default();
        read.set_total_order_seek(true);
        read.fill_cache(false);
        let mut iter = self.iterator(CF_HEADERS, read)?;
        let mut headers = Vec::new();
        iter.seek_to_first();
        while iter.valid() {
            push_header_row(iter.key(), &mut headers);
            iter.next();
        }
        iter.status().map_err(rocks("headers scan"))?;
        order_chain(&headers, tip)
    }

    /// Estimated sizes and memory use from RocksDB properties (best effort, never fails).
    #[must_use]
    pub fn approximate_stats(&self) -> IndexStats {
        let column_families: Vec<CfStats> = ALL_CFS
            .iter()
            .filter_map(|name| self.cf_stats(name))
            .collect();
        IndexStats {
            sst_files: column_families.iter().map(|cf| cf.sst_files).sum(),
            table_readers_bytes: column_families
                .iter()
                .map(|cf| cf.table_readers_bytes)
                .sum(),
            block_cache_usage_bytes: self.cache.get_usage() as u64,
            block_cache_capacity_bytes: self.cache_capacity as u64,
            memtable_bytes: ALL_CFS
                .iter()
                .filter_map(|name| self.cf(name).ok())
                .filter_map(|cf| {
                    self.db
                        .property_int_value_cf(cf, "rocksdb.cur-size-all-mem-tables")
                        .ok()
                        .flatten()
                })
                .sum(),
            column_families,
        }
    }

    /// Benchmark helper: up to `count` existing 8-byte row prefixes of `cf` ("txid", "funding"
    /// or "spending") found by seeking pseudo-random keys (xorshift from `seed`).
    #[doc(hidden)]
    pub fn sample_row_prefixes(
        &self,
        cf: &'static str,
        count: usize,
        seed: u64,
    ) -> Result<Vec<[u8; HASH_PREFIX_LEN]>, IndexError> {
        let mut read = ReadOptions::default();
        read.set_total_order_seek(true);
        read.fill_cache(false);
        let mut iter = self.iterator(cf, read)?;
        let mut state = seed | 1;
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            iter.seek(state.to_be_bytes());
            if !iter.valid() {
                iter.seek_to_first();
            }
            let prefix: Option<[u8; HASH_PREFIX_LEN]> = iter
                .key()
                .and_then(|key| key.get(..HASH_PREFIX_LEN)?.try_into().ok());
            out.extend(prefix);
        }
        iter.status().map_err(rocks("sampling"))?;
        Ok(out)
    }

    fn cf_stats(&self, name: &'static str) -> Option<CfStats> {
        let cf = self.cf(name).ok()?;
        let prop = |key: &str| {
            self.db
                .property_int_value_cf(cf, key)
                .ok()
                .flatten()
                .unwrap_or(0)
        };
        let sst_files = (0..LSM_LEVELS)
            .map(|level| prop(&format!("rocksdb.num-files-at-level{level}")))
            .sum();
        Some(CfStats {
            name,
            estimated_keys: prop("rocksdb.estimate-num-keys"),
            sst_files,
            sst_bytes: prop("rocksdb.total-sst-files-size"),
            table_readers_bytes: prop("rocksdb.estimate-table-readers-mem"),
        })
    }

    fn cf(&self, name: &'static str) -> Result<&ColumnFamily, IndexError> {
        self.db
            .cf_handle(name)
            .ok_or(IndexError::MissingColumnFamily(name))
    }

    fn iterator(
        &self,
        name: &'static str,
        read: ReadOptions,
    ) -> Result<DBRawIteratorWithThreadMode<'_, DB>, IndexError> {
        Ok(self.db.raw_iterator_cf_opt(self.cf(name)?, read))
    }

    fn prefix_heights(
        &self,
        cf: &'static str,
        prefix: [u8; HASH_PREFIX_LEN],
    ) -> Result<Heights, IndexError> {
        let mut out = Heights::new();
        self.scan_prefix(cf, prefix, 0, |h| out.push(h))?;
        sort_dedup(&mut out);
        Ok(out)
    }

    /// Visit every well-formed row whose key starts with `prefix`.
    fn scan_prefix(
        &self,
        cf: &'static str,
        prefix: [u8; HASH_PREFIX_LEN],
        readahead: usize,
        mut visit: impl FnMut(Height),
    ) -> Result<(), IndexError> {
        let mut iter = self.iterator(cf, prefix_read_options(prefix, readahead))?;
        iter.seek(prefix);
        while iter.valid() {
            match iter.key().and_then(row_height) {
                Some(height) => visit(height),
                None => warn!(cf, prefix = %hex_prefix(&prefix), "skipping malformed index row"),
            }
            iter.next();
        }
        iter.status().map_err(rocks("prefix scan"))
    }

    /// Slow path for a txid whose outputs' spending prefixes wrap past `u64::MAX`.
    fn spending_wrapped(
        &self,
        txid: &Txid,
        mut out: Vec<Heights>,
    ) -> Result<Vec<Heights>, IndexError> {
        for (vout, slot) in (0u32..).zip(out.iter_mut()) {
            *slot = self.spending_heights(&OutPoint { txid: *txid, vout })?;
        }
        Ok(out)
    }
}

fn prefix_read_options(prefix: [u8; HASH_PREFIX_LEN], readahead: usize) -> ReadOptions {
    let mut read = ReadOptions::default();
    read.set_prefix_same_as_start(true);
    read.fill_cache(true);
    if let Some(upper) = prefix_successor(prefix) {
        read.set_iterate_upper_bound(upper);
    }
    if readahead > 0 {
        read.set_readahead_size(readahead);
    }
    read
}

fn collect_spending_row(key: Option<&[u8]>, base: u64, out: &mut [Heights]) {
    let parsed = key.and_then(|key| Some((spending_vout(key, base)?, row_height(key)?)));
    match parsed {
        Some((vout, height)) if vout < out.len() => out[vout].push(height),
        _ => warn!("skipping malformed or out-of-range spending row"),
    }
}

fn spending_vout(key: &[u8], base: u64) -> Option<usize> {
    let prefix: [u8; HASH_PREFIX_LEN] = key.get(..HASH_PREFIX_LEN)?.try_into().ok()?;
    usize::try_from(u64::from_be_bytes(prefix).checked_sub(base)?).ok()
}

fn push_header_row(key: Option<&[u8]>, headers: &mut Vec<Header>) {
    let Some(key) = key else { return };
    if key == TIP_KEY {
        return;
    }
    let parsed = (key.len() == HEADER_LEN)
        .then(|| bitcoin::consensus::deserialize::<Header>(key).ok())
        .flatten();
    match parsed {
        Some(header) => headers.push(header),
        None => warn!(len = key.len(), "skipping malformed headers row"),
    }
}

fn sort_dedup(heights: &mut Heights) {
    heights.sort_unstable();
    heights.dedup();
}

fn rocks(operation: &'static str) -> impl Fn(rocksdb::Error) -> IndexError {
    move |source| IndexError::Rocks { operation, source }
}

fn hex_prefix(prefix: &[u8; HASH_PREFIX_LEN]) -> String {
    prefix.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn db_options() -> Options {
    let mut opts = Options::default();
    opts.set_max_open_files(UNLIMITED_OPEN_FILES);
    opts.create_if_missing(false);
    opts.create_missing_column_families(false);
    opts
}

fn cf_options(name: &str, opts: &IndexOptions, cache: &Cache) -> Options {
    let mut cf = Options::default();
    if PREFIXED_CFS.contains(&name) {
        cf.set_prefix_extractor(SliceTransform::create_fixed_prefix(HASH_PREFIX_LEN));
    }
    let mut table = BlockBasedOptions::default();
    table.set_block_cache(cache);
    table.set_cache_index_and_filter_blocks(opts.cache_index_and_filter_blocks);
    table.set_pin_top_level_index_and_filter(opts.pin_top_level_index);
    cf.set_block_based_table_factory(&table);
    cf
}

/// Row length re-exported for tests that build synthetic DBs.
pub const INDEX_ROW_LEN: usize = ROW_LEN;
