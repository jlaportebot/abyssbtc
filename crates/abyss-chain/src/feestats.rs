//! Exact fee statistics of a resolved block.
//!
//! Bitcoin Core's `getblockstats` truncates fee rates to whole sat/vB. Once a
//! block's transactions are resolved (fee + vsize per transaction) Abyss can
//! recompute every statistic exactly: `fee / vsize` per non-coinbase
//! transaction, Core's vsize-weighted percentiles, all rounded to 2 decimals.

use abyss_core::api::BlockStats;
use abyss_core::fee::round_rate;
use abyss_store::TxRow;

/// Subsidy in sats at the genesis block.
const SUBSIDY_START: u64 = 5_000_000_000;
/// Blocks between halvings; the subsidy is 0 from the 64th halving on.
const SUBSIDY_HALVING_INTERVAL: u32 = 210_000;
/// Halving count at which the subsidy reaches zero (shift would overflow).
const SUBSIDY_HALVINGS_UNTIL_ZERO: u32 = 64;
/// Weight units per vB.
const WITNESS_SCALE: u64 = 4;
/// Number of vsize-weighted fee-rate percentiles (p10, p25, p50, p75, p90).
const PERCENTILE_COUNT: usize = 5;
/// Cumulative-weight thresholds for the percentiles, as fractions of the total.
const PERCENTILE_THRESHOLDS: [f64; PERCENTILE_COUNT] = [0.1, 0.25, 0.5, 0.75, 0.9];

/// Exact statistics of a resolved block (`None` if any non-coinbase row has no fee).
///
/// `fees` and `total_out` sum the non-coinbase transactions; `inputs` counts
/// non-coinbase inputs; `outputs` counts every output, coinbase included, as
/// Core does. Fee rates are `fee / vsize` per non-coinbase transaction and the
/// percentiles follow Core's vsize-weighted algorithm, everything rounded
/// decimals. The average is `fees * 4 / noncoinbase_weight` (see
/// [`avg_fee_rate`]): rows only carry rounded-up vsizes, so the caller passes
/// the weight parsed from the raw block. A coinbase-only block has all fee rates 0.
pub fn exact_stats(rows: &[TxRow], height: u32, noncoinbase_weight: u64) -> Option<BlockStats> {
    let RowStats {
        fees,
        total_out,
        inputs,
        outputs,
        mut rates,
    } = gather_rows(rows)?;
    rates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let percentiles = percentile_rates(&rates);
    Some(BlockStats {
        fees,
        subsidy: subsidy_at(height),
        fee_rate_avg: avg_fee_rate(fees, noncoinbase_weight),
        fee_rate_percentiles: percentiles,
        fee_rate_min: rates
            .first()
            .map(|(rate, _)| round_rate(*rate))
            .unwrap_or(0.0),
        fee_rate_max: rates
            .last()
            .map(|(rate, _)| round_rate(*rate))
            .unwrap_or(0.0),
        total_out,
        inputs: u32::try_from(inputs).unwrap_or(u32::MAX),
        outputs: u32::try_from(outputs).unwrap_or(u32::MAX),
        exact: true,
    })
}

/// Collected per-row sums used by `exact_stats`.
#[derive(Clone, Debug)]
struct RowStats {
    fees: u64,
    total_out: u64,
    inputs: u64,
    outputs: u64,
    rates: Vec<(f64, u64)>,
}

fn gather_rows(rows: &[TxRow]) -> Option<RowStats> {
    let mut stats = RowStats {
        fees: 0,
        total_out: 0,
        inputs: 0,
        outputs: 0,
        rates: Vec::new(),
    };
    for row in rows {
        stats.outputs += u64::from(row.n_out);
        if row.coinbase {
            continue;
        }
        let fee = row.fee?;
        stats.total_out += row.value_out;
        stats.fees += fee;
        stats.inputs += u64::from(row.n_in);
        let vsize = u64::from(row.vsize);
        if vsize > 0 {
            stats.rates.push((fee as f64 / vsize as f64, vsize));
        }
    }
    Some(stats)
}

