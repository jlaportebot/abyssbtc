//! Block scanning: find outputs, spends and transactions inside a parsed block.
//!
//! Transaction ids are hashed only for transactions that actually matched.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use crate::hash::{OutPoint, Txid};
use crate::parse::{BlockView, TxView};

/// An output paying the scanned script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FundingHit {
    /// Index of the transaction in the block.
    pub tx_index: u32,
    /// Id of the funding transaction.
    pub txid: Txid,
    /// Output index.
    pub vout: u32,
    /// Output value in satoshis.
    pub value: u64,
}

/// An input spending a wanted outpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendingHit {
    /// Index of the spending transaction in the block.
    pub tx_index: u32,
    /// Id of the spending transaction.
    pub txid: Txid,
    /// Input index.
    pub vin: u32,
    /// The outpoint that was spent.
    pub prevout: OutPoint,
}

/// Per-transaction facts available without prevouts (no fee).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawTxSummary {
    /// Transaction id.
    pub txid: Txid,
    /// Virtual size.
    pub vsize: u64,
    /// Weight units.
    pub weight: u64,
    /// Sum of output values.
    pub value_out: u64,
    /// Number of inputs.
    pub n_in: u32,
    /// Number of outputs.
    pub n_out: u32,
    /// Whether this is a coinbase transaction.
    pub coinbase: bool,
}

/// A set of outpoints to look for.
pub trait OutPointSet {
    /// Membership test.
    fn contains_outpoint(&self, outpoint: &OutPoint) -> bool;

    /// True when nothing can match, letting the scan return immediately.
    fn is_empty_set(&self) -> bool;
}

impl<S: BuildHasher> OutPointSet for HashSet<OutPoint, S> {
    fn contains_outpoint(&self, outpoint: &OutPoint) -> bool {
        self.contains(outpoint)
    }

    fn is_empty_set(&self) -> bool {
        self.is_empty()
    }
}

/// A slice sorted ascending by `OutPoint`'s `Ord`; membership is a binary search.
impl OutPointSet for [OutPoint] {
    fn contains_outpoint(&self, outpoint: &OutPoint) -> bool {
        self.binary_search(outpoint).is_ok()
    }

    fn is_empty_set(&self) -> bool {
        self.is_empty()
    }
}

/// Find every output whose scriptPubKey equals `script_pubkey` byte for byte.
#[must_use]
pub fn scan_outputs(block: &BlockView<'_>, script_pubkey: &[u8]) -> Vec<FundingHit> {
    let mut hits = Vec::new();
    for (tx_index, tx) in block.txs() {
        collect_funding(tx_index, &tx, script_pubkey, &mut hits);
    }
    hits
}

fn collect_funding(tx_index: u32, tx: &TxView<'_>, wanted: &[u8], hits: &mut Vec<FundingHit>) {
    let mut txid = None;
    for (vout, output) in (0u32..).zip(tx.outputs()) {
        let script = output.script_pubkey();
        // Length and first byte reject nearly everything before the memcmp.
        if script.len() != wanted.len() || script.first() != wanted.first() || script != wanted {
            continue;
        }
        let txid = *txid.get_or_insert_with(|| tx.txid());
        hits.push(FundingHit {
            tx_index,
            txid,
            vout,
            value: output.value(),
        });
    }
}

/// The scripts of many addresses, to be looked for in one pass over a block.
#[derive(Debug, Default, Clone)]
pub struct ScriptSet {
    index_of: HashMap<Box<[u8]>, usize>,
    /// The script lengths that occur: most outputs are rejected by length, before hashing.
    lengths: Vec<usize>,
}

impl ScriptSet {
    /// A set of `scripts`, each known by its position. A script given twice keeps its first.
    #[must_use]
    pub fn new<'a>(scripts: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let mut set = Self::default();
        for (index, script) in scripts.into_iter().enumerate() {
            if !set.lengths.contains(&script.len()) {
                set.lengths.push(script.len());
            }
            set.index_of.entry(script.into()).or_insert(index);
        }
        set
    }

    fn index_of(&self, script: &[u8]) -> Option<usize> {
        if !self.lengths.contains(&script.len()) {
            return None;
        }
        self.index_of.get(script).copied()
    }
}

/// [`scan_outputs`] for every script of `wanted` at once: each hit with its script's position,
/// in block order.
#[must_use]
pub fn scan_outputs_of(block: &BlockView<'_>, wanted: &ScriptSet) -> Vec<(usize, FundingHit)> {
    let mut hits = Vec::new();
    if wanted.index_of.is_empty() {
        return hits;
    }
    for (tx_index, tx) in block.txs() {
        collect_set_funding(tx_index, &tx, wanted, &mut hits);
    }
    hits
}

fn collect_set_funding(
    tx_index: u32,
    tx: &TxView<'_>,
    wanted: &ScriptSet,
    hits: &mut Vec<(usize, FundingHit)>,
) {
    let mut txid = None;
    for (vout, output) in (0u32..).zip(tx.outputs()) {
        let Some(script) = wanted.index_of(output.script_pubkey()) else {
            continue;
        };
        let txid = *txid.get_or_insert_with(|| tx.txid());
        let hit = FundingHit {
            tx_index,
            txid,
            vout,
            value: output.value(),
        };
        hits.push((script, hit));
    }
}

/// Find every input that spends an outpoint in `wanted`.
#[must_use]
pub fn scan_inputs(
    block: &BlockView<'_>,
    wanted: &(impl OutPointSet + ?Sized),
) -> Vec<SpendingHit> {
    let mut hits = Vec::new();
    if wanted.is_empty_set() {
        return hits;
    }
    for (tx_index, tx) in block.txs() {
        let mut txid = None;
        for (vin, prevout) in (0u32..).zip(tx.prevouts()) {
            if !wanted.contains_outpoint(&prevout) {
                continue;
            }
            let txid = *txid.get_or_insert_with(|| tx.txid());
            hits.push(SpendingHit {
                tx_index,
                txid,
                vin,
                prevout,
            });
        }
    }
    hits
}

/// Locate a transaction by id (hashes every transaction until found).
#[must_use]
pub fn find_tx<'a>(block: &BlockView<'a>, txid: &Txid) -> Option<(u32, TxView<'a>)> {
    block.txs().find(|(_, tx)| tx.txid() == *txid)
}

/// All transaction ids in block order.
#[must_use]
pub fn block_txids(block: &BlockView<'_>) -> Vec<Txid> {
    block.txs().map(|(_, tx)| tx.txid()).collect()
}

/// Size, weight and value facts for every transaction, in block order.
#[must_use]
pub fn tx_summaries(block: &BlockView<'_>) -> Vec<RawTxSummary> {
    block
        .txs()
        .map(|(_, tx)| RawTxSummary {
            txid: tx.txid(),
            vsize: tx.vsize(),
            weight: tx.weight(),
            value_out: tx.value_out(),
            n_in: tx.input_count(),
            n_out: tx.output_count(),
            coinbase: tx.is_coinbase(),
        })
        .collect()
}
