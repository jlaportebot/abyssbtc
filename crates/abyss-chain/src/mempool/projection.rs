//! Projected blocks: Bitcoin Core style ancestor-package selection.
//!
//! Every transaction is scored by the feerate of itself plus its not yet
//! included ancestors. The best package that fits the remaining block weight
//! is taken whole; the packages of its descendants then shrink and are
//! re-queued (lazy deletion by version stamp). Cost is roughly
//! `O((n + e) log n)` instead of re-scoring the pool per pick.
//!
//! Transactions with no in-pool relatives ("isolated", the large majority)
//! never change score, so they sit in one pre-sorted array instead of the
//! heap, and only the linked remainder is stored as a compact graph of
//! cache-line sized nodes: on the PS4 selection is bound by memory latency.

use super::MempoolConfig;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// Like Core, stop filling a block after this many consecutive misfits (Core
/// uses 1000; 200 keeps projection cheap on slow CPUs) ...
const MAX_CONSECUTIVE_FAILURES: u32 = 200;
/// ... once fewer than this many weight units remain.
const NEARLY_FULL_WEIGHT: u64 = 4000;
/// `Node::version` value of an included transaction.
const DONE: u32 = u32::MAX;
/// Marks ids that are not linked nodes.
const NOT_LINKED: u32 = u32::MAX;

struct IsolatedTx {
    idx: u32,
    vsize: u32,
    weight: u32,
    fee: u64,
}

struct LinkedTx {
    idx: u32,
    vsize: u32,
    weight: u32,
    fee: u64,
}

/// The pool as ids `0..len()` (slab positions; holes allowed). Callers say
/// up front which transactions are isolated (no parents and no children).
#[derive(Default)]
pub(crate) struct PoolGraph {
    len: usize,
    isolated: Vec<IsolatedTx>,
    linked: Vec<LinkedTx>,
    /// Id -> position in `linked`, or `NOT_LINKED`.
    linked_pos: Vec<u32>,
    parent_off: Vec<u32>,
    /// Parent ids until `finish`, then linked positions.
    parent_edges: Vec<u32>,
    child_off: Vec<u32>,
    child_edges: Vec<u32>,
}

impl PoolGraph {
    pub(crate) fn with_capacity(n: usize) -> Self {
        let mut g = Self {
            linked_pos: Vec::with_capacity(n),
            ..Self::default()
        };
        g.isolated.reserve(n);
        g.parent_off.push(0);
        g
    }

    /// Next id: a transaction with no in-pool parents or children.
    pub(crate) fn push_isolated(&mut self, fee: u64, vsize: u32, weight: u32) {
        let idx = self.next_id();
        self.isolated.push(IsolatedTx {
            idx,
            vsize: vsize.max(1),
            weight,
            fee,
        });
        self.linked_pos.push(NOT_LINKED);
    }

    /// Next id: a transaction related to others. `parents` are ids.
    pub(crate) fn push_linked(
        &mut self,
        fee: u64,
        vsize: u32,
        weight: u32,
        parents: impl IntoIterator<Item = u32>,
    ) {
        let idx = self.next_id();
        self.linked_pos.push(offset(self.linked.len()));
        self.linked.push(LinkedTx {
            idx,
            vsize: vsize.max(1),
            weight,
            fee,
        });
        self.parent_edges.extend(parents);
        self.parent_off.push(offset(self.parent_edges.len()));
    }

    /// Next id: an unused slab slot.
    pub(crate) fn push_hole(&mut self) {
        self.next_id();
        self.linked_pos.push(NOT_LINKED);
    }

    fn next_id(&mut self) -> u32 {
        self.len += 1;
        offset(self.len - 1)
    }

    /// Resolve parent ids to linked positions and build child adjacency.
    pub(crate) fn finish(&mut self) {
        self.resolve_parents();
        let n = self.linked.len();
        let mut counts = vec![0u32; n + 1];
        for &p in &self.parent_edges {
            counts[p as usize + 1] += 1;
        }
        for i in 0..n {
            counts[i + 1] += counts[i];
        }
        let mut cursor = counts.clone();
        let mut edges = vec![0u32; self.parent_edges.len()];
        for child in 0..n {
            for &p in self.parents(child as u32) {
                edges[cursor[p as usize] as usize] = child as u32;
                cursor[p as usize] += 1;
            }
        }
        self.child_off = counts;
        self.child_edges = edges;
    }

