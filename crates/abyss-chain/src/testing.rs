//! Test support: a scriptable in-memory chain ("World") implementing every upstream trait, and
//! a harness that wires a real [`Chain`] and a real RocksDB store over it.

use crate::chain::{Chain, Parts};
use crate::config::EngineConfig;
use crate::core::Upstreams;
use crate::error::SourceError;
use crate::headers::HeaderChain;
use crate::sources::{
    BlockSource, BoxFut, ChainSource, IndexSource, MempoolBootEntry, MempoolSource, ResolvedTx,
    SourceResult, StatsSource, TxFacts, TxSource,
};
use abyss_core::api::BlockStats;
use abyss_core::{BlockHash, Height, OutPoint, ScriptHash, Txid};
use abyss_net::TxInvItem;
use abyss_store::{Prevout, Store, StoreConfig};
use bitcoin::absolute::LockTime;
use bitcoin::block::{Header, Version};
use bitcoin::hashes::Hash;
use bitcoin::transaction::Version as TxVersion;
use bitcoin::{
    Amount, Block, CompactTarget, ScriptBuf, Sequence, Transaction, TxIn, TxMerkleNode, TxOut,
    Witness,
};
use bytes::Bytes;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Bytes of a core test fixture (`crates/abyss-core/tests/fixtures`).
pub(crate) fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../abyss-core/tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

const BASE_TIME: u32 = 1_700_000_000;
const BLOCK_SPACING: u32 = 600;
/// Sequence that signals BIP125 replaceability.
pub(crate) const RBF_SEQUENCE: u32 = 0xffff_fffd;

/// One block of the fake chain.
#[derive(Clone)]
struct Blk {
    header: Header,
    raw: Bytes,
    txs: Vec<Transaction>,
}

struct MempoolItem {
    tx: Transaction,
    fee: u64,
    time: u32,
}

#[derive(Default)]
struct Inner {
    base: u32,
    blocks: Vec<Blk>,
    by_txid: HashMap<Txid, (usize, usize)>,
    facts_override: HashMap<Txid, TxFacts>,
    resolved_override: HashMap<BlockHash, Vec<ResolvedTx>>,
    extra_funding: HashMap<ScriptHash, Vec<Height>>,
    mempool: HashMap<Txid, MempoolItem>,
}

const HEADER_LEN: usize = 80;

/// Store-write failures a test asks the engine to hit (each counter fails that many calls).
#[derive(Default)]
pub(crate) struct Faults {
    pub rollback: AtomicUsize,
    pub persist: AtomicUsize,
    /// While locked, a store rollback waits.
    pub hold_rollback: tokio::sync::Mutex<()>,
    /// While locked, a record read waits before it is accepted.
    pub hold_record_read: tokio::sync::Mutex<()>,
    /// Reads that have got that far.
    pub reads_held: AtomicUsize,
    /// Full reads of an address record.
    pub record_reads: AtomicUsize,
}

impl Faults {
    pub(crate) async fn pause_after_record_read(&self) {
        self.reads_held.fetch_add(1, Ordering::SeqCst);
        drop(self.hold_record_read.lock().await);
    }

