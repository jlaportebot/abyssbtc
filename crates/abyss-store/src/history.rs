//! The recorded mempool history: one opaque record per minute, kept apart from the evictable
//! cache (not logged for GC, not counted against the byte budget).

use crate::error::{rocks, Result};
use crate::store::{Store, CF_MEMPOOL_HISTORY};
use rocksdb::{Direction, IteratorMode, WriteBatch};

impl Store {
    /// Write the record of the minute starting at `time`.
    pub fn put_mempool_minute(&self, time: u32, record: &[u8]) -> Result<()> {
        self.db
            .put_cf(self.cf(CF_MEMPOOL_HISTORY)?, time.to_be_bytes(), record)
            .map_err(rocks("writing a mempool history record"))
    }

    /// Delete the records of minutes before `time`.
    pub fn trim_mempool_minutes(&self, time: u32) -> Result<()> {
        let mut batch = WriteBatch::default();
        batch.delete_range_cf(
            self.cf(CF_MEMPOOL_HISTORY)?,
            0u32.to_be_bytes(),
            time.to_be_bytes(),
        );
        self.db
            .write(batch)
            .map_err(rocks("trimming the mempool history"))
    }

    /// Every record from the minute `from` on, oldest first.
    pub fn mempool_minutes(&self, from: u32) -> Result<Vec<(u32, Vec<u8>)>> {
        let start = from.to_be_bytes();
        let mode = IteratorMode::From(&start, Direction::Forward);
        let mut records = Vec::new();
        for item in self.db.iterator_cf(self.cf(CF_MEMPOOL_HISTORY)?, mode) {
            let (key, value) = item.map_err(rocks("reading the mempool history"))?;
            if let Ok(time) = <[u8; 4]>::try_from(key.as_ref()) {
                records.push((u32::from_be_bytes(time), value.into_vec()));
            }
        }
        Ok(records)
    }
}