    /// Map parent ids to linked positions, dropping edges to non-linked ids.
    fn resolve_parents(&mut self) {
        let mut write = 0;
        let mut start = 0;
        for i in 1..self.parent_off.len() {
            let end = self.parent_off[i] as usize;
            for read in start..end {
                let pos = self.linked_pos[self.parent_edges[read] as usize];
                if pos != NOT_LINKED {
                    self.parent_edges[write] = pos;
                    write += 1;
                }
            }
            start = end;
            self.parent_off[i] = offset(write);
        }
        self.parent_edges.truncate(write);
    }

    fn parents(&self, v: u32) -> &[u32] {
        let (a, b) = (self.parent_off[v as usize], self.parent_off[v as usize + 1]);
        &self.parent_edges[a as usize..b as usize]
    }
}

fn offset(len: usize) -> u32 {
    u32::try_from(len).expect("mempool graph exceeds u32 index space")
}

/// A transaction chosen for a block, with the package rate it was chosen at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pick {
    /// Id given when the graph was built.
    pub(crate) idx: u32,
    /// The transaction's own vsize and fee (so summaries need no lookups).
    pub(crate) vsize: u32,
    pub(crate) fee: u64,
    pub(crate) pkg_fee: u64,
    pub(crate) pkg_vsize: u64,
}

/// Queue entry. `rate` holds the bits of `fee / vsize` as an `f64` (monotonic
/// for positive floats). Two different exact fractions share a key only when
/// they differ by less than one part in 2^52, which needs a package fee above
/// ~4.5e9 sat per vB of package size: not reachable with real fees.
#[derive(Clone, Copy)]
struct Cand {
    rate: u64,
    /// `u32::MAX - id`: equal rates go to the lower id.
    tie: u32,
    /// Linked position, or `linked.len() + k` for parked isolated entry `k`.
    node: u32,
    version: u32,
}

impl Cand {
    fn new(fee: u64, vsize: u64, idx: u32, node: u32, version: u32) -> Self {
        Self {
            rate: (fee as f64 / vsize as f64).to_bits(),
            tie: u32::MAX - idx,
            node,
            version,
        }
    }
}

impl PartialEq for Cand {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Cand {}
impl PartialOrd for Cand {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Cand {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rate.cmp(&other.rate).then(self.tie.cmp(&other.tie))
    }
}

/// An isolated transaction queued by rate.
#[derive(Clone, Copy)]
struct Static {
    cand: Cand,
    fee: u64,
    vsize: u32,
    weight: u32,
}

impl Static {
    fn pick(&self) -> Pick {
        Pick {
            idx: u32::MAX - self.cand.tie,
            vsize: self.vsize,
            fee: self.fee,
            pkg_fee: self.fee,
            pkg_vsize: u64::from(self.vsize),
        }
    }
}

/// One linked transaction: 64 bytes, so each visit costs one cache line.
#[repr(C, align(64))]
struct Node {
    anc_fee: u64,
    anc_vsize: u64,
    anc_weight: u64,
    own_fee: u64,
    own_vsize: u32,
    own_weight: u32,
    /// Bumped when the package score changes; `DONE` once included.
    version: u32,
    /// Walk marker (visited this DFS).
    stamp: u32,
    /// Marker for "already queued for re-scoring this round".
    touched: u32,
    idx: u32,
    parent_start: u32,
    child_start: u32,
}

/// Outcome of trying to place the best queued entry.
enum Take {
    /// Placed; the value is the weight added.
    Fit(u64),
    /// Did not fit the room left in the block.
    Misfit,
    /// Entry was out of date.
    Stale,
    /// Nothing left in the queue.
    Exhausted,
}

struct Selector<'a> {
    g: &'a PoolGraph,
    /// One node per linked transaction plus a sentinel carrying the end offsets.
    nodes: Vec<Node>,
    walk: u32,
    touch_round: u32,
    stack: Vec<u32>,
    touched: Vec<u32>,
    /// Isolated transactions sorted ascending (best last).
    statics: Vec<Static>,
    /// Isolated transactions that missed a block; queued in the heap by position.
    parked: Vec<Static>,
    heap: BinaryHeap<Cand>,
    remaining: usize,
}

