//! The record of which unconfirmed transaction replaced which (RBF and conflicts).
//!
//! Pure and bounded: [`Replacements`] holds at most [`MAX_RECORDS`] edges `old -> new`, each
//! kept for [`KEPT_SECS`]. Whether a version is in the pool, mined or gone is not stored: it
//! is computed when asked, so a reorg needs no bookkeeping here.
//!
//! An edge stops counting once its `old` side replaces something later: a transaction that
//! came back (the other side lost, for example to a block that mined the original) is not
//! "replaced" any more.

use abyss_core::Txid;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::collections::VecDeque;

/// Most edges held; the oldest go first.
pub(crate) const MAX_RECORDS: usize = 50_000;
/// How long an edge is kept, in seconds (7 days).
pub(crate) const KEPT_SECS: u32 = 7 * 24 * 60 * 60;
/// Most versions one answer lists.
pub(crate) const MAX_VERSIONS: usize = 100;

/// What is remembered of one side of a replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionFacts {
    /// Transaction id.
    pub txid: Txid,
    /// Fee in satoshis; `None` when it could not be learned (a replacement first seen in a block).
    pub fee: Option<u64>,
    /// Virtual size in vbytes.
    pub vsize: u32,
    /// Sum of the outputs in satoshis.
    pub value_out: u64,
    /// Unix time it was first seen.
    pub first_seen: u32,
    /// Signalled BIP125 replaceability.
    pub signalled: bool,
}

/// One transaction leaving the pool because another spends the same outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replacement {
    /// Unix time of the replacement.
    pub at: u32,
    /// The transaction that left.
    pub old: VersionFacts,
    /// The transaction that took its place.
    pub new: VersionFacts,
    /// Set when `old` did not conflict itself but spent an output of this replaced parent.
    pub evicted_with: Option<Txid>,
}

/// One version of a payment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    /// What is known of it.
    pub facts: VersionFacts,
    /// When it was replaced, if it still is.
    pub replaced_at: Option<u32>,
    /// By what.
    pub replaced_by: Option<Txid>,
    /// The replaced parent it left with.
    pub evicted_with: Option<Txid>,
}

/// What is known of the payment a transaction belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lineage {
    /// What replaced the transaction asked about.
    pub replaced_by: Option<Txid>,
    /// The newest version of the payment.
    pub current: Txid,
    /// Newest first, the one asked about included; empty when nothing is known.
    pub versions: Vec<Version>,
}

type Edges = FxHashMap<Txid, SmallVec<[u64; 1]>>;

/// The bounded record. Edges are numbered by arrival; the numbers only grow.
#[derive(Debug, Default)]
pub struct Replacements {
    records: VecDeque<Replacement>,
    /// Number of `records[0]`.
    base: u64,
    /// Edge numbers by `old` txid, ascending.
    as_old: Edges,
    /// Edge numbers by `new` txid, ascending.
    as_new: Edges,
}

impl Replacements {
    /// A record whose first edge gets the number `first`.
    pub(crate) fn starting_at(first: u64) -> Self {
        Self {
            base: first,
            ..Self::default()
        }
    }

    /// Add one edge and return its number. Call in the order the replacements happened.
    pub(crate) fn add(&mut self, record: Replacement) -> u64 {
        let number = self.base + self.records.len() as u64;
        self.as_old.entry(record.old.txid).or_default().push(number);
        self.as_new.entry(record.new.txid).or_default().push(number);
        self.records.push_back(record);
        number
    }

    /// Drop edges that are too old or beyond the bound.
    pub(crate) fn trim(&mut self, now: u32) {
        while self.records.front().is_some_and(|r| {
            self.records.len() > MAX_RECORDS || r.at.saturating_add(KEPT_SECS) < now
        }) {
            self.drop_oldest();
        }
    }

    fn drop_oldest(&mut self) {
        let Some(record) = self.records.pop_front() else {
            return;
        };
        forget(&mut self.as_old, &record.old.txid, self.base);
        forget(&mut self.as_new, &record.new.txid, self.base);
        self.base += 1;
    }

    /// Number and time of the oldest edge held; `None` when empty.
    pub(crate) fn oldest(&self) -> Option<(u32, u64)> {
        self.records.front().map(|r| (r.at, self.base))
    }

