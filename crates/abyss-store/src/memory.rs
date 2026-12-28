//! The memory this store's RocksDB holds.

use crate::error::Result;
use crate::store::{Store, CF_BLOCKS, CF_GC_LOG, PROFILES};

/// Bytes RocksDB holds for the store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreMemory {
    /// Index and filter blocks held by the table readers, all column families.
    pub table_readers_bytes: u64,
    /// The block cache the column families share.
    pub block_cache_bytes: u64,
    /// Memtables, all column families.
    pub memtable_bytes: u64,
}

impl Store {
    /// Current memory use. Cheap, but takes RocksDB's mutex: call it off async workers.
    pub fn memory(&self) -> Result<StoreMemory> {
        Ok(StoreMemory {
            table_readers_bytes: self.sum_property("rocksdb.estimate-table-readers-mem")?,
            // One cache for all column families: any of them reports the whole of it.
            block_cache_bytes: self.property(CF_BLOCKS, "rocksdb.block-cache-usage")?,
            memtable_bytes: self.sum_property("rocksdb.cur-size-all-mem-tables")?,
        })
    }

    fn sum_property(&self, property: &str) -> Result<u64> {
        let names = PROFILES.iter().map(|(name, _)| *name).chain([CF_GC_LOG]);
        names.map(|name| self.property(name, property)).sum()
    }
}