impl<'a> Selector<'a> {
    fn new(g: &'a PoolGraph) -> Self {
        let mut s = Self {
            g,
            nodes: Self::build_nodes(g),
            walk: 0,
            touch_round: 0,
            stack: Vec::new(),
            touched: Vec::new(),
            statics: Vec::new(),
            parked: Vec::new(),
            heap: BinaryHeap::new(),
            remaining: g.linked.len() + g.isolated.len(),
        };
        s.init_ancestor_totals();
        s.queue_all();
        s
    }

    fn build_nodes(g: &PoolGraph) -> Vec<Node> {
        let mut nodes: Vec<Node> = g
            .linked
            .iter()
            .enumerate()
            .map(|(i, t)| Node {
                anc_fee: t.fee,
                anc_vsize: u64::from(t.vsize),
                anc_weight: u64::from(t.weight),
                own_fee: t.fee,
                own_vsize: t.vsize,
                own_weight: t.weight,
                version: 0,
                stamp: 0,
                touched: 0,
                idx: t.idx,
                parent_start: g.parent_off[i],
                child_start: g.child_off[i],
            })
            .collect();
        nodes.push(Node {
            anc_fee: 0,
            anc_vsize: 0,
            anc_weight: 0,
            own_fee: 0,
            own_vsize: 0,
            own_weight: 0,
            version: 0,
            stamp: 0,
            touched: 0,
            idx: 0,
            parent_start: *g.parent_off.last().unwrap_or(&0),
            child_start: *g.child_off.last().unwrap_or(&0),
        });
        nodes
    }

    fn parents(&self, v: u32) -> &[u32] {
        let (a, b) = (
            self.nodes[v as usize].parent_start,
            self.nodes[v as usize + 1].parent_start,
        );
        &self.g.parent_edges[a as usize..b as usize]
    }

    fn linked_count(&self) -> u32 {
        offset(self.g.linked.len())
    }

    fn init_ancestor_totals(&mut self) {
        let mut pkg = Vec::new();
        for v in 0..self.linked_count() {
            if self.parents(v).is_empty() {
                continue;
            }
            self.collect_package(v, &mut pkg);
            let (mut fee, mut vsize, mut weight) = (0u64, 0u64, 0u64);
            for &p in &pkg {
                let n = &self.nodes[p as usize];
                fee += n.own_fee;
                vsize += u64::from(n.own_vsize);
                weight += u64::from(n.own_weight);
            }
            let n = &mut self.nodes[v as usize];
            (n.anc_fee, n.anc_vsize, n.anc_weight) = (fee, vsize, weight);
        }
    }

    fn queue_all(&mut self) {
        let linked: Vec<Cand> = (0..self.linked_count()).map(|v| self.cand(v)).collect();
        self.heap = BinaryHeap::from(linked);
        self.statics = Self::sorted_statics(&self.g.isolated);
    }

    /// Isolated transactions ascending by `(rate, tie)`. Sorting 16-byte keys
    /// and gathering once beats sorting the 40-byte records directly.
    fn sorted_statics(isolated: &[IsolatedTx]) -> Vec<Static> {
        let mut keys: Vec<(u64, u32, u32)> = isolated
            .iter()
            .enumerate()
            .map(|(pos, t)| {
                let cand = Cand::new(t.fee, u64::from(t.vsize), t.idx, NOT_LINKED, 0);
                (cand.rate, cand.tie, offset(pos))
            })
            .collect();
        keys.sort_unstable();
        keys.iter()
            .map(|&(rate, tie, pos)| {
                let t = &isolated[pos as usize];
                let cand = Cand {
                    rate,
                    tie,
                    node: NOT_LINKED,
                    version: 0,
                };
                Static {
                    cand,
                    fee: t.fee,
                    vsize: t.vsize,
                    weight: t.weight,
                }
            })
            .collect()
    }

