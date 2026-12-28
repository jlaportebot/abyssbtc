//! Mempool storage: a slab of entries plus the indexes the explorer needs.

use super::aggregates::Aggregates;
use super::departed::{Departed, Gone};
use super::replacements::VersionFacts;
use super::views::{self, MempoolSnapshot};
use super::MempoolConfig;
use abyss_core::hash::{OutPoint, ScriptHash, Txid};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::collections::{BTreeMap, HashSet};
use std::hash::BuildHasher;
use std::sync::Arc;

/// Key of the outpoint → spender index (`OutPoint` ordering is not relied upon).
type SpendKey = (Txid, u32);

/// The part of a script hash kept per output. A collision only adds a transaction to look at.
#[must_use]
pub fn script_tag(sh: &ScriptHash) -> u64 {
    let [a, b, c, d, e, f, g, h, ..] = sh.0;
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}

fn spend_key(op: &OutPoint) -> SpendKey {
    (op.txid, op.vout)
}

/// One unconfirmed transaction as reported by Core / relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MempoolEntry {
    /// Transaction id.
    pub txid: Txid,
    /// Absolute fee in satoshis.
    pub fee: u64,
    /// Virtual size in vbytes.
    pub vsize: u32,
    /// Weight units.
    pub weight: u32,
    /// First-seen unix time.
    pub time: u32,
    /// Sum of output values in satoshis.
    pub value_out: u64,
    /// In-mempool parents. Input is ignored: the model derives this from
    /// `spends` and keeps it current as parents arrive or leave.
    pub parents: SmallVec<[Txid; 2]>,
    /// Outpoints this transaction spends.
    pub spends: SmallVec<[OutPoint; 2]>,
    /// Distinct scripts touched (spent prevouts and outputs).
    pub scripts: SmallVec<[ScriptHash; 4]>,
    /// [`script_tag`] of each output, by vout: who receives what another transaction may spend.
    pub outputs: Box<[u64]>,
    /// Signals BIP125 replaceability.
    pub rbf: bool,
}

impl MempoolEntry {
    /// Own fee rate in sat/vB (unrounded).
    #[cfg(test)]
    #[must_use]
    pub fn fee_rate(&self) -> f64 {
        self.fee as f64 / f64::from(self.vsize.max(1))
    }
}

/// What [`MempoolModel::touching`] found.
#[derive(Debug, Default)]
pub struct Touching {
    /// The pool transactions, each once.
    pub txids: Vec<Txid>,
    /// The unspent outputs asked about that the pool spends.
    pub spent: Vec<OutPoint>,
}

/// A transaction another one pushed out of the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evicted {
    /// What is remembered of it.
    pub facts: VersionFacts,
    /// Set when it did not conflict itself but spent an output of this evicted parent.
    pub evicted_with: Option<Txid>,
    /// The contested outpoint: whoever spends it is the replacement.
    pub via: OutPoint,
}

/// Result of [`MempoolModel::insert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertOutcome {
    /// Stored; `evicted` lists replaced transactions (conflicts and their descendants).
    Inserted {
        /// Transactions removed because they conflicted with the new entry, parents first.
        evicted: Vec<Evicted>,
    },
    /// The txid was already present; nothing changed.
    AlreadyPresent,
}

/// Result of [`MempoolModel::remove_confirmed`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemovedSummary {
    /// Pool transactions that were in the block.
    pub confirmed: Vec<Txid>,
    /// Pool transactions removed because the block spent their inputs
    /// differently (plus their descendants).
    pub conflicted: Vec<Evicted>,
}

/// Result of [`MempoolModel::reconcile`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileDiff {
    /// Entries we held that Core no longer has (dropped).
    pub removed: Vec<Txid>,
    /// Txids Core has that we do not (caller should fetch them).
    pub missing: Vec<Txid>,
}

