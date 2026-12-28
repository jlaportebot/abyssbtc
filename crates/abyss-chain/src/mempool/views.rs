//! Derived views: histogram, projected-block summaries, fee tiers, recent rows.

use super::model::{MempoolEntry, MempoolModel};
use super::positions::{Position, Positions};
use super::projection::{select_blocks, Pick, PoolGraph};
use abyss_core::api::{
    sat_per_vbyte, Fees, MempoolInfo, MempoolStats, MempoolTx, ProjectedBlock, TxPack,
};
use abyss_core::fee::{fee_rate, round_rate, round_rate_up};
use abyss_core::transfers::{MAX_TRANSFER_LIMIT, MIN_TRANSFER_VALUE};
use abyss_core::Txid;
use rustc_hash::FxHashMap;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;

/// Lower edges of the fee histogram buckets in thousandths of a sat/vB (mempool.space style
/// from 1 sat/vB up), for exact integer comparison with `fee / vsize`.
const HISTOGRAM_EDGES_MILLI: [u32; 44] = [
    0, 100, 200, 300, 500, 750, 1_000, 2_000, 3_000, 4_000, 5_000, 6_000, 8_000, 10_000, 12_000,
    15_000, 20_000, 30_000, 40_000, 50_000, 60_000, 70_000, 80_000, 90_000, 100_000, 125_000,
    150_000, 175_000, 200_000, 250_000, 300_000, 350_000, 400_000, 500_000, 600_000, 700_000,
    800_000, 900_000, 1_000_000, 1_200_000, 1_400_000, 1_600_000, 1_800_000, 2_000_000,
];

/// [`HISTOGRAM_EDGES_MILLI`] in sat/vB, as served.
pub const HISTOGRAM_EDGES: [f64; HISTOGRAM_EDGES_MILLI.len()] =
    sat_per_vbyte(HISTOGRAM_EDGES_MILLI);

const MILLI: u64 = 1_000;

/// Everything the readers need, computed in one pass by [`MempoolModel::snapshot`].
#[derive(Debug, Clone)]
pub struct MempoolSnapshot {
    /// `GET /api/mempool`.
    pub info: Arc<MempoolInfo>,
    /// `GET /api/fees`.
    pub fees: Fees,
    /// SSE `mempool` counters.
    pub stats: MempoolStats,
    /// `GET /api/mempool/recent`, newest first.
    pub recent: Vec<MempoolTx>,
    /// The transactions with the largest `value_out` of at least 1 BTC, at most
    /// [`MAX_TRANSFER_LIMIT`], largest first (`/api/transfers`).
    pub large: Vec<MempoolTx>,
    /// `GET /api/mempool/blocks/{n}/txs.bin`: one pack per projected block,
    /// in the same order as `info.projected_blocks`.
    pub packs: Vec<Arc<TxPack>>,
    /// Lookup by txid over `packs`.
    pub(crate) positions: Positions,
}

impl MempoolSnapshot {
    /// Where `txid` stands in the projection; `None` when this snapshot did not hold it.
    #[must_use]
    pub fn position(&self, txid: &Txid) -> Option<Position> {
        self.positions.find(&self.packs, txid)
    }
}

/// Bucket index (into [`HISTOGRAM_EDGES`]) of a transaction paying `fee` for `vsize`.
pub(crate) fn bucket_index(fee: u64, vsize: u32) -> usize {
    let vsize = u64::from(vsize.max(1));
    let fee = fee.saturating_mul(MILLI);
    let at_or_below = HISTOGRAM_EDGES_MILLI.partition_point(|&edge| u64::from(edge) * vsize <= fee);
    at_or_below.saturating_sub(1)
}

fn build_graph(model: &MempoolModel) -> PoolGraph {
    let hot = model.hot();
    let mut graph = PoolGraph::with_capacity(hot.len());
    for h in hot {
        if !h.live {
            graph.push_hole();
        } else if h.parents.is_empty() && h.n_children == 0 {
            graph.push_isolated(h.fee, h.vsize, h.weight);
        } else {
            graph.push_linked(h.fee, h.vsize, h.weight, h.parents.iter().copied());
        }
    }
    graph.finish();
    graph
}

fn histogram(buckets: &[u64]) -> Vec<[f64; 2]> {
    HISTOGRAM_EDGES
        .iter()
        .zip(buckets)
        .rev()
        .filter(|(_, &vsize)| vsize > 0)
        .map(|(&edge, &vsize)| [edge, vsize as f64])
        .collect()
}

