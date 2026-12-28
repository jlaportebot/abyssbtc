//! The unconfirmed relatives of one transaction, walked in the slab on request.

use super::model::MempoolModel;
use abyss_core::Txid;
use rustc_hash::{FxHashMap, FxHashSet};

/// Most ancestors, and most descendants, one walk collects. Core's own limits are far lower.
pub const MAX_RELATIVES: usize = 500;

/// A transaction in the pool, as much as a package view needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    /// Transaction id.
    pub txid: Txid,
    /// Fee in satoshis.
    pub fee: u64,
    /// Virtual size.
    pub vsize: u32,
}

/// A transaction with its unconfirmed ancestors and descendants, each group listing parents
/// before their children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// The transaction asked about.
    pub own: Member,
    /// Every in-pool ancestor, each once.
    pub ancestors: Vec<Member>,
    /// Every in-pool descendant, each once.
    pub descendants: Vec<Member>,
}

impl MempoolModel {
    /// The package around `txid`; `None` when the pool does not hold it.
    #[must_use]
    pub fn package(&self, txid: &Txid) -> Option<Package> {
        let start = self.index_of(txid)?;
        let ancestors = self.collect(start, |idx| &self.hot()[idx as usize].parents);
        let descendants =
            self.collect(start, |idx| self.slot(idx).map_or(&[][..], |s| &s.children));
        Some(Package {
            own: self.member(start)?,
            ancestors: self.members(&self.parents_first(&ancestors)),
            descendants: self.members(&self.parents_first(&descendants)),
        })
    }

    /// Everything reachable from `start` over `next`, without `start`, breadth first.
    fn collect<'a>(&'a self, start: u32, next: impl Fn(u32) -> &'a [u32]) -> Vec<u32> {
        let mut seen: FxHashSet<u32> = std::iter::once(start).collect();
        let mut found: Vec<u32> = Vec::new();
        let mut at = start;
        let mut cursor = 0;
        loop {
            for &other in next(at) {
                if found.len() < MAX_RELATIVES && seen.insert(other) {
                    found.push(other);
                }
            }
            let Some(&following) = found.get(cursor) else {
                return found;
            };
            at = following;
            cursor += 1;
        }
    }

    /// `set` reordered so that every parent within it comes before its children.
    fn parents_first(&self, set: &[u32]) -> Vec<u32> {
        let mut waiting: FxHashMap<u32, usize> = set.iter().map(|&idx| (idx, 0)).collect();
        for &idx in set {
            let parents = self.hot()[idx as usize].parents.iter();
            let inside = parents.filter(|p| waiting.contains_key(p)).count();
            waiting.insert(idx, inside);
        }
        let mut order: Vec<u32> = set.iter().copied().filter(|i| waiting[i] == 0).collect();
        let mut cursor = 0;
        while let Some(&idx) = order.get(cursor) {
            cursor += 1;
            for child in self.slot(idx).map_or(&[][..], |s| &s.children) {
                let Some(left) = waiting.get_mut(child) else {
                    continue;
                };
                *left = left.saturating_sub(1);
                if *left == 0 {
                    order.push(*child);
                }
            }
        }
        order
    }

    fn member(&self, idx: u32) -> Option<Member> {
        let entry = &self.slot(idx)?.entry;
        Some(Member {
            txid: entry.txid,
            fee: entry.fee,
            vsize: entry.vsize,
        })
    }

    fn members(&self, indexes: &[u32]) -> Vec<Member> {
        indexes.iter().filter_map(|&i| self.member(i)).collect()
    }
}
