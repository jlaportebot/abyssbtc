//! The newest blocks' profiles in memory, so that the series and the coverage figure never walk
//! the store for a request.

use abyss_core::profile::{
    BlockProfile, BlockProfileCoverage, BlockProfileSeries, LargeTx, ScriptTotal,
};
use abyss_core::BlockHash;
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::mem::size_of;
use std::sync::Arc;

/// B-tree nodes are on average about two thirds full; round the overhead up to a factor of 2.
const BTREE_SLACK: usize = 2;

type Points = BTreeMap<u32, Arc<BlockProfile>>;

/// Profiles of the newest `window` blocks of the best chain, by height.
pub(crate) struct ProfileIndex {
    window: u32,
    inner: RwLock<Points>,
}

impl ProfileIndex {
    /// An empty index of `window` blocks; 0 keeps nothing.
    pub(crate) fn new(window: u32) -> Self {
        Self {
            window,
            inner: RwLock::new(BTreeMap::new()),
        }
    }

    /// The lowest height of the window when the chain's tip is at `tip`.
    pub(crate) fn first_height(&self, tip: u32) -> u32 {
        tip.saturating_sub(self.window.saturating_sub(1))
    }

    /// Keep `profile` if it is within the window below `tip`, and drop what left the window.
    pub(crate) fn note(&self, tip: u32, profile: BlockProfile) {
        let mut inner = self.inner.write();
        let newest = inner.last_key_value().map_or(tip, |(h, _)| tip.max(*h));
        let first = self.first_height(newest);
        if self.window == 0 || profile.height < first {
            return;
        }
        inner.insert(profile.height, Arc::new(profile));
        while inner.first_key_value().is_some_and(|(h, _)| *h < first) {
            inner.pop_first();
        }
    }

    /// Drop every entry above `fork_height` (a reorg detached those blocks).
    pub(crate) fn forget_above(&self, fork_height: u32) {
        self.inner
            .write()
            .retain(|&height, _| height <= fork_height);
    }

    /// The profile of block `hash` at `height`, if held.
    pub(crate) fn get(&self, height: u32, hash: &BlockHash) -> Option<Arc<BlockProfile>> {
        let inner = self.inner.read();
        inner.get(&height).filter(|p| p.hash == *hash).cloned()
    }

    /// True when a profile of some block is held at `height`.
    pub(crate) fn holds(&self, height: u32) -> bool {
        self.inner.read().contains_key(&height)
    }

    /// How many blocks of the window below `tip` have a profile.
    pub(crate) fn coverage(&self, tip: u32) -> BlockProfileCoverage {
        if self.window == 0 {
            return BlockProfileCoverage::default();
        }
        let from = self.first_height(tip);
        let known = self.inner.read().range(from..=tip).count();
        BlockProfileCoverage {
            from,
            to: tip,
            known: u32::try_from(known).unwrap_or(u32::MAX),
        }
    }

    /// Estimated heap bytes: the entries, their lists and the B-tree slack.
    pub(crate) fn estimated_bytes(&self) -> usize {
        let inner = self.inner.read();
        let entry = size_of::<(u32, Arc<BlockProfile>)>() * BTREE_SLACK;
        inner.values().map(|p| entry + heap_bytes(p)).sum()
    }

    /// The profiles held for `from..=to`, heights ascending.
    pub(crate) fn range(&self, from: u32, to: u32) -> Vec<Arc<BlockProfile>> {
        if from > to {
            return Vec::new();
        }
        let inner = self.inner.read();
        inner.range(from..=to).map(|(_, p)| Arc::clone(p)).collect()
    }

    /// The series for `from..=to`, heights ascending; missing heights leave gaps.
    pub(crate) fn series(&self, from: u32, to: u32) -> BlockProfileSeries {
        let points = self.range(from, to);
        BlockProfileSeries::of(points.iter().map(AsRef::as_ref))
    }
}

/// Bytes a profile owns, itself included.
fn heap_bytes(profile: &BlockProfile) -> usize {
    size_of::<BlockProfile>()
        + (profile.outputs.capacity() + profile.inputs.capacity()) * size_of::<ScriptTotal>()
        + profile.largest.capacity() * size_of::<LargeTx>()
}

#[cfg(test)]
#[path = "profile_index_tests.rs"]
mod tests;