    /// True (and one failure used up) while `counter` still has failures to inject.
    pub(crate) fn take(counter: &AtomicUsize) -> bool {
        let mut current = counter.load(Ordering::SeqCst);
        while let Some(next) = current.checked_sub(1) {
            match counter.compare_exchange_weak(current, next, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
        false
    }
}

/// A scriptable fake of Core + electrs.
pub(crate) struct World {
    inner: Mutex<Inner>,
    pub block_fetches: Mutex<HashMap<BlockHash, usize>>,
    pub v3_calls: AtomicUsize,
    pub stats_calls: AtomicUsize,
    /// Make `getblockstats` report rates below 1 sat/vB, as 0.
    pub low_fee_stats: std::sync::atomic::AtomicBool,
    /// `getblock 3` calls still to refuse.
    pub v3_failures: AtomicUsize,
    /// `tx_raw` calls running now, and the most that ran at once.
    pub raw_tx_in_flight: AtomicUsize,
    pub raw_tx_peak: AtomicUsize,
    pub funding_lookups: AtomicUsize,
    /// Every `has_funding_many` call takes this long.
    pub funding_delay: Mutex<Duration>,
    /// Scripts asked about through `has_funding_many`.
    pub funding_probes: AtomicUsize,
    pub txid_lookups: AtomicUsize,
    pub index_ready: AtomicBool,
    pub block_delay: Mutex<Duration>,
    /// `getblockstats` for this block takes this long.
    pub slow_stats: Mutex<Option<(BlockHash, Duration)>>,
    /// The outpoints of every `spending_heights` call, in order.
    pub probes: Mutex<Vec<Vec<OutPoint>>>,
    /// Every `spending_heights` call takes this long.
    pub probe_delay: Mutex<Duration>,
    /// While set, `spending_heights` fails.
    pub probe_fails: AtomicBool,
    /// Every catch-up of the fake index takes this long.
    pub index_lag: Mutex<Duration>,
    /// Block fetches are counted, then wait while a test holds this.
    pub hold_blocks: tokio::sync::Mutex<()>,
    pub v3_delay: Mutex<Duration>,
    /// The binary REST interface.
    pub rest: crate::testing_rest::RestFake,
    /// `tx_facts` calls made (one `getrawtransaction` each on Core).
    pub facts_calls: AtomicUsize,
    /// Latency of every `tx_facts` call.
    pub facts_delay: Mutex<Duration>,
    /// Shared event counter ordering raw-block fetches against v3 calls (perf-obs overlap test).
    /// Starts at 1 so the first stored sequence is non-zero.
    pub(crate) event_seq: AtomicU64,
    /// Sequence at which the most recent raw-block fetch started.
    pub(crate) raw_started_seq: AtomicU64,
    /// Sequence at which the most recent v3 call finished.
    pub(crate) v3_finished_seq: AtomicU64,
    /// When set, block fetches fail once this many have been made.
    pub fail_fetches_after: Mutex<Option<usize>>,
    /// When set, fetched blocks keep their header but lose their body.
    pub truncate_bodies: AtomicBool,
    /// The node's fee floor in sat per 1000 vB; `None` makes the call fail.
    pub fee_floor: Mutex<Option<u64>>,
    /// Outputs asked through `gettxout ... false`, in call order.
    pub txout_calls: Mutex<Vec<OutPoint>>,
}

/// An output script unique to `n`.
pub(crate) fn script(n: u8) -> ScriptBuf {
    let mut bytes = vec![0x00, 0x14];
    bytes.extend_from_slice(&[n; 20]);
    ScriptBuf::from_bytes(bytes)
}

/// A transaction spending `inputs` and paying `outputs` (value per script).
pub(crate) fn pay(inputs: &[OutPoint], outputs: &[(&ScriptBuf, u64)]) -> Transaction {
    Transaction {
        version: TxVersion::TWO,
        lock_time: LockTime::ZERO,
        input: inputs
            .iter()
            .map(|op| TxIn {
                previous_output: *op,
                script_sig: ScriptBuf::new(),
                sequence: Sequence(RBF_SEQUENCE),
                witness: Witness::new(),
            })
            .collect(),
        output: outputs
            .iter()
            .map(|(s, v)| TxOut {
                value: Amount::from_sat(*v),
                script_pubkey: (*s).clone(),
            })
            .collect(),
    }
}

fn coinbase(height: u32) -> Transaction {
    let mut tx = pay(&[], &[(&script(0xee), 5_000_000_000)]);
    tx.input.push(TxIn {
        previous_output: OutPoint::null(),
        script_sig: ScriptBuf::from_bytes(height.to_le_bytes().to_vec()),
        sequence: Sequence::MAX,
        witness: Witness::new(),
    });
    tx
}

fn make_block(prev: BlockHash, height: u32, txs: Vec<Transaction>) -> Blk {
    let mut all = vec![coinbase(height)];
    all.extend(txs);
    let mut block = Block {
        header: Header {
            version: Version::from_consensus(0x2000_0000),
            prev_blockhash: prev,
            merkle_root: TxMerkleNode::all_zeros(),
            time: BASE_TIME + height * BLOCK_SPACING,
            bits: CompactTarget::from_consensus(0x1d00_ffff),
            nonce: height,
        },
        txdata: all,
    };
    block.header.merkle_root = block.compute_merkle_root().expect("non-empty block");
    Blk {
        header: block.header,
        raw: Bytes::from(bitcoin::consensus::serialize(&block)),
        txs: block.txdata,
    }
}

impl Inner {
    fn tip_height(&self) -> u32 {
        self.base + self.blocks.len() as u32 - 1
    }

    fn reindex(&mut self) {
        self.by_txid.clear();
        for (b, blk) in self.blocks.iter().enumerate() {
            for (t, tx) in blk.txs.iter().enumerate() {
                self.by_txid.insert(tx.compute_txid(), (b, t));
            }
        }
    }

    fn find_tx(&self, txid: &Txid) -> Option<(u32, usize, &Transaction)> {
        let (b, t) = *self.by_txid.get(txid)?;
        Some((self.base + b as u32, t, &self.blocks[b].txs[t]))
    }

    fn lookup_tx(&self, txid: &Txid) -> Option<&Transaction> {
        self.find_tx(txid)
            .map(|(_, _, tx)| tx)
            .or_else(|| self.mempool.get(txid).map(|m| &m.tx))
    }

    fn prevouts(&self, tx: &Transaction) -> Option<Vec<Prevout>> {
        if tx.is_coinbase() {
            return None;
        }
        tx.input
            .iter()
            .map(|i| {
                let prev = self.lookup_tx(&i.previous_output.txid)?;
                let out = prev.output.get(i.previous_output.vout as usize)?;
                Some(Prevout {
                    value: out.value.to_sat(),
                    script_pubkey: out.script_pubkey.to_bytes(),
                })
            })
            .collect()
    }

    fn prevout_heights(&self, tx: &Transaction) -> Vec<u32> {
        if tx.is_coinbase() {
            return Vec::new();
        }
        let heights: Option<Vec<u32>> = tx
            .input
            .iter()
            .map(|i| {
                let (block, _) = self.by_txid.get(&i.previous_output.txid)?;
                Some(self.base + *block as u32)
            })
            .collect();
        heights.unwrap_or_default()
    }

    fn fee(&self, tx: &Transaction) -> Option<u64> {
        let value_in: u64 = self.prevouts(tx)?.iter().map(|p| p.value).sum();
        let value_out: u64 = tx.output.iter().map(|o| o.value.to_sat()).sum();
        value_in.checked_sub(value_out)
    }

    fn height_of(&self, hash: &BlockHash) -> Option<u32> {
        self.blocks
            .iter()
            .position(|b| b.header.block_hash() == *hash)
            .map(|i| self.base + i as u32)
    }
}

impl World {
    /// A chain of `blocks` coinbase-only blocks starting at genesis-like height 0.
    pub(crate) fn synthetic(blocks: u32) -> Arc<Self> {
        let world = Self::empty();
        for _ in 0..blocks {
            world.push_block(Vec::new());
        }
        Arc::new(world)
    }

    /// A chain whose first block is the real `raw` block at `base`, followed by `extra` empty blocks.
    pub(crate) fn from_fixture(base: u32, raw: &[u8], extra: u32) -> Arc<Self> {
        let block: Block = bitcoin::consensus::deserialize(raw).expect("fixture block");
        let first = Blk {
            header: block.header,
            raw: Bytes::copy_from_slice(raw),
            txs: block.txdata,
        };
        let world = Self::empty();
        {
            let mut inner = world.inner.lock();
            inner.base = base;
            inner.blocks.push(first);
            inner.reindex();
        }
        // The coins a fixture block spent are not known here, so it has no REST answer.
        world.rest.off.store(true, Ordering::SeqCst);
        for _ in 0..extra {
            world.push_block(Vec::new());
        }
        Arc::new(world)
    }

    fn empty() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            block_fetches: Mutex::new(HashMap::new()),
            v3_calls: AtomicUsize::new(0),
            stats_calls: AtomicUsize::new(0),
            low_fee_stats: Default::default(),
            v3_failures: AtomicUsize::new(0),
            raw_tx_in_flight: AtomicUsize::new(0),
            raw_tx_peak: AtomicUsize::new(0),
            funding_lookups: AtomicUsize::new(0),
            funding_probes: AtomicUsize::new(0),
            funding_delay: Mutex::new(Duration::ZERO),
            txid_lookups: AtomicUsize::new(0),
            index_ready: AtomicBool::new(true),
            block_delay: Mutex::new(Duration::ZERO),
            slow_stats: Mutex::new(None),
            index_lag: Mutex::new(Duration::ZERO),
            probes: Mutex::new(Vec::new()),
            probe_delay: Mutex::new(Duration::ZERO),
            probe_fails: AtomicBool::new(false),
            hold_blocks: tokio::sync::Mutex::new(()),
            v3_delay: Mutex::new(Duration::ZERO),
            rest: Default::default(),
            facts_calls: AtomicUsize::new(0),
            facts_delay: Mutex::new(Duration::ZERO),
            event_seq: AtomicU64::new(1),
            raw_started_seq: AtomicU64::new(0),
            v3_finished_seq: AtomicU64::new(0),
            fail_fetches_after: Mutex::new(None),
            truncate_bodies: AtomicBool::new(false),
            fee_floor: Mutex::new(None),
            txout_calls: Mutex::new(Vec::new()),
        }
    }