/// A projected block plus the exact rates the fee tiers are recommended from.
struct BlockView {
    block: ProjectedBlock,
    median_rate: f64,
    low_rate: f64,
}

fn summarize_block(picks: &[Pick], low_percentile: f64, wants_low: bool) -> BlockView {
    let mut rates: Vec<(f64, u32)> = Vec::with_capacity(picks.len());
    let (mut vsize, mut fees) = (0u64, 0u64);
    let (mut min, mut max) = (f64::INFINITY, 0.0f64);
    for p in picks {
        let own = p.vsize;
        vsize += u64::from(own);
        fees += p.fee;
        let rate = p.pkg_fee as f64 / p.pkg_vsize as f64;
        min = min.min(rate);
        max = max.max(rate);
        rates.push((rate, own));
    }
    let median = weighted_percentile(&mut rates, vsize, 0.5);
    let low = if wants_low {
        weighted_percentile(&mut rates, vsize, low_percentile)
    } else {
        median
    };
    BlockView {
        block: ProjectedBlock {
            vsize,
            n_tx: u32::try_from(picks.len()).unwrap_or(u32::MAX),
            total_fees: fees,
            median_fee_rate: round_rate(median),
            fee_range: [
                round_rate(if min.is_finite() { min } else { 0.0 }),
                round_rate(max),
            ],
        },
        median_rate: median,
        low_rate: low,
    }
}

/// Smallest rate whose cumulative vsize (from the cheap end) reaches `p` of `total`.
/// Expected linear time (weighted quickselect); reorders `items`.
pub(super) fn weighted_percentile(items: &mut [(f64, u32)], total: u64, p: f64) -> f64 {
    let mut target = (total as f64 * p).ceil().max(1.0);
    let mut window = items;
    while let Some(pivot) = median_of_three(window) {
        let (below, equal) = partition_three_way(window, pivot);
        let below_weight: f64 = window[..below].iter().map(|r| f64::from(r.1)).sum();
        let equal_weight: f64 = window[below..below + equal]
            .iter()
            .map(|r| f64::from(r.1))
            .sum();
        if target <= below_weight {
            window = &mut window[..below];
        } else if target <= below_weight + equal_weight {
            return pivot;
        } else {
            target -= below_weight + equal_weight;
            window = &mut window[below + equal..];
        }
    }
    0.0
}

fn median_of_three(items: &[(f64, u32)]) -> Option<f64> {
    let (first, last) = (items.first()?.0, items.last()?.0);
    let mid = items[items.len() / 2].0;
    Some(first.max(last).min(first.min(last).max(mid)))
}

/// Dutch-flag partition around `pivot`: returns `(count below, count equal)`.
fn partition_three_way(items: &mut [(f64, u32)], pivot: f64) -> (usize, usize) {
    let (mut lo, mut i, mut hi) = (0, 0, items.len());
    while i < hi {
        if items[i].0 < pivot {
            items.swap(lo, i);
            lo += 1;
            i += 1;
        } else if items[i].0 > pivot {
            hi -= 1;
            items.swap(i, hi);
        } else {
            i += 1;
        }
    }
    (lo, hi - lo)
}

/// Fee tiers from the projected blocks; monotonic, rounded up and never below `floor`, which is also what
/// a pool that fits in one block asks for.
pub(crate) fn fee_tiers(blocks: &[(f64, f64)], floor: f64) -> Fees {
    let minimum = floor;
    if blocks.len() < 2 {
        return Fees {
            fastest: round_rate_up(minimum),
            half_hour: round_rate_up(minimum),
            hour: round_rate_up(minimum),
            economy: round_rate_up(minimum),
            minimum: round_rate_up(minimum),
        };
    }
    let median_of = |i: usize| blocks.get(i).map_or(minimum, |b| b.0);
    let economy = blocks.last().map_or(minimum, |b| b.1);
    let fastest = median_of(0).max(minimum);
    let half_hour = median_of(1).clamp(minimum, fastest);
    let hour = median_of(2).clamp(minimum, half_hour);
    let economy = economy.clamp(minimum, hour);
    Fees {
        fastest: round_rate_up(fastest),
        half_hour: round_rate_up(half_hour),
        hour: round_rate_up(hour),
        economy: round_rate_up(economy),
        minimum: round_rate_up(minimum),
    }
}

