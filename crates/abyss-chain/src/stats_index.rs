//! Height-ordered in-memory index of per-block statistics, fed by the store
//! at start-up and kept current by every block-record write.

use crate::blocks::has_rate_below_one;
use crate::pool_stats::PoolPoint;
use crate::pools::pool_name;
use abyss_core::api::{BlockStatsCoverage, BlockStatsSeries};
use abyss_core::BlockHash;
use abyss_store::BlockRecord;
#[allow(unused_imports)]
use bitcoin::hashes::Hash;
use parking_lot::RwLock;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// B-tree nodes are on average about two thirds full; round the overhead up to a factor of 2.
const BTREE_SLACK: usize = 2;

/// One block's series values, copied out of its [`BlockRecord`] plus header time.
#[derive(Clone)]
pub(crate) struct StatsPoint {
    pub(crate) hash: BlockHash,
    pub(crate) time: u32,
    pub(crate) tx_count: u32,
    pub(crate) size: u32,
    pub(crate) weight: u32,
    pub(crate) fees: u64,
    pub(crate) subsidy: u64,
    pub(crate) avg: f64,
    pub(crate) p10: f64,
    pub(crate) p50: f64,
    pub(crate) p90: f64,
    pub(crate) exact: bool,
    /// Exact values from before the average used weights, or before rates below 1 sat/vB had
    /// 3 digits: served, but due for a recomputation.
    stale: bool,
    /// Some rate is below 1 sat/vB.
    below_one: bool,
    pub(crate) pool: Option<Arc<str>>,
    /// The record holds no coinbase data yet: the backfill re-reads it.
    needs_coinbase: bool,
    /// The coinbase was read, or an older record kept a pool name.
    miner_known: bool,
}

/// Height-ordered index of every block with statistics on the best chain.
pub(crate) struct StatsIndex {
    inner: RwLock<BTreeMap<u32, StatsPoint>>,
}

impl Default for StatsIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl StatsIndex {
    /// An empty index.
    pub(crate) fn new() -> Self {
        Self {
            inner: RwLock::new(BTreeMap::new()),
        }
    }

