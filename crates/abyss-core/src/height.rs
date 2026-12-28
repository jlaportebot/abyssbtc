//! Block height newtype.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Number of confirmations after which Abyss treats chain data as immutable
/// (cacheable forever, served with `Cache-Control: immutable`).
pub const IMMUTABLE_DEPTH: u32 = 6;

/// A block height. Genesis is `Height(0)`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Height(pub u32);

impl Height {
    /// Raw value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Confirmations of a block at `self` when the chain tip is `tip`
    /// (`1` for the tip itself, `0` if `self` is above the tip).
    #[must_use]
    pub const fn confirmations(self, tip: Height) -> u32 {
        if self.0 > tip.0 {
            0
        } else {
            tip.0 - self.0 + 1
        }
    }

    /// True when a block at `self` is at least [`IMMUTABLE_DEPTH`] deep below `tip`.
    #[must_use]
    pub const fn is_immutable(self, tip: Height) -> bool {
        self.confirmations(tip) >= IMMUTABLE_DEPTH
    }
}

impl fmt::Display for Height {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<u32> for Height {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmations_counts_the_tip_as_one() {
        assert_eq!(Height(100).confirmations(Height(100)), 1);
        assert_eq!(Height(95).confirmations(Height(100)), 6);
    }

    #[test]
    fn confirmations_is_zero_above_tip() {
        assert_eq!(Height(101).confirmations(Height(100)), 0);
    }

    #[test]
    fn immutable_after_six_confirmations() {
        assert!(Height(95).is_immutable(Height(100)));
        assert!(!Height(96).is_immutable(Height(100)));
    }
}
