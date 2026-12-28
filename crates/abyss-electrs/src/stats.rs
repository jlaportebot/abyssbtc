//! Approximate size and memory statistics.

/// Per column family numbers from RocksDB properties.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CfStats {
    /// Column family name.
    pub name: &'static str,
    /// `rocksdb.estimate-num-keys`.
    pub estimated_keys: u64,
    /// SST files over all levels.
    pub sst_files: u64,
    /// `rocksdb.total-sst-files-size`.
    pub sst_bytes: u64,
    /// `rocksdb.estimate-table-readers-mem` (index/filter blocks held outside the block cache).
    pub table_readers_bytes: u64,
}

/// Snapshot of [`crate::ElectrsIndex::approximate_stats`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexStats {
    /// One entry per column family.
    pub column_families: Vec<CfStats>,
    /// Total SST files.
    pub sst_files: u64,
    /// Total table-reader memory (outside the block cache).
    pub table_readers_bytes: u64,
    /// Bytes currently held by the block cache.
    pub block_cache_usage_bytes: u64,
    /// Block cache capacity.
    pub block_cache_capacity_bytes: u64,
    /// Memtables: rows replayed from the primary's WAL that no table holds yet.
    pub memtable_bytes: u64,
}