fn recent_rows(model: &MempoolModel) -> Vec<MempoolTx> {
    let (agg, _) = model.aggregates();
    agg.recent()
        .iter()
        .filter_map(|&(_, idx)| model.slot(idx))
        .map(|s| row_of(&s.entry))
        .collect()
}

fn row_of(e: &MempoolEntry) -> MempoolTx {
    MempoolTx {
        txid: e.txid,
        fee: e.fee,
        vsize: e.vsize,
        fee_rate: fee_rate(e.fee, u64::from(e.vsize)),
        value_out: e.value_out,
        time: e.time,
    }
}

/// The `limit` transactions with the largest `value_out` of at least `floor`, largest first: one
/// pass over the slab with a heap of `limit` entries.
fn large_rows(model: &MempoolModel, floor: u64, limit: usize) -> Vec<MempoolTx> {
    let mut kept: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::with_capacity(limit + 1);
    for (idx, hot) in (0u32..).zip(model.hot()) {
        let Some(slot) = hot.live.then(|| model.slot(idx)).flatten() else {
            continue;
        };
        let value = slot.entry.value_out;
        let smallest = kept.peek().map_or(0, |Reverse((v, _))| *v);
        if value < floor || (kept.len() == limit && value <= smallest) {
            continue;
        }
        kept.push(Reverse((value, idx)));
        if kept.len() > limit {
            kept.pop();
        }
    }
    // Ascending by `Reverse` is descending by value.
    kept.into_sorted_vec()
        .into_iter()
        .filter_map(|Reverse((_, idx))| model.slot(idx))
        .map(|s| row_of(&s.entry))
        .collect()
}

pub(super) fn build_snapshot(model: &MempoolModel, now: u32) -> MempoolSnapshot {
    let floor = model.fee_floor();
    let cfg = model.config().clone();
    let graph = build_graph(model);
    let picks = select_blocks(&graph, &cfg);
    let packs = block_packs(model, &picks);
    let views = block_views(&picks, cfg.economy_percentile);
    let (agg, _) = model.aggregates();
    let min_rate = round_rate(agg.min_fee_rate());
    let stats = MempoolStats {
        count: agg.count,
        vsize: agg.vsize,
        total_fee: agg.fee,
        min_fee_rate: min_rate,
    };
    let fee_histogram = histogram(&agg.buckets);
    let pairs: Vec<(f64, f64)> = views.iter().map(|v| (v.median_rate, v.low_rate)).collect();
    let info = MempoolInfo {
        count: stats.count,
        vsize: stats.vsize,
        total_fee: stats.total_fee,
        min_fee_rate: min_rate,
        purge_fee_rate: round_rate_up(floor),
        fee_histogram,
        projected_blocks: views.into_iter().map(|v| v.block).collect(),
        updated_at: now,
    };
    MempoolSnapshot {
        info: Arc::new(info),
        fees: fee_tiers(&pairs, floor),
        stats,
        recent: recent_rows(model),
        large: large_rows(model, MIN_TRANSFER_VALUE, MAX_TRANSFER_LIMIT as usize),
        packs,
        positions: Positions::default(),
    }
}

/// The summary of each projected block; only the last one needs its low rate.
fn block_views(picks: &[Vec<Pick>], economy_percentile: f64) -> Vec<BlockView> {
    let last = picks.len().saturating_sub(1);
    (0..)
        .zip(picks)
        .map(|(i, p)| summarize_block(p, economy_percentile, i == last))
        .collect()
}

/// One `TxPack` per projected block, in the same order as `picks`.
fn block_packs(model: &MempoolModel, picks: &[Vec<Pick>]) -> Vec<Arc<TxPack>> {
    picks.iter().map(|block| block_pack(model, block)).collect()
}

/// One projected block's transactions as a `TxPack`, in selection order.
/// `Pick.idx` is the graph node id, which matches the slab position of the
/// transaction (see [`build_graph`]), so the txid is a direct slot lookup.
fn block_pack(model: &MempoolModel, picks: &[Pick]) -> Arc<TxPack> {
    let mut txids = Vec::with_capacity(picks.len());
    let mut vsizes = Vec::with_capacity(picks.len());
    let mut rates = Vec::with_capacity(picks.len());
    let mut values = Vec::with_capacity(picks.len());
    for pick in picks {
        let slot = model
            .slot(pick.idx)
            .expect("a projected pick is backed by a live mempool slot");
        txids.push(slot.entry.txid);
        vsizes.push(pick.vsize);
        rates.push((pick.pkg_fee as f64 / pick.pkg_vsize as f64) as f32);
        values.push(slot.entry.value_out);
    }
    Arc::new(TxPack {
        txids,
        vsizes,
        fee_rates: rates,
        effective_rates: true,
        values,
        spends: block_spends(model, picks),
    })
}

