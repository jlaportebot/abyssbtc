//! Profiles and large transfers of the demo chain: made-up figures that agree with the demo's
//! block statistics.

use super::{demo_block_hash, demo_block_txid, DemoExplorer, DEMO_BLOCK_TXS};
use abyss_core::profile::{
    AgeBand, BlockProfile, BlockProfileCoverage, BlockProfileSeries, LargeTx, ScriptTotal,
    AGE_BANDS,
};
use abyss_core::transfers::{Transfer, TransferScope, Transfers, TRANSFER_BLOCKS};
use abyss_core::{BlockId, ExplorerResult, Fresh, Freshness, ScriptType};
use std::time::Duration;

/// Blocks the demo counts as profiled, like a real engine's default window.
const DEMO_PROFILE_BLOCKS: u32 = 1008;
/// Script types with their share of outputs and inputs, in percent.
const TYPE_SHARES: [(ScriptType, u64); 4] = [
    (ScriptType::P2wpkh, 55),
    (ScriptType::P2tr, 30),
    (ScriptType::P2pkh, 10),
    (ScriptType::OpReturn, 5),
];
/// Share of the spent outputs per age band, in percent.
const BAND_SHARES: [u64; AGE_BANDS] = [40, 20, 15, 10, 6, 4, 3, 2];
const DEMO_LARGE: u32 = 5;
const DEMO_LARGE_VALUE: u64 = 50_000_000_000;

/// Split `total` by `shares` (percent); the first part takes the remainder.
fn split(total: u64, shares: &[u64]) -> Vec<u64> {
    let mut parts: Vec<u64> = shares.iter().map(|share| total * share / 100).collect();
    let rest = total - parts.iter().sum::<u64>();
    if let Some(first) = parts.first_mut() {
        *first += rest;
    }
    parts
}

fn totals(count: u64, value: u64, types: &[(ScriptType, u64)]) -> Vec<ScriptTotal> {
    let shares: Vec<u64> = types.iter().map(|(_, share)| *share).collect();
    let (counts, values) = (split(count, &shares), split(value, &shares));
    let each = types.iter().zip(counts.into_iter().zip(values));
    each.map(|(&(script_type, _), (count, value))| ScriptTotal {
        script_type,
        count: u32::try_from(count).unwrap_or(u32::MAX),
        value,
    })
    .collect()
}

fn large(height: u32) -> Vec<LargeTx> {
    (0..DEMO_LARGE)
        .map(|i| LargeTx {
            txid: demo_block_txid(height, i + 1),
            value_out: DEMO_LARGE_VALUE / u64::from(i + 1),
            to_self: 0,
            fee: 4_200,
            vsize: 210,
            n_in: 2,
            n_out: 2,
        })
        .collect()
}

impl DemoExplorer {
    fn profile_at(&self, height: u32) -> BlockProfile {
        let summary = self.summary_row(height, self.tip_height());
        let stats = summary
            .stats
            .expect("the demo gives every block statistics");
        let paid = stats.total_out + stats.subsidy + stats.fees;
        let spent = stats.total_out + stats.fees;
        // Nothing is spent into op_return.
        let inputs = totals(
            u64::from(stats.inputs),
            spent,
            &[TYPE_SHARES[0], (ScriptType::P2tr, 45)],
        );
        let counts = split(u64::from(stats.inputs), &BAND_SHARES);
        let values = split(spent, &BAND_SHARES);
        let mut age_bands = [AgeBand::default(); AGE_BANDS];
        for (band, (count, value)) in age_bands.iter_mut().zip(counts.into_iter().zip(values)) {
            band.count = u32::try_from(count).unwrap_or(u32::MAX);
            band.value = value;
        }
        BlockProfile {
            height,
            hash: demo_block_hash(height),
            time: summary.time,
            outputs: totals(u64::from(stats.outputs), paid, &TYPE_SHARES),
            inputs,
            op_return_bytes: 41_230,
            segwit_txs: DEMO_BLOCK_TXS * 9 / 10,
            rbf_txs: DEMO_BLOCK_TXS * 6 / 10,
            tx_count: DEMO_BLOCK_TXS,
            coin_days_destroyed: 1_234_567.89,
            age_bands,
            largest: large(height),
        }
    }

    pub(super) fn demo_profile(&self, id: BlockId) -> ExplorerResult<BlockProfile> {
        let height = self.resolve(id)?;
        Ok(Fresh::new(
            self.profile_at(height),
            self.block_freshness(height),
        ))
    }

    pub(super) fn demo_profile_series(&self, from: u32, to: u32) -> BlockProfileSeries {
        let profiles: Vec<BlockProfile> = (from..=to.min(self.tip_height()))
            .map(|h| self.profile_at(h))
            .collect();
        BlockProfileSeries::of(&profiles)
    }

    pub(super) fn demo_profile_coverage(&self) -> BlockProfileCoverage {
        let to = self.tip_height();
        let from = to.saturating_sub(DEMO_PROFILE_BLOCKS - 1);
        BlockProfileCoverage {
            from,
            to,
            known: to - from + 1,
        }
    }

    pub(super) fn demo_transfers(
        &self,
        min_value: u64,
        scope: TransferScope,
        limit: u32,
    ) -> ExplorerResult<Transfers> {
        let to = self.tip_height();
        let from = to.saturating_sub(TRANSFER_BLOCKS - 1);
        let mut transfers = Vec::new();
        if scope != TransferScope::Blocks {
            transfers.extend(self.demo_pool_transfers(min_value));
        }
        if scope != TransferScope::Mempool {
            let blocks = (from..=to)
                .rev()
                .flat_map(|h| self.demo_confirmed(h, min_value));
            transfers.extend(blocks.take(limit as usize));
        }
        transfers.truncate(limit as usize);
        let answer = Transfers {
            min_value,
            scope,
            blocks_from: from,
            blocks_to: to,
            blocks_known: to - from + 1,
            transfers,
        };
        Ok(Fresh::new(
            answer,
            Freshness::MaxAge(Duration::from_secs(2)),
        ))
    }

    fn demo_confirmed(&self, height: u32, min_value: u64) -> Vec<Transfer> {
        let time = self.summary_row(height, self.tip_height()).time;
        let listed = large(height).into_iter();
        listed
            .filter(|tx| tx.value_out - tx.to_self >= min_value)
            .map(|tx| Transfer {
                txid: tx.txid,
                value_out: tx.value_out,
                to_self: Some(tx.to_self),
                moved: tx.value_out - tx.to_self,
                fee: tx.fee,
                fee_rate: 20.0,
                vsize: tx.vsize,
                n_in: Some(tx.n_in),
                n_out: Some(tx.n_out),
                time,
                height: Some(height),
                block_hash: Some(demo_block_hash(height)),
            })
            .collect()
    }

    fn demo_pool_transfers(&self, min_value: u64) -> Vec<Transfer> {
        let tip_time = self.summary_row(self.tip_height(), self.tip_height()).time;
        let value = DEMO_LARGE_VALUE * 2;
        let row = Transfer {
            txid: super::demo_txid(0xc0, 0),
            value_out: value,
            to_self: None,
            moved: value,
            fee: 2_310,
            fee_rate: 16.38,
            vsize: 141,
            n_in: None,
            n_out: None,
            time: tip_time,
            height: None,
            block_hash: None,
        };
        (value >= min_value).then_some(row).into_iter().collect()
    }
}
