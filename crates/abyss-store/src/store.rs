//! The [`Store`]: opening, meta, headers, blocks, txs, outspends and the
//! write transaction plumbing shared by every mutation.

use crate::audit;
use crate::codec::{put_bytes, put_varint, Reader};
use crate::error::{codec, rocks, CodecError, Result, StoreError};
use crate::options::{cf_options, db_options, Profile, StoreConfig};
use crate::records::{
    decode_chunk, encode_chunk, BlockRecord, Outspend, RawHeader, Record, Tip, TxRecord, TxRow,
    HEADER_LEN,
};
use abyss_core::api::BlockAudit;
use abyss_core::profile::BlockProfile;
use abyss_core::{BlockHash, Height, OutPoint, Txid};
use bitcoin::hashes::Hash;
use parking_lot::Mutex;
use rocksdb::{
    ColumnFamily, ColumnFamilyDescriptor, Direction, IteratorMode, ReadOptions, WriteBatch, DB,
};
use std::collections::BTreeSet;
use std::path::Path;

/// On-disk schema version. A database with a different version is refused.
pub const SCHEMA_VERSION: u32 = 1;

pub(crate) const CF_META: &str = "default";
pub(crate) const CF_HEADERS: &str = "headers";
pub(crate) const CF_BLOCKS: &str = "blocks";
pub(crate) const CF_BLOCK_TXS: &str = "block_txs";
pub(crate) const CF_TXS: &str = "txs";
pub(crate) const CF_OUTSPENDS: &str = "outspends";
pub(crate) const CF_ADDR_STATE: &str = "addr_state";
pub(crate) const CF_ADDR_HIST: &str = "addr_hist";
pub(crate) const CF_ADDR_OUTS: &str = "addr_outs";
pub(crate) const CF_BY_HEIGHT: &str = "by_height";
pub(crate) const CF_GC_LOG: &str = "gc_log";
pub(crate) const CF_AUDITS: &str = "audits";
pub(crate) const CF_MEMPOOL_HISTORY: &str = "mempool_hist";
pub(crate) const CF_PROFILES: &str = "profiles";
pub(crate) const CF_REPLACEMENTS: &str = "replacements";

const KEY_SCHEMA: &[u8] = b"schema";
const KEY_TIP: &[u8] = b"tip";
const KEY_COUNTERS: &[u8] = b"counters";

/// Rows per stored chunk of a block's tx list.
pub const ROWS_PER_CHUNK: usize = 512;
const KEY_PREFIX_LEN: usize = 32;
const CHUNK_KEY_LEN: usize = KEY_PREFIX_LEN + 4;
const OUTSPEND_KEY_LEN: usize = 36;
const RANGE_END_PAD: [u8; 8] = [0xff; 8];

/// Kind tag shared by the by-height index and the GC log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    Block = 1,
    Tx = 2,
    Address = 3,
    Outspend = 4,
    Audit = 5,
}

impl Kind {
    pub(crate) fn from_byte(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::Block),
            2 => Some(Self::Tx),
            3 => Some(Self::Address),
            4 => Some(Self::Outspend),
            5 => Some(Self::Audit),
            _ => None,
        }
    }
}

/// Logical accounting of evictable data (persisted with every batch).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Accounting {
    pub bytes: u64,
    pub blocks: u64,
    pub txs: u64,
    pub addresses: u64,
    pub outspends: u64,
}

impl Accounting {
    fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(24);
        for v in [
            self.bytes,
            self.blocks,
            self.txs,
            self.addresses,
            self.outspends,
        ] {
            put_varint(&mut buf, v);
        }
        buf
    }

    fn decode(bytes: &[u8]) -> std::result::Result<Self, CodecError> {
        let mut r = Reader::new(bytes);
        let acct = Self {
            bytes: r.varint("bytes")?,
            blocks: r.varint("blocks")?,
            txs: r.varint("txs")?,
            addresses: r.varint("addresses")?,
            outspends: r.varint("outspends")?,
        };
        r.finish()?;
        Ok(acct)
    }
}

pub(crate) struct WriterState {
    pub next_seq: u64,
    pub acct: Accounting,
}

