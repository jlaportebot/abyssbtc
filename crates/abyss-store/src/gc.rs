//! Byte-budget garbage collection: FIFO by insertion sequence.
//!
//! Every evictable write appends an entry to the `gc_log` CF
//! (`seq u64 BE → kind, size, height, key`). The accounted size of the store
//! is exactly the sum of the sizes of live log entries. When it exceeds the
//! budget, the oldest entries are removed (with the records they name) until
//! 90 % of the budget is left. Headers and meta are never logged.
//! A record rewritten later is evicted when its *oldest* log entry is reached
//! (addresses excepted: they carry their latest sequence number); records
//! removed by a reorg leave their log entry behind, which only makes the
//! accounting conservative until GC reaches it.

use crate::codec::Reader;
use crate::error::{codec, rocks, CodecError, Result, StoreError};
use crate::store::{
    height_key, owner_range_end, Kind, Store, Txn, WriterState, CF_ADDR_HIST, CF_ADDR_OUTS,
    CF_ADDR_STATE, CF_AUDITS, CF_BLOCKS, CF_BLOCK_TXS, CF_BY_HEIGHT, CF_GC_LOG, CF_HEADERS,
    CF_OUTSPENDS, CF_PROFILES, CF_TXS,
};
use std::collections::HashSet;

/// Share of the budget left after an eviction pass.
const GC_TARGET_PERCENT: u64 = 90;
const GC_BATCH_ENTRIES: usize = 4096;
const HASH_KEY_LEN: usize = 32;

/// Snapshot of the store's size and population.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreStats {
    /// Accounted bytes of evictable records (what the budget limits).
    pub bytes: u64,
    /// Configured budget.
    pub budget_bytes: u64,
    /// SST bytes on disk across all column families.
    pub disk_bytes: u64,
    /// Stored headers (RocksDB estimate).
    pub headers: u64,
    /// Block records.
    pub blocks: u64,
    /// Transactions.
    pub txs: u64,
    /// Addresses.
    pub addresses: u64,
    /// Outspends.
    pub outspends: u64,
}

pub(crate) struct LogEntry {
    pub(crate) kind: Kind,
    height: Option<u32>,
    pub(crate) size: u64,
    pub(crate) key: Vec<u8>,
}

pub(crate) fn decode_log(bytes: &[u8]) -> std::result::Result<LogEntry, CodecError> {
    let mut r = Reader::new(bytes);
    let kind =
        Kind::from_byte(r.u8("kind")?).ok_or(CodecError::InvalidValue("unknown GC log kind"))?;
    let size = r.varint("size")?;
    let height = match r.varint("height")? {
        0 => None,
        h => Some(u32::try_from(h - 1).map_err(|_| CodecError::VarintOverflow)?),
    };
    let key = r.bytes("key")?.to_vec();
    r.finish()?;
    Ok(LogEntry {
        kind,
        height,
        size,
        key,
    })
}

impl Store {
    /// Current size and population.
    pub fn stats(&self) -> Result<StoreStats> {
        let acct = self.writer.lock().acct;
        let mut disk_bytes = 0;
        for name in [
            CF_HEADERS,
            CF_BLOCKS,
            CF_BLOCK_TXS,
            CF_TXS,
            CF_OUTSPENDS,
            CF_ADDR_STATE,
            CF_ADDR_HIST,
            CF_ADDR_OUTS,
            CF_BY_HEIGHT,
            CF_AUDITS,
            CF_PROFILES,
            CF_GC_LOG,
        ] {
            disk_bytes += self.property(name, "rocksdb.total-sst-files-size")?;
        }
        Ok(StoreStats {
            bytes: acct.bytes,
            budget_bytes: self.config.budget_bytes,
            disk_bytes,
            headers: self.property(CF_HEADERS, "rocksdb.estimate-num-keys")?,
            blocks: acct.blocks,
            txs: acct.txs,
            addresses: acct.addresses,
            outspends: acct.outspends,
        })
    }

    pub(crate) fn property(&self, cf: &str, name: &str) -> Result<u64> {
        let value = self
            .db
            .property_int_value_cf(self.cf(cf)?, name)
            .map_err(rocks("reading a RocksDB property"))?;
        Ok(value.unwrap_or(0))
    }

    /// Run an eviction pass now if the budget is exceeded.
    pub fn gc(&self) -> Result<()> {
        let mut w = self.writer.lock();
        self.gc_locked(&mut w)
    }

