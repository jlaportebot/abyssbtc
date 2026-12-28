//! Putting the answer together from the histories of the used addresses. Pure.

use super::merge::merge;
use crate::address::totals_through;
use abyss_core::api::{ScanState, Wallet, WalletAddress, WalletChain, WalletTotals};
use abyss_core::wallet::key::{Chain, WalletScript};
use abyss_core::wallet::query::ScriptFrom;
use abyss_core::BlockHash;
use abyss_store::AddressEntry;

/// What the answer says before its figures.
#[derive(Debug, Clone)]
pub struct WalletHead {
    /// The script type of the addresses.
    pub script: WalletScript,
    /// Who said so.
    pub script_from: ScriptFrom,
    /// Further types with a history.
    pub other_scripts: Vec<WalletScript>,
    /// Fingerprint of the given key.
    pub fingerprint: String,
    /// Depth of the given key.
    pub depth: u8,
    /// The gap that was applied.
    pub gap: u32,
    /// The block the figures are after.
    pub height: u32,
    /// Its hash.
    pub hash: BlockHash,
    /// Its header time.
    pub time: u32,
    /// The height of the chain's tip now.
    pub tip: u32,
}

/// One used address and what is known of its history.
#[derive(Debug, Clone)]
pub struct History<'a> {
    /// Its chain.
    pub chain: Chain,
    /// Its index.
    pub index: u32,
    /// The address.
    pub address: String,
    /// Only a pool transaction pays it.
    pub pending: bool,
    /// How complete `entries` are.
    pub scan: ScanState,
    /// Ascending by `(height, tx_pos)`; what is above the head's height is left out.
    pub entries: &'a [AddressEntry],
}

/// The wallet as of `head.height`. `histories` are every used address, receive before change,
/// by index; those that were not used yet at that height are left out. `time_of` is the header
/// time of a block.
pub fn assemble(
    head: WalletHead,
    chains: Vec<WalletChain>,
    histories: &[History<'_>],
    time_of: impl Fn(u32) -> u32,
) -> Wallet {
    let entries = histories.iter().map(|h| h.entries);
    let merged = merge(entries, head.height, time_of);
    let addresses: Vec<WalletAddress> = histories
        .iter()
        .map(|h| address(h, head.height))
        .filter(|a| was_used(a, head.height, head.tip))
        .collect();
    let totals = WalletTotals {
        balance: merged.funded_sum.saturating_sub(merged.spent_sum),
        funded_sum: merged.funded_sum,
        spent_sum: merged.spent_sum,
        tx_count: count(merged.transactions.len()),
        used_addresses: count(addresses.len()),
    };
    Wallet {
        script: head.script,
        script_from: head.script_from,
        other_scripts: head.other_scripts,
        fingerprint: head.fingerprint,
        depth: head.depth,
        gap: head.gap,
        height: head.height,
        hash: head.hash,
        time: head.time,
        complete: addresses.iter().all(|a| a.scan.complete),
        totals,
        chains,
        addresses,
        transactions_total: totals.tx_count,
        transactions: merged.transactions,
        balance_history: merged.history,
    }
}

/// Whether the address belongs in a report of `height`: a pool payment is news of the tip only,
/// and a history read completely must reach down to the block.
fn was_used(address: &WalletAddress, height: u32, tip: u32) -> bool {
    if address.pending {
        return height >= tip;
    }
    !address.scan.complete || address.first_height.is_some()
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn address(history: &History<'_>, height: u32) -> WalletAddress {
    let entries = history.entries;
    let covered = &entries[..entries.partition_point(|e| e.height <= height)];
    let totals = totals_through(covered, height);
    let mut scan = history.scan;
    // A scan that ended before this block arrived says nothing about it.
    scan.complete &= scan.as_of_height >= height;
    WalletAddress {
        address: history.address.clone(),
        chain: history.chain,
        index: history.index,
        pending: history.pending,
        balance: totals.funded_sum.saturating_sub(totals.spent_sum),
        funded_sum: totals.funded_sum,
        spent_sum: totals.spent_sum,
        tx_count: totals.tx_count,
        scan,
        first_height: covered.first().map(|e| e.height),
        last_height: covered.last().map(|e| e.height),
    }
}