    fn cand(&self, v: u32) -> Cand {
        let n = &self.nodes[v as usize];
        Cand::new(n.anc_fee, n.anc_vsize, n.idx, v, n.version)
    }

    /// `root` and its not yet included ancestors, into `out`.
    fn collect_package(&mut self, root: u32, out: &mut Vec<u32>) {
        out.clear();
        self.walk += 1;
        let mut stack = std::mem::take(&mut self.stack);
        self.nodes[root as usize].stamp = self.walk;
        stack.push(root);
        while let Some(v) = stack.pop() {
            out.push(v);
            let (a, b) = (
                self.nodes[v as usize].parent_start,
                self.nodes[v as usize + 1].parent_start,
            );
            for &p in &self.g.parent_edges[a as usize..b as usize] {
                let n = &mut self.nodes[p as usize];
                if n.version != DONE && n.stamp != self.walk {
                    n.stamp = self.walk;
                    stack.push(p);
                }
            }
        }
        self.stack = stack;
    }

    /// True when the best queued entry is an isolated one in `statics`.
    fn static_is_next(&self) -> bool {
        match (self.statics.last(), self.heap.peek()) {
            (Some(s), Some(h)) => s.cand > *h,
            (Some(_), None) => true,
            _ => false,
        }
    }

    /// Fill one block up to `limit` weight; returns its picks.
    fn build_block(&mut self, limit: u64) -> Vec<Pick> {
        let mut picks = Vec::new();
        if limit == u64::MAX {
            self.drain_unlimited(&mut picks);
            return picks;
        }
        let mut deferred = Vec::new();
        let mut pkg = Vec::new();
        let (mut weight, mut failures) = (0u64, 0u32);
        loop {
            let room = limit - weight;
            let outcome = if self.static_is_next() {
                self.take_static(room, &mut picks, &mut deferred)
            } else {
                self.take_queued(room, &mut pkg, &mut picks, &mut deferred)
            };
            match outcome {
                Take::Exhausted => break,
                Take::Stale => {}
                Take::Fit(w) => {
                    weight += w;
                    failures = 0;
                }
                Take::Misfit => {
                    failures += 1;
                    if failures > MAX_CONSECUTIVE_FAILURES && limit - weight < NEARLY_FULL_WEIGHT {
                        break;
                    }
                }
            }
        }
        self.requeue(deferred);
        picks
    }

    fn take_static(&mut self, room: u64, picks: &mut Vec<Pick>, deferred: &mut Vec<Cand>) -> Take {
        let Some(s) = self.statics.pop() else {
            return Take::Exhausted;
        };
        if u64::from(s.weight) > room {
            deferred.push(self.park(s));
            return Take::Misfit;
        }
        self.remaining -= 1;
        picks.push(s.pick());
        Take::Fit(u64::from(s.weight))
    }

    /// Queue a skipped isolated entry in the heap via a parking slot.
    fn park(&mut self, s: Static) -> Cand {
        let slot = self.linked_count() + offset(self.parked.len());
        self.parked.push(s);
        Cand {
            node: slot,
            ..s.cand
        }
    }

    fn take_queued(
        &mut self,
        room: u64,
        pkg: &mut Vec<u32>,
        picks: &mut Vec<Pick>,
        deferred: &mut Vec<Cand>,
    ) -> Take {
        let Some(c) = self.heap.pop() else {
            return Take::Exhausted;
        };
        if c.node >= self.linked_count() {
            return self.take_parked(c, room, picks, deferred);
        }
        let n = &self.nodes[c.node as usize];
        if n.version != c.version {
            return Take::Stale;
        }
        let package_weight = n.anc_weight;
        if package_weight > room {
            deferred.push(c);
            return Take::Misfit;
        }
        self.collect_package(c.node, pkg);
        self.include(pkg, c.node, picks);
        Take::Fit(package_weight)
    }

    fn take_parked(
        &mut self,
        c: Cand,
        room: u64,
        picks: &mut Vec<Pick>,
        deferred: &mut Vec<Cand>,
    ) -> Take {
        let s = self.parked[(c.node - self.linked_count()) as usize];
        if u64::from(s.weight) > room {
            deferred.push(c);
            return Take::Misfit;
        }
        self.remaining -= 1;
        picks.push(s.pick());
        Take::Fit(u64::from(s.weight))
    }

