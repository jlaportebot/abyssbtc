//! Cache-lifetime rules. Immutable only for data at least [`abyss_core::height::IMMUTABLE_DEPTH`]
//! deep that cannot change; everything else expires with the next block or after seconds.

use crate::txbuild::OutputSpend;
use abyss_core::api::SpentState;
use abyss_core::{Freshness, Height};
use std::time::Duration;

/// Lifetime of anything that depends on the mempool.
pub const MEMPOOL_MAX_AGE: Duration = Duration::from_secs(2);
/// Lifetime of fee estimates and recent-transaction views.
pub const FEES_MAX_AGE: Duration = Duration::from_secs(5);

/// Freshness of a fact about a confirmed object that never changes once deep enough.
#[must_use]
pub fn settled_at(height: u32, tip: Height) -> Freshness {
    if Height(height).is_immutable(tip) {
        Freshness::Immutable
    } else {
        Freshness::UntilNextBlock
    }
}

/// Freshness of a transaction view: settled only if the tx is deep and every output is final
/// (unspendable, or spent in a block that is itself deep).
#[must_use]
pub fn tx_freshness(
    confirmed_height: Option<u32>,
    spends: &[OutputSpend],
    unspendable: &[bool],
    tip: Height,
) -> Freshness {
    let Some(height) = confirmed_height else {
        return Freshness::MaxAge(MEMPOOL_MAX_AGE);
    };
    if !Height(height).is_immutable(tip) {
        return Freshness::UntilNextBlock;
    }
    let all_final = spends
        .iter()
        .zip(unspendable)
        .all(|(spend, dead)| *dead || is_final(spend, tip));
    if all_final {
        Freshness::Immutable
    } else {
        Freshness::UntilNextBlock
    }
}

fn is_final(spend: &OutputSpend, tip: Height) -> bool {
    spend.state == SpentState::Spent && spend.height.is_some_and(|h| Height(h).is_immutable(tip))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPENT_DEEP: OutputSpend = OutputSpend {
        state: SpentState::Spent,
        height: Some(90),
        by: None,
    };
    const SPENT_SHALLOW: OutputSpend = OutputSpend {
        state: SpentState::Spent,
        height: Some(99),
        by: None,
    };

    #[test]
    fn six_deep_block_is_immutable() {
        assert_eq!(settled_at(95, Height(100)), Freshness::Immutable);
        assert_eq!(settled_at(96, Height(100)), Freshness::UntilNextBlock);
    }

    #[test]
    fn mempool_tx_expires_quickly() {
        let f = tx_freshness(None, &[], &[], Height(100));
        assert_eq!(f, Freshness::MaxAge(MEMPOOL_MAX_AGE));
    }

    #[test]
    fn unspent_output_keeps_a_deep_tx_mutable() {
        let f = tx_freshness(
            Some(50),
            &[SPENT_DEEP, OutputSpend::UNSPENT],
            &[false, false],
            Height(100),
        );
        assert_eq!(f, Freshness::UntilNextBlock);
    }

    #[test]
    fn shallow_spend_keeps_a_deep_tx_mutable() {
        let f = tx_freshness(Some(50), &[SPENT_SHALLOW], &[false], Height(100));
        assert_eq!(f, Freshness::UntilNextBlock);
    }

    #[test]
    fn deep_spends_and_unspendable_outputs_are_immutable() {
        let f = tx_freshness(
            Some(50),
            &[SPENT_DEEP, OutputSpend::UNSPENT],
            &[false, true],
            Height(100),
        );
        assert_eq!(f, Freshness::Immutable);
    }

    #[test]
    fn shallow_confirmation_is_never_immutable() {
        let f = tx_freshness(Some(99), &[SPENT_DEEP], &[false], Height(100));
        assert_eq!(f, Freshness::UntilNextBlock);
    }
}