    /// Append a block (a coinbase is added); returns its height and hash.
    pub(crate) fn push_block(&self, txs: Vec<Transaction>) -> (u32, BlockHash) {
        let mut inner = self.inner.lock();
        let prev = inner
            .blocks
            .last()
            .map_or_else(BlockHash::all_zeros, |b| b.header.block_hash());
        let height = if inner.blocks.is_empty() {
            inner.base
        } else {
            inner.tip_height() + 1
        };
        let blk = make_block(prev, height, txs);
        let hash = blk.header.block_hash();
        inner.blocks.push(blk);
        inner.reindex();
        (height, hash)
    }

    /// Replace everything above `fork_height` with new blocks (a reorg).
    pub(crate) fn reorg(&self, fork_height: u32, new_blocks: Vec<Vec<Transaction>>) {
        {
            let mut inner = self.inner.lock();
            let keep = (fork_height - inner.base + 1) as usize;
            inner.blocks.truncate(keep);
            inner.reindex();
        }
        for (i, txs) in new_blocks.into_iter().enumerate() {
            let mut inner = self.inner.lock();
            let prev = inner
                .blocks
                .last()
                .expect("kept blocks")
                .header
                .block_hash();
            let height = inner.tip_height() + 1;
            let mut blk = make_block(prev, height, txs);
            blk.header.nonce = 10_000 + i as u32;
            let mut block = Block {
                header: blk.header,
                txdata: blk.txs.clone(),
            };
            block.header.merkle_root = block.compute_merkle_root().expect("non-empty");
            let blk = Blk {
                header: block.header,
                raw: Bytes::from(bitcoin::consensus::serialize(&block)),
                txs: block.txdata,
            };
            inner.blocks.push(blk);
            inner.reindex();
        }
    }