    fn requeue(&mut self, deferred: Vec<Cand>) {
        let linked = self.linked_count();
        for c in deferred {
            if c.node >= linked || self.nodes[c.node as usize].version == c.version {
                self.heap.push(c);
            }
        }
    }

    /// Final block: no weight limit, so isolated transactions (independent of
    /// everything else) need no ordering; only linked packages are processed in order.
    fn drain_unlimited(&mut self, picks: &mut Vec<Pick>) {
        let mut pkg = Vec::new();
        let linked = self.linked_count();
        while let Some(c) = self.heap.pop() {
            if c.node >= linked {
                picks.push(self.parked[(c.node - linked) as usize].pick());
                self.remaining -= 1;
            } else if self.nodes[c.node as usize].version == c.version {
                self.collect_package(c.node, &mut pkg);
                self.include(&pkg, c.node, picks);
            }
        }
        self.remaining -= self.statics.len();
        picks.extend(self.statics.drain(..).map(|s| s.pick()));
    }

    fn include(&mut self, pkg: &[u32], root: u32, picks: &mut Vec<Pick>) {
        let (pkg_fee, pkg_vsize) = {
            let r = &self.nodes[root as usize];
            (r.anc_fee, r.anc_vsize)
        };
        for &v in pkg {
            let n = &mut self.nodes[v as usize];
            n.version = DONE;
            picks.push(Pick {
                idx: n.idx,
                vsize: n.own_vsize,
                fee: n.own_fee,
                pkg_fee,
                pkg_vsize,
            });
        }
        self.remaining -= pkg.len();
        self.touch_round += 1;
        self.touched.clear();
        for &a in pkg {
            self.subtract_from_descendants(a);
        }
        for i in 0..self.touched.len() {
            let d = self.touched[i];
            self.nodes[d as usize].version += 1;
            let cand = self.cand(d);
            self.heap.push(cand);
        }
    }

    /// Remove `a`'s own contribution from every not yet included descendant.
    fn subtract_from_descendants(&mut self, a: u32) {
        let (fee, vsize, weight) = {
            let n = &self.nodes[a as usize];
            (n.own_fee, u64::from(n.own_vsize), u64::from(n.own_weight))
        };
        self.walk += 1;
        let mut stack = std::mem::take(&mut self.stack);
        self.nodes[a as usize].stamp = self.walk;
        stack.push(a);
        while let Some(v) = stack.pop() {
            let (lo, hi) = (
                self.nodes[v as usize].child_start,
                self.nodes[v as usize + 1].child_start,
            );
            for &c in &self.g.child_edges[lo as usize..hi as usize] {
                let n = &mut self.nodes[c as usize];
                if n.stamp == self.walk {
                    continue;
                }
                n.stamp = self.walk;
                stack.push(c);
                if n.version == DONE {
                    continue;
                }
                n.anc_fee -= fee;
                n.anc_vsize -= vsize;
                n.anc_weight -= weight;
                if n.touched != self.touch_round {
                    n.touched = self.touch_round;
                    self.touched.push(c);
                }
            }
        }
        self.stack = stack;
    }
}

/// Select up to `cfg.max_projected_blocks` blocks; the last takes the rest.
pub(crate) fn select_blocks(g: &PoolGraph, cfg: &MempoolConfig) -> Vec<Vec<Pick>> {
    let mut selector = Selector::new(g);
    let limit = u64::from(
        cfg.max_block_weight
            .saturating_sub(cfg.coinbase_reserved_weight),
    );
    let max_blocks = cfg.max_projected_blocks.max(1);
    let mut blocks = Vec::new();
    for b in 0..max_blocks {
        if selector.remaining == 0 {
            break;
        }
        let is_last = b + 1 == max_blocks;
        let picks = selector.build_block(if is_last { u64::MAX } else { limit });
        if !picks.is_empty() {
            blocks.push(picks);
        }
    }
    blocks
}
