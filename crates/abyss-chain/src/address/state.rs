//! The in-memory history of one address while it is being scanned.
//!
//! Applying a funding or a spend is idempotent per outpoint, so a resumed scan can replay
//! blocks without double counting: an outpoint's value enters the funding entry once and the
//! spending entry once.

use abyss_core::api::AddressStats;
use abyss_core::api::AddressTx;
use abyss_core::scan::{FundingHit, SpendingHit};
use abyss_core::OutPoint;
use abyss_store::{AddressEntry, AddressRecord, AddressScan, FundedOutpoint, Outspend};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, BTreeSet};

/// `(height, tx position)`: the sort key of a history entry.
pub(crate) type EntryKey = (u32, u32);

/// History entries and funded outpoints of one address.
#[derive(Debug, Default)]
pub(crate) struct AddrState {
    entries: BTreeMap<EntryKey, AddressEntry>,
    outs: FxHashMap<OutPoint, FundedOutpoint>,
    dirty_entries: BTreeSet<EntryKey>,
    dirty_outs: FxHashSet<OutPoint>,
    changed: BTreeSet<EntryKey>,
}

/// A consistent copy of the history for building API answers.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct AddrView {
    /// Ascending by `(height, tx_pos)`.
    pub entries: Vec<AddressEntry>,
    /// Ascending by funding height.
    pub outpoints: Vec<FundedOutpoint>,
    /// Scan completeness.
    pub scan: AddressScan,
    /// Confirmed counters of the two lists, summed once when the view is built.
    pub stats: AddressStats,
}

/// The wire row of an entry (`time` is filled by the caller from the header chain).
pub(crate) fn row_of(entry: &AddressEntry, time: Option<u32>) -> AddressTx {
    AddressTx {
        txid: entry.txid,
        height: Some(entry.height),
        time,
        delta: i64::try_from(entry.funded).unwrap_or(i64::MAX)
            - i64::try_from(entry.spent).unwrap_or(i64::MAX),
    }
}

impl AddrState {
    /// Resume from a stored record.
    pub(crate) fn from_record(record: AddressRecord) -> Self {
        Self {
            entries: record
                .entries
                .into_iter()
                .map(|e| ((e.height, e.tx_pos), e))
                .collect(),
            outs: record
                .outpoints
                .into_iter()
                .map(|o| (o.outpoint, o))
                .collect(),
            ..Self::default()
        }
    }

    /// Record an output paying the address; false when it was already known.
    pub(crate) fn apply_funding(&mut self, height: u32, hit: &FundingHit) -> bool {
        let outpoint = OutPoint {
            txid: hit.txid,
            vout: hit.vout,
        };
        if self.outs.contains_key(&outpoint) {
            return false;
        }
        let funded = FundedOutpoint {
            outpoint,
            value: hit.value,
            height,
            spent: None,
        };
        self.outs.insert(outpoint, funded);
        self.dirty_outs.insert(outpoint);
        let entry = self.entry_mut(height, hit.tx_index, hit.txid);
        entry.funded += hit.value;
        true
    }

    /// Record a spend of a known outpoint; false when unknown or already spent.
    pub(crate) fn apply_spend(&mut self, height: u32, hit: &SpendingHit) -> bool {
        let Some(out) = self.outs.get_mut(&hit.prevout) else {
            return false;
        };
        if out.spent.is_some() {
            return false;
        }
        out.spent = Some(Outspend {
            spender: hit.txid,
            vin: hit.vin,
            height,
        });
        let value = out.value;
        self.dirty_outs.insert(hit.prevout);
        self.entry_mut(height, hit.tx_index, hit.txid).spent += value;
        true
    }

    fn entry_mut(&mut self, height: u32, tx_pos: u32, txid: abyss_core::Txid) -> &mut AddressEntry {
        let key = (height, tx_pos);
        self.dirty_entries.insert(key);
        self.changed.insert(key);
        self.entries.entry(key).or_insert(AddressEntry {
            height,
            tx_pos,
            txid,
            funded: 0,
            spent: 0,
        })
    }

    /// History entries, oldest first.
    pub(crate) fn entries(&self) -> impl DoubleEndedIterator<Item = &AddressEntry> {
        self.entries.values()
    }

    /// Outpoints funded and not yet seen spent.
    pub(crate) fn unspent(&self) -> Vec<OutPoint> {
        self.outs
            .values()
            .filter(|o| o.spent.is_none())
            .map(|o| o.outpoint)
            .collect()
    }

    /// Unspent outpoints with their funding heights.
    pub(crate) fn unspent_with_height(&self) -> Vec<(OutPoint, u32)> {
        self.outs
            .values()
            .filter(|o| o.spent.is_none())
            .map(|o| (o.outpoint, o.height))
            .collect()
    }

    /// True while something waits to be persisted.
    pub(crate) fn is_dirty(&self) -> bool {
        !self.dirty_entries.is_empty() || !self.dirty_outs.is_empty()
    }

    /// Entries and outpoints changed since the last call, for persisting.
    pub(crate) fn take_dirty(&mut self) -> (Vec<AddressEntry>, Vec<FundedOutpoint>) {
        let entries = std::mem::take(&mut self.dirty_entries)
            .iter()
            .filter_map(|k| self.entries.get(k).copied())
            .collect();
        let outs = std::mem::take(&mut self.dirty_outs)
            .iter()
            .filter_map(|o| self.outs.get(o).copied())
            .collect();
        (entries, outs)
    }

    /// Entries touched since the last call, for streaming.
    pub(crate) fn take_changed(&mut self) -> Vec<AddressEntry> {
        std::mem::take(&mut self.changed)
            .iter()
            .filter_map(|k| self.entries.get(k).copied())
            .collect()
    }

