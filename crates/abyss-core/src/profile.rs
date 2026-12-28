//! Block profiles: what a block is made of, and how old the coins it spent were
//! (`GET /api/block/:id/profile`, `GET /api/blocks/profile`).

use crate::hash::{BlockHash, Txid};
use crate::script::ScriptType;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

/// Age bands of spent outputs: under 1 day, 1-7 d, 7-30 d, 30-182 d, 182-365 d, 1-2 years,
/// 2-5 years, 5 years and more.
pub const AGE_BANDS: usize = 8;

/// Most transactions [`BlockProfile::largest`] lists.
pub const LARGEST_LIMIT: usize = 20;

/// Every [`ScriptType`], in declaration order: the order of equal counts, and the index of a
/// type is its discriminant.
pub const SCRIPT_TYPES: [ScriptType; 10] = [
    ScriptType::P2pk,
    ScriptType::P2pkh,
    ScriptType::P2sh,
    ScriptType::P2wpkh,
    ScriptType::P2wsh,
    ScriptType::P2tr,
    ScriptType::P2a,
    ScriptType::OpReturn,
    ScriptType::Multisig,
    ScriptType::Unknown,
];

/// Outputs of one script type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptTotal {
    /// The script template.
    pub script_type: ScriptType,
    /// How many outputs.
    pub count: u32,
    /// Their value, sats.
    pub value: u64,
}

/// Spent outputs within one age band.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgeBand {
    /// How many spent outputs.
    pub count: u32,
    /// Their value, sats.
    pub value: u64,
}

/// One of the transactions of a block that moved the most.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LargeTx {
    /// Transaction id.
    pub txid: Txid,
    /// Sum of its outputs, sats.
    pub value_out: u64,
    /// Sum of the outputs that pay a script the transaction also spends from, sats.
    pub to_self: u64,
    /// Fee, sats.
    pub fee: u64,
    /// Virtual size.
    pub vsize: u32,
    /// Input count.
    pub n_in: u32,
    /// Output count.
    pub n_out: u32,
}

/// `GET /api/block/:id/profile`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockProfile {
    /// Block height.
    pub height: u32,
    /// Block hash.
    pub hash: BlockHash,
    /// Header time.
    pub time: u32,
    /// Every output, coinbase included, by script type; most outputs first.
    pub outputs: Vec<ScriptTotal>,
    /// Spent outputs by script type (the coinbase spends none); most first.
    pub inputs: Vec<ScriptTotal>,
    /// Sum of the script lengths of all `op_return` outputs.
    pub op_return_bytes: u64,
    /// Non-coinbase transactions with witness data.
    pub segwit_txs: u32,
    /// Non-coinbase transactions signalling BIP125.
    pub rbf_txs: u32,
    /// Transactions, coinbase included.
    pub tx_count: u32,
    /// BTC times days since the funding block, summed over the spent outputs; 2 decimals.
    pub coin_days_destroyed: f64,
    /// Spent outputs by age, see [`AGE_BANDS`].
    pub age_bands: [AgeBand; AGE_BANDS],
    /// Up to [`LARGEST_LIMIT`] non-coinbase transactions by `value_out - to_self`, largest
    /// first, then block order.
    pub largest: Vec<LargeTx>,
}

