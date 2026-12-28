//! What a block is made of and how old the coins it spent were: one pass over its
//! transactions, no I/O.

use crate::sources::ResolvedTx;
use abyss_core::fee::signals_rbf;
use abyss_core::profile::{
    AgeBand, BlockProfile, LargeTx, ScriptTotal, AGE_BANDS, LARGEST_LIMIT, SCRIPT_TYPES,
};
use abyss_core::script::{classify, ScriptType};
use abyss_core::{BlockView, TxView};
use abyss_store::Prevout;
use std::cmp::Reverse;

const SECS_PER_DAY: u32 = 86_400;
const SATS_PER_BTC: f64 = 100_000_000.0;
/// Scale of the served precision of coin days: 2 decimals.
const HUNDREDTHS: f64 = 100.0;
/// Lower age edge of every band but the first, days.
const BAND_EDGE_DAYS: [u32; AGE_BANDS - 1] = [1, 7, 30, 182, 365, 730, 1_825];
/// Count and value per script type, indexed like [`SCRIPT_TYPES`].
type TypeTotals = [(u32, u64); SCRIPT_TYPES.len()];

/// A candidate for the list of largest transactions.
struct Candidate<'a> {
    moved: u64,
    index: u32,
    tx: TxView<'a>,
    to_self: u64,
    fee: u64,
}

/// What the pass over the block adds up.
#[derive(Default)]
struct Sums<'a, 'r> {
    outputs: TypeTotals,
    inputs: TypeTotals,
    op_return_bytes: u64,
    segwit_txs: u32,
    rbf_txs: u32,
    /// Sats times seconds of age.
    sat_seconds: u128,
    age_bands: [AgeBand; AGE_BANDS],
    largest: Vec<Candidate<'a>>,
    /// Scripts the transaction at hand spends, sorted; reused from one to the next.
    spent_scripts: Vec<&'r [u8]>,
}

/// The profile of the block at `height`; `header_time` gives the time of an earlier block.
/// `None` when `resolved` does not give every prevout, its height and the fee of every
/// transaction but the coinbase.
pub(crate) fn profile_of(
    height: u32,
    block: &BlockView<'_>,
    resolved: &[ResolvedTx],
    header_time: impl Fn(u32) -> u32,
) -> Option<BlockProfile> {
    if resolved.len() != block.tx_count() as usize {
        return None;
    }
    let time = block.header().time;
    let age = |funded: u32| {
        if funded >= height {
            return 0;
        }
        time.saturating_sub(header_time(funded))
    };
    let mut sums = Sums::default();
    for (index, tx) in block.txs() {
        let to_self = if tx.is_coinbase() {
            sums.add_outputs(&tx);
            continue;
        } else {
            sums.add_inputs(&resolved[index as usize], &age)?;
            sums.add_outputs(&tx)
        };
        sums.segwit_txs += u32::from(tx.has_witness());
        sums.rbf_txs += u32::from(signals_rbf(&tx));
        sums.rank(Candidate {
            moved: tx.value_out().saturating_sub(to_self),
            index,
            tx,
            to_self,
            fee: resolved[index as usize].fee?,
        });
    }
    Some(sums.finish(height, block))
}

impl<'a, 'r> Sums<'a, 'r> {
    /// Add what one transaction spends and remember its scripts.
    fn add_inputs(&mut self, facts: &'r ResolvedTx, age: &impl Fn(u32) -> u32) -> Option<()> {
        let prevouts: &'r [Prevout] = facts.prevouts.as_deref()?;
        if prevouts.len() != facts.prevout_heights.len() {
            return None;
        }
        self.spent_scripts.clear();
        for (prevout, &funded) in prevouts.iter().zip(&facts.prevout_heights) {
            add(&mut self.inputs, &prevout.script_pubkey, prevout.value);
            let seconds = age(funded);
            self.sat_seconds += u128::from(prevout.value) * u128::from(seconds);
            let band = &mut self.age_bands[band_of(seconds)];
            band.count += 1;
            band.value += prevout.value;
            self.spent_scripts.push(&prevout.script_pubkey);
        }
        self.spent_scripts.sort_unstable();
        Some(())
    }

    /// Add the outputs of one transaction; returns the sum of those paying a spent script.
    /// The coinbase spends nothing: call it with no scripts remembered.
    fn add_outputs(&mut self, tx: &TxView<'_>) -> u64 {
        let mut to_self = 0;
        let coinbase = tx.is_coinbase();
        for output in tx.outputs() {
            let script = output.script_pubkey();
            if add(&mut self.outputs, script, output.value()) == ScriptType::OpReturn {
                self.op_return_bytes += script.len() as u64;
            }
            if !coinbase && self.spent_scripts.binary_search(&script).is_ok() {
                to_self += output.value();
            }
        }
        to_self
    }

    /// Keep `candidate` if it is among the [`LARGEST_LIMIT`] that moved most so far.
    fn rank(&mut self, candidate: Candidate<'a>) {
        let key = |c: &Candidate<'_>| (Reverse(c.moved), c.index);
        let at = self.largest.partition_point(|c| key(c) < key(&candidate));
        if at < LARGEST_LIMIT {
            self.largest.truncate(LARGEST_LIMIT - 1);
            self.largest.insert(at, candidate);
        }
    }

    fn finish(self, height: u32, block: &BlockView<'_>) -> BlockProfile {
        let coin_days = self.sat_seconds as f64 / (SATS_PER_BTC * f64::from(SECS_PER_DAY));
        BlockProfile {
            height,
            hash: block.block_hash(),
            time: block.header().time,
            outputs: ranked(&self.outputs),
            inputs: ranked(&self.inputs),
            op_return_bytes: self.op_return_bytes,
            segwit_txs: self.segwit_txs,
            rbf_txs: self.rbf_txs,
            tx_count: block.tx_count(),
            coin_days_destroyed: (coin_days * HUNDREDTHS).round() / HUNDREDTHS,
            age_bands: self.age_bands,
            largest: self.largest.iter().map(large_tx).collect(),
        }
    }
}

fn add(totals: &mut TypeTotals, script: &[u8], value: u64) -> ScriptType {
    let kind = classify(script);
    let total = &mut totals[kind as usize];
    total.0 += 1;
    total.1 += value;
    kind
}

fn band_of(age_secs: u32) -> usize {
    BAND_EDGE_DAYS.partition_point(|days| days * SECS_PER_DAY <= age_secs)
}

/// The types that occur, most first.
fn ranked(totals: &TypeTotals) -> Vec<ScriptTotal> {
    let mut out: Vec<ScriptTotal> = SCRIPT_TYPES
        .iter()
        .zip(totals)
        .filter(|(_, (count, _))| *count > 0)
        .map(|(&script_type, &(count, value))| ScriptTotal {
            script_type,
            count,
            value,
        })
        .collect();
    // Stable: equal counts stay in declaration order.
    out.sort_by_key(|total| Reverse(total.count));
    out
}

fn large_tx(candidate: &Candidate<'_>) -> LargeTx {
    let tx = &candidate.tx;
    LargeTx {
        txid: tx.txid(),
        value_out: tx.value_out(),
        to_self: candidate.to_self,
        fee: candidate.fee,
        vsize: u32::try_from(tx.vsize()).unwrap_or(u32::MAX),
        n_in: tx.input_count(),
        n_out: tx.output_count(),
    }
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;