    /// The header chain a freshly started engine would load.
    pub(crate) fn header_chain(&self) -> HeaderChain {
        let inner = self.inner.lock();
        let headers: Vec<Header> = inner.blocks.iter().map(|b| b.header).collect();
        HeaderChain::from_headers_at(inner.base, &headers).expect("non-empty world")
    }

    pub(crate) fn tip(&self) -> (u32, BlockHash) {
        let inner = self.inner.lock();
        (
            inner.tip_height(),
            inner.blocks.last().expect("blocks").header.block_hash(),
        )
    }

    pub(crate) fn hash_at(&self, height: u32) -> BlockHash {
        let inner = self.inner.lock();
        inner.blocks[(height - inner.base) as usize]
            .header
            .block_hash()
    }

    /// Txid and outpoint helper: `vout` of the tx at `pos` in the block at `height`.
    pub(crate) fn outpoint(&self, height: u32, pos: usize, vout: u32) -> OutPoint {
        let inner = self.inner.lock();
        let tx = &inner.blocks[(height - inner.base) as usize].txs[pos];
        OutPoint {
            txid: tx.compute_txid(),
            vout,
        }
    }

    /// Sum of the coinbase outputs of the block at `height`.
    pub(crate) fn coinbase_value(&self, height: u32) -> u64 {
        let inner = self.inner.lock();
        let tx = &inner.blocks[(height - inner.base) as usize].txs[0];
        tx.output.iter().map(|o| o.value.to_sat()).sum()
    }

    pub(crate) fn txid(&self, height: u32, pos: usize) -> Txid {
        self.outpoint(height, pos, 0).txid
    }

    pub(crate) fn fetches_of(&self, hash: &BlockHash) -> usize {
        self.block_fetches.lock().get(hash).copied().unwrap_or(0)
    }

    fn fetch_should_fail(&self) -> bool {
        let limit = *self.fail_fetches_after.lock();
        limit.is_some_and(|n| self.total_fetches() >= n)
    }

    pub(crate) fn total_fetches(&self) -> usize {
        self.block_fetches.lock().values().sum()
    }

    pub(crate) fn set_facts(&self, txid: Txid, facts: TxFacts) {
        self.inner.lock().facts_override.insert(txid, facts);
    }

    pub(crate) fn set_resolved(&self, hash: BlockHash, resolved: Vec<ResolvedTx>) {
        self.inner.lock().resolved_override.insert(hash, resolved);
    }

    pub(crate) fn add_false_funding(&self, sh: ScriptHash, height: u32) {
        self.inner
            .lock()
            .extra_funding
            .entry(sh)
            .or_default()
            .push(Height(height));
    }

    /// Add an unconfirmed transaction to Core's mempool.
    pub(crate) fn add_mempool(&self, tx: Transaction, fee: u64) -> Txid {
        self.add_mempool_at(tx, fee, BASE_TIME)
    }

    /// Add an unconfirmed transaction that entered Core's mempool at `time`.
    pub(crate) fn add_mempool_at(&self, tx: Transaction, fee: u64, time: u32) -> Txid {
        let txid = tx.compute_txid();
        self.inner
            .lock()
            .mempool
            .insert(txid, MempoolItem { tx, fee, time });
        txid
    }

    pub(crate) fn remove_mempool(&self, txid: &Txid) {
        self.inner.lock().mempool.remove(txid);
    }
}

fn boot_entry_of(txid: Txid, item: &MempoolItem) -> MempoolBootEntry {
    MempoolBootEntry {
        txid,
        fee: item.fee,
        vsize: u32::try_from(item.tx.vsize()).unwrap_or(u32::MAX),
        weight: u32::try_from(item.tx.weight().to_wu()).unwrap_or(u32::MAX),
        time: item.time,
    }
}

fn not_found(what: &str) -> SourceError {
    SourceError::NotFound(format!("{what} not found (-5)"))
}

impl BlockSource for World {
    fn fetch_block<'a>(&'a self, hash: &'a BlockHash) -> BoxFut<'a, SourceResult<Bytes>> {
        Box::pin(async move {
            self.raw_started_seq.store(
                self.event_seq.fetch_add(1, Ordering::SeqCst),
                Ordering::SeqCst,
            );
            if self.fetch_should_fail() {
                return Err(SourceError::Unavailable("injected failure".into()));
            }
            *self.block_fetches.lock().entry(*hash).or_default() += 1;
            drop(self.hold_blocks.lock().await);
            let delay = *self.block_delay.lock();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let inner = self.inner.lock();
            inner
                .blocks
                .iter()
                .find(|b| b.header.block_hash() == *hash)
                .map(|b| {
                    if self.truncate_bodies.load(Ordering::SeqCst) {
                        b.raw.slice(..HEADER_LEN)
                    } else {
                        b.raw.clone()
                    }
                })
                .ok_or_else(|| not_found("block"))
        })
    }
}

