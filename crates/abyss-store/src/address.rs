//! Chunked address histories.
//!
//! An address is stored as a small `addr_state` record (scan progress plus a
//! chunk directory holding the first height of every chunk) and two series of
//! fixed-capacity chunks keyed `script_hash ‖ chunk_index`: history entries
//! and funded outpoints, both sorted. Every chunk but the last is full, so
//! appending newer activity rewrites one chunk and `newest_page` reads one or
//! two chunks located through the directory.

use crate::error::{codec, rocks, Result, StoreError};
use crate::records::{
    decode_chunk, encode_chunk, AddressEntry, AddressMeta, AddressScan, FundedOutpoint, Item,
    Keyed, Outspend, Record,
};
use crate::store::{
    chunk_key, height_key, owner_range_end, Kind, Store, Txn, CF_ADDR_HIST, CF_ADDR_OUTS,
    CF_ADDR_STATE, CF_BY_HEIGHT,
};
use abyss_core::{OutPoint, ScriptHash};
use rocksdb::DB;
use std::collections::{BTreeSet, HashMap};

/// Consistent point-in-time view across the address column families.
pub(crate) type Snap<'a> = rocksdb::SnapshotWithThreadMode<'a, DB>;

/// Items per stored chunk (about 25 KB for history entries).
pub const ITEMS_PER_CHUNK: usize = 512;

/// A full address record.
#[derive(Debug, Clone, PartialEq)]
pub struct AddressRecord {
    /// Scan progress.
    pub scan: AddressScan,
    /// History sorted by `(height, tx_pos)` ascending.
    pub entries: Vec<AddressEntry>,
    /// Funded outpoints sorted by funding height.
    pub outpoints: Vec<FundedOutpoint>,
}

struct Chunk<T> {
    index: u32,
    items: Vec<T>,
    bytes: usize,
}

fn chunk_count(len: u64) -> usize {
    (len as usize).div_ceil(ITEMS_PER_CHUNK)
}

impl Store {
    fn read_chunks<T: Item>(
        &self,
        snap: &Snap<'_>,
        cf: &str,
        owner: &[u8; 32],
        from: usize,
        record: &'static str,
    ) -> Result<Vec<Chunk<T>>> {
        let mut chunks = Vec::new();
        let start = chunk_key(owner, from as u32);
        self.scan_range(
            Some(snap),
            cf,
            &start,
            &owner_range_end(owner),
            |key, value| {
                let raw: [u8; 4] = key[32..]
                    .try_into()
                    .map_err(|_| StoreError::Inconsistent("chunk key length".into()))?;
                let items =
                    decode_chunk(value, record).map_err(codec("decoding an address chunk"))?;
                chunks.push(Chunk {
                    index: u32::from_be_bytes(raw),
                    items,
                    bytes: key.len() + value.len(),
                });
                Ok(())
            },
        )?;
        Ok(chunks)
    }

    fn read_chunk<T: Item>(
        &self,
        snap: &Snap<'_>,
        cf: &str,
        owner: &[u8; 32],
        index: usize,
        record: &'static str,
    ) -> Result<Vec<T>> {
        let raw = snap
            .get_pinned_cf(self.cf(cf)?, chunk_key(owner, index as u32))
            .map_err(rocks("reading an address chunk"))?;
        let bytes =
            raw.ok_or_else(|| StoreError::Inconsistent(format!("{record} chunk {index} missing")))?;
        decode_chunk(&bytes, record).map_err(codec("decoding an address chunk"))
    }

    /// Replace chunks `from..` with `items`, drop leftover chunks, update the directory. Returns bytes written.
    #[allow(clippy::too_many_arguments)]
    fn replace_tail<T: Keyed>(
        &self,
        txn: &mut Txn,
        cf: &str,
        owner: &[u8; 32],
        dir: (&mut Vec<u32>, &mut u64),
        from: usize,
        items: &[T],
    ) -> Result<usize> {
        let (firsts, len) = dir;
        let handle = self.cf(cf)?;
        let old_count = chunk_count(*len);
        let mut written = 0;
        firsts.truncate(from);
        for (offset, chunk) in items.chunks(ITEMS_PER_CHUNK).enumerate() {
            txn.scratch.clear();
            encode_chunk(chunk, &mut txn.scratch);
            txn.batch.put_cf(
                handle,
                chunk_key(owner, (from + offset) as u32),
                &txn.scratch,
            );
            written += txn.scratch.len();
            firsts.push(chunk[0].height());
        }
        for stale in from + items.len().div_ceil(ITEMS_PER_CHUNK)..old_count {
            txn.batch.delete_cf(handle, chunk_key(owner, stale as u32));
        }
        *len = (from * ITEMS_PER_CHUNK + items.len()) as u64;
        Ok(written)
    }