/// A staged write: a batch plus the accounting it implies.
pub(crate) struct Txn {
    pub batch: WriteBatch,
    pub acct: Accounting,
    pub seq: u64,
    pub scratch: Vec<u8>,
    pub pending_log: Vec<(u64, Vec<u8>)>,
}

/// Abyss' persistent cache. `Send + Sync`; mutations are serialized
/// internally, reads never block.
pub struct Store {
    pub(crate) db: DB,
    pub(crate) config: StoreConfig,
    pub(crate) writer: Mutex<WriterState>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

pub(crate) const PROFILES: [(&str, Profile); 14] = [
    (CF_META, Profile::Index),
    (CF_HEADERS, Profile::Scan),
    (CF_BLOCKS, Profile::Point),
    (CF_BLOCK_TXS, Profile::Chunked { hit_only: true }),
    (CF_TXS, Profile::Point),
    (CF_OUTSPENDS, Profile::Chunked { hit_only: false }),
    (CF_ADDR_STATE, Profile::Point),
    (CF_ADDR_HIST, Profile::Chunked { hit_only: true }),
    (CF_ADDR_OUTS, Profile::Chunked { hit_only: true }),
    (CF_BY_HEIGHT, Profile::Index),
    (CF_AUDITS, Profile::Point),
    (CF_PROFILES, Profile::Point),
    (CF_MEMPOOL_HISTORY, Profile::Index),
    (CF_REPLACEMENTS, Profile::Index),
];

pub(crate) fn chunk_key(owner: &[u8; 32], index: u32) -> [u8; CHUNK_KEY_LEN] {
    let mut key = [0u8; CHUNK_KEY_LEN];
    key[..KEY_PREFIX_LEN].copy_from_slice(owner);
    key[KEY_PREFIX_LEN..].copy_from_slice(&index.to_be_bytes());
    key
}

pub(crate) fn owner_range_end(owner: &[u8; 32]) -> Vec<u8> {
    let mut end = owner.to_vec();
    end.extend_from_slice(&RANGE_END_PAD);
    end
}

pub(crate) fn outpoint_key(op: &OutPoint) -> [u8; OUTSPEND_KEY_LEN] {
    let mut key = [0u8; OUTSPEND_KEY_LEN];
    key[..KEY_PREFIX_LEN].copy_from_slice(&op.txid.to_byte_array());
    key[KEY_PREFIX_LEN..].copy_from_slice(&op.vout.to_be_bytes());
    key
}

pub(crate) fn height_key(height: u32, kind: Kind, key: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + key.len());
    out.extend_from_slice(&height.to_be_bytes());
    out.push(kind as u8);
    out.extend_from_slice(key);
    out
}

impl Store {
    /// Open (or create) the store at `path`. Refuses a database whose schema
    /// version differs from [`SCHEMA_VERSION`].
    pub fn open(path: impl AsRef<Path>, config: StoreConfig) -> Result<Self> {
        let path = path.as_ref();
        let cache = rocksdb::Cache::new_lru_cache(config.cache_bytes);
        let mut names: BTreeSet<String> = PROFILES.iter().map(|(n, _)| (*n).to_owned()).collect();
        names.insert(CF_GC_LOG.to_owned());
        names.insert(CF_META.to_owned());
        let on_disk = DB::list_cf(&rocksdb::Options::default(), path).unwrap_or_default();
        names.extend(on_disk);
        let descriptors = names.iter().map(|name| {
            let profile = PROFILES
                .iter()
                .find(|(n, _)| n == name)
                .map_or(Profile::Index, |(_, p)| *p);
            ColumnFamilyDescriptor::new(name.clone(), cf_options(profile, &cache))
        });
        let db = DB::open_cf_descriptors(&db_options(), path, descriptors)
            .map_err(rocks("opening the store"))?;
        let mut store = Self {
            db,
            config,
            writer: Mutex::new(WriterState {
                next_seq: 0,
                acct: Accounting::default(),
            }),
        };
        store.check_schema()?;
        store.load_writer_state()?;
        store.drop_old_address_records()?;
        Ok(store)
    }