impl TxSource for World {
    fn tx_facts<'a>(
        &'a self,
        txid: &'a Txid,
        block: Option<&'a BlockHash>,
    ) -> BoxFut<'a, SourceResult<TxFacts>> {
        Box::pin(async move {
            self.facts_calls.fetch_add(1, Ordering::SeqCst);
            let delay = *self.facts_delay.lock();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let inner = self.inner.lock();
            let raw = inner.lookup_tx(txid).map(bitcoin::consensus::serialize);
            if let Some(facts) = inner.facts_override.get(txid) {
                let mut facts = facts.clone();
                facts.raw = facts.raw.or(raw);
                return Ok(facts);
            }
            let tx = match (inner.find_tx(txid), block) {
                (Some((height, _, tx)), Some(hash)) if inner.height_of(hash) == Some(height) => tx,
                (Some(_), Some(_)) | (None, Some(_)) => {
                    return Err(not_found("transaction in block"))
                }
                (Some((_, _, tx)), None) => tx,
                (None, None) => {
                    // Core keeps no undo data for mempool transactions: no prevouts.
                    inner
                        .mempool
                        .get(txid)
                        .ok_or_else(|| not_found("mempool transaction"))?;
                    return Ok(TxFacts {
                        prevouts: None,
                        raw,
                    });
                }
            };
            Ok(TxFacts {
                prevouts: inner.prevouts(tx),
                raw,
            })
        })
    }

    fn tx_raw<'a>(
        &'a self,
        txid: &'a Txid,
        _block: Option<&'a BlockHash>,
    ) -> BoxFut<'a, SourceResult<Vec<u8>>> {
        Box::pin(async move {
            let running = self.raw_tx_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.raw_tx_peak.fetch_max(running, Ordering::SeqCst);
            // Let the other callers that are ready start theirs.
            tokio::task::yield_now().await;
            self.raw_tx_in_flight.fetch_sub(1, Ordering::SeqCst);
            let inner = self.inner.lock();
            let tx = inner
                .lookup_tx(txid)
                .ok_or_else(|| not_found("transaction"))?;
            Ok(bitcoin::consensus::serialize(tx))
        })
    }

    fn confirmed_prevout<'a>(
        &'a self,
        txid: &'a Txid,
        vout: u32,
    ) -> BoxFut<'a, SourceResult<Option<Prevout>>> {
        Box::pin(async move {
            self.txout_calls.lock().push(OutPoint { txid: *txid, vout });
            let inner = self.inner.lock();
            let op = OutPoint { txid: *txid, vout };
            let spent_in_block = inner
                .blocks
                .iter()
                .flat_map(|b| &b.txs)
                .any(|tx| tx.input.iter().any(|i| i.previous_output == op));
            let output = inner
                .find_tx(txid)
                .and_then(|(_, _, tx)| tx.output.get(vout as usize));
            Ok(output.filter(|_| !spent_in_block).map(|o| Prevout {
                value: o.value.to_sat(),
                script_pubkey: o.script_pubkey.to_bytes(),
            }))
        })
    }
}

impl StatsSource for World {
    fn block_stats<'a>(&'a self, hash: &'a BlockHash) -> BoxFut<'a, SourceResult<BlockStats>> {
        Box::pin(async move {
            self.stats_calls.fetch_add(1, Ordering::SeqCst);
            let slow = *self.slow_stats.lock();
            if let Some((_, delay)) = slow.filter(|(slow, _)| slow == hash) {
                tokio::time::sleep(delay).await;
            }
            let inner = self.inner.lock();
            let height = inner.height_of(hash).ok_or_else(|| not_found("block"))?;
            Ok(BlockStats {
                fees: 1_000 + u64::from(height),
                subsidy: 5_000_000_000,
                fee_rate_avg: 2.5,
                fee_rate_percentiles: [1.0, 1.5, 2.0, 3.0, 5.0],
                fee_rate_min: match self.low_fee_stats.load(Ordering::SeqCst) {
                    true => 0.0,
                    false => 1.0,
                },
                fee_rate_max: 9.0,
                total_out: 1_000_000,
                inputs: 3,
                outputs: 4,
                exact: false,
            })
        })
    }

    fn block_spent<'a>(
        &'a self,
        hash: &'a BlockHash,
    ) -> BoxFut<'a, SourceResult<Option<Vec<Vec<Prevout>>>>> {
        Box::pin(async move {
            self.rest.answer(hash, || {
                let inner = self.inner.lock();
                let height = inner.height_of(hash).ok_or_else(|| not_found("block"))?;
                let blk = &inner.blocks[(height - inner.base) as usize];
                let spent = |tx| inner.prevouts(tx).unwrap_or_default();
                Ok(blk.txs.iter().map(spent).collect())
            })
        })
    }

    fn block_resolved<'a>(
        &'a self,
        hash: &'a BlockHash,
    ) -> BoxFut<'a, SourceResult<Vec<ResolvedTx>>> {
        Box::pin(async move {
            self.v3_calls.fetch_add(1, Ordering::SeqCst);
            let failures = self.v3_failures.load(Ordering::SeqCst);
            if failures > 0 {
                self.v3_failures.store(failures - 1, Ordering::SeqCst);
                return Err(not_found("the node is restarting"));
            }
            let delay = *self.v3_delay.lock();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            // Record when the v3 call FINISHES (after the delay) so tests can order it
            // against the raw-block fetch's start.
            self.v3_finished_seq.store(
                self.event_seq.fetch_add(1, Ordering::SeqCst),
                Ordering::SeqCst,
            );
            let inner = self.inner.lock();
            if let Some(resolved) = inner.resolved_override.get(hash) {
                return Ok(resolved.clone());
            }
            let height = inner.height_of(hash).ok_or_else(|| not_found("block"))?;
            let blk = &inner.blocks[(height - inner.base) as usize];
            Ok(blk
                .txs
                .iter()
                .map(|tx| ResolvedTx {
                    txid: tx.compute_txid(),
                    fee: inner.fee(tx),
                    prevouts: inner.prevouts(tx),
                    prevout_heights: inner.prevout_heights(tx),
                })
                .collect())
        })
    }
}

