//! Pure functions over a parsed block: facts, digest, tx rows. CPU-bound; call from
//! `spawn_blocking`. Hashing every txid of a block costs ~23 ms on the PS4's Jaguar
//! (software SHA-256), so whole-block passes split the transactions over a few threads.

use crate::pools::{coinbase_info, PoolTable};
use crate::sources::ResolvedTx;
use abyss_core::api::TxSummary;
use abyss_core::parse::{BlockView, TxView};
use abyss_core::{OutPoint, ScriptHash, Txid};
use abyss_store::{CoinbaseInfo, TxRow};
use rustc_hash::FxHashSet;
use std::ops::Range;

/// Blocks below this many transactions are processed on the calling thread.
const PARALLEL_MIN_TXS: u32 = 512;
/// Upper bound on worker threads for one pass.
const MAX_THREADS: usize = 4;
/// Header (80 bytes) plus the transaction-count varint, counted at weight 4.
const HEADER_LEN: u64 = 80;
const WITNESS_SCALE: u64 = 4;
const OP_RETURN: u8 = 0x6a;
const SCRIPT_HASH_CAPACITY_PER_TX: usize = 3;

/// Facts about a block that its header does not carry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockFacts {
    /// Serialized size.
    pub size: u32,
    /// Weight units.
    pub weight: u32,
    /// Transaction count.
    pub tx_count: u32,
    /// Mining pool identified from the coinbase.
    pub pool: Option<String>,
    /// Coinbase identification inputs (scriptSig and payout scripts), when kept.
    pub coinbase: Option<CoinbaseInfo>,
}

/// What a block touched.
#[derive(Debug, Clone, Default)]
pub struct BlockDigestData {
    /// Every txid, in block order.
    pub txids: Vec<Txid>,
    /// Distinct scripts funded (spent prevout scripts arrive with the later resolve).
    pub scripts: Vec<ScriptHash>,
    /// Every outpoint spent by a non-coinbase input.
    pub spent: Vec<OutPoint>,
}

/// Split `0..tx_count` over worker threads and run `work` on each range.
fn par_ranges<R: Send>(block: &BlockView<'_>, work: impl Fn(Range<u32>) -> R + Sync) -> Vec<R> {
    let total = block.tx_count();
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_THREADS);
    if total < PARALLEL_MIN_TXS || threads < 2 {
        return vec![work(0..total)];
    }
    let per = total.div_ceil(threads as u32);
    let work = &work;
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads as u32)
            .map(|i| (i * per, ((i + 1) * per).min(total)))
            .filter(|(from, to)| from < to)
            .map(|(from, to)| scope.spawn(move || work(from..to)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("block worker never panics"))
            .collect()
    })
}

