//! Merging the histories of a wallet's addresses, as of one block: its transactions, its
//! totals and its balance over time. Pure: the entries are all it reads.

use abyss_core::api::{WalletBalancePoint, WalletTransaction};
use abyss_store::AddressEntry;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// Most points of a balance history; a longer one is thinned.
pub(crate) const MAX_HISTORY_POINTS: usize = 500;

/// What a wallet moved up to and including one block.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Merged {
    pub funded_sum: u64,
    pub spent_sum: u64,
    /// Every transaction once, newest first.
    pub transactions: Vec<WalletTransaction>,
    /// The balance after each block that changed it, oldest first, thinned to
    /// [`MAX_HISTORY_POINTS`].
    pub history: Vec<WalletBalancePoint>,
}

/// Merge the entries of the addresses (each ascending by height), leaving out whatever is above
/// `height`. `time_of` is the header time of a block.
pub(crate) fn merge<'a>(
    addresses: impl IntoIterator<Item = &'a [AddressEntry]>,
    height: u32,
    time_of: impl Fn(u32) -> u32,
) -> Merged {
    let by_position = group(addresses, height);
    let transactions: Vec<WalletTransaction> = by_position
        .into_iter()
        .rev()
        .map(|((height, _), moved)| transaction(moved, height, time_of(height)))
        .collect();
    Merged {
        funded_sum: transactions.iter().map(|t| t.funded).sum(),
        spent_sum: transactions.iter().map(|t| t.spent).sum(),
        history: thin(history(&transactions)),
        transactions,
    }
}

/// The entries of one transaction summed over the addresses.
type Moved = AddressEntry;

/// One sum per transaction, keyed by its place in the chain.
fn group<'a>(
    addresses: impl IntoIterator<Item = &'a [AddressEntry]>,
    height: u32,
) -> BTreeMap<(u32, u32), Moved> {
    let mut by_position = BTreeMap::new();
    for entries in addresses {
        let covered = &entries[..entries.partition_point(|e| e.height <= height)];
        for entry in covered {
            by_position
                .entry((entry.height, entry.tx_pos))
                .and_modify(|sum: &mut Moved| {
                    sum.funded += entry.funded;
                    sum.spent += entry.spent;
                })
                .or_insert(*entry);
        }
    }
    by_position
}

fn transaction(moved: Moved, height: u32, time: u32) -> WalletTransaction {
    WalletTransaction {
        txid: moved.txid,
        height,
        time,
        funded: moved.funded,
        spent: moved.spent,
        net: signed(moved.funded) - signed(moved.spent),
    }
}

fn signed(sats: u64) -> i64 {
    i64::try_from(sats).unwrap_or(i64::MAX)
}

/// The running balance, one point per block whose transactions changed it; `newest_first` are
/// the wallet's transactions.
fn history(newest_first: &[WalletTransaction]) -> Vec<WalletBalancePoint> {
    let mut points = Vec::new();
    let mut balance = 0i64;
    for block in newest_first.chunk_by(|a, b| a.height == b.height).rev() {
        let net: i64 = block.iter().map(|t| t.net).sum();
        if net == 0 {
            continue;
        }
        balance += net;
        points.push(WalletBalancePoint {
            height: block[0].height,
            time: block[0].time,
            balance: u64::try_from(balance).unwrap_or(0),
        });
    }
    points
}

/// At most [`MAX_HISTORY_POINTS`] of `points`: evenly spread ones, always with the first, the
/// last, the highest and the lowest.
fn thin(points: Vec<WalletBalancePoint>) -> Vec<WalletBalancePoint> {
    if points.len() <= MAX_HISTORY_POINTS {
        return points;
    }
    // Two places are kept for the highest and the lowest.
    let spread = MAX_HISTORY_POINTS - 2;
    let last = points.len() - 1;
    let mut kept: Vec<usize> = (0..spread).map(|k| k * last / (spread - 1)).collect();
    let by_balance = |i: &usize| points[*i].balance;
    kept.extend((0..points.len()).max_by_key(by_balance));
    kept.extend((0..points.len()).min_by_key(by_balance));
    kept.sort_unstable();
    kept.dedup();
    kept.into_iter().map(|i| points[i]).collect()
}