    pub(crate) fn gc_locked(&self, w: &mut WriterState) -> Result<()> {
        if w.acct.bytes <= self.config.budget_bytes {
            return Ok(());
        }
        let target = self.config.budget_bytes / 100 * GC_TARGET_PERCENT;
        let mut cursor = 0u64;
        while w.acct.bytes > target {
            let batch = self.read_log(cursor)?;
            let Some((last_seq, _)) = batch.last() else {
                break;
            };
            cursor = last_seq + 1;
            let mut txn = self.begin(w);
            let mut dropped = HashSet::new();
            for (seq, raw) in &batch {
                if txn.acct.bytes <= target {
                    break;
                }
                self.evict(&mut txn, *seq, raw, &mut dropped)?;
            }
            self.flush_txn(&mut txn, w)?;
        }
        let head = self.cf(CF_GC_LOG)?;
        self.db
            .compact_range_cf(head, None::<&[u8]>, Some(cursor.to_be_bytes()));
        tracing::info!(
            bytes = w.acct.bytes,
            budget = self.config.budget_bytes,
            "gc evicted oldest records"
        );
        Ok(())
    }

    fn read_log(&self, from: u64) -> Result<Vec<(u64, Vec<u8>)>> {
        let mut out = Vec::new();
        let mut opts = rocksdb::ReadOptions::default();
        opts.fill_cache(false);
        let iter = self.db.iterator_cf_opt(
            self.cf(CF_GC_LOG)?,
            opts,
            rocksdb::IteratorMode::From(&from.to_be_bytes(), rocksdb::Direction::Forward),
        );
        for item in iter.take(GC_BATCH_ENTRIES) {
            let (key, value) = item.map_err(rocks("reading the GC log"))?;
            let raw: [u8; 8] = key
                .as_ref()
                .try_into()
                .map_err(|_| StoreError::Inconsistent("gc_log key is not 8 bytes".into()))?;
            out.push((u64::from_be_bytes(raw), value.into_vec()));
        }
        Ok(out)
    }

    fn evict(
        &self,
        txn: &mut Txn,
        seq: u64,
        raw: &[u8],
        dropped: &mut HashSet<Vec<u8>>,
    ) -> Result<()> {
        let entry = decode_log(raw).map_err(codec("decoding a GC log entry"))?;
        if entry.key.len() < HASH_KEY_LEN {
            return Err(StoreError::Inconsistent(
                "GC log key shorter than a hash".into(),
            ));
        }
        txn.batch.delete_cf(self.cf(CF_GC_LOG)?, seq.to_be_bytes());
        txn.acct.bytes = txn.acct.bytes.saturating_sub(entry.size);
        if let Some(h) = entry.height {
            txn.batch.delete_cf(
                self.cf(CF_BY_HEIGHT)?,
                height_key(h, entry.kind, &entry.key),
            );
        }
        match entry.kind {
            Kind::Block => self.evict_block(txn, &entry.key)?,
            Kind::Tx => {
                txn.batch.delete_cf(self.cf(CF_TXS)?, &entry.key);
                txn.acct.txs = txn.acct.txs.saturating_sub(1);
            }
            Kind::Outspend => {
                txn.batch.delete_cf(self.cf(CF_OUTSPENDS)?, &entry.key);
                txn.acct.outspends = txn.acct.outspends.saturating_sub(1);
            }
            Kind::Address => self.evict_address(txn, seq, &entry.key, dropped)?,
            Kind::Audit => {
                txn.batch.delete_cf(self.cf(CF_AUDITS)?, &entry.key);
            }
        }
        Ok(())
    }

    fn evict_block(&self, txn: &mut Txn, key: &[u8]) -> Result<()> {
        let owner: [u8; 32] = key
            .try_into()
            .map_err(|_| StoreError::Inconsistent("block log key length".into()))?;
        txn.batch.delete_cf(self.cf(CF_BLOCKS)?, owner);
        txn.batch.delete_range_cf(
            self.cf(CF_BLOCK_TXS)?,
            owner.to_vec(),
            owner_range_end(&owner),
        );
        txn.acct.blocks = txn.acct.blocks.saturating_sub(1);
        Ok(())
    }

    fn evict_address(
        &self,
        txn: &mut Txn,
        seq: u64,
        key: &[u8],
        dropped: &mut HashSet<Vec<u8>>,
    ) -> Result<()> {
        let owner: [u8; 32] = key
            .try_into()
            .map_err(|_| StoreError::Inconsistent("address log key length".into()))?;
        if dropped.contains(key) {
            return Ok(());
        }
        let Some(meta) = self.address_meta(&self.db.snapshot(), &abyss_core::ScriptHash(owner))?
        else {
            return Ok(());
        };
        if meta.last_seq > seq {
            return Ok(());
        }
        dropped.insert(key.to_vec());
        self.delete_address(txn, &owner)?;
        Ok(())
    }
}