/// The `(parent, child)` positions within one projected block, ascending.
fn block_spends(model: &MempoolModel, picks: &[Pick]) -> Vec<(u32, u32)> {
    let hot = model.hot();
    let parents_of = |pick: &Pick| &hot[pick.idx as usize].parents;
    if picks.iter().all(|pick| parents_of(pick).is_empty()) {
        return Vec::new();
    }
    let position: FxHashMap<u32, u32> = picks.iter().map(|p| p.idx).zip(0..).collect();
    let mut spends = Vec::new();
    for (child, pick) in (0..).zip(picks) {
        let parents = parents_of(pick).iter();
        let listed = parents.filter_map(|p| position.get(p).copied());
        spends.extend(listed.map(|parent| (parent, child)));
    }
    spends.sort_unstable();
    spends
}

#[cfg(test)]
mod large_tests {
    use super::*;
    use crate::mempool::MempoolConfig;
    use abyss_core::{OutPoint, Txid};
    use bitcoin::hashes::Hash;
    use smallvec::SmallVec;

    fn txid(n: u32) -> Txid {
        let mut bytes = [0xcd; 32];
        bytes[..4].copy_from_slice(&n.to_be_bytes());
        Txid::from_byte_array(bytes)
    }

    fn entry(n: u32, value_out: u64) -> MempoolEntry {
        let spent = OutPoint {
            txid: txid(u32::MAX - n),
            vout: 0,
        };
        MempoolEntry {
            txid: txid(n),
            fee: 500,
            vsize: 100,
            weight: 400,
            time: n,
            value_out,
            parents: SmallVec::new(),
            spends: std::iter::once(spent).collect(),
            scripts: SmallVec::new(),
            outputs: Box::default(),
            rbf: false,
        }
    }

    fn model(values: impl IntoIterator<Item = u64>) -> MempoolModel {
        let mut model = MempoolModel::new(MempoolConfig::default());
        model.bootstrap((0u32..).zip(values).map(|(n, v)| entry(n, v)));
        model
    }

    fn values(rows: &[MempoolTx]) -> Vec<u64> {
        rows.iter().map(|r| r.value_out).collect()
    }

    #[test]
    fn keeps_the_largest_at_or_above_the_floor_largest_first() {
        let model = model([5, 100, 99, 300, 200, 100]);
        assert_eq!(values(&large_rows(&model, 100, 3)), vec![300, 200, 100]);
        assert_eq!(
            values(&large_rows(&model, 100, 10)),
            vec![300, 200, 100, 100]
        );
        assert!(large_rows(&model, 301, 10).is_empty());
    }

    #[test]
    fn the_snapshot_holds_transfers_of_one_bitcoin_and_more() {
        let model = model([MIN_TRANSFER_VALUE - 1, MIN_TRANSFER_VALUE]);
        let snapshot = model.build(0);
        assert_eq!(values(&snapshot.large), vec![MIN_TRANSFER_VALUE]);
    }

    /// What the heap adds to a snapshot of a pool of 100 000; run with `--ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn time_large_rows_over_a_hundred_thousand() {
        // Spread values: many replace the smallest kept one.
        let spread = |n: u64| MIN_TRANSFER_VALUE + n.wrapping_mul(2_654_435_761) % 1_000_000_000;
        let model = model((0..100_000).map(spread));
        let started = std::time::Instant::now();
        let rows = large_rows(&model, MIN_TRANSFER_VALUE, MAX_TRANSFER_LIMIT as usize);
        println!("large_rows of 100 000: {:?}", started.elapsed());
        assert_eq!(rows.len(), MAX_TRANSFER_LIMIT as usize);
        let started = std::time::Instant::now();
        let snapshot = model.build(0);
        println!("whole snapshot: {:?}", started.elapsed());
        assert_eq!(snapshot.large.len(), rows.len());
    }
}