impl ChainSource for World {
    fn best_block_hash(&self) -> BoxFut<'_, SourceResult<BlockHash>> {
        Box::pin(async move { Ok(self.tip().1) })
    }

    fn headers_after<'a>(
        &'a self,
        locator: &'a [BlockHash],
    ) -> BoxFut<'a, SourceResult<Vec<Header>>> {
        Box::pin(async move {
            let inner = self.inner.lock();
            let from = locator
                .iter()
                .find_map(|h| {
                    inner
                        .blocks
                        .iter()
                        .position(|b| b.header.block_hash() == *h)
                })
                .map_or(0, |i| i + 1);
            Ok(inner.blocks[from..]
                .iter()
                .take(2_000)
                .map(|b| b.header)
                .collect())
        })
    }

    fn ping(&self) -> BoxFut<'_, SourceResult<(u32, Duration)>> {
        Box::pin(async move { Ok((self.tip().0, Duration::from_millis(1))) })
    }
}

impl IndexSource for World {
    fn is_ready(&self) -> bool {
        self.index_ready.load(Ordering::SeqCst)
    }

    fn wait_ready(&self, timeout: Duration) -> BoxFut<'_, SourceResult<()>> {
        Box::pin(async move {
            let deadline = tokio::time::Instant::now() + timeout;
            while !self.is_ready() {
                if tokio::time::Instant::now() >= deadline {
                    return Err(SourceError::Timeout("index not ready".into()));
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(())
        })
    }

    fn catch_up(&self) -> BoxFut<'_, SourceResult<Option<BlockHash>>> {
        Box::pin(async move {
            let lag = *self.index_lag.lock();
            tokio::time::sleep(lag).await;
            Ok(Some(self.tip().1))
        })
    }

    fn tip_hash(&self) -> BoxFut<'_, SourceResult<Option<BlockHash>>> {
        Box::pin(async move { Ok(Some(self.tip().1)) })
    }

    fn txid_heights<'a>(&'a self, txid: &'a Txid) -> BoxFut<'a, SourceResult<Vec<Height>>> {
        Box::pin(async move {
            self.txid_lookups.fetch_add(1, Ordering::SeqCst);
            let inner = self.inner.lock();
            let prefix = abyss_core::hash::txid_prefix(txid);
            let mut heights = Vec::new();
            for (b, blk) in inner.blocks.iter().enumerate() {
                if blk
                    .txs
                    .iter()
                    .any(|t| abyss_core::hash::txid_prefix(&t.compute_txid()) == prefix)
                {
                    heights.push(Height(inner.base + b as u32));
                }
            }
            Ok(heights)
        })
    }

    fn funding_heights<'a>(&'a self, sh: &'a ScriptHash) -> BoxFut<'a, SourceResult<Vec<Height>>> {
        Box::pin(async move {
            self.funding_lookups.fetch_add(1, Ordering::SeqCst);
            let inner = self.inner.lock();
            let mut heights: Vec<Height> = Vec::new();
            for (b, blk) in inner.blocks.iter().enumerate() {
                let hit =
                    blk.txs.iter().flat_map(|t| &t.output).any(|o| {
                        ScriptHash::of(o.script_pubkey.as_bytes()).prefix() == sh.prefix()
                    });
                if hit {
                    heights.push(Height(inner.base + b as u32));
                }
            }
            heights.extend(inner.extra_funding.get(sh).into_iter().flatten().copied());
            heights.sort_unstable();
            heights.dedup();
            Ok(heights)
        })
    }

    fn funding_heights_many<'a>(
        &'a self,
        scripts: &'a [ScriptHash],
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>> {
        Box::pin(async move {
            let mut answers = Vec::with_capacity(scripts.len());
            for script in scripts {
                answers.push(self.funding_heights(script).await?);
            }
            Ok(answers)
        })
    }

    fn has_funding_many<'a>(
        &'a self,
        scripts: &'a [ScriptHash],
    ) -> BoxFut<'a, SourceResult<Vec<bool>>> {
        Box::pin(async move {
            self.funding_probes
                .fetch_add(scripts.len(), Ordering::SeqCst);
            let delay = *self.funding_delay.lock();
            tokio::time::sleep(delay).await;
            let inner = self.inner.lock();
            let paid: HashSet<_> = inner
                .blocks
                .iter()
                .flat_map(|b| &b.txs)
                .flat_map(|t| &t.output)
                .map(|o| ScriptHash::of(o.script_pubkey.as_bytes()).prefix())
                .collect();
            Ok(scripts.iter().map(|s| paid.contains(&s.prefix())).collect())
        })
    }

    fn spending_heights<'a>(
        &'a self,
        outpoints: &'a [OutPoint],
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>> {
        Box::pin(async move {
            self.probes.lock().push(outpoints.to_vec());
            let delay = *self.probe_delay.lock();
            tokio::time::sleep(delay).await;
            if self.probe_fails.load(Ordering::SeqCst) {
                return Err(SourceError::Unavailable("injected failure".into()));
            }
            let inner = self.inner.lock();
            Ok(outpoints
                .iter()
                .map(|op| spend_candidates(&inner, op))
                .collect())
        })
    }

    fn spending_heights_for_tx<'a>(
        &'a self,
        txid: &'a Txid,
        n_outputs: u32,
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>> {
        Box::pin(async move {
            let inner = self.inner.lock();
            Ok((0..n_outputs)
                .map(|vout| spend_candidates(&inner, &OutPoint { txid: *txid, vout }))
                .collect())
        })
    }

    fn load_headers(&self) -> BoxFut<'_, SourceResult<Vec<Header>>> {
        Box::pin(async move { Ok(self.inner.lock().blocks.iter().map(|b| b.header).collect()) })
    }
}

