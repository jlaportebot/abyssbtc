//! Reorg support: remove everything confirmed above a height.
//!
//! The `by_height` CF holds `height u32 BE ‖ kind ‖ key` for every confirmed
//! block, tx, outspend and address activity, so a rollback seeks to
//! `height + 1` and visits only records above the fork. Address histories are
//! then truncated through their chunk directory (only the affected tail chunks
//! of the history are rewritten).

use crate::error::{codec, rocks, Result, StoreError};
use crate::records::{AddressMeta, Record, Tip};
use crate::store::{
    owner_range_end, Kind, Store, Txn, WriterState, CF_ADDR_STATE, CF_AUDITS, CF_BLOCKS,
    CF_BLOCK_TXS, CF_BY_HEIGHT, CF_HEADERS, CF_META, CF_OUTSPENDS, CF_TXS,
};
use abyss_core::{BlockHash, Height, ScriptHash};
use bitcoin::hashes::Hash;
use rocksdb::IteratorMode;
use std::collections::BTreeSet;

const ROLLBACK_BATCH_OPS: usize = 8192;
const INDEX_KEY_PREFIX: usize = 5;

/// What a rollback removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RollbackReport {
    /// Block records removed.
    pub blocks: u64,
    /// Transactions removed.
    pub txs: u64,
    /// Outspends removed.
    pub outspends: u64,
    /// Addresses whose history was truncated.
    pub addresses: u64,
}

impl Store {
    /// Remove every record confirmed above `height`: headers, blocks, block profiles, tx
    /// lists, txs, outspends and address entries. Records at `height` stay.
    /// The tip is lowered first, so a crash mid-way never leaves a tip above
    /// surviving data.
    pub fn rollback_above(&self, height: Height) -> Result<RollbackReport> {
        let mut w = self.writer.lock();
        let Some(first_removed) = height.0.checked_add(1) else {
            return Ok(RollbackReport::default());
        };
        self.lower_tip(height)?;
        self.drop_profiles_above(height.0)?;
        self.lower_address_states(&mut w, height.0)?;
        let headers = self.cf(CF_HEADERS)?;
        self.db
            .delete_range_cf(headers, first_removed.to_be_bytes(), u32::MAX.to_be_bytes())
            .map_err(rocks("deleting headers above the fork"))?;
        self.db
            .delete_cf(headers, u32::MAX.to_be_bytes())
            .map_err(rocks("deleting the last header slot"))?;
        let mut report = RollbackReport::default();
        let mut addresses = BTreeSet::new();
        let mut txn = self.begin(&w);
        let mut ops = 0usize;
        let mut index_keys = Vec::new();
        self.scan_range(
            None,
            CF_BY_HEIGHT,
            &first_removed.to_be_bytes(),
            &[0xff; 6],
            |key, _| {
                index_keys.push(key.to_vec());
                Ok(())
            },
        )?;
        for key in index_keys {
            self.rollback_key(&mut txn, &key, &mut report, &mut addresses)?;
            ops += 1;
            if ops % ROLLBACK_BATCH_OPS == 0 {
                self.flush_txn(&mut txn, &mut w)?;
            }
        }
        for script in &addresses {
            self.rollback_address(&mut txn, script, height.0)?;
            report.addresses += 1;
        }
        self.flush_txn(&mut txn, &mut w)?;
        Ok(report)
    }

    fn lower_tip(&self, height: Height) -> Result<()> {
        let Some(tip) = self.tip()? else {
            return Ok(());
        };
        if tip.height <= height {
            return Ok(());
        }
        let meta = self.cf(CF_META)?;
        match self.header(height)? {
            Some(raw) => {
                let header: bitcoin::block::Header = bitcoin::consensus::deserialize(&raw)
                    .map_err(|e| {
                        StoreError::Inconsistent(format!(
                            "stored header {height} does not parse: {e}"
                        ))
                    })?;
                let new_tip = Tip {
                    height,
                    hash: BlockHash::from_byte_array(header.block_hash().to_byte_array()),
                };
                self.db
                    .put_cf(meta, b"tip", new_tip.encode())
                    .map_err(rocks("lowering the tip"))
            }
            None => self
                .db
                .delete_cf(meta, b"tip")
                .map_err(rocks("clearing the tip")),
        }
    }