/// Compact per-slot data the snapshot pass scans sequentially.
#[derive(Clone)]
pub(super) struct Hot {
    pub(super) fee: u64,
    pub(super) time: u32,
    pub(super) vsize: u32,
    pub(super) weight: u32,
    pub(super) bucket: u8,
    pub(super) live: bool,
    /// Number of in-pool children.
    pub(super) n_children: u32,
    /// Slab indexes of in-pool parents.
    pub(super) parents: SmallVec<[u32; 2]>,
}

impl Hot {
    fn vacant() -> Self {
        Self {
            fee: 0,
            time: 0,
            vsize: 1,
            weight: 0,
            bucket: 0,
            live: false,
            n_children: 0,
            parents: SmallVec::new(),
        }
    }
}

pub(super) struct Slot {
    pub(super) entry: MempoolEntry,
    pub(super) children: SmallVec<[u32; 2]>,
    /// Insertion sequence number (see [`MempoolModel::generation`]).
    pub(super) seq: u64,
}

/// The mempool model. Owned by a single writer; see the module docs.
pub struct MempoolModel {
    cfg: MempoolConfig,
    slots: Vec<Option<Slot>>,
    hot: Vec<Hot>,
    free: Vec<u32>,
    by_txid: FxHashMap<Txid, u32>,
    spenders: BTreeMap<SpendKey, u32>,
    departed: Departed,
    by_script: FxHashMap<ScriptHash, SmallVec<[u32; 2]>>,
    agg: Aggregates,
    /// Number of insertions so far; stamps each slot.
    generation: u64,
    dirty: bool,
    /// The node's fee floor, sat per 1000 vB.
    fee_floor: u64,
    cached: Option<Arc<MempoolSnapshot>>,
}

/// The fee floor until the node has told its own: 0.1 sat/vB, Bitcoin Core's default since v30.
const DEFAULT_RELAY_FLOOR_SAT_KVB: u64 = 100;
const SAT_KVB_PER_SAT_VB: f64 = 1_000.0;

impl MempoolModel {
    /// Empty model.
    #[must_use]
    pub fn new(cfg: MempoolConfig) -> Self {
        Self {
            agg: Aggregates::new(cfg.recent_limit),
            cfg,
            slots: Vec::new(),
            hot: Vec::new(),
            free: Vec::new(),
            by_txid: FxHashMap::default(),
            spenders: BTreeMap::new(),
            departed: Departed::default(),
            by_script: FxHashMap::default(),
            generation: 0,
            dirty: true,
            fee_floor: DEFAULT_RELAY_FLOOR_SAT_KVB,
            cached: None,
        }
    }

    /// Set the node's fee floor, sat per 1000 vB; the next snapshot reports it.
    pub fn set_fee_floor(&mut self, sat_per_kvb: u64) {
        if self.fee_floor != sat_per_kvb {
            self.fee_floor = sat_per_kvb;
            self.dirty = true;
        }
    }

    /// The node's fee floor, sat/vB.
    pub(super) fn fee_floor(&self) -> f64 {
        self.fee_floor as f64 / SAT_KVB_PER_SAT_VB
    }

    /// Load many entries at once (any order; parents may follow children). Returns each entry
    /// that pushed others out, with them.
    pub fn bootstrap(
        &mut self,
        entries: impl IntoIterator<Item = MempoolEntry>,
    ) -> Vec<(VersionFacts, Vec<Evicted>)> {
        let entries = entries.into_iter();
        let hint = entries.size_hint().0;
        self.slots.reserve(hint);
        self.hot.reserve(hint);
        self.by_txid.reserve(hint);
        let mut replaced = Vec::new();
        for entry in entries {
            let new = facts_of(&entry);
            match self.insert(entry) {
                InsertOutcome::Inserted { evicted } if !evicted.is_empty() => {
                    replaced.push((new, evicted));
                }
                _ => {}
            }
        }
        replaced
    }

