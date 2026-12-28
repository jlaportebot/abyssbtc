//! The record of replaced unconfirmed transactions: opaque records keyed by time and number,
//! kept apart from the evictable cache (not logged for GC, not counted against the byte budget).

use crate::codec::{put_varint, Reader};
use crate::error::{codec, rocks, Result};
use crate::store::{Store, CF_META, CF_REPLACEMENTS};
use rocksdb::{IteratorMode, WriteBatch};

const TIME_LEN: usize = 4;
const KEY_LEN: usize = TIME_LEN + 8;
const KEY_MARK: &[u8] = b"replacement_mark";

/// One stored record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementRow {
    /// Unix time of the replacement.
    pub time: u32,
    /// Tells apart the records of one second.
    pub number: u64,
    /// The encoded record.
    pub record: Vec<u8>,
}

fn key(time: u32, number: u64) -> [u8; KEY_LEN] {
    let mut key = [0u8; KEY_LEN];
    key[..TIME_LEN].copy_from_slice(&time.to_be_bytes());
    key[TIME_LEN..].copy_from_slice(&number.to_be_bytes());
    key
}

impl Store {
    /// Write records in one batch.
    pub fn put_replacements(&self, rows: &[ReplacementRow]) -> Result<()> {
        let cf = self.cf(CF_REPLACEMENTS)?;
        let mut batch = WriteBatch::default();
        for row in rows {
            batch.put_cf(cf, key(row.time, row.number), &row.record);
        }
        self.db.write(batch).map_err(rocks("writing replacements"))
    }

    /// Delete the records of replacements before `time`.
    pub fn trim_replacements(&self, time: u32) -> Result<()> {
        let mut batch = WriteBatch::default();
        batch.delete_range_cf(self.cf(CF_REPLACEMENTS)?, key(0, 0), key(time, 0));
        self.db.write(batch).map_err(rocks("trimming replacements"))
    }

    /// Every record, oldest first.
    pub fn replacements(&self) -> Result<Vec<ReplacementRow>> {
        let mut rows = Vec::new();
        for item in self
            .db
            .iterator_cf(self.cf(CF_REPLACEMENTS)?, IteratorMode::Start)
        {
            let (key, value) = item.map_err(rocks("reading replacements"))?;
            let Ok(key) = <[u8; KEY_LEN]>::try_from(key.as_ref()) else {
                continue;
            };
            let (mut time, mut number) = ([0u8; TIME_LEN], [0u8; KEY_LEN - TIME_LEN]);
            time.copy_from_slice(&key[..TIME_LEN]);
            number.copy_from_slice(&key[TIME_LEN..]);
            rows.push(ReplacementRow {
                time: u32::from_be_bytes(time),
                number: u64::from_be_bytes(number),
                record: value.into_vec(),
            });
        }
        Ok(rows)
    }

    /// Remember that recording has run since `since` and was last alive at `alive`.
    pub fn put_replacement_mark(&self, since: u32, alive: u32) -> Result<()> {
        let mut value = Vec::new();
        put_varint(&mut value, u64::from(since));
        put_varint(&mut value, u64::from(alive));
        self.db
            .put_cf(self.cf(CF_META)?, KEY_MARK, value)
            .map_err(rocks("writing the replacement mark"))
    }

    /// The `(since, alive)` last remembered.
    pub fn replacement_mark(&self) -> Result<Option<(u32, u32)>> {
        let found = self
            .db
            .get_cf(self.cf(CF_META)?, KEY_MARK)
            .map_err(rocks("reading the replacement mark"))?;
        let Some(bytes) = found else {
            return Ok(None);
        };
        let mut reader = Reader::new(&bytes);
        let mut next = || reader.varint_u32("replacement mark");
        let since = next().map_err(codec("decoding the replacement mark"))?;
        let alive = next().map_err(codec("decoding the replacement mark"))?;
        Ok(Some((since, alive)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::StoreConfig;

    fn open(path: &std::path::Path) -> Store {
        let config = StoreConfig {
            budget_bytes: 1,
            cache_bytes: 1 << 20,
        };
        Store::open(path, config).expect("open")
    }

    fn row(time: u32, number: u64) -> ReplacementRow {
        ReplacementRow {
            time,
            number,
            record: vec![number as u8; 3],
        }
    }

    #[test]
    fn records_and_mark_survive_a_reopen_and_are_outside_the_byte_budget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open(dir.path());
        store
            .put_replacements(&[row(9, 1), row(7, 0), row(9, 2)])
            .expect("put");
        store.put_replacement_mark(5, 11).expect("mark");
        assert_eq!(store.stats().expect("stats").bytes, 0);
        drop(store);
        let store = open(dir.path());
        assert_eq!(
            store.replacements().expect("read"),
            [row(7, 0), row(9, 1), row(9, 2)]
        );
        assert_eq!(store.replacement_mark().expect("mark"), Some((5, 11)));
    }

    #[test]
    fn trimming_removes_only_older_records() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open(dir.path());
        assert_eq!(store.replacement_mark().expect("none"), None);
        store
            .put_replacements(&[row(7, 0), row(9, 1)])
            .expect("put");
        store.trim_replacements(9).expect("trim");
        assert_eq!(store.replacements().expect("read"), [row(9, 1)]);
    }
}
