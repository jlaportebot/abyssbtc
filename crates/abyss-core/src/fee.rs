//! Fee, subsidy and size helpers that need no chain context.

use crate::height::Height;
use crate::parse::TxView;

/// Blocks between subsidy halvings on mainnet.
pub const HALVING_INTERVAL: u32 = 210_000;
/// Initial block subsidy in satoshis (50 BTC).
pub const INITIAL_SUBSIDY_SATS: u64 = 50 * 100_000_000;
/// After this many halvings the subsidy is zero (the shift would exceed 63 bits).
pub const MAX_HALVINGS: u32 = 64;
/// BIP125: an input signals replaceability when its sequence is below this value.
pub const RBF_SEQUENCE_THRESHOLD: u32 = 0xffff_fffe;
/// Weight units per virtual byte.
pub const WITNESS_SCALE_FACTOR: u64 = 4;

/// Decimal places served from 1 sat/vB up.
const RATE_DECIMALS: i32 = 2;
/// Significant digits served below 1 sat/vB.
const SUB_ONE_DIGITS: i32 = 3;
/// Relative slack so that float noise (0.205 * 1000 = 205.00000000000003) does not round up.
const ROUND_UP_SLACK: f64 = 1e-9;

/// The power of ten that brings `rate` to the served precision.
fn rate_scale(rate: f64) -> f64 {
    let magnitude = rate.abs();
    let places = if magnitude > 0.0 && magnitude < 1.0 {
        SUB_ONE_DIGITS - 1 - magnitude.log10().floor() as i32
    } else {
        RATE_DECIMALS
    };
    10f64.powi(places)
}

/// A fee rate as the API serves it: 2 decimals from 1 sat/vB up, 3 significant digits below 1.
#[must_use]
pub fn round_rate(rate: f64) -> f64 {
    let scale = rate_scale(rate);
    (rate * scale).round() / scale
}

/// [`round_rate`] that never goes below `rate`: for recommendations, which must still be enough.
#[must_use]
pub fn round_rate_up(rate: f64) -> f64 {
    let scale = rate_scale(rate);
    (rate * scale * (1.0 - ROUND_UP_SLACK)).ceil() / scale
}

/// Fee rate in sat/vB at the served precision ([`round_rate`]); `0.0` when `vsize` is zero.
#[must_use]
pub fn fee_rate(fee_sats: u64, vsize: u64) -> f64 {
    if vsize == 0 {
        return 0.0;
    }
    round_rate(fee_sats as f64 / vsize as f64)
}

/// BIP125 replaceability signal: any input with sequence below `0xffff_fffe`.
#[must_use]
pub fn signals_rbf(tx: &TxView<'_>) -> bool {
    tx.inputs()
        .any(|input| input.sequence() < RBF_SEQUENCE_THRESHOLD)
}

/// Mainnet block subsidy at `height` in satoshis.
#[must_use]
pub fn block_subsidy(height: Height) -> u64 {
    let halvings = height.get() / HALVING_INTERVAL;
    if halvings >= MAX_HALVINGS {
        return 0;
    }
    INITIAL_SUBSIDY_SATS >> halvings
}

/// Virtual size: weight divided by four, rounded up.
#[must_use]
pub const fn weight_to_vsize(weight: u64) -> u64 {
    weight.div_ceil(WITNESS_SCALE_FACTOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsidy_is_fifty_btc_at_genesis() {
        assert_eq!(block_subsidy(Height(0)), 5_000_000_000);
    }

    #[test]
    fn subsidy_halves_exactly_at_the_interval() {
        assert_eq!(block_subsidy(Height(209_999)), 5_000_000_000);
        assert_eq!(block_subsidy(Height(210_000)), 2_500_000_000);
        assert_eq!(block_subsidy(Height(840_000)), 312_500_000);
    }

    #[test]
    fn subsidy_is_zero_after_sixty_four_halvings() {
        assert_eq!(block_subsidy(Height(6_930_000)), 0);
        assert_eq!(block_subsidy(Height(u32::MAX)), 0);
    }

    #[test]
    fn subsidy_reaches_one_satoshi_at_thirty_three_halvings() {
        // 5e9 >> 32 == 1, >> 33 == 0.
        assert_eq!(block_subsidy(Height(32 * HALVING_INTERVAL)), 1);
        assert_eq!(block_subsidy(Height(33 * HALVING_INTERVAL)), 0);
    }

    #[test]
    fn fee_rate_rounds_to_two_decimals() {
        assert_eq!(fee_rate(1000, 3), 333.33);
        assert_eq!(fee_rate(2, 3), 0.667);
        assert_eq!(fee_rate(500, 250), 2.0);
    }

    #[test]
    fn rates_below_one_keep_three_significant_digits() {
        assert_eq!(round_rate(0.0123456), 0.0123);
        assert_eq!(round_rate(0.004), 0.004);
        assert_eq!(round_rate(0.18449), 0.184);
        assert_eq!(round_rate(0.99996), 1.0);
        assert_eq!(round_rate(1.005_4), 1.01);
        assert_eq!(round_rate(333.333), 333.33);
        assert_eq!(round_rate(0.0), 0.0);
        assert_eq!(fee_rate(1, 250), 0.004);
    }

    #[test]
    fn a_rate_rounded_up_is_never_below_the_rate() {
        assert_eq!(round_rate_up(0.20501), 0.206);
        assert_eq!(round_rate_up(0.205), 0.205);
        assert_eq!(round_rate_up(0.1 + 0.2), 0.3);
        assert_eq!(round_rate_up(1.001), 1.01);
        assert_eq!(round_rate_up(2.0), 2.0);
        assert_eq!(round_rate_up(0.012_301), 0.0124);
        assert_eq!(round_rate_up(0.0), 0.0);
    }

    #[test]
    fn fee_rate_is_zero_for_zero_vsize() {
        assert_eq!(fee_rate(1000, 0), 0.0);
    }

    #[test]
    fn vsize_rounds_weight_up() {
        assert_eq!(weight_to_vsize(0), 0);
        assert_eq!(weight_to_vsize(573), 144);
        assert_eq!(weight_to_vsize(800), 200);
        assert_eq!(weight_to_vsize(u64::MAX), u64::MAX / 4 + 1);
    }
}