    /// Number of transactions held.
    #[cfg(test)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_txid.len()
    }

    /// True when the pool changed since the last [`Self::snapshot`].
    #[cfg(test)]
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Entry for `txid`.
    #[must_use]
    pub fn get(&self, txid: &Txid) -> Option<&MempoolEntry> {
        let idx = *self.by_txid.get(txid)?;
        self.slot(idx).map(|s| &s.entry)
    }

    /// The pool transaction spending `op`, if any.
    #[must_use]
    pub fn spender_of(&self, op: &OutPoint) -> Option<Txid> {
        let idx = *self.spenders.get(&spend_key(op))?;
        self.slot(idx).map(|s| s.entry.txid)
    }

    /// Pool transactions touching `sh` (as spender or receiver).
    #[must_use]
    pub fn txids_for_script(&self, sh: &ScriptHash) -> SmallVec<[Txid; 4]> {
        let Some(list) = self.by_script.get(sh) else {
            return SmallVec::new();
        };
        list.iter()
            .filter_map(|&i| self.slot(i).map(|s| s.entry.txid))
            .collect()
    }

    /// Pool transactions that pay `sh` or spend what belongs to it: `unspent` outputs of the
    /// history, or outputs that pool transactions found this way pay to it, however long the
    /// chain.
    #[must_use]
    pub fn touching(&self, sh: &ScriptHash, unspent: impl Iterator<Item = OutPoint>) -> Touching {
        let tag = script_tag(sh);
        let mut found = Touching {
            txids: self.txids_for_script(sh).into_iter().collect(),
            spent: Vec::new(),
        };
        for outpoint in unspent {
            if let Some(spender) = self.spender_of(&outpoint) {
                found.txids.push(spender);
                found.spent.push(outpoint);
            }
        }
        self.follow_outputs(tag, &mut found.txids);
        found
    }

    /// Add the spenders of every output of `txids` that carries `tag`, and theirs in turn.
    fn follow_outputs(&self, tag: u64, txids: &mut Vec<Txid>) {
        let mut seen: FxHashSet<Txid> = FxHashSet::default();
        txids.retain(|txid| seen.insert(*txid));
        let mut next = 0;
        while let Some(&txid) = txids.get(next) {
            next += 1;
            let outputs = self.get(&txid).map_or(&[][..], |e| &e.outputs);
            for (vout, _) in (0u32..).zip(outputs).filter(|(_, t)| **t == tag) {
                let spender = self.spender_of(&OutPoint { txid, vout });
                txids.extend(spender.filter(|s| seen.insert(*s)));
            }
        }
    }

    /// Insert `entry`, evicting any pool transaction (and its descendants)
    /// that spends one of the same outpoints (RBF).
    pub fn insert(&mut self, entry: MempoolEntry) -> InsertOutcome {
        if self.by_txid.contains_key(&entry.txid) {
            return InsertOutcome::AlreadyPresent;
        }
        self.departed.take(&entry.txid);
        let mut evicted = self.evict_conflicts(&entry.spends);
        self.claim_departed(&entry.spends, &mut evicted);
        self.add(entry);
        InsertOutcome::Inserted { evicted }
    }

    /// Apply a connected block: drop its transactions, then every pool
    /// transaction spending an outpoint the block spent, with descendants.
    pub fn remove_confirmed(&mut self, block_txids: &[Txid], spent: &[OutPoint]) -> RemovedSummary {
        let mut summary = RemovedSummary::default();
        for txid in block_txids {
            self.departed.take(txid);
            let Some(&idx) = self.by_txid.get(txid) else {
                continue;
            };
            if self.remove_slot(idx).is_some() {
                summary.confirmed.push(*txid);
            }
        }
        summary.conflicted = self.evict_conflicts(spent);
        self.claim_departed(spent, &mut summary.conflicted);
        summary
    }

    /// Insertions so far. Take it *before* asking Core for its txid list and pass it to
    /// [`Self::reconcile`], so transactions that arrive during the call are not judged by the
    /// older snapshot.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Make the pool match Core's txid set as of generation `as_of`: drop entries Core lacks
    /// that were inserted at or before `as_of`, and report what we lack.
    pub fn reconcile<S: BuildHasher>(
        &mut self,
        core_txids: &HashSet<Txid, S>,
        as_of: u64,
    ) -> ReconcileDiff {
        let stale: Vec<u32> = self
            .by_txid
            .iter()
            .filter(|(txid, _)| !core_txids.contains(*txid))
            .filter(|(_, &idx)| self.slot(idx).is_some_and(|slot| slot.seq <= as_of))
            .map(|(_, &idx)| idx)
            .collect();
        for &idx in &stale {
            if let Some(slot) = self.slot(idx) {
                let gone = gone_of(&slot.entry);
                self.departed.remember(gone);
            }
        }
        let removed = stale
            .iter()
            .filter_map(|&idx| self.remove_slot(idx))
            .collect();
        let missing = core_txids
            .iter()
            .filter(|txid| !self.by_txid.contains_key(*txid))
            .copied()
            .collect();
        ReconcileDiff { removed, missing }
    }

    /// Recompute the derived views (or return the cached ones when clean).
    /// The caller rate-limits this to about once per two seconds.
    pub fn snapshot(&mut self, now: u32) -> Arc<MempoolSnapshot> {
        if !self.claim_changes() {
            if let Some(cached) = &self.cached {
                return Arc::clone(cached);
            }
        }
        let snap = Arc::new(self.build(now));
        self.cached = Some(Arc::clone(&snap));
        snap
    }

    /// The part of a snapshot that writes: true if the pool changed since the last claim, with
    /// the lazy counters brought up to date so that [`Self::build`] only reads.
    pub(crate) fn claim_changes(&mut self) -> bool {
        if !std::mem::replace(&mut self.dirty, false) {
            return false;
        }
        self.agg.refresh(&self.hot);
        self.cached = None;
        true
    }

    /// The derived views of the pool as [`Self::claim_changes`] left it.
    pub(crate) fn build(&self, now: u32) -> MempoolSnapshot {
        views::build_snapshot(self, now)
    }

    /// Call `visit` with the fee and vsize of every transaction held.
    pub fn for_each_tx(&self, mut visit: impl FnMut(u64, u32)) {
        for hot in self.hot.iter().filter(|h| h.live) {
            visit(hot.fee, hot.vsize);
        }
    }

    /// Rough heap footprint in bytes (slab, maps and indexes; excludes allocator slack).
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        const BTREE_NODE_OVERHEAD: usize = 16;
        let slab = self.slots.capacity() * std::mem::size_of::<Option<Slot>>()
            + self.hot.capacity() * std::mem::size_of::<Hot>();
        let by_txid = self.by_txid.capacity() * (std::mem::size_of::<(Txid, u32)>() + 1);
        let spenders =
            self.spenders.len() * (std::mem::size_of::<(SpendKey, u32)>() + BTREE_NODE_OVERHEAD);
        let by_script = self.by_script.capacity()
            * (std::mem::size_of::<(ScriptHash, SmallVec<[u32; 2]>)>() + 1);
        slab + by_txid + spenders + by_script + self.departed.estimated_bytes()
    }

    pub(super) fn slot(&self, idx: u32) -> Option<&Slot> {
        self.slots.get(idx as usize)?.as_ref()
    }

    pub(super) fn hot(&self) -> &[Hot] {
        &self.hot
    }

    pub(super) fn aggregates(&self) -> (&Aggregates, &[Hot]) {
        (&self.agg, &self.hot)
    }

    pub(super) fn index_of(&self, txid: &Txid) -> Option<u32> {
        self.by_txid.get(txid).copied()
    }

    pub(super) fn config(&self) -> &MempoolConfig {
        &self.cfg
    }

    fn slot_mut(&mut self, idx: u32) -> Option<&mut Slot> {
        self.slots.get_mut(idx as usize)?.as_mut()
    }

    fn evict_conflicts(&mut self, spends: &[OutPoint]) -> Vec<Evicted> {
        let mut roots: SmallVec<[(u32, OutPoint); 2]> = SmallVec::new();
        for op in spends {
            if let Some(&idx) = self.spenders.get(&spend_key(op)) {
                if !roots.iter().any(|&(root, _)| root == idx) {
                    roots.push((idx, *op));
                }
            }
        }
        if roots.is_empty() {
            return Vec::new();
        }
        let victims = self.with_descendants(&roots);
        // Described before the first removal, which unlinks parents from children.
        let evicted = victims
            .iter()
            .filter_map(|&(idx, parent, via)| {
                let facts = facts_of(&self.slot(idx)?.entry);
                let evicted_with = parent.and_then(|p| self.slot(p)).map(|s| s.entry.txid);
                Some(Evicted {
                    facts,
                    evicted_with,
                    via,
                })
            })
            .collect();
        for (idx, _, _) in victims {
            self.remove_slot(idx);
        }
        evicted
    }

    /// `roots` plus all transitive children, each once, parents before children: the slot, the
    /// parent it was reached through and its root's outpoint.
    fn with_descendants(&self, roots: &[(u32, OutPoint)]) -> Vec<(u32, Option<u32>, OutPoint)> {
        let mut seen: FxHashSet<u32> = roots.iter().map(|&(idx, _)| idx).collect();
        let mut order: Vec<(u32, Option<u32>, OutPoint)> =
            roots.iter().map(|&(idx, op)| (idx, None, op)).collect();
        let mut cursor = 0;
        while let Some(&(idx, _, via)) = order.get(cursor) {
            cursor += 1;
            let Some(slot) = self.slot(idx) else { continue };
            for &child in &slot.children {
                if seen.insert(child) {
                    order.push((child, Some(idx), via));
                }
            }
        }
        order
    }

    /// Add to `evicted` the dropped transactions that spent any of `spends`, and their dropped
    /// descendants.
    fn claim_departed(&mut self, spends: &[OutPoint], evicted: &mut Vec<Evicted>) {
        if self.departed.is_empty() {
            return;
        }
        for op in spends {
            let Some(root) = self.departed.spender(op) else {
                continue;
            };
            let mut queue = vec![(root, None)];
            while let Some((txid, parent)) = queue.pop() {
                let Some(gone) = self.departed.take(&txid) else {
                    continue;
                };
                for vout in 0..gone.n_outputs {
                    let child = self.departed.spender(&OutPoint { txid, vout });
                    queue.extend(child.map(|c| (c, Some(txid))));
                }
                evicted.push(Evicted {
                    facts: gone.facts,
                    evicted_with: parent,
                    via: *op,
                });
            }
        }
    }

    fn alloc_index(&mut self) -> u32 {
        if let Some(idx) = self.free.pop() {
            return idx;
        }
        self.slots.push(None);
        self.hot.push(Hot::vacant());
        u32::try_from(self.slots.len() - 1).expect("mempool slab exceeds u32 index space")
    }

    fn add(&mut self, mut entry: MempoolEntry) {
        let idx = self.alloc_index();
        dedupe(&mut entry.scripts);
        entry.parents = self.link_parents(idx, &entry.spends);
        let mut hot = Hot {
            fee: entry.fee,
            time: entry.time,
            vsize: entry.vsize.max(1),
            weight: entry.weight,
            bucket: views::bucket_index(entry.fee, entry.vsize) as u8,
            live: true,
            n_children: 0,
            parents: entry
                .parents
                .iter()
                .filter_map(|p| self.index_of(p))
                .collect(),
        };
        let children = self.adopt_children(idx, &entry);
        hot.n_children = u32::try_from(children.len()).unwrap_or(u32::MAX);
        for op in &entry.spends {
            self.spenders.insert(spend_key(op), idx);
        }
        for sh in &entry.scripts {
            self.by_script.entry(*sh).or_default().push(idx);
        }
        self.by_txid.insert(entry.txid, idx);
        self.agg.add(idx, &hot);
        self.hot[idx as usize] = hot;
        self.generation += 1;
        self.slots[idx as usize] = Some(Slot {
            entry,
            children,
            seq: self.generation,
        });
        self.dirty = true;
    }

    /// Distinct in-pool parents of a transaction spending `spends`; registers `idx` as their child.
    fn link_parents(&mut self, idx: u32, spends: &[OutPoint]) -> SmallVec<[Txid; 2]> {
        let mut parents: SmallVec<[Txid; 2]> = SmallVec::new();
        for op in spends {
            if parents.contains(&op.txid) {
                continue;
            }
            let Some(parent_idx) = self.index_of(&op.txid) else {
                continue;
            };
            parents.push(op.txid);
            if let Some(parent) = self.slot_mut(parent_idx) {
                parent.children.push(idx);
            }
            self.hot[parent_idx as usize].n_children += 1;
        }
        parents
    }

    /// Pool transactions that already spend outputs of `entry` (children that arrived first).
    fn adopt_children(&mut self, idx: u32, entry: &MempoolEntry) -> SmallVec<[u32; 2]> {
        let txid = entry.txid;
        let range = (txid, 0)..=(txid, u32::MAX);
        let mut children: SmallVec<[u32; 2]> = SmallVec::new();
        for (_, &child) in self.spenders.range(range) {
            if !children.contains(&child) {
                children.push(child);
            }
        }
        for &child in &children {
            if let Some(slot) = self.slot_mut(child) {
                slot.entry.parents.push(txid);
            }
            self.hot[child as usize].parents.push(idx);
        }
        children
    }

    /// Remove one entry (not its descendants) and unlink it everywhere.
    fn remove_slot(&mut self, idx: u32) -> Option<Txid> {
        let slot = self.slots.get_mut(idx as usize)?.take()?;
        let Slot {
            entry, children, ..
        } = slot;
        self.by_txid.remove(&entry.txid);
        for op in &entry.spends {
            if self.spenders.get(&spend_key(op)) == Some(&idx) {
                self.spenders.remove(&spend_key(op));
            }
        }
        self.unlink_scripts(idx, &entry.scripts);
        for parent in &entry.parents {
            let Some(parent_idx) = self.index_of(parent) else {
                continue;
            };
            if let Some(slot) = self.slot_mut(parent_idx) {
                slot.children.retain(|c| *c != idx);
            }
            let parent_hot = &mut self.hot[parent_idx as usize];
            parent_hot.n_children = parent_hot.n_children.saturating_sub(1);
        }
        for child in children {
            if let Some(slot) = self.slot_mut(child) {
                slot.entry.parents.retain(|p| *p != entry.txid);
            }
            self.hot[child as usize].parents.retain(|p| *p != idx);
        }
        self.agg.remove(idx, &self.hot[idx as usize]);
        self.hot[idx as usize] = Hot::vacant();
        self.free.push(idx);
        self.dirty = true;
        Some(entry.txid)
    }

    fn unlink_scripts(&mut self, idx: u32, scripts: &[ScriptHash]) {
        for sh in scripts {
            let Some(list) = self.by_script.get_mut(sh) else {
                continue;
            };
            list.retain(|i| *i != idx);
            if list.is_empty() {
                self.by_script.remove(sh);
            }
        }
    }
}

/// What the replacement record keeps of an entry.
pub(crate) fn facts_of(entry: &MempoolEntry) -> VersionFacts {
    VersionFacts {
        txid: entry.txid,
        fee: Some(entry.fee),
        vsize: entry.vsize,
        value_out: entry.value_out,
        first_seen: entry.time,
        signalled: entry.rbf,
    }
}

fn gone_of(entry: &MempoolEntry) -> Gone {
    Gone {
        facts: facts_of(entry),
        spends: entry.spends.clone(),
        n_outputs: u32::try_from(entry.outputs.len()).unwrap_or(u32::MAX),
    }
}

fn dedupe(scripts: &mut SmallVec<[ScriptHash; 4]>) {
    let mut kept: SmallVec<[ScriptHash; 4]> = SmallVec::new();
    for sh in scripts.iter() {
        if !kept.contains(sh) {
            kept.push(*sh);
        }
    }
    *scripts = kept;
}