    /// Record (or replace) one block's series values. Records without
    /// statistics are ignored.
    /// Estimated heap bytes: the points and their B-tree slack.
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.inner.read().len() * std::mem::size_of::<(u32, StatsPoint)>() * BTREE_SLACK
    }

    pub(crate) fn note(&self, height: u32, hash: BlockHash, time: u32, record: &BlockRecord) {
        let Some(stats) = &record.stats else {
            return;
        };
        let percentiles = stats.fee_rate_percentiles;
        let point = StatsPoint {
            hash,
            time,
            tx_count: record.tx_count,
            size: record.size,
            weight: record.weight,
            fees: stats.fees,
            subsidy: stats.subsidy,
            avg: stats.fee_rate_avg,
            p10: percentiles[0],
            p50: percentiles[2],
            p90: percentiles[4],
            exact: stats.exact,
            stale: stats.exact
                && (!record.weighted_avg || (!record.fine_rates && has_rate_below_one(stats))),
            below_one: has_rate_below_one(stats),
            // Re-identified from the coinbase data, so a changed pool table applies.
            pool: pool_name(record).map(Arc::from),
            needs_coinbase: record.coinbase.is_none(),
            miner_known: record.coinbase.is_some() || record.pool.is_some(),
        };
        self.inner.write().insert(height, point);
    }

    /// Drop every entry above `fork_height` (a reorg detached those blocks).
    pub(crate) fn forget_above(&self, fork_height: u32) {
        self.inner
            .write()
            .retain(|&height, _| height <= fork_height);
    }

    /// True when the index holds up-to-date values of `hash` at `height`.
    pub(crate) fn has(&self, height: u32, hash: &BlockHash) -> bool {
        self.inner
            .read()
            .get(&height)
            .is_some_and(|point| &point.hash == hash && !point.stale)
    }

    /// True when the values at `height` are due for a recomputation.
    pub(crate) fn is_stale(&self, height: u32) -> bool {
        self.inner.read().get(&height).is_some_and(|p| p.stale)
    }

    /// Blocks from `from` on whose rates below 1 sat/vB are not exact, newest first.
    pub(crate) fn to_refine(&self, from: u32) -> Vec<(u32, BlockHash)> {
        self.inner
            .read()
            .range(from..)
            .rev()
            .filter(|(_, p)| p.stale || (!p.exact && p.below_one))
            .map(|(height, p)| (*height, p.hash))
            .collect()
    }

    /// True when the block at `height` still needs its coinbase data read.
    pub(crate) fn needs_coinbase(&self, height: u32) -> bool {
        self.inner
            .read()
            .get(&height)
            .is_some_and(|point| point.needs_coinbase)
    }

    /// How many of the window of `blocks` heights ending at the newest indexed one have
    /// statistics, and exact ones.
    pub(crate) fn coverage(&self, blocks: u32) -> BlockStatsCoverage {
        let inner = self.inner.read();
        let Some((&to, _)) = inner.last_key_value() else {
            return BlockStatsCoverage::default();
        };
        let from = to.saturating_sub(blocks.saturating_sub(1));
        let mut coverage = BlockStatsCoverage {
            from,
            to,
            ..BlockStatsCoverage::default()
        };
        for (_, point) in inner.range(from..=to) {
            coverage.known += 1;
            coverage.exact += u32::from(point.exact);
        }
        coverage
    }

    /// Run `read(from, to, points)` over the window of `blocks` heights ending at the newest
    /// indexed one. `points` are the window's blocks with a known miner, newest first.
    pub(crate) fn read_window<T>(
        &self,
        blocks: u32,
        read: impl FnOnce(u32, u32, &[PoolPoint<'_>]) -> T,
    ) -> T {
        let inner = self.inner.read();
        let Some((&to, _)) = inner.last_key_value() else {
            return read(0, 0, &[]);
        };
        let from = to.saturating_sub(blocks.saturating_sub(1));
        let points: Vec<PoolPoint<'_>> = inner
            .range(from..=to)
            .rev()
            .filter(|(_, point)| point.miner_known)
            .map(|(&height, point)| PoolPoint {
                height,
                time: point.time,
                tx_count: point.tx_count,
                fees: point.fees,
                avg_fee_rate: point.avg,
                pool: point.pool.as_deref(),
            })
            .collect();
        read(from, to, &points)
    }

    /// True when a block in `from..=to` still carries a pre-weight average.
    pub(crate) fn holds_stale(&self, from: u32, to: u32) -> bool {
        from <= to && self.inner.read().range(from..=to).any(|(_, p)| p.stale)
    }

    /// The series for `from..=to`, heights ascending, pools interned in
    /// first-seen order. Missing heights leave gaps.
    pub(crate) fn series(&self, from: u32, to: u32) -> BlockStatsSeries {
        let inner = self.inner.read();
        let points: Vec<(u32, StatsPoint)> = if from <= to {
            inner
                .range(from..=to)
                .map(|(h, p)| (*h, p.clone()))
                .collect()
        } else {
            Vec::new()
        };
        Self::series_points(&points)
    }

    /// Build `BlockStatsSeries` from height-ordered points, interning pools
    /// in first-seen order.
    fn series_points(points: &[(u32, StatsPoint)]) -> BlockStatsSeries {
        let mut series = BlockStatsSeries::default();
        let mut pools: Vec<String> = Vec::new();
        let mut pool_index: HashMap<&str, i32> = HashMap::new();
        for (h, point) in points {
            series.height.push(*h);
            series.time.push(point.time);
            series.tx_count.push(point.tx_count);
            series.size.push(point.size);
            series.weight.push(point.weight);
            series.fees.push(point.fees);
            series.subsidy.push(point.subsidy);
            series.fee_rate_avg.push(point.avg);
            series.fee_rate_p10.push(point.p10);
            series.fee_rate_p50.push(point.p50);
            series.fee_rate_p90.push(point.p90);
            series.exact.push(point.exact);
            let index = match &point.pool {
                Some(name) => *pool_index.entry(name.as_ref()).or_insert_with(|| {
                    pools.push(name.to_string());
                    (pools.len() - 1) as i32
                }),
                None => -1,
            };
            series.pool.push(index);
        }
        series.pools = pools;
        series
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(fees: u64, exact: bool) -> abyss_core::api::BlockStats {
        abyss_core::api::BlockStats {
            fees,
            subsidy: 312_500_000,
            fee_rate_avg: 1.5,
            fee_rate_percentiles: [0.5, 1.0, 1.5, 2.0, 3.0],
            fee_rate_min: 0.5,
            fee_rate_max: 3.0,
            total_out: 0,
            inputs: 0,
            outputs: 0,
            exact,
        }
    }

    fn record(height: u32, stats: Option<abyss_core::api::BlockStats>) -> BlockRecord {
        BlockRecord {
            height: abyss_core::Height(height),
            size: 1_000_000,
            weight: 3_990_000,
            tx_count: 100,
            median_time: 1_700_000_000 + height,
            stats,
            pool: Some("Miner One".to_owned()),
            coinbase: None,
            weighted_avg: true,
            fine_rates: true,
        }
    }

    #[test]
    fn note_and_series_round_trip_values() {
        let index = StatsIndex::new();
        index.note(
            5,
            BlockHash::from_byte_array([5; 32]),
            1_700_000_000,
            &record(5, Some(stats(777, true))),
        );
        let series = index.series(0, 10);
        assert_eq!(series.height, vec![5]);
        assert_eq!(series.fees, vec![777]);
        assert_eq!(series.exact, vec![true]);
        assert_eq!(series.pool, vec![0]);
        assert_eq!(series.pools, vec!["Miner One"]);
    }

    #[test]
    fn note_replaces_the_previous_point_at_a_height() {
        let index = StatsIndex::new();
        index.note(
            5,
            BlockHash::from_byte_array([5; 32]),
            1,
            &record(5, Some(stats(1, true))),
        );
        index.note(
            5,
            BlockHash::from_byte_array([6; 32]),
            2,
            &record(5, Some(stats(2, false))),
        );
        let series = index.series(0, 10);
        assert_eq!(series.height, vec![5]);
        assert_eq!(series.fees, vec![2]);
        assert_eq!(series.exact, vec![false]);
    }

    #[test]
    fn records_without_stats_are_ignored() {
        let index = StatsIndex::new();
        index.note(5, BlockHash::from_byte_array([5; 32]), 1, &record(5, None));
        assert!(index.series(0, 10).height.is_empty());
        assert!(!index.has(5, &BlockHash::from_byte_array([5; 32])));
    }

    #[test]
    fn forget_above_drops_heights_above_the_fork() {
        let index = StatsIndex::new();
        for h in 1..=10 {
            index.note(
                h,
                BlockHash::from_byte_array([h as u8; 32]),
                1,
                &record(h, Some(stats(h.into(), true))),
            );
        }
        index.forget_above(7);
        let series = index.series(0, 100);
        assert_eq!(series.height, vec![1, 2, 3, 4, 5, 6, 7]);
        assert!(index.has(7, &BlockHash::from_byte_array([7; 32])));
        assert!(!index.has(8, &BlockHash::from_byte_array([8; 32])));
    }

    #[test]
    fn series_honors_bounds_and_gaps() {
        let index = StatsIndex::new();
        index.note(
            3,
            BlockHash::from_byte_array([3; 32]),
            1,
            &record(3, Some(stats(3, true))),
        );
        index.note(
            10,
            BlockHash::from_byte_array([10; 32]),
            1,
            &record(10, Some(stats(10, true))),
        );
        let series = index.series(5, 8);
        assert!(series.height.is_empty());
        let series = index.series(3, 10);
        assert_eq!(series.height, vec![3, 10]);
        // from > to is empty.
        assert!(index.series(10, 3).height.is_empty());
    }

    #[test]
    fn pools_are_interned_in_first_seen_order() {
        let index = StatsIndex::new();
        index.note(
            1,
            BlockHash::from_byte_array([1; 32]),
            1,
            &record_with_pool(1, "Beta"),
        );
        index.note(
            2,
            BlockHash::from_byte_array([2; 32]),
            1,
            &record_with_pool(2, "Alpha"),
        );
        index.note(
            3,
            BlockHash::from_byte_array([3; 32]),
            1,
            &record_with_pool(3, "Beta"),
        );
        let series = index.series(0, 10);
        assert_eq!(series.pool, vec![0, 1, 0]);
        assert_eq!(series.pools, vec!["Beta", "Alpha"]);
        // Unknown pool indexes -1.
        index.note(
            4,
            BlockHash::from_byte_array([4; 32]),
            1,
            &BlockRecord {
                pool: None,
                ..record(4, Some(stats(4, true)))
            },
        );
        let series = index.series(0, 10);
        assert_eq!(series.pool, vec![0, 1, 0, -1]);
    }

    #[test]
    fn coverage_counts_the_window_that_ends_at_the_newest_block() {
        let index = StatsIndex::new();
        assert_eq!(index.coverage(3), BlockStatsCoverage::default());
        for (h, exact) in [(1, true), (7, true), (8, false), (9, true)] {
            index.note(
                h,
                BlockHash::from_byte_array([h as u8; 32]),
                1,
                &record(h, Some(stats(1, exact))),
            );
        }
        let want = BlockStatsCoverage {
            from: 7,
            to: 9,
            known: 3,
            exact: 2,
        };
        assert_eq!(index.coverage(3), want);
    }

    fn record_with_pool(height: u32, pool: &str) -> BlockRecord {
        let mut record = record(height, Some(stats(height.into(), true)));
        record.pool = Some(pool.to_owned());
        record
    }
}