fn spend_candidates(inner: &Inner, op: &OutPoint) -> Vec<Height> {
    let mut heights: Vec<Height> = Vec::new();
    for (b, blk) in inner.blocks.iter().enumerate() {
        if blk
            .txs
            .iter()
            .flat_map(|t| &t.input)
            .any(|i| i.previous_output == *op)
        {
            heights.push(Height(inner.base + b as u32));
        }
    }
    heights.sort_unstable();
    heights.dedup();
    heights
}

impl MempoolSource for World {
    fn mempool_snapshot(&self) -> BoxFut<'_, SourceResult<Vec<MempoolBootEntry>>> {
        Box::pin(async move {
            let inner = self.inner.lock();
            Ok(inner
                .mempool
                .iter()
                .map(|(txid, m)| boot_entry_of(*txid, m))
                .collect())
        })
    }

    fn mempool_entry<'a>(&'a self, txid: &'a Txid) -> BoxFut<'a, SourceResult<MempoolBootEntry>> {
        Box::pin(async move {
            let inner = self.inner.lock();
            let item = inner
                .mempool
                .get(txid)
                .ok_or_else(|| not_found("mempool entry"))?;
            Ok(boot_entry_of(*txid, item))
        })
    }

    fn fee_floor(&self) -> BoxFut<'_, SourceResult<u64>> {
        Box::pin(async move {
            let floor = *self.fee_floor.lock();
            floor.ok_or_else(|| SourceError::Unavailable("injected failure".into()))
        })
    }

    fn mempool_txids(&self) -> BoxFut<'_, SourceResult<Vec<Txid>>> {
        Box::pin(async move { Ok(self.inner.lock().mempool.keys().copied().collect()) })
    }

    fn fetch_announced<'a>(&'a self, items: &'a [TxInvItem]) -> BoxFut<'a, Vec<(Txid, Vec<u8>)>> {
        Box::pin(async move {
            let inner = self.inner.lock();
            items
                .iter()
                .filter_map(|item| match item {
                    TxInvItem::Txid(txid) => inner
                        .mempool
                        .get(txid)
                        .map(|m| (*txid, bitcoin::consensus::serialize(&m.tx))),
                    TxInvItem::Wtxid(_) => None,
                })
                .collect()
        })
    }
}

/// One `fetch_announced` call seen by a [`ScriptedMempool`].
#[derive(Debug, Clone)]
pub(crate) struct FetchCall {
    /// When the call started.
    pub at: tokio::time::Instant,
    /// Requested txids.
    pub txids: Vec<Txid>,
}

/// A [`MempoolSource`] over a [`World`] with scripted latency and `notfound` answers.
pub(crate) struct ScriptedMempool {
    world: Arc<World>,
    delay: Duration,
    slow: Mutex<HashSet<Txid>>,
    notfound: Mutex<HashMap<Txid, u32>>,
    calls: Mutex<Vec<FetchCall>>,
    list_delay: Mutex<Duration>,
    /// `getrawmempool false` and `getrawmempool true` calls so far.
    pub listings: AtomicUsize,
    pub snapshots: AtomicUsize,
}

impl ScriptedMempool {
    /// `delay` applies to every call that asks for a txid in `slow`.
    pub(crate) fn new(world: Arc<World>, delay: Duration, slow: &[Txid]) -> Arc<Self> {
        Arc::new(Self {
            world,
            delay,
            slow: Mutex::new(slow.iter().copied().collect()),
            notfound: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
            list_delay: Mutex::new(Duration::ZERO),
            listings: AtomicUsize::new(0),
            snapshots: AtomicUsize::new(0),
        })
    }

    /// Make every `getrawmempool false` answer take `delay`.
    pub(crate) fn delay_listing(&self, delay: Duration) {
        *self.list_delay.lock() = delay;
    }

    /// Answer `notfound` for `txid` the next `times` times it is requested (`u32::MAX`: always).
    pub(crate) fn hide(&self, txid: Txid, times: u32) {
        self.notfound.lock().insert(txid, times);
    }

    /// Every fetch call so far.
    pub(crate) fn calls(&self) -> Vec<FetchCall> {
        self.calls.lock().clone()
    }

