//! In-memory mempool model: a pure, synchronous data structure (no I/O).
//!
//! One writer task owns a [`MempoolModel`] and feeds it from Bitcoin Core
//! (`getrawmempool true`, `getmempoolentry`) and P2P relay. Readers never touch
//! the model: the writer calls [`MempoolModel::snapshot`] (at most once per
//! 2 s) and publishes the resulting `Arc<MempoolSnapshot>`.
//!
//! * `model`: storage, indexes, RBF/confirmation/reconcile bookkeeping.
//! * `projection`: Core-style ancestor-package block selection.
//! * `views`: histogram, fee tiers, block summaries and the snapshot type.
//!
//! Fee rates use the *effective* (ancestor-package) rate for projected blocks,
//! so a CPFP parent reports the rate that gets it mined. The fee histogram and
//! `min_fee_rate` use each transaction's own rate.

// The model is consumed by sibling modules of the crate; not every item has a
// caller at every point of development.

mod aggregates;
mod departed;
mod model;
mod package;
mod positions;
mod projection;
pub mod replacements;
mod views;

#[cfg(test)]
mod reference;
#[cfg(test)]
mod replaced_tests;
#[cfg(test)]
mod tests;

pub(crate) use model::facts_of;
pub use model::{
    script_tag, Evicted, InsertOutcome, MempoolEntry, MempoolModel, ReconcileDiff, RemovedSummary,
    Touching,
};
#[cfg(test)]
pub use package::MAX_RELATIVES;
pub use package::{Member, Package};
pub use views::MempoolSnapshot;

/// Weight units in a full block.
pub const MAX_BLOCK_WEIGHT: u32 = 4_000_000;
/// Weight reserved for the coinbase transaction when filling a projected block.
pub const COINBASE_RESERVED_WEIGHT: u32 = 4_000;
/// Number of projected blocks reported (the last one absorbs the remainder).
pub const MAX_PROJECTED_BLOCKS: usize = 8;
/// Fraction (by vsize, from the cheapest end) of the last projected block used for `economy`.
pub const ECONOMY_PERCENTILE: f64 = 0.10;
/// Rows kept in the "recent transactions" view.
pub const RECENT_LIMIT: usize = 200;

/// Tunables for [`MempoolModel`]; `Default` is the production configuration.
#[derive(Debug, Clone)]
pub struct MempoolConfig {
    /// Block weight limit (consensus: 4 000 000).
    pub max_block_weight: u32,
    /// Weight set aside for the coinbase in each non-final projected block.
    pub coinbase_reserved_weight: u32,
    /// Maximum number of projected blocks; the last takes everything left.
    pub max_projected_blocks: usize,
    /// Percentile of the last projected block that becomes the `economy` rate.
    pub economy_percentile: f64,
    /// Rows in the recent-transactions view.
    pub recent_limit: usize,
}

impl Default for MempoolConfig {
    fn default() -> Self {
        Self {
            max_block_weight: MAX_BLOCK_WEIGHT,
            coinbase_reserved_weight: COINBASE_RESERVED_WEIGHT,
            max_projected_blocks: MAX_PROJECTED_BLOCKS,
            economy_percentile: ECONOMY_PERCENTILE,
            recent_limit: RECENT_LIMIT,
        }
    }
}
