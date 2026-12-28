//! Transactions the reconcile pass dropped, remembered for a while so that the replacement can
//! still be named. The node's list can lose a replaced transaction before its replacement has
//! been fetched here, or before the block that mines the replacement is connected.

use super::replacements::VersionFacts;
use abyss_core::hash::{OutPoint, Txid};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::collections::VecDeque;

/// Most dropped transactions remembered.
pub(super) const MAX_DEPARTED: usize = 5_000;

type Key = (Txid, u32);

fn key(op: &OutPoint) -> Key {
    (op.txid, op.vout)
}

/// One dropped transaction.
pub(super) struct Gone {
    pub(super) facts: VersionFacts,
    pub(super) spends: SmallVec<[OutPoint; 2]>,
    pub(super) n_outputs: u32,
}

/// The dropped transactions, oldest forgotten first.
#[derive(Default)]
pub(super) struct Departed {
    by_txid: FxHashMap<Txid, Gone>,
    by_spend: FxHashMap<Key, Txid>,
    order: VecDeque<Txid>,
}

impl Departed {
    pub(super) fn is_empty(&self) -> bool {
        self.by_txid.is_empty()
    }

    pub(super) fn remember(&mut self, gone: Gone) {
        let txid = gone.facts.txid;
        for op in &gone.spends {
            self.by_spend.insert(key(op), txid);
        }
        self.by_txid.insert(txid, gone);
        self.order.push_back(txid);
        while self.order.len() > MAX_DEPARTED {
            if let Some(oldest) = self.order.pop_front() {
                self.take(&oldest);
            }
        }
    }

    /// Forget `txid` (it is back, or it was mined), returning what was held.
    pub(super) fn take(&mut self, txid: &Txid) -> Option<Gone> {
        let gone = self.by_txid.remove(txid)?;
        for op in &gone.spends {
            if self.by_spend.get(&key(op)) == Some(txid) {
                self.by_spend.remove(&key(op));
            }
        }
        Some(gone)
    }

    /// The dropped transaction that spent `op`.
    pub(super) fn spender(&self, op: &OutPoint) -> Option<Txid> {
        self.by_spend.get(&key(op)).copied()
    }

    /// Rough heap footprint in bytes (maps, order queue and spilled spend vectors).
    pub(crate) fn estimated_bytes(&self) -> usize {
        use std::mem::size_of;
        let by_txid = self.by_txid.capacity() * (size_of::<(Txid, Gone)>() + 1);
        let by_spend = self.by_spend.capacity() * (size_of::<(Key, Txid)>() + 1);
        let order = self.order.capacity() * size_of::<Txid>();
        let spilled: usize = self
            .by_txid
            .values()
            .filter(|g| g.spends.spilled())
            .map(|g| g.spends.capacity() * size_of::<OutPoint>())
            .sum();
        by_txid + by_spend + order + spilled
    }
}