/// `GET /api/blocks/profile`: parallel arrays over the blocks whose profile is at hand
/// (heights ascend and may have gaps).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct BlockProfileSeries {
    /// Block heights.
    pub height: Vec<u32>,
    /// Header times.
    pub time: Vec<u32>,
    /// [`BlockProfile::coin_days_destroyed`].
    pub coin_days_destroyed: Vec<f64>,
    /// [`BlockProfile::op_return_bytes`].
    pub op_return_bytes: Vec<u64>,
    /// [`BlockProfile::segwit_txs`].
    pub segwit_txs: Vec<u32>,
    /// [`BlockProfile::rbf_txs`].
    pub rbf_txs: Vec<u32>,
    /// [`BlockProfile::tx_count`].
    pub tx_count: Vec<u32>,
    /// The script types that occur in the range, most outputs first.
    pub script_types: Vec<ScriptType>,
    /// One array per [`Self::script_types`] entry, one number per height.
    pub outputs_count: Vec<Vec<u32>>,
    /// Output value, shaped like [`Self::outputs_count`].
    pub outputs_value: Vec<Vec<u64>>,
    /// Spent output count, shaped like [`Self::outputs_count`].
    pub inputs_count: Vec<Vec<u32>>,
    /// Spent output value, shaped like [`Self::outputs_count`].
    pub inputs_value: Vec<Vec<u64>>,
    /// [`AGE_BANDS`] arrays of value, one number per height.
    pub age_value: Vec<Vec<u64>>,
    /// [`AGE_BANDS`] arrays of counts, one number per height.
    pub age_count: Vec<Vec<u32>>,
}

/// `/api/stats` -> `block_profiles`: how much of the newest window has a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BlockProfileCoverage {
    /// Lowest height of the window.
    pub from: u32,
    /// Highest height of the window.
    pub to: u32,
    /// Blocks of the window with a profile.
    pub known: u32,
}

impl BlockProfileSeries {
    /// The series of `profiles`, which the caller gives in ascending height order.
    #[must_use]
    pub fn of<'a>(profiles: impl IntoIterator<Item = &'a BlockProfile>) -> Self {
        let points: Vec<&BlockProfile> = profiles.into_iter().collect();
        let column = |read: fn(&BlockProfile) -> u32| points.iter().map(|p| read(p)).collect();
        let mut series = Self {
            height: column(|p| p.height),
            time: column(|p| p.time),
            coin_days_destroyed: points.iter().map(|p| p.coin_days_destroyed).collect(),
            op_return_bytes: points.iter().map(|p| p.op_return_bytes).collect(),
            segwit_txs: column(|p| p.segwit_txs),
            rbf_txs: column(|p| p.rbf_txs),
            tx_count: column(|p| p.tx_count),
            script_types: types_of(&points),
            ..Self::default()
        };
        series.add_type_columns(&points);
        series.add_age_columns(&points);
        series
    }

    fn add_type_columns(&mut self, points: &[&BlockProfile]) {
        for &kind in &self.script_types {
            let (count, value) = type_columns(points, kind, |p| &p.outputs);
            self.outputs_count.push(count);
            self.outputs_value.push(value);
            let (count, value) = type_columns(points, kind, |p| &p.inputs);
            self.inputs_count.push(count);
            self.inputs_value.push(value);
        }
    }

    fn add_age_columns(&mut self, points: &[&BlockProfile]) {
        for band in 0..AGE_BANDS {
            let value = points.iter().map(|p| p.age_bands[band].value).collect();
            let count = points.iter().map(|p| p.age_bands[band].count).collect();
            self.age_value.push(value);
            self.age_count.push(count);
        }
    }
}

/// The types that occur in any block, most outputs first, then most spent outputs.
fn types_of(points: &[&BlockProfile]) -> Vec<ScriptType> {
    let mut counts = [(0u64, 0u64); SCRIPT_TYPES.len()];
    for profile in points {
        for total in &profile.outputs {
            counts[total.script_type as usize].0 += u64::from(total.count);
        }
        for total in &profile.inputs {
            counts[total.script_type as usize].1 += u64::from(total.count);
        }
    }
    let mut types: Vec<ScriptType> = SCRIPT_TYPES
        .into_iter()
        .filter(|&kind| counts[kind as usize] != (0, 0))
        .collect();
    types.sort_by_key(|&kind| Reverse(counts[kind as usize]));
    types
}

/// Count and value of `kind` per block.
fn type_columns(
    points: &[&BlockProfile],
    kind: ScriptType,
    side: fn(&BlockProfile) -> &[ScriptTotal],
) -> (Vec<u32>, Vec<u64>) {
    points
        .iter()
        .map(|p| {
            let found = side(p).iter().find(|t| t.script_type == kind);
            found.map_or((0, 0), |t| (t.count, t.value))
        })
        .unzip()
}
