//! Tuning knobs for the secondary instance.

/// Default shared LRU block cache size.
pub const DEFAULT_BLOCK_CACHE_BYTES: usize = 256 * 1024 * 1024;

/// Default readahead for long prefix scans (the genesis address has 27k rows).
pub const DEFAULT_SCAN_READAHEAD_BYTES: usize = 256 * 1024;

/// Options for [`crate::ElectrsIndex::open_secondary`].
#[derive(Clone, Debug)]
pub struct IndexOptions {
    /// Capacity of the LRU block cache shared by all column families.
    pub block_cache_bytes: usize,
    /// Keep SST index blocks in the block cache instead of pinned in each table reader.
    /// `false` (the RocksDB default) holds them on the heap for every open file.
    pub cache_index_and_filter_blocks: bool,
    /// With the option above on, pin the top-level index so it is never evicted.
    pub pin_top_level_index: bool,
    /// Readahead used by long prefix scans (`funding_heights`); `0` leaves RocksDB's default.
    pub scan_readahead_bytes: usize,
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self {
            block_cache_bytes: DEFAULT_BLOCK_CACHE_BYTES,
            cache_index_and_filter_blocks: false,
            pin_top_level_index: false,
            scan_readahead_bytes: DEFAULT_SCAN_READAHEAD_BYTES,
        }
    }
}
