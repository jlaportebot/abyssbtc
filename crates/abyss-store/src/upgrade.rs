//! Address records written by an earlier encoding are removed when the store opens.
//!
//! They are derived from the chain, and earlier builds could leave them wrong (a replaced block
//! never read again, a row rewritten from an older state, an output saved before its spend was
//! looked for), so none of them is converted: an address is scanned anew when it is next
//! opened. Block, transaction, outspend and audit records are untouched.

use crate::error::{codec, rocks, Result, StoreError};
use crate::gc::decode_log;
use crate::records::ADDRESS_VERSION;
use crate::store::{
    owner_range_end, Kind, Store, Txn, CF_ADDR_HIST, CF_ADDR_OUTS, CF_ADDR_STATE, CF_GC_LOG,
};
use rocksdb::IteratorMode;
use std::collections::HashSet;

impl Store {
    /// Delete every address record older than [`ADDRESS_VERSION`], with its rows and what it
    /// was accounted for, in one atomic write.
    pub(crate) fn drop_old_address_records(&self) -> Result<()> {
        let owners = self.old_address_owners()?;
        if owners.is_empty() {
            return Ok(());
        }
        let mut w = self.writer.lock();
        let mut txn = self.begin(&w);
        for owner in &owners {
            self.delete_address(&mut txn, owner)?;
        }
        self.forget_log_entries(&mut txn, &owners)?;
        self.flush_txn(&mut txn, &mut w)?;
        tracing::info!(
            addresses = owners.len(),
            "dropped address records of an older version"
        );
        Ok(())
    }

    fn old_address_owners(&self) -> Result<HashSet<[u8; 32]>> {
        let mut owners = HashSet::new();
        let states = self
            .db
            .iterator_cf(self.cf(CF_ADDR_STATE)?, IteratorMode::Start);
        for item in states {
            let (key, value) = item.map_err(rocks("reading address states"))?;
            if value.first().is_some_and(|v| *v < ADDRESS_VERSION) {
                let owner = key
                    .as_ref()
                    .try_into()
                    .map_err(|_| StoreError::Inconsistent("address state key length".into()))?;
                owners.insert(owner);
            }
        }
        Ok(owners)
    }

    /// The record and both series of one address.
    pub(crate) fn delete_address(&self, txn: &mut Txn, owner: &[u8; 32]) -> Result<()> {
        txn.batch.delete_cf(self.cf(CF_ADDR_STATE)?, owner);
        for cf in [CF_ADDR_HIST, CF_ADDR_OUTS] {
            txn.batch
                .delete_range_cf(self.cf(cf)?, owner.to_vec(), owner_range_end(owner));
        }
        txn.acct.addresses = txn.acct.addresses.saturating_sub(1);
        Ok(())
    }

    /// Take the writes of `owners` out of the GC log and out of the accounted bytes.
    fn forget_log_entries(&self, txn: &mut Txn, owners: &HashSet<[u8; 32]>) -> Result<()> {
        let log = self.cf(CF_GC_LOG)?;
        for item in self.db.iterator_cf(log, IteratorMode::Start) {
            let (seq, raw) = item.map_err(rocks("reading the GC log"))?;
            let entry = decode_log(&raw).map_err(codec("decoding a GC log entry"))?;
            let owner: Option<[u8; 32]> = entry.key.as_slice().try_into().ok();
            if entry.kind == Kind::Address && owner.is_some_and(|o| owners.contains(&o)) {
                txn.batch.delete_cf(log, seq);
                txn.acct.bytes = txn.acct.bytes.saturating_sub(entry.size);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{AddressEntry, AddressScan, FundedOutpoint, RECORD_VERSION};
    use crate::{StoreConfig, ITEMS_PER_CHUNK};
    use abyss_core::{OutPoint, ScriptHash, Txid};
    use bitcoin::hashes::Hash;

    const OWNER: ScriptHash = ScriptHash([7; 32]);

    fn txid(n: u32) -> Txid {
        let mut bytes = [0; 32];
        bytes[..4].copy_from_slice(&n.to_be_bytes());
        Txid::from_byte_array(bytes)
    }

    fn append(store: &Store, rows: u32) {
        let scan = AddressScan {
            as_of_height: rows,
            complete: true,
            scanned_heights: rows,
            total_heights: rows,
        };
        let entries: Vec<_> = (0..rows)
            .map(|n| AddressEntry {
                height: n,
                tx_pos: 0,
                txid: txid(n),
                funded: 5,
                spent: 0,
            })
            .collect();
        let outpoints: Vec<_> = (0..rows)
            .map(|n| FundedOutpoint {
                outpoint: OutPoint {
                    txid: txid(n),
                    vout: 0,
                },
                value: 5,
                height: n,
                spent: None,
            })
            .collect();
        store
            .address_append(&OWNER, scan, &entries, &outpoints)
            .expect("append");
    }

    /// Stamp the record and its chunks with the version earlier builds wrote; the layout of
    /// all three is the same in both.
    fn make_old(store: &Store, version: u8) {
        for name in [CF_ADDR_STATE, CF_ADDR_HIST, CF_ADDR_OUTS] {
            let cf = store.cf(name).expect("cf");
            for item in store.db.iterator_cf(cf, IteratorMode::Start) {
                let (key, value) = item.expect("row");
                let mut old = value.into_vec();
                old[0] = version;
                store.db.put_cf(cf, key, old).expect("put");
            }
        }
    }

    fn rows_in(store: &Store, name: &str) -> usize {
        let cf = store.cf(name).expect("cf");
        store.db.iterator_cf(cf, IteratorMode::Start).count()
    }

    #[test]
    fn a_record_of_an_older_version_is_gone_with_all_it_held_when_the_store_opens() {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open(dir.path(), StoreConfig::default()).expect("open");
        let before = store.stats().expect("stats");
        let long = 2 * u32::try_from(ITEMS_PER_CHUNK).expect("small");
        append(&store, long);
        append(&store, long + 1);
        make_old(&store, RECORD_VERSION);
        drop(store);

        let store = Store::open(dir.path(), StoreConfig::default()).expect("reopen");
        assert_eq!(store.address_all(&OWNER).expect("read"), None);
        for name in [CF_ADDR_STATE, CF_ADDR_HIST, CF_ADDR_OUTS, CF_GC_LOG] {
            assert_eq!(rows_in(&store, name), 0, "{name}");
        }
        let after = store.stats().expect("stats");
        assert_eq!((after.bytes, after.addresses), (before.bytes, 0));

        append(&store, 1);
        let record = store.address_all(&OWNER).expect("read").expect("record");
        assert_eq!((record.entries.len(), record.outpoints.len()), (1, 1));
        drop(store);
        let store = Store::open(dir.path(), StoreConfig::default()).expect("again");
        assert!(store.address_all(&OWNER).expect("read").is_some());
    }

    /// Version 2 builds could save an output whose spend they had not looked for.
    #[test]
    fn a_version_2_record_is_dropped() {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open(dir.path(), StoreConfig::default()).expect("open");
        append(&store, 1);
        make_old(&store, 2);
        drop(store);

        let store = Store::open(dir.path(), StoreConfig::default()).expect("reopen");
        assert_eq!(rows_in(&store, CF_ADDR_STATE), 0);
    }
}