    fn take_visible(&self, items: &[TxInvItem]) -> Vec<TxInvItem> {
        let mut hidden = self.notfound.lock();
        items
            .iter()
            .filter(|item| match item {
                TxInvItem::Txid(txid) => match hidden.get_mut(txid) {
                    Some(left) if *left > 0 => {
                        if *left != u32::MAX {
                            *left -= 1;
                        }
                        false
                    }
                    _ => true,
                },
                TxInvItem::Wtxid(_) => true,
            })
            .copied()
            .collect()
    }
}

impl MempoolSource for ScriptedMempool {
    fn mempool_snapshot(&self) -> BoxFut<'_, SourceResult<Vec<MempoolBootEntry>>> {
        self.snapshots.fetch_add(1, Ordering::SeqCst);
        self.world.mempool_snapshot()
    }

    fn mempool_entry<'a>(&'a self, txid: &'a Txid) -> BoxFut<'a, SourceResult<MempoolBootEntry>> {
        self.world.mempool_entry(txid)
    }

    fn fee_floor(&self) -> BoxFut<'_, SourceResult<u64>> {
        self.world.fee_floor()
    }

    fn mempool_txids(&self) -> BoxFut<'_, SourceResult<Vec<Txid>>> {
        Box::pin(async move {
            self.listings.fetch_add(1, Ordering::SeqCst);
            let delay = *self.list_delay.lock();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            self.world.mempool_txids().await
        })
    }

    fn fetch_announced<'a>(&'a self, items: &'a [TxInvItem]) -> BoxFut<'a, Vec<(Txid, Vec<u8>)>> {
        Box::pin(async move {
            let txids: Vec<Txid> = items
                .iter()
                .filter_map(|i| match i {
                    TxInvItem::Txid(t) => Some(*t),
                    TxInvItem::Wtxid(_) => None,
                })
                .collect();
            self.calls.lock().push(FetchCall {
                at: tokio::time::Instant::now(),
                txids: txids.clone(),
            });
            if txids.iter().any(|t| self.slow.lock().contains(t)) {
                tokio::time::sleep(self.delay).await;
            }
            let visible = self.take_visible(items);
            self.world.fetch_announced(&visible).await
        })
    }
}

/// A running engine over a [`World`] and a temporary store.
pub(crate) struct Harness {
    pub chain: Arc<Chain>,
    pub store: Arc<Store>,
    pub world: Arc<World>,
    _dir: tempfile::TempDir,
}

/// Defaults for tests: no warm-up, no mempool feed, a safety poll that never fires.
pub(crate) fn test_config() -> EngineConfig {
    EngineConfig {
        warm_blocks: 0,
        warm_resolve_blocks: 0,
        mempool_enabled: false,
        mempool_first_inv_wait_ms: 0,
        safety_poll_secs: 86_400,
        electrs_wait_ms: 200,
        stats_backfill_blocks: 0,
        // No background resolving or profiling behind a test's back.
        stats_refine_interval_ms: 0,
        ..EngineConfig::default()
    }
}

impl Harness {
    /// Start an engine over `world` with `cfg`.
    pub(crate) fn start(world: Arc<World>, cfg: EngineConfig) -> Self {
        let source: Arc<dyn MempoolSource> = world.clone();
        Self::start_with(world, cfg, source, None)
    }

    /// Start an engine whose mempool source and P2P events are supplied by the test.
    pub(crate) fn start_with(
        world: Arc<World>,
        cfg: EngineConfig,
        mempool_source: Arc<dyn MempoolSource>,
        p2p_events: Option<tokio::sync::mpsc::Receiver<abyss_net::P2pEvent>>,
    ) -> Self {
        let headers = world.header_chain();
        Self::assemble(world, cfg, headers, mempool_source, p2p_events)
    }

    /// [`Self::start`] over a header chain of its own, such as one of mainnet's length.
    pub(crate) fn with_headers(world: Arc<World>, cfg: EngineConfig, headers: &[Header]) -> Self {
        let headers = HeaderChain::from_headers(headers).expect("headers");
        let source: Arc<dyn MempoolSource> = world.clone();
        Self::assemble(world, cfg, headers, source, None)
    }

    fn assemble(
        world: Arc<World>,
        cfg: EngineConfig,
        headers: HeaderChain,
        mempool_source: Arc<dyn MempoolSource>,
        p2p_events: Option<tokio::sync::mpsc::Receiver<abyss_net::P2pEvent>>,
    ) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(
            Store::open(
                dir.path().join("db"),
                StoreConfig {
                    budget_bytes: 1 << 30,
                    cache_bytes: 8 << 20,
                },
            )
            .expect("open store"),
        );
        let parts = Parts {
            cfg,
            store: Arc::clone(&store),
            headers,
            blocks: world.clone(),
            up: Upstreams {
                txs: world.clone(),
                index: world.clone(),
                stats: world.clone(),
                chain: world.clone(),
            },
            mempool_source: Some(mempool_source),
            p2p_events,
        };
        let chain = Chain::from_parts(parts);
        Self {
            chain,
            store,
            world,
            _dir: dir,
        }
    }

    pub(crate) fn core(&self) -> &Arc<crate::core::Core> {
        self.chain.core()
    }
}