    /// Merge `incoming` into a sorted series, touching only the chunks at or after its first key.
    /// Returns `(bytes_read, bytes_written)`.
    #[allow(clippy::too_many_arguments)]
    fn merge_series<T: Keyed>(
        &self,
        snap: &Snap<'_>,
        txn: &mut Txn,
        cf: &str,
        owner: &[u8; 32],
        dir: (&mut Vec<u32>, &mut u64),
        mut incoming: Vec<T>,
        record: &'static str,
    ) -> Result<(usize, usize)> {
        if incoming.is_empty() {
            return Ok((0, 0));
        }
        incoming.sort_by_key(Keyed::key);
        let min_height = incoming[0].height();
        let from = dir
            .0
            .partition_point(|first| *first < min_height)
            .saturating_sub(1);
        let (existing, read) = self.read_tail::<T>(snap, cf, owner, from, *dir.1, record)?;
        let merged = merge_sorted(existing, incoming);
        let written = self.replace_tail(txn, cf, owner, dir, from, &merged)?;
        Ok((read, written))
    }

    fn read_tail<T: Item>(
        &self,
        snap: &Snap<'_>,
        cf: &str,
        owner: &[u8; 32],
        from: usize,
        len: u64,
        record: &'static str,
    ) -> Result<(Vec<T>, usize)> {
        let chunks = self.read_chunks::<T>(snap, cf, owner, from, record)?;
        let bytes = chunks.iter().map(|c| c.bytes).sum();
        let items: Vec<T> = chunks.into_iter().flat_map(|c| c.items).collect();
        let expected = (len as usize).saturating_sub(from * ITEMS_PER_CHUNK);
        if items.len() != expected {
            return Err(StoreError::Inconsistent(format!(
                "{record} series holds {} items from chunk {from}, directory says {expected}",
                items.len()
            )));
        }
        Ok((items, bytes))
    }

    /// Scan progress of an address, if known.
    pub fn address_scan(&self, script: &ScriptHash) -> Result<Option<AddressScan>> {
        Ok(self
            .address_meta(&self.db.snapshot(), script)?
            .map(|m| m.scan))
    }

    pub(crate) fn address_meta(
        &self,
        snap: &Snap<'_>,
        script: &ScriptHash,
    ) -> Result<Option<AddressMeta>> {
        let raw = snap
            .get_pinned_cf(self.cf(CF_ADDR_STATE)?, script.0)
            .map_err(rocks("reading address state"))?;
        raw.map(|b| AddressMeta::decode(&b).map_err(codec("decoding address state")))
            .transpose()
    }

    /// Record new activity: merge `entries` and `outpoints` into the sorted
    /// series (any order accepted, equal keys are replaced) and set the scan
    /// state. Newest-first appends touch only the last chunk; older entries
    /// (resumed scans) rewrite from the chunk where they belong.
    pub fn address_append(
        &self,
        script: &ScriptHash,
        scan: AddressScan,
        entries: &[AddressEntry],
        outpoints: &[FundedOutpoint],
    ) -> Result<()> {
        let mut w = self.writer.lock();
        let mut txn = self.begin(&w);
        let snap = self.db.snapshot();
        let existing = self.address_meta(&snap, script)?;
        let is_new = existing.is_none();
        let mut meta = existing.unwrap_or_default();
        let (mut read, mut written) = (0, 0);
        let (hist_firsts, hist_len) = (&mut meta.hist_firsts, &mut meta.hist_len);
        let (r, wr) = self.merge_series(
            &snap,
            &mut txn,
            CF_ADDR_HIST,
            &script.0,
            (hist_firsts, hist_len),
            entries.to_vec(),
            "address history",
        )?;
        (read, written) = (read + r, written + wr);
        let (out_firsts, out_len) = (&mut meta.out_firsts, &mut meta.out_len);
        let (r, wr) = self.merge_series(
            &snap,
            &mut txn,
            CF_ADDR_OUTS,
            &script.0,
            (out_firsts, out_len),
            outpoints.to_vec(),
            "address outpoints",
        )?;
        (read, written) = (read + r, written + wr);
        meta.scan = scan;
        let heights: BTreeSet<u32> = entries
            .iter()
            .map(|e| e.height)
            .chain(
                outpoints
                    .iter()
                    .flat_map(|o| std::iter::once(o.height).chain(o.spent.map(|s| s.height))),
            )
            .collect();
        self.finish_address_write(
            &mut txn,
            script,
            meta,
            is_new,
            written.saturating_sub(read),
            &heights,
        )?;
        self.commit(txn, &mut w)
    }