    /// Edges held.
    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }

    /// Rough heap footprint in bytes (edge ring and txid indexes).
    pub(crate) fn estimated_bytes(&self) -> usize {
        use std::mem::size_of;
        let records = self.records.capacity() * size_of::<Replacement>();
        let edge_slot = size_of::<(Txid, SmallVec<[u64; 1]>)>() + 1;
        let indexes = (self.as_old.capacity() + self.as_new.capacity()) * edge_slot;
        let spilled: usize = self
            .as_old
            .values()
            .chain(self.as_new.values())
            .filter(|v| v.spilled())
            .map(|v| v.capacity() * size_of::<u64>())
            .sum();
        records + indexes + spilled
    }

    /// The newest `limit` edges, newest first.
    pub(crate) fn newest(&self, limit: usize) -> impl Iterator<Item = &Replacement> {
        self.records.iter().rev().take(limit)
    }

    fn get(&self, number: u64) -> Option<&Replacement> {
        let index = usize::try_from(number.checked_sub(self.base)?).ok()?;
        self.records.get(index)
    }

    /// The edge that says `txid` is replaced now.
    fn live_out(&self, txid: &Txid) -> Option<(u64, &Replacement)> {
        let out = *self.as_old.get(txid)?.last()?;
        let came_back = self.as_new.get(txid).and_then(|n| n.last());
        if came_back.is_some_and(|&later| later > out) {
            return None;
        }
        self.get(out).map(|r| (out, r))
    }

    /// The versions of the payment `txid` belongs to: what it replaced, however long ago, and
    /// what replaced it up to the newest. Descendants evicted with a parent are listed only
    /// when asked about themselves.
    pub(crate) fn versions(&self, txid: &Txid) -> Lineage {
        if !self.as_old.contains_key(txid) && !self.as_new.contains_key(txid) {
            return Lineage {
                replaced_by: None,
                current: *txid,
                versions: Vec::new(),
            };
        }
        let mut seen: FxHashSet<Txid> = FxHashSet::default();
        seen.insert(*txid);
        let mut members = vec![*txid];
        // Back first: the other predecessors of later versions are other payments.
        self.follow_back(&mut seen, &mut members);
        let current = self.follow_forward(*txid, &mut seen, &mut members);
        Lineage {
            replaced_by: self.live_out(txid).map(|(_, r)| r.new.txid),
            current,
            versions: self.listed(&members),
        }
    }

    /// Walk direct replacements from `from` to the newest version, which is returned.
    fn follow_forward(
        &self,
        from: Txid,
        seen: &mut FxHashSet<Txid>,
        members: &mut Vec<Txid>,
    ) -> Txid {
        let mut at = from;
        while members.len() < MAX_VERSIONS {
            let Some((_, edge)) = self.live_out(&at).filter(|(_, r)| r.evicted_with.is_none())
            else {
                break;
            };
            if !seen.insert(edge.new.txid) {
                break;
            }
            at = edge.new.txid;
            members.push(at);
        }
        at
    }

    /// Add everything the members replaced, and what that replaced.
    fn follow_back(&self, seen: &mut FxHashSet<Txid>, members: &mut Vec<Txid>) {
        let mut next = 0;
        while let Some(&member) = members.get(next) {
            next += 1;
            for &number in self.as_new.get(&member).into_iter().flatten() {
                let Some(old) = self.direct_live_old(number) else {
                    continue;
                };
                if members.len() < MAX_VERSIONS && seen.insert(old) {
                    members.push(old);
                }
            }
        }
    }

    /// The old side of edge `number`, if it is a direct replacement that still counts.
    fn direct_live_old(&self, number: u64) -> Option<Txid> {
        let edge = self.get(number).filter(|r| r.evicted_with.is_none())?;
        let (live, _) = self.live_out(&edge.old.txid)?;
        (live == number).then_some(edge.old.txid)
    }

    /// The members as versions: those not replaced first, then by when they were replaced.
    fn listed(&self, members: &[Txid]) -> Vec<Version> {
        let mut rows: Vec<(u64, Version)> = members
            .iter()
            .filter_map(|txid| self.version(txid))
            .collect();
        rows.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
        rows.into_iter().map(|(_, v)| v).collect()
    }

    /// True when an edge names `txid`.
    pub(crate) fn knows(&self, txid: &Txid) -> bool {
        self.as_old.contains_key(txid) || self.as_new.contains_key(txid)
    }

    /// What is known of `txid` alone.
    pub(crate) fn version_of(&self, txid: &Txid) -> Option<Version> {
        self.version(txid).map(|(_, v)| v)
    }

    /// One transaction as a version, with its place in the newest-first order.
    fn version(&self, txid: &Txid) -> Option<(u64, Version)> {
        let out = self.live_out(txid);
        let version = Version {
            facts: self.facts(txid)?,
            replaced_at: out.map(|(_, r)| r.at),
            replaced_by: out.map(|(_, r)| r.new.txid),
            evicted_with: out.and_then(|(_, r)| r.evicted_with),
        };
        Some((out.map_or(u64::MAX, |(number, _)| number), version))
    }

    /// What is remembered of `txid`, preferring a record that knows its fee.
    fn facts(&self, txid: &Txid) -> Option<VersionFacts> {
        let numbers = |edges: &'_ Edges| edges.get(txid).cloned().unwrap_or_default();
        let old = numbers(&self.as_old);
        let new = numbers(&self.as_new);
        let mut sides = old
            .iter()
            .rev()
            .filter_map(|&n| self.get(n).map(|r| r.old))
            .chain(new.iter().rev().filter_map(|&n| self.get(n).map(|r| r.new)));
        let first = sides.next()?;
        if first.fee.is_some() {
            return Some(first);
        }
        Some(sides.find(|s| s.fee.is_some()).unwrap_or(first))
    }
}

/// Remove edge `number`, the oldest of `txid`, from an index.
fn forget(edges: &mut Edges, txid: &Txid, number: u64) {
    let Some(list) = edges.get_mut(txid) else {
        return;
    };
    list.retain(|n| *n != number);
    if list.is_empty() {
        edges.remove(txid);
    }
}

#[cfg(test)]
#[path = "replacements_tests.rs"]
mod tests;