    /// No address record is read beyond `height` any more. The height index names only addresses
    /// with rows above the fork; one that was merely read through a replaced block has none there
    /// and must read the new branch all the same, so every record is visited.
    fn lower_address_states(&self, w: &mut WriterState, height: u32) -> Result<()> {
        let states = self.cf(CF_ADDR_STATE)?;
        let mut txn = self.begin(w);
        let mut ops = 0usize;
        for item in self.db.iterator_cf(states, IteratorMode::Start) {
            let (key, value) = item.map_err(rocks("reading address states"))?;
            let mut meta = AddressMeta::decode(&value).map_err(codec("decoding address state"))?;
            if meta.scan.as_of_height <= height {
                continue;
            }
            meta.scan.as_of_height = height;
            txn.batch.put_cf(states, key, meta.encode());
            ops += 1;
            if ops % ROLLBACK_BATCH_OPS == 0 {
                self.flush_txn(&mut txn, w)?;
            }
        }
        self.flush_txn(&mut txn, w)
    }

    fn rollback_key(
        &self,
        txn: &mut Txn,
        key: &[u8],
        report: &mut RollbackReport,
        addresses: &mut BTreeSet<ScriptHash>,
    ) -> Result<()> {
        let (Some(kind), Some(record_key)) = (
            key.get(4).copied().and_then(Kind::from_byte),
            key.get(INDEX_KEY_PREFIX..),
        ) else {
            return Err(StoreError::Inconsistent("malformed by_height key".into()));
        };
        txn.batch.delete_cf(self.cf(CF_BY_HEIGHT)?, key);
        match kind {
            Kind::Block => {
                let owner: [u8; 32] = record_key
                    .try_into()
                    .map_err(|_| StoreError::Inconsistent("block index key length".into()))?;
                txn.batch.delete_cf(self.cf(CF_BLOCKS)?, owner);
                txn.batch.delete_range_cf(
                    self.cf(CF_BLOCK_TXS)?,
                    owner.to_vec(),
                    owner_range_end(&owner),
                );
                txn.acct.blocks = txn.acct.blocks.saturating_sub(1);
                report.blocks += 1;
            }
            Kind::Tx => {
                txn.batch.delete_cf(self.cf(CF_TXS)?, record_key);
                txn.acct.txs = txn.acct.txs.saturating_sub(1);
                report.txs += 1;
            }
            Kind::Outspend => {
                txn.batch.delete_cf(self.cf(CF_OUTSPENDS)?, record_key);
                txn.acct.outspends = txn.acct.outspends.saturating_sub(1);
                report.outspends += 1;
            }
            Kind::Address => {
                let owner: [u8; 32] = record_key
                    .try_into()
                    .map_err(|_| StoreError::Inconsistent("address index key length".into()))?;
                addresses.insert(ScriptHash(owner));
            }
            Kind::Audit => {
                txn.batch.delete_cf(self.cf(CF_AUDITS)?, record_key);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::AddressScan;
    use crate::StoreConfig;

    const RECORDS: u32 = 100_000;

    fn script(n: u32) -> ScriptHash {
        let mut bytes = [0; 32];
        bytes[..4].copy_from_slice(&n.to_be_bytes());
        ScriptHash(bytes)
    }

    /// How long the walk over every address record takes; run with `--ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn time_lowering_every_address_state() {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open(dir.path(), StoreConfig::default()).expect("open");
        let scan = AddressScan {
            as_of_height: 1_000,
            complete: true,
            scanned_heights: 0,
            total_heights: 0,
        };
        for n in 0..RECORDS {
            store
                .address_append(&script(n), scan, &[], &[])
                .expect("append");
        }
        for (label, height) in [("all lowered", 999), ("none lowered", 999)] {
            let mut w = store.writer.lock();
            let started = std::time::Instant::now();
            store.lower_address_states(&mut w, height).expect("walk");
            println!("{label}: {RECORDS} records in {:?}", started.elapsed());
        }
        let lowered = store
            .address_scan(&script(7))
            .expect("read")
            .expect("record");
        assert_eq!(lowered.as_of_height, 999);
    }
}