    fn finish_address_write(
        &self,
        txn: &mut Txn,
        script: &ScriptHash,
        mut meta: AddressMeta,
        is_new: bool,
        growth: usize,
        heights: &BTreeSet<u32>,
    ) -> Result<()> {
        let index = self.cf(CF_BY_HEIGHT)?;
        for height in heights {
            txn.batch
                .put_cf(index, height_key(*height, Kind::Address, &script.0), []);
        }
        let newest = heights.iter().next_back().copied();
        let state_size = if is_new { 64 } else { 0 };
        meta.last_seq = txn.log(
            Kind::Address,
            newest,
            (growth + state_size) as u64,
            &script.0,
        );
        if is_new {
            txn.acct.addresses += 1;
        }
        txn.batch
            .put_cf(self.cf(CF_ADDR_STATE)?, script.0, meta.encode());
        Ok(())
    }

    /// Mark outpoints of an address as spent. Returns how many were found.
    pub fn address_mark_spent(
        &self,
        script: &ScriptHash,
        spends: &[(OutPoint, Outspend)],
    ) -> Result<usize> {
        let mut w = self.writer.lock();
        let snap = self.db.snapshot();
        let Some(meta) = self.address_meta(&snap, script)? else {
            return Ok(0);
        };
        let mut txn = self.begin(&w);
        let wanted: HashMap<OutPoint, Outspend> = spends.iter().copied().collect();
        let cf = self.cf(CF_ADDR_OUTS)?;
        let mut found = 0;
        let mut heights = BTreeSet::new();
        for chunk in self.read_chunks::<FundedOutpoint>(
            &snap,
            CF_ADDR_OUTS,
            &script.0,
            0,
            "address outpoints",
        )? {
            let mut items = chunk.items;
            let mut changed = false;
            for item in &mut items {
                if let Some(spend) = wanted.get(&item.outpoint) {
                    item.spent = Some(*spend);
                    heights.insert(spend.height);
                    (found, changed) = (found + 1, true);
                }
            }
            if changed {
                txn.scratch.clear();
                encode_chunk(&items, &mut txn.scratch);
                txn.batch
                    .put_cf(cf, chunk_key(&script.0, chunk.index), &txn.scratch);
            }
        }
        if found > 0 {
            self.finish_address_write(&mut txn, script, meta, false, 0, &heights)?;
            self.commit(txn, &mut w)?;
        }
        Ok(found)
    }

    /// Up to `limit` history entries older than `before` (`(height, tx_pos)`
    /// exclusive; `None` starts at the newest), newest first.
    pub fn address_newest_page(
        &self,
        script: &ScriptHash,
        before: Option<(u32, u32)>,
        limit: usize,
    ) -> Result<Vec<AddressEntry>> {
        let snap = self.db.snapshot();
        let Some(meta) = self.address_meta(&snap, script)? else {
            return Ok(Vec::new());
        };
        let candidates = match before {
            None => chunk_count(meta.hist_len),
            Some((height, _)) => meta.hist_firsts.partition_point(|first| *first <= height),
        };
        let mut page = Vec::with_capacity(limit.min(ITEMS_PER_CHUNK));
        for index in (0..candidates).rev() {
            if page.len() >= limit {
                break;
            }
            let items: Vec<AddressEntry> =
                self.read_chunk(&snap, CF_ADDR_HIST, &script.0, index, "address history")?;
            let older = items
                .into_iter()
                .rev()
                .filter(|e| before.is_none_or(|b| e.key() < b));
            page.extend(older.take(limit - page.len()));
        }
        Ok(page)
    }

    /// The complete record of an address.
    pub fn address_all(&self, script: &ScriptHash) -> Result<Option<AddressRecord>> {
        let snap = self.db.snapshot();
        let Some(meta) = self.address_meta(&snap, script)? else {
            return Ok(None);
        };
        let (entries, _) = self.read_tail::<AddressEntry>(
            &snap,
            CF_ADDR_HIST,
            &script.0,
            0,
            meta.hist_len,
            "address history",
        )?;
        let (outpoints, _) = self.read_tail::<FundedOutpoint>(
            &snap,
            CF_ADDR_OUTS,
            &script.0,
            0,
            meta.out_len,
            "address outpoints",
        )?;
        Ok(Some(AddressRecord {
            scan: meta.scan,
            entries,
            outpoints,
        }))
    }