/// Core's vsize-weighted percentiles (p10/p25/p50/p75/p90), each rounded to 2
/// decimals. Rates are sorted ascending; cumulative weight is vsize.
fn percentile_rates(rates: &[(f64, u64)]) -> [f64; PERCENTILE_COUNT] {
    let mut percentiles = [0.0f64; PERCENTILE_COUNT];
    if rates.is_empty() {
        return percentiles;
    }
    let total_weight: u64 = rates.iter().map(|(_, w)| *w).sum();
    let thresholds = PERCENTILE_THRESHOLDS.map(|t| total_weight as f64 * t);
    let mut cum = 0u64;
    let mut next = 0usize;
    for &(rate, weight) in rates {
        cum += weight;
        while next < PERCENTILE_COUNT && (cum as f64) >= thresholds[next] {
            percentiles[next] = round_rate(rate);
            next += 1;
        }
    }
    let last = round_rate(rates.last().map(|(rate, _)| *rate).unwrap_or(0.0));
    for p in &mut percentiles[next..] {
        *p = last;
    }
    percentiles
}

/// The block subsidy at `height`; zero from the 64th halving (a shift by 64
/// would overflow).
fn subsidy_at(height: u32) -> u64 {
    let halvings = height / SUBSIDY_HALVING_INTERVAL;
    if halvings >= SUBSIDY_HALVINGS_UNTIL_ZERO {
        0
    } else {
        SUBSIDY_START >> halvings
    }
}