    /// A sorted copy.
    pub(crate) fn view(&self, scan: AddressScan) -> AddrView {
        let mut outpoints: Vec<FundedOutpoint> = self.outs.values().copied().collect();
        outpoints.sort_by_key(|o| (o.height, o.outpoint.vout));
        AddrView::new(self.entries.values().copied().collect(), outpoints, scan)
    }
}

impl AddrView {
    /// A view of `entries` and `outpoints`, with their counters.
    pub(crate) fn new(
        entries: Vec<AddressEntry>,
        outpoints: Vec<FundedOutpoint>,
        scan: AddressScan,
    ) -> Self {
        let stats = confirmed_stats(entries.len(), &outpoints);
        Self {
            entries,
            outpoints,
            scan,
            stats,
        }
    }

    /// Build from a stored record.
    pub(crate) fn from_record(record: AddressRecord) -> Self {
        Self::new(record.entries, record.outpoints, record.scan)
    }

    /// Rough memory weight for the view cache.
    pub(crate) fn weight(&self) -> u32 {
        u32::try_from(self.entries.len() * 80 + self.outpoints.len() * 96 + 64).unwrap_or(u32::MAX)
    }
}

fn confirmed_stats(transactions: usize, outpoints: &[FundedOutpoint]) -> AddressStats {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let (mut funded_sum, mut spent_sum, mut spent) = (0u64, 0u64, 0usize);
    for output in outpoints {
        funded_sum += output.value;
        if output.spent.is_some() {
            spent_sum += output.value;
            spent += 1;
        }
    }
    AddressStats {
        tx_count: count(transactions),
        funded_count: count(outpoints.len()),
        funded_sum,
        spent_count: count(spent),
        spent_sum,
        balance: i64::try_from(funded_sum).unwrap_or(i64::MAX)
            - i64::try_from(spent_sum).unwrap_or(i64::MAX),
        complete: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::hashes::Hash;

    fn txid(n: u8) -> abyss_core::Txid {
        abyss_core::Txid::from_byte_array([n; 32])
    }

    fn fund(n: u8, vout: u32, value: u64, tx_index: u32) -> FundingHit {
        FundingHit {
            tx_index,
            txid: txid(n),
            vout,
            value,
        }
    }

    fn spend(n: u8, vin: u32, of: (u8, u32), tx_index: u32) -> SpendingHit {
        SpendingHit {
            tx_index,
            txid: txid(n),
            vin,
            prevout: OutPoint {
                txid: txid(of.0),
                vout: of.1,
            },
        }
    }

    #[test]
    fn funding_is_idempotent() {
        let mut state = AddrState::default();
        assert!(state.apply_funding(10, &fund(1, 0, 500, 2)));
        assert!(!state.apply_funding(10, &fund(1, 0, 500, 2)));
        assert_eq!(state.view(AddressScan::default()).entries[0].funded, 500);
    }

    #[test]
    fn two_outputs_of_one_tx_sum_into_one_entry() {
        let mut state = AddrState::default();
        state.apply_funding(10, &fund(1, 0, 500, 2));
        state.apply_funding(10, &fund(1, 3, 250, 2));
        let view = state.view(AddressScan::default());
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].funded, 750);
    }

    #[test]
    fn spend_adds_to_the_spending_entry_once() {
        let mut state = AddrState::default();
        state.apply_funding(10, &fund(1, 0, 500, 2));
        assert!(state.apply_spend(20, &spend(2, 0, (1, 0), 7)));
        assert!(!state.apply_spend(20, &spend(2, 0, (1, 0), 7)));
        let view = state.view(AddressScan::default());
        assert_eq!(view.entries.len(), 2);
        assert_eq!(view.entries[1].spent, 500);
        assert!(state.unspent().is_empty());
    }

    #[test]
    fn script_funded_and_spent_in_one_tx_shares_one_entry() {
        let mut state = AddrState::default();
        state.apply_funding(10, &fund(1, 0, 500, 2));
        state.apply_funding(20, &fund(2, 1, 300, 7));
        state.apply_spend(20, &spend(2, 0, (1, 0), 7));
        let view = state.view(AddressScan::default());
        let entry = view
            .entries
            .iter()
            .find(|e| e.height == 20)
            .expect("entry at 20");
        assert_eq!((entry.funded, entry.spent), (300, 500));
        assert_eq!(row_of(entry, None).delta, -200);
    }

    #[test]
    fn spend_of_unknown_outpoint_is_ignored() {
        let mut state = AddrState::default();
        assert!(!state.apply_spend(5, &spend(2, 0, (9, 9), 1)));
        assert!(state.view(AddressScan::default()).entries.is_empty());
    }

    #[test]
    fn dirty_sets_drain_once() {
        let mut state = AddrState::default();
        state.apply_funding(10, &fund(1, 0, 500, 2));
        let (entries, outs) = state.take_dirty();
        assert_eq!((entries.len(), outs.len()), (1, 1));
        let (entries, outs) = state.take_dirty();
        assert!(entries.is_empty() && outs.is_empty());
    }

    #[test]
    fn resume_from_record_keeps_spent_status() {
        let mut state = AddrState::default();
        state.apply_funding(10, &fund(1, 0, 500, 2));
        state.apply_spend(20, &spend(2, 0, (1, 0), 7));
        let view = state.view(AddressScan::default());
        let record = AddressRecord {
            scan: view.scan,
            entries: view.entries,
            outpoints: view.outpoints,
        };
        let mut resumed = AddrState::from_record(record);
        assert!(!resumed.apply_spend(20, &spend(2, 0, (1, 0), 7)));
        assert!(resumed.unspent().is_empty());
        assert_eq!(resumed.view(AddressScan::default()).entries[1].spent, 500);
    }
}