    /// Drop everything above `height` from one address (reorg). Deletes the address if nothing is left.
    pub(crate) fn rollback_address(
        &self,
        txn: &mut Txn,
        script: &ScriptHash,
        height: u32,
    ) -> Result<()> {
        let snap = self.db.snapshot();
        let Some(mut meta) = self.address_meta(&snap, script)? else {
            return Ok(());
        };
        let from = meta
            .hist_firsts
            .partition_point(|first| *first <= height)
            .saturating_sub(1);
        let (mut entries, _) = self.read_tail::<AddressEntry>(
            &snap,
            CF_ADDR_HIST,
            &script.0,
            from,
            meta.hist_len,
            "address history",
        )?;
        entries.retain(|e| e.height <= height);
        self.replace_tail(
            txn,
            CF_ADDR_HIST,
            &script.0,
            (&mut meta.hist_firsts, &mut meta.hist_len),
            from,
            &entries,
        )?;
        let (mut outs, _) = self.read_tail::<FundedOutpoint>(
            &snap,
            CF_ADDR_OUTS,
            &script.0,
            0,
            meta.out_len,
            "address outpoints",
        )?;
        outs.retain(|o| o.height <= height);
        for out in &mut outs {
            out.spent = out.spent.filter(|s| s.height <= height);
        }
        self.replace_tail(
            txn,
            CF_ADDR_OUTS,
            &script.0,
            (&mut meta.out_firsts, &mut meta.out_len),
            0,
            &outs,
        )?;
        meta.scan.as_of_height = meta.scan.as_of_height.min(height);
        if meta.hist_len == 0 && meta.out_len == 0 {
            txn.batch.delete_cf(self.cf(CF_ADDR_STATE)?, script.0);
            txn.acct.addresses = txn.acct.addresses.saturating_sub(1);
        } else {
            txn.batch
                .put_cf(self.cf(CF_ADDR_STATE)?, script.0, meta.encode());
        }
        Ok(())
    }
}

/// Merge two key-sorted vectors; on equal keys the item from `incoming` wins.
fn merge_sorted<T: Keyed>(existing: Vec<T>, incoming: Vec<T>) -> Vec<T> {
    let mut out: Vec<T> = Vec::with_capacity(existing.len() + incoming.len());
    let (mut a, mut b) = (
        existing.into_iter().peekable(),
        incoming.into_iter().peekable(),
    );
    loop {
        let next = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) if x.key() < y.key() => a.next(),
            (Some(x), Some(y)) if x.key() == y.key() => {
                a.next();
                b.next()
            }
            (Some(_), Some(_)) | (None, Some(_)) => b.next(),
            (Some(_), None) => a.next(),
            (None, None) => break,
        };
        let Some(item) = next else { break };
        if out.last().is_some_and(|last| last.key() == item.key()) {
            out.pop();
        }
        out.push(item);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::hashes::Hash;

    #[derive(Debug, PartialEq, Clone)]
    struct K(u32, u8);
    impl Item for K {
        const MIN_LEN: usize = 1;
        fn put(&self, _: &mut Vec<u8>) {}
        fn get(
            _: &mut crate::codec::Reader<'_>,
        ) -> std::result::Result<Self, crate::error::CodecError> {
            Ok(K(0, 0))
        }
    }
    impl Keyed for K {
        type Key = u32;
        fn key(&self) -> u32 {
            self.0
        }
        fn height(&self) -> u32 {
            self.0
        }
    }

    #[test]
    fn merge_sorted_replaces_equal_keys_with_incoming() {
        let merged = merge_sorted(
            vec![K(1, 0), K(3, 0), K(5, 0)],
            vec![K(3, 1), K(4, 1), K(9, 1)],
        );
        assert_eq!(merged, vec![K(1, 0), K(3, 1), K(4, 1), K(5, 0), K(9, 1)]);
    }

    #[test]
    fn merge_sorted_collapses_duplicates_inside_incoming() {
        let merged = merge_sorted(Vec::new(), vec![K(2, 0), K(2, 1)]);
        assert_eq!(merged, vec![K(2, 1)]);
    }

    #[test]
    fn chunk_count_rounds_up() {
        assert_eq!(chunk_count(0), 0);
        assert_eq!(chunk_count(1), 1);
        assert_eq!(chunk_count(ITEMS_PER_CHUNK as u64), 1);
        assert_eq!(chunk_count(ITEMS_PER_CHUNK as u64 + 1), 2);
        let _ = abyss_core::Txid::from_byte_array([0; 32]);
    }
}