/// `fees * 4 / noncoinbase_weight` at the served precision; 0 when the weight is 0.
///
/// `noncoinbase_weight` is the summed weight (weight units) of a block's
/// non-coinbase transactions, so the result is `fees / vsize` in sat/vB. This
/// is exact as soon as the block's total fee is known, even before its
/// transactions are resolved.
pub fn avg_fee_rate(fees: u64, noncoinbase_weight: u64) -> f64 {
    if noncoinbase_weight == 0 {
        return 0.0;
    }
    round_rate((fees as f64) * WITNESS_SCALE as f64 / noncoinbase_weight as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    use abyss_core::Txid;
    use bitcoin::hashes::Hash;

    /// Non-coinbase weight of [`block`]: 2096 vB.
    const WEIGHT: u64 = 2_096 * 4;

    fn txid(n: u8) -> Txid {
        Txid::from_byte_array([n; 32])
    }

    fn row(n: u8, fee: Option<u64>, vsize: u32, value_out: u64, n_in: u32, n_out: u32) -> TxRow {
        TxRow {
            txid: txid(n),
            fee,
            vsize,
            value_out,
            n_in,
            n_out,
            coinbase: false,
        }
    }

    fn coinbase(n_out: u32) -> TxRow {
        TxRow {
            txid: txid(0),
            fee: None,
            vsize: 200,
            value_out: 312_513_869,
            n_in: 1,
            n_out,
            coinbase: true,
        }
    }

    /// Block order: coinbase, then rates 1.0, 0.1, 4.0, 0.333, 60.2195 sat/vB.
    fn block() -> Vec<TxRow> {
        vec![
            coinbase(3),
            row(1, Some(141), 141, 10_000, 1, 2),
            row(2, Some(50), 500, 20_000, 2, 2),
            row(3, Some(1_000), 250, 30_000, 1, 1),
            row(4, Some(333), 1_000, 40_000, 3, 5),
            row(5, Some(12_345), 205, 50_000, 1, 2),
        ]
    }

    #[test]
    fn computes_every_field_like_core_but_at_the_served_precision() {
        let s = exact_stats(&block(), 900_000, WEIGHT).expect("all fees known");
        assert!(s.exact);
        assert_eq!(s.fees, 13_869);
        assert_eq!(s.subsidy, 312_500_000);
        assert_eq!(s.total_out, 150_000, "non-coinbase outputs only");
        assert_eq!(s.inputs, 8, "non-coinbase inputs only");
        assert_eq!(s.outputs, 15, "every output, coinbase included");
        assert_eq!(s.fee_rate_avg, 6.62, "13869 * 4 / 8384 WU");
        assert_eq!(s.fee_rate_percentiles, [0.1, 0.333, 0.333, 1.0, 4.0]);
        assert_eq!(s.fee_rate_min, 0.1);
        assert_eq!(s.fee_rate_max, 60.22);
    }

    #[test]
    fn row_order_does_not_matter() {
        let mut rows = block();
        rows[1..].reverse();
        assert_eq!(
            exact_stats(&rows, 900_000, WEIGHT),
            exact_stats(&block(), 900_000, WEIGHT)
        );
    }

    #[test]
    fn coinbase_only_block_has_zero_rates() {
        let s = exact_stats(&[coinbase(2)], 840_000, 0).expect("coinbase only");
        assert!(s.exact);
        assert_eq!((s.fees, s.total_out, s.inputs, s.outputs), (0, 0, 0, 2));
        assert_eq!(s.subsidy, 312_500_000);
        assert_eq!(s.fee_rate_avg, 0.0);
        assert_eq!(s.fee_rate_percentiles, [0.0; 5]);
        assert_eq!((s.fee_rate_min, s.fee_rate_max), (0.0, 0.0));
    }

    #[test]
    fn a_missing_fee_means_not_exact() {
        let mut rows = block();
        rows[3].fee = None;
        assert!(exact_stats(&rows, 900_000, WEIGHT).is_none());
    }

    #[test]
    fn subsidy_follows_the_halving_schedule() {
        let at = |h| exact_stats(&[coinbase(1)], h, 0).expect("stats").subsidy;
        assert_eq!(at(0), 5_000_000_000);
        assert_eq!(at(209_999), 5_000_000_000);
        assert_eq!(at(210_000), 2_500_000_000);
        assert_eq!(at(840_000), 312_500_000);
        assert_eq!(at(64 * 210_000), 0);
    }

    #[test]
    fn single_tx_fills_every_percentile() {
        let rows = vec![coinbase(1), row(9, Some(1_000), 300, 5_000, 1, 1)];
        let s = exact_stats(&rows, 900_000, 300 * 4).expect("stats");
        assert_eq!(s.fee_rate_percentiles, [3.33; 5]);
        assert_eq!(
            (s.fee_rate_min, s.fee_rate_max, s.fee_rate_avg),
            (3.33, 3.33, 3.33)
        );
    }

    #[test]
    fn equal_weights_pick_core_percentiles() {
        // Ten 100 vB txs at 1..=10 sat/vB: thresholds 100, 250, 500, 750, 900 vB.
        let mut rows = vec![coinbase(1)];
        rows.extend((1..=10u8).map(|i| row(i, Some(u64::from(i) * 100), 100, 1, 1, 1)));
        let s = exact_stats(&rows, 900_000, WEIGHT).expect("stats");
        assert_eq!(s.fee_rate_percentiles, [1.0, 3.0, 5.0, 8.0, 9.0]);
    }

    #[test]
    fn avg_fee_rate_below_one_is_not_rounded_away() {
        assert_eq!(avg_fee_rate(4, 1_000 * 4), 0.004);
        assert_eq!(avg_fee_rate(1_234, 100_000 * 4), 0.0123);
    }

    #[test]
    fn avg_fee_rate_uses_weight_units_and_rounds() {
        assert_eq!(avg_fee_rate(13_869, 2_096 * 4), 6.62);
        assert_eq!(avg_fee_rate(0, 0), 0.0);
        assert_eq!(avg_fee_rate(1_000, 400), 10.0);
        assert_eq!(avg_fee_rate(1, 3), 1.33);
    }
}