fn txs_in<'a, 'b>(
    block: &'b BlockView<'a>,
    range: Range<u32>,
) -> impl Iterator<Item = (u32, TxView<'a>)> + 'b {
    range.filter_map(|i| block.tx(i).map(|tx| (i, tx)))
}

/// Summed weight of the non-coinbase transactions: the divisor of the average fee rate.
#[must_use]
pub fn noncoinbase_weight(block: &BlockView<'_>) -> u64 {
    block.txs().skip(1).map(|(_, tx)| tx.weight()).sum()
}

/// Size, weight, count and pool of a block.
#[must_use]
pub fn block_facts(block: &BlockView<'_>) -> BlockFacts {
    let weights = par_ranges(block, |range| {
        txs_in(block, range).map(|(_, tx)| tx.weight()).sum::<u64>()
    });
    let tx_weight: u64 = weights.iter().sum();
    let overhead = (HEADER_LEN + varint_len(u64::from(block.tx_count()))) * WITNESS_SCALE;
    let size = block.as_bytes().len();
    let coinbase = block.tx(0).map(|cb| coinbase_info(&cb));
    let pool = coinbase.as_ref().and_then(|cb| {
        PoolTable::builtin()
            .identify(cb)
            .map(|entry| entry.name.clone())
    });
    BlockFacts {
        size: u32::try_from(size).unwrap_or(u32::MAX),
        weight: u32::try_from(tx_weight + overhead).unwrap_or(u32::MAX),
        tx_count: block.tx_count(),
        pool,
        coinbase,
    }
}

fn varint_len(n: u64) -> u64 {
    match n {
        0..=0xfc => 1,
        0xfd..=0xffff => 3,
        0x1_0000..=0xffff_ffff => 5,
        _ => 9,
    }
}

/// Txids, funded scripts and spent outpoints of a block.
#[must_use]
pub fn digest_block(block: &BlockView<'_>) -> BlockDigestData {
    let parts = par_ranges(block, |range| {
        let mut txids = Vec::with_capacity(range.len());
        let mut scripts = FxHashSet::default();
        scripts.reserve(range.len() * SCRIPT_HASH_CAPACITY_PER_TX);
        let mut spent = Vec::new();
        for (_, tx) in txs_in(block, range) {
            txids.push(tx.txid());
            collect_funded(&tx, &mut scripts);
            if !tx.is_coinbase() {
                spent.extend(tx.prevouts());
            }
        }
        (txids, scripts, spent)
    });
    let mut out = BlockDigestData::default();
    let mut all: FxHashSet<ScriptHash> = FxHashSet::default();
    for (txids, scripts, spent) in parts {
        out.txids.extend(txids);
        out.spent.extend(spent);
        all.extend(scripts);
    }
    out.scripts = all.into_iter().collect();
    out
}

fn collect_funded(tx: &TxView<'_>, scripts: &mut FxHashSet<ScriptHash>) {
    for output in tx.outputs() {
        let script = output.script_pubkey();
        if script.first() != Some(&OP_RETURN) && !script.is_empty() {
            scripts.insert(ScriptHash::of(script));
        }
    }
}

/// Tx-list rows for the whole block; fees come from `resolved` when it matches the block.
#[must_use]
pub fn tx_rows(block: &BlockView<'_>, resolved: Option<&[ResolvedTx]>) -> Vec<TxRow> {
    let usable = resolved.filter(|r| r.len() == block.tx_count() as usize);
    let parts = par_ranges(block, |range| {
        txs_in(block, range)
            .map(|(index, tx)| {
                let fee = usable
                    .and_then(|r| r[index as usize].fee)
                    .filter(|_| !tx.is_coinbase());
                row_of(&tx, fee)
            })
            .collect::<Vec<_>>()
    });
    parts.into_iter().flatten().collect()
}

fn row_of(tx: &TxView<'_>, fee: Option<u64>) -> TxRow {
    TxRow {
        txid: tx.txid(),
        fee,
        vsize: u32::try_from(tx.vsize()).unwrap_or(u32::MAX),
        value_out: tx.value_out(),
        n_in: tx.input_count(),
        n_out: tx.output_count(),
        coinbase: tx.is_coinbase(),
    }
}

/// Fee-less summaries of `limit` transactions starting at `offset` (hashes only those).
#[must_use]
pub fn page_summaries(block: &BlockView<'_>, offset: u32, limit: u32) -> Vec<TxSummary> {
    let end = offset.saturating_add(limit).min(block.tx_count());
    txs_in(block, offset.min(end)..end)
        .map(|(_, tx)| {
            let row = row_of(&tx, None);
            summary_of_row(&row)
        })
        .collect()
}

/// Convert a stored row to its API form.
#[must_use]
pub fn summary_of_row(row: &TxRow) -> TxSummary {
    TxSummary {
        txid: row.txid,
        fee: row.fee,
        vsize: row.vsize,
        fee_rate: row
            .fee
            .map(|fee| abyss_core::fee::fee_rate(fee, u64::from(row.vsize))),
        value_out: row.value_out,
        n_in: row.n_in,
        n_out: row.n_out,
        coinbase: row.coinbase,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;
    use abyss_core::parse_block;

    fn expected() -> serde_json::Value {
        serde_json::from_slice(&fixture("expected.json")).expect("expected.json")
    }

    #[test]
    fn facts_match_core_for_recent_block() {
        let raw = fixture("recent.bin");
        let block = parse_block(&raw).expect("parse");
        let facts = block_facts(&block);
        let exp = &expected()["recent"];
        assert_eq!(u64::from(facts.size), exp["size"].as_u64().expect("size"));
        assert_eq!(
            u64::from(facts.weight),
            exp["weight"].as_u64().expect("weight")
        );
        assert_eq!(u64::from(facts.tx_count), exp["nTx"].as_u64().expect("ntx"));
    }

    #[test]
    fn recent_block_names_foundry_usa_from_the_coinbase() {
        let raw = fixture("recent.bin");
        let block = parse_block(&raw).expect("parse");
        let facts = block_facts(&block);
        assert_eq!(facts.pool.as_deref(), Some("Foundry USA"));
        let coinbase = facts.coinbase.expect("coinbase identification inputs");
        assert!(coinbase.script_sig.starts_with(&[0x03, 0xde, 0xe9, 0x0e]));
        assert!(coinbase
            .script_sig
            .windows(b"/Foundry USA Pool #dropgold/".len())
            .any(|window| window == b"/Foundry USA Pool #dropgold/"));
        assert_eq!(
            coinbase.payouts,
            vec![hex(
                "00205efc4cbddb79e97bb0e79742eb77fb75971eef38a08b8f763c9b1f45a51a2283"
            )],
            "the OP_RETURN witness commitment is skipped"
        );
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn digest_txids_match_core_in_order() {
        let raw = fixture("recent.bin");
        let block = parse_block(&raw).expect("parse");
        let digest = digest_block(&block);
        let exp = expected();
        let want: Vec<&str> = exp["recent"]["tx"]
            .as_array()
            .expect("tx")
            .iter()
            .map(|v| v.as_str().expect("s"))
            .collect();
        let got: Vec<String> = digest.txids.iter().map(ToString::to_string).collect();
        assert_eq!(got, want);
        assert!(!digest.scripts.is_empty());
        assert!(digest.spent.len() > 5_000);
    }

    #[test]
    fn rows_apply_fees_only_to_non_coinbase() {
        let raw = fixture("block_57043.bin");
        let block = parse_block(&raw).expect("parse");
        let resolved: Vec<ResolvedTx> = block
            .txs()
            .map(|(_, tx)| ResolvedTx {
                txid: tx.txid(),
                fee: Some(7),
                prevouts: None,
                prevout_heights: Vec::new(),
            })
            .collect();
        let rows = tx_rows(&block, Some(&resolved));
        assert_eq!(rows.len(), block.tx_count() as usize);
        assert!(rows[0].coinbase && rows[0].fee.is_none());
        assert!(rows[1..].iter().all(|r| r.fee == Some(7)));
    }

    #[test]
    fn rows_ignore_resolved_data_of_wrong_length() {
        let raw = fixture("block_57043.bin");
        let block = parse_block(&raw).expect("parse");
        let rows = tx_rows(&block, Some(&[]));
        assert!(rows.iter().all(|r| r.fee.is_none()));
    }

    #[test]
    fn page_summaries_clamp_to_the_block() {
        let raw = fixture("block_57043.bin");
        let block = parse_block(&raw).expect("parse");
        let n = block.tx_count();
        assert_eq!(page_summaries(&block, 0, 2).len(), 2);
        assert_eq!(page_summaries(&block, n - 1, 10).len(), 1);
        assert!(page_summaries(&block, n + 5, 10).is_empty());
    }

    #[test]
    fn varint_lengths() {
        assert_eq!(varint_len(0xfc), 1);
        assert_eq!(varint_len(0xfd), 3);
        assert_eq!(varint_len(5418), 3);
        assert_eq!(varint_len(0x1_0000), 5);
    }
}
