//! Point-in-time balances: an address's totals after one block.

use super::job::{scan_state, Target};
use super::parse_target;
use crate::core::Core;
use abyss_core::api::{BalanceAt, BalancePoint};
use abyss_core::{ExplorerError, Fresh};
use abyss_store::AddressEntry;
use rustc_hash::FxHashSet;
use std::sync::Arc;
use std::time::Duration;

/// What an address moved up to and including one block.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Totals {
    pub funded_sum: u64,
    pub spent_sum: u64,
    pub tx_count: u32,
}

/// Totals of the entries (ascending by height) confirmed at or below `height`.
pub(crate) fn totals_through(entries: &[AddressEntry], height: u32) -> Totals {
    let covered = &entries[..entries.partition_point(|e| e.height <= height)];
    let txids: FxHashSet<_> = covered.iter().map(|e| e.txid).collect();
    Totals {
        funded_sum: covered.iter().map(|e| e.funded).sum(),
        spent_sum: covered.iter().map(|e| e.spent).sum(),
        tx_count: u32::try_from(txids.len()).unwrap_or(u32::MAX),
    }
}

fn bad_request(what: &str) -> ExplorerError {
    ExplorerError::BadRequest(what.to_owned())
}

impl Core {
    /// The height `at` means on the current best chain.
    pub(crate) fn balance_height(&self, at: BalancePoint) -> Result<u32, ExplorerError> {
        let tip = self.headers.tip().height;
        match at {
            BalancePoint::Tip => Ok(tip),
            BalancePoint::Height(h) if h > tip => Err(bad_request("height above the tip")),
            BalancePoint::Height(h) => Ok(h),
            BalancePoint::Time(t) => self
                .headers
                .last_height_at_or_before(t)
                .ok_or_else(|| bad_request("time before the genesis block")),
        }
    }

    /// `Explorer::address_balance`.
    pub(crate) async fn address_balance_query(
        self: &Arc<Self>,
        address: &str,
        at: BalancePoint,
        wait: Duration,
    ) -> Result<Fresh<BalanceAt>, ExplorerError> {
        let target = parse_target(address)?;
        let height = self.balance_height(at)?;
        let wait = wait.min(self.cfg.address_budget());
        self.balance_after(&target, height, wait).await
    }

    async fn balance_after(
        self: &Arc<Self>,
        target: &Target,
        height: u32,
        wait: Duration,
    ) -> Result<Fresh<BalanceAt>, ExplorerError> {
        let view = self.address_view_within(target, wait).await?;
        let block = self
            .headers
            .entry(height)
            .ok_or_else(|| bad_request("height above the tip"))?;
        let totals = totals_through(&view.entries, height);
        let mut scan = scan_state(&view.scan);
        // A scan that ended before this block arrived says nothing about it.
        scan.complete &= scan.as_of_height >= height;
        let balance = BalanceAt {
            address: target.address.clone(),
            height,
            hash: block.hash,
            time: block.header.time,
            balance: totals.funded_sum.saturating_sub(totals.spent_sum),
            funded_sum: totals.funded_sum,
            spent_sum: totals.spent_sum,
            tx_count: totals.tx_count,
            scan,
        };
        let freshness = balance.freshness(self.headers.tip().height);
        Ok(Fresh::new(balance, freshness))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abyss_core::Txid;
    use bitcoin::hashes::Hash;

    fn entry(height: u32, id: u8, funded: u64, spent: u64) -> AddressEntry {
        AddressEntry {
            height,
            tx_pos: u32::from(id),
            txid: Txid::from_byte_array([id; 32]),
            funded,
            spent,
        }
    }

    fn totals(funded_sum: u64, spent_sum: u64, tx_count: u32) -> Totals {
        Totals {
            funded_sum,
            spent_sum,
            tx_count,
        }
    }

    #[test]
    fn sums_every_entry_up_to_and_including_the_height() {
        let entries = [
            entry(3, 1, 500, 0),
            entry(5, 2, 300, 0),
            entry(7, 3, 100, 800),
            entry(7, 4, 50, 0),
        ];
        assert_eq!(totals_through(&entries, 2), totals(0, 0, 0));
        assert_eq!(totals_through(&entries, 3), totals(500, 0, 1));
        assert_eq!(totals_through(&entries, 6), totals(800, 0, 2));
        assert_eq!(totals_through(&entries, 7), totals(950, 800, 4));
        assert_eq!(totals_through(&entries, 100), totals(950, 800, 4));
    }

    #[test]
    fn one_transaction_listed_twice_counts_once() {
        let entries = [entry(3, 1, 500, 0), entry(3, 1, 0, 200)];
        assert_eq!(totals_through(&entries, 3), totals(500, 200, 1));
    }
}