    fn check_schema(&mut self) -> Result<()> {
        let meta = self.cf(CF_META)?;
        let found = self
            .db
            .get_cf(meta, KEY_SCHEMA)
            .map_err(rocks("reading schema version"))?;
        match found {
            None => self
                .db
                .put_cf(meta, KEY_SCHEMA, SCHEMA_VERSION.to_le_bytes())
                .map_err(rocks("writing schema version")),
            Some(bytes) => {
                let raw: [u8; 4] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| StoreError::Inconsistent("schema key is not 4 bytes".into()))?;
                match u32::from_le_bytes(raw) {
                    SCHEMA_VERSION => Ok(()),
                    found => Err(StoreError::SchemaMismatch {
                        found,
                        supported: SCHEMA_VERSION,
                    }),
                }
            }
        }
    }

    fn load_writer_state(&self) -> Result<()> {
        let acct = match self
            .db
            .get_cf(self.cf(CF_META)?, KEY_COUNTERS)
            .map_err(rocks("reading counters"))?
        {
            Some(bytes) => Accounting::decode(&bytes).map_err(codec("decoding counters"))?,
            None => Accounting::default(),
        };
        let last = self
            .db
            .iterator_cf(self.cf(CF_GC_LOG)?, IteratorMode::End)
            .next();
        let next_seq = match last {
            Some(item) => {
                let (key, _) = item.map_err(rocks("reading the GC log tail"))?;
                let raw: [u8; 8] = key
                    .as_ref()
                    .try_into()
                    .map_err(|_| StoreError::Inconsistent("gc_log key is not 8 bytes".into()))?;
                u64::from_be_bytes(raw) + 1
            }
            None => 0,
        };
        *self.writer.lock() = WriterState { next_seq, acct };
        Ok(())
    }

    pub(crate) fn cf(&self, name: &str) -> Result<&ColumnFamily> {
        self.db
            .cf_handle(name)
            .ok_or_else(|| StoreError::Inconsistent(format!("missing column family {name}")))
    }

    /// Every key and value of every column family, for checks of what gets written.
    ///
    /// # Errors
    /// A read of the database fails.
    #[doc(hidden)]
    pub fn for_each_row(&self, mut see: impl FnMut(&[u8], &[u8])) -> Result<()> {
        let names = PROFILES.iter().map(|(name, _)| *name);
        for name in names.chain([CF_GC_LOG]) {
            for row in self.db.iterator_cf(self.cf(name)?, IteratorMode::Start) {
                let (key, value) = row.map_err(rocks("reading every row"))?;
                see(&key, &value);
            }
        }
        Ok(())
    }

    /// Schema version of this build.
    #[must_use]
    pub fn schema_version(&self) -> u32 {
        SCHEMA_VERSION
    }

    pub(crate) fn begin(&self, w: &WriterState) -> Txn {
        Txn {
            batch: WriteBatch::default(),
            acct: w.acct,
            seq: w.next_seq,
            scratch: Vec::with_capacity(4096),
            pending_log: Vec::new(),
        }
    }

    /// Persist the staged batch (with updated counters) atomically, then run GC if over budget.
    pub(crate) fn commit(&self, mut txn: Txn, w: &mut WriterState) -> Result<()> {
        self.flush_txn(&mut txn, w)?;
        self.gc_locked(w)
    }

    /// Write the batch without triggering GC (used by GC itself and rollback).
    pub(crate) fn flush_txn(&self, txn: &mut Txn, w: &mut WriterState) -> Result<()> {
        let mut batch = std::mem::take(&mut txn.batch);
        let log = self.cf(CF_GC_LOG)?;
        for (seq, value) in txn.pending_log.drain(..) {
            batch.put_cf(log, seq.to_be_bytes(), value);
        }
        batch.put_cf(self.cf(CF_META)?, KEY_COUNTERS, txn.acct.encode());
        self.db
            .write(batch)
            .map_err(rocks("committing a write batch"))?;
        w.acct = txn.acct;
        w.next_seq = txn.seq;
        Ok(())
    }

    /// Range-scan `[from, to)` of `cf`, calling `visit(key, value)`.
    pub(crate) fn scan_range(
        &self,
        snap: Option<&crate::address::Snap<'_>>,
        cf: &str,
        from: &[u8],
        to: &[u8],
        mut visit: impl FnMut(&[u8], &[u8]) -> Result<()>,
    ) -> Result<()> {
        let mut opts = ReadOptions::default();
        opts.set_iterate_upper_bound(to.to_vec());
        let mode = IteratorMode::From(from, Direction::Forward);
        let iter = match snap {
            Some(snap) => snap.iterator_cf_opt(self.cf(cf)?, opts, mode),
            None => self.db.iterator_cf_opt(self.cf(cf)?, opts, mode),
        };
        for item in iter {
            let (key, value) = item.map_err(rocks("scanning a key range"))?;
            visit(&key, &value)?;
        }
        Ok(())
    }

    // ---- meta -------------------------------------------------------

    /// The remembered chain tip, if any.
    pub fn tip(&self) -> Result<Option<Tip>> {
        let raw = self
            .db
            .get_cf(self.cf(CF_META)?, KEY_TIP)
            .map_err(rocks("reading the tip"))?;
        raw.map(|bytes| Tip::decode(&bytes).map_err(codec("decoding the tip")))
            .transpose()
    }

    /// Remember the chain tip.
    pub fn set_tip(&self, tip: Tip) -> Result<()> {
        let _w = self.writer.lock();
        self.db
            .put_cf(self.cf(CF_META)?, KEY_TIP, tip.encode())
            .map_err(rocks("writing the tip"))
    }

    // ---- headers ----------------------------------------------------

    /// Store headers keyed by height (idempotent). Headers are never evicted.
    pub fn put_headers(&self, headers: &[(Height, RawHeader)]) -> Result<()> {
        let _w = self.writer.lock();
        let cf = self.cf(CF_HEADERS)?;
        let mut batch = WriteBatch::default();
        for (height, header) in headers {
            batch.put_cf(cf, height.0.to_be_bytes(), header);
        }
        self.db.write(batch).map_err(rocks("writing headers"))
    }

    /// One header by height.
    pub fn header(&self, height: Height) -> Result<Option<RawHeader>> {
        let raw = self
            .db
            .get_pinned_cf(self.cf(CF_HEADERS)?, height.0.to_be_bytes())
            .map_err(rocks("reading a header"))?;
        raw.map(|bytes| to_header(&bytes)).transpose()
    }

    /// Load the contiguous run of headers starting at height 0 in one
    /// sequential scan (stops at the first gap).
    pub fn load_headers(&self) -> Result<Vec<RawHeader>> {
        let mut opts = ReadOptions::default();
        opts.set_readahead_size(2 * 1024 * 1024);
        opts.fill_cache(false);
        let iter = self
            .db
            .iterator_cf_opt(self.cf(CF_HEADERS)?, opts, IteratorMode::Start);
        let mut headers: Vec<RawHeader> = Vec::new();
        for item in iter {
            let (key, value) = item.map_err(rocks("scanning headers"))?;
            let height = u32::from_be_bytes(
                key.as_ref()
                    .try_into()
                    .map_err(|_| StoreError::Inconsistent("header key is not 4 bytes".into()))?,
            );
            if height as usize != headers.len() {
                tracing::warn!(
                    height,
                    expected = headers.len(),
                    "gap in stored headers; loading the contiguous prefix"
                );
                break;
            }
            headers.push(to_header(&value)?);
        }
        Ok(headers)
    }

    // ---- blocks -----------------------------------------------------

    /// A block record by hash.
    pub fn block(&self, hash: &BlockHash) -> Result<Option<BlockRecord>> {
        let raw = self
            .db
            .get_pinned_cf(self.cf(CF_BLOCKS)?, hash.to_byte_array())
            .map_err(rocks("reading a block"))?;
        raw.map(|b| BlockRecord::decode(&b).map_err(codec("decoding a block")))
            .transpose()
    }

    /// Rows `[offset, offset + limit)` of a block's tx list; `None` if the list is not stored.
    pub fn block_tx_page(
        &self,
        hash: &BlockHash,
        offset: usize,
        limit: usize,
    ) -> Result<Option<Vec<TxRow>>> {
        let owner = hash.to_byte_array();
        let cf = self.cf(CF_BLOCK_TXS)?;
        if self
            .db
            .get_pinned_cf(cf, chunk_key(&owner, 0))
            .map_err(rocks("probing a tx list"))?
            .is_none()
        {
            return Ok(None);
        }
        let mut rows = Vec::with_capacity(limit.min(ROWS_PER_CHUNK));
        let first_chunk = offset / ROWS_PER_CHUNK;
        let last_chunk = offset.saturating_add(limit).saturating_sub(1) / ROWS_PER_CHUNK;
        for index in first_chunk..=last_chunk.max(first_chunk) {
            let Some(bytes) = self
                .db
                .get_pinned_cf(cf, chunk_key(&owner, index as u32))
                .map_err(rocks("reading a tx list chunk"))?
            else {
                break;
            };
            let chunk: Vec<TxRow> =
                decode_chunk(&bytes, "tx list").map_err(codec("decoding a tx list chunk"))?;
            let skip = offset.saturating_sub(index * ROWS_PER_CHUNK);
            rows.extend(chunk.into_iter().skip(skip));
        }
        rows.truncate(limit);
        Ok(Some(rows))
    }

    /// A block's whole tx list.
    pub fn block_tx_list(&self, hash: &BlockHash) -> Result<Option<Vec<TxRow>>> {
        self.block_tx_page(hash, 0, usize::MAX)
    }

    /// Every block record in the store, oldest first: one sequential scan of
    /// the `blocks` column family (used once at start-up to fill the stats
    /// index).
    pub fn block_records(&self) -> Result<Vec<(BlockHash, BlockRecord)>> {
        let cf = self.cf(CF_BLOCKS)?;
        let mut out = Vec::new();
        for result in self.db.iterator_cf(cf, IteratorMode::Start) {
            let (key, value) = result.map_err(rocks("scanning blocks"))?;
            let Ok(bytes) = <[u8; 32]>::try_from(key.as_ref()) else {
                continue;
            };
            let hash = BlockHash::from_byte_array(bytes);
            let record = BlockRecord::decode(&value).map_err(codec("decoding a block"))?;
            out.push((hash, record));
        }
        Ok(out)
    }

    /// Rewrite an existing block record (stats, pool) without touching its tx list, transactions,
    /// GC log or counters. Returns false (and writes nothing) when no record exists.
    pub fn update_block_record(&self, hash: &BlockHash, block: &BlockRecord) -> Result<bool> {
        let owner = hash.to_byte_array();
        // Checked under the writer lock so a concurrent GC cannot delete the record in between
        // (a rewrite after that would resurrect it outside the GC log).
        let mut w = self.writer.lock();
        let exists = self
            .db
            .get_pinned_cf(self.cf(CF_BLOCKS)?, owner)
            .map_err(rocks("reading a block"))?
            .is_some();
        if !exists {
            return Ok(false);
        }
        let mut txn = self.begin(&w);
        self.stage_block(&mut txn, &owner, block)?;
        self.commit(txn, &mut w)?;
        Ok(true)
    }

    /// Store a block record, its tx list and all its transactions in one batch.
    /// Transactions with a confirmation are indexed by height for reorgs.
    pub fn put_block_bundle(
        &self,
        hash: &BlockHash,
        block: &BlockRecord,
        rows: &[TxRow],
        txs: &[(Txid, TxRecord)],
    ) -> Result<()> {
        self.put_block_bundle_profiled(hash, block, rows, txs, None)
    }

    /// [`Store::put_block_bundle`] with the block's profile in the same batch.
    pub fn put_block_bundle_profiled(
        &self,
        hash: &BlockHash,
        block: &BlockRecord,
        rows: &[TxRow],
        txs: &[(Txid, TxRecord)],
        profile: Option<&BlockProfile>,
    ) -> Result<()> {
        let mut w = self.writer.lock();
        let mut txn = self.begin(&w);
        if let Some(profile) = profile {
            self.stage_profile(&mut txn.batch, profile)?;
        }
        let owner = hash.to_byte_array();
        let mut size = self.stage_block(&mut txn, &owner, block)?;
        size += self.stage_rows(&mut txn, &owner, rows)?;
        txn.log(Kind::Block, Some(block.height.0), size, &owner);
        txn.acct.blocks += 1;
        txn.batch.put_cf(
            self.cf(CF_BY_HEIGHT)?,
            height_key(block.height.0, Kind::Block, &owner),
            [],
        );
        self.stage_txs(&mut txn, txs)?;
        self.commit(txn, &mut w)
    }

    fn stage_block(&self, txn: &mut Txn, owner: &[u8; 32], block: &BlockRecord) -> Result<u64> {
        txn.scratch.clear();
        block.encode_into(&mut txn.scratch);
        txn.batch.put_cf(self.cf(CF_BLOCKS)?, owner, &txn.scratch);
        Ok((owner.len() + txn.scratch.len()) as u64)
    }

    fn stage_rows(&self, txn: &mut Txn, owner: &[u8; 32], rows: &[TxRow]) -> Result<u64> {
        let cf = self.cf(CF_BLOCK_TXS)?;
        let mut size = 0u64;
        let chunks: Vec<&[TxRow]> = if rows.is_empty() {
            vec![rows]
        } else {
            rows.chunks(ROWS_PER_CHUNK).collect()
        };
        for (index, chunk) in chunks.into_iter().enumerate() {
            txn.scratch.clear();
            encode_chunk(chunk, &mut txn.scratch);
            txn.batch
                .put_cf(cf, chunk_key(owner, index as u32), &txn.scratch);
            size += (CHUNK_KEY_LEN + txn.scratch.len()) as u64;
        }
        Ok(size)
    }

    fn stage_txs(&self, txn: &mut Txn, txs: &[(Txid, TxRecord)]) -> Result<()> {
        let cf = self.cf(CF_TXS)?;
        let index = self.cf(CF_BY_HEIGHT)?;
        for (txid, record) in txs {
            let key = txid.to_byte_array();
            txn.scratch.clear();
            record.encode_into(&mut txn.scratch);
            txn.batch.put_cf(cf, key, &txn.scratch);
            let height = record.confirmation.map(|c| c.height);
            if let Some(h) = height {
                txn.batch.put_cf(index, height_key(h, Kind::Tx, &key), []);
            }
            let size = (key.len() + txn.scratch.len()) as u64;
            txn.log(Kind::Tx, height, size, &key);
            txn.acct.txs += 1;
        }
        Ok(())
    }

    // ---- txs --------------------------------------------------------

    /// Store transactions (batched). Confirmed ones are indexed by height.
    pub fn put_txs(&self, txs: &[(Txid, TxRecord)]) -> Result<()> {
        let mut w = self.writer.lock();
        let mut txn = self.begin(&w);
        self.stage_txs(&mut txn, txs)?;
        self.commit(txn, &mut w)
    }

    /// A stored transaction.
    pub fn get_tx(&self, txid: &Txid) -> Result<Option<TxRecord>> {
        let raw = self
            .db
            .get_pinned_cf(self.cf(CF_TXS)?, txid.to_byte_array())
            .map_err(rocks("reading a tx"))?;
        raw.map(|b| TxRecord::decode(&b).map_err(codec("decoding a tx")))
            .transpose()
    }

    // ---- outspends --------------------------------------------------

    /// Store outspends (batched), indexed by the spender's height.
    pub fn put_outspends(&self, spends: &[(OutPoint, Outspend)]) -> Result<()> {
        let mut w = self.writer.lock();
        let mut txn = self.begin(&w);
        let cf = self.cf(CF_OUTSPENDS)?;
        let index = self.cf(CF_BY_HEIGHT)?;
        for (outpoint, spend) in spends {
            let key = outpoint_key(outpoint);
            txn.scratch.clear();
            spend.encode_into(&mut txn.scratch);
            txn.batch.put_cf(cf, key, &txn.scratch);
            txn.batch
                .put_cf(index, height_key(spend.height, Kind::Outspend, &key), []);
            let size = (key.len() + txn.scratch.len()) as u64;
            txn.log(Kind::Outspend, Some(spend.height), size, &key);
            txn.acct.outspends += 1;
        }
        self.commit(txn, &mut w)
    }

    /// The spend of one outpoint.
    pub fn outspend(&self, outpoint: &OutPoint) -> Result<Option<Outspend>> {
        let raw = self
            .db
            .get_pinned_cf(self.cf(CF_OUTSPENDS)?, outpoint_key(outpoint))
            .map_err(rocks("reading an outspend"))?;
        raw.map(|b| Outspend::decode(&b).map_err(codec("decoding an outspend")))
            .transpose()
    }

    /// Spends of outputs `0..n_outputs` of `txid` in one range read.
    pub fn outspends_for_tx(&self, txid: &Txid, n_outputs: u32) -> Result<Vec<Option<Outspend>>> {
        let mut out = vec![None; n_outputs as usize];
        let from = outpoint_key(&OutPoint {
            txid: *txid,
            vout: 0,
        });
        let to = outpoint_key(&OutPoint {
            txid: *txid,
            vout: n_outputs,
        });
        if n_outputs == 0 {
            return Ok(out);
        }
        let to = if n_outputs == u32::MAX {
            owner_range_end(&txid.to_byte_array())
        } else {
            to.to_vec()
        };
        self.scan_range(None, CF_OUTSPENDS, &from, &to, |key, value| {
            let raw: [u8; 4] = key[KEY_PREFIX_LEN..]
                .try_into()
                .map_err(|_| StoreError::Inconsistent("outspend key length".into()))?;
            let slot = out.get_mut(u32::from_be_bytes(raw) as usize);
            if let Some(slot) = slot {
                *slot = Some(Outspend::decode(value).map_err(codec("decoding an outspend"))?);
            }
            Ok(())
        })?;
        Ok(out)
    }

    // Persist the audit of a connected block, indexed by height so a reorg can roll it back.
    pub fn put_block_audit(
        &self,
        height: Height,
        hash: &BlockHash,
        audit: &BlockAudit,
    ) -> Result<()> {
        let mut w = self.writer.lock();
        let mut txn = self.begin(&w);
        let key = hash.to_byte_array();
        let mut buf = Vec::new();
        audit::encode(audit, &mut buf);
        let size = u64::try_from(key.len() + buf.len()).unwrap_or(u64::MAX);
        txn.batch.put_cf(self.cf(CF_AUDITS)?, key, buf);
        txn.log(Kind::Audit, Some(height.0), size, &key);
        txn.batch.put_cf(
            self.cf(CF_BY_HEIGHT)?,
            height_key(height.0, Kind::Audit, &key),
            [],
        );
        self.commit(txn, &mut w)
    }

    /// The audit of a block, if one was stored.
    pub fn block_audit(&self, hash: &BlockHash) -> Result<Option<BlockAudit>> {
        let raw = self
            .db
            .get_cf(self.cf(CF_AUDITS)?, hash.to_byte_array())
            .map_err(rocks("reading a block audit"))?;
        match raw {
            Some(bytes) => audit::decode(&bytes)
                .map(Some)
                .map_err(codec("decoding a block audit")),
            None => Ok(None),
        }
    }
}

impl Txn {
    /// Append a GC log entry; returns its sequence number.
    pub(crate) fn log(&mut self, kind: Kind, height: Option<u32>, size: u64, key: &[u8]) -> u64 {
        let seq = self.seq;
        let mut value = Vec::with_capacity(key.len() + 8);
        value.push(kind as u8);
        put_varint(&mut value, size);
        put_varint(&mut value, height.map_or(0, |h| u64::from(h) + 1));
        put_bytes(&mut value, key);
        self.pending_log.push((seq, value));
        self.acct.bytes += size;
        self.seq += 1;
        seq
    }
}

fn to_header(bytes: &[u8]) -> Result<RawHeader> {
    <[u8; HEADER_LEN]>::try_from(bytes).map_err(|_| {
        StoreError::Inconsistent(format!(
            "header has {} bytes, expected {HEADER_LEN}",
            bytes.len()
        ))
    })
}
