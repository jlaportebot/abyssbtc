//! End-of-walk passes: clusters, peel chains and taint.

use crate::graph::{Graph, Origin};
use abyss_core::api::{GraphEdge, NodeFlag, NodeKind};
use rustc_hash::FxHashMap;

/// A peel chain needs at least this many consecutive peeling transactions.
const MIN_PEEL_CHAIN: u32 = 3;
/// A peeling transaction has exactly this many outputs.
const PEEL_OUTPUTS: usize = 2;

/// Run every end-of-walk pass; changed nodes are marked dirty.
pub(crate) fn finalize(graph: &mut Graph) {
    for (id, cluster) in compute_clusters(graph).into_iter().enumerate() {
        graph.set_cluster(id as u32, cluster);
    }
    let adjacency = Adjacency::build(&graph.edges, graph.nodes.len());
    let order = adjacency.topological_order(&graph.edges);
    for id in peel_nodes(graph, &order) {
        graph.add_flag(id, NodeFlag::Peel);
    }
    let forward = forward_taint(graph, &adjacency, &order);
    let backward = backward_taint(graph, &adjacency, &order);
    for (id, (fwd, bwd)) in forward.into_iter().zip(backward).enumerate() {
        graph.set_taint(id as u32, fwd.or(bwd));
    }
}

/// Union-find over interned address strings, with path halving.
struct Interner<'a> {
    ids: FxHashMap<&'a str, u32>,
    parent: Vec<u32>,
}

impl<'a> Interner<'a> {
    fn id(&mut self, address: &'a str) -> u32 {
        let next = self.parent.len() as u32;
        let id = *self.ids.entry(address).or_insert(next);
        if id == next {
            self.parent.push(next);
        }
        id
    }

    fn find(&mut self, mut item: u32) -> u32 {
        while self.parent[item as usize] != item {
            let grandparent = self.parent[self.parent[item as usize] as usize];
            self.parent[item as usize] = grandparent;
            item = grandparent;
        }
        item
    }

    fn union(&mut self, a: u32, b: u32) {
        let (root_a, root_b) = (self.find(a), self.find(b));
        self.parent[root_b as usize] = root_a;
    }
}

/// Common-input ownership over fetched non-coinjoin transactions, plus change addresses.
/// Cluster ids are dense, assigned in node-id order.
fn compute_clusters(graph: &Graph) -> Vec<Option<u32>> {
    let mut interner = Interner {
        ids: FxHashMap::default(),
        parent: Vec::new(),
    };
    let anchors: Vec<Option<u32>> = graph
        .nodes
        .iter()
        .map(|data| {
            let detail = data.detail.as_ref()?;
            if data.has_flag(NodeFlag::Coinjoin) {
                return None;
            }
            let mut inputs = detail.inputs.iter().filter_map(|i| i.address.as_deref());
            let anchor = interner.id(inputs.next()?);
            for address in inputs {
                let other = interner.id(address);
                interner.union(anchor, other);
            }
            let change = data
                .change_vout
                .and_then(|n| detail.outputs.iter().find(|o| o.n == n));
            if let Some(address) = change.and_then(|o| o.address.as_deref()) {
                let other = interner.id(address);
                interner.union(anchor, other);
            }
            Some(anchor)
        })
        .collect();
    let mut dense: FxHashMap<u32, u32> = FxHashMap::default();
    anchors
        .into_iter()
        .map(|anchor| {
            let root = interner.find(anchor?);
            let next = dense.len() as u32;
            Some(*dense.entry(root).or_insert(next))
        })
        .collect()
}

/// Edge indices grouped by source and by target node.
struct Adjacency {
    out_start: Vec<u32>,
    out_edges: Vec<u32>,
    in_degree: Vec<u32>,
}

impl Adjacency {
    fn build(edges: &[GraphEdge], n: usize) -> Self {
        let (out_start, out_edges) = group_by(n, edges.iter().map(|e| e.source));
        let mut in_degree = vec![0u32; n];
        for edge in edges {
            in_degree[edge.target as usize] += 1;
        }
        Self {
            out_start,
            out_edges,
            in_degree,
        }
    }

    /// Indices of edges leaving `node`.
    fn out_of(&self, node: u32) -> &[u32] {
        let (from, to) = (
            self.out_start[node as usize],
            self.out_start[node as usize + 1],
        );
        &self.out_edges[from as usize..to as usize]
    }

    /// Kahn's algorithm; nodes on a cycle (impossible for real chains) are left out.
    fn topological_order(&self, edges: &[GraphEdge]) -> Vec<u32> {
        let mut remaining = self.in_degree.clone();
        let mut order: Vec<u32> = (0..remaining.len() as u32)
            .filter(|&v| remaining[v as usize] == 0)
            .collect();
        let mut head = 0;
        while head < order.len() {
            let node = order[head];
            head += 1;
            for &edge in self.out_of(node) {
                let target = edges[edge as usize].target;
                remaining[target as usize] -= 1;
                if remaining[target as usize] == 0 {
                    order.push(target);
                }
            }
        }
        order
    }
}

/// Group edge indices by key: returns (offsets of length n + 1, edge indices).
fn group_by(n: usize, keys: impl Iterator<Item = u32> + Clone) -> (Vec<u32>, Vec<u32>) {
    let mut start = vec![0u32; n + 1];
    for key in keys.clone() {
        start[key as usize + 1] += 1;
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut grouped = vec![0u32; start[n] as usize];
    for (edge, key) in keys.enumerate() {
        grouped[fill[key as usize] as usize] = edge as u32;
        fill[key as usize] += 1;
    }
    (start, grouped)
}

fn is_peeling(graph: &Graph, id: usize) -> bool {
    let data = &graph.nodes[id];
    data.node.kind == NodeKind::Tx
        && data.change_vout.is_some()
        && data
            .detail
            .as_ref()
            .is_some_and(|d| d.outputs.len() == PEEL_OUTPUTS)
}

/// Transactions on a chain of at least [`MIN_PEEL_CHAIN`] peeling txs, each spending the
/// previous one's change output.
fn peel_nodes(graph: &Graph, order: &[u32]) -> Vec<u32> {
    let n = graph.nodes.len();
    let mut next: Vec<Option<u32>> = vec![None; n];
    for edge in &graph.edges {
        let source = edge.source as usize;
        let links = is_peeling(graph, source)
            && graph.nodes[source].change_vout == Some(edge.vout)
            && is_peeling(graph, edge.target as usize);
        if links {
            next[source] = Some(edge.target);
        }
    }
    let mut len_in = vec![1u32; n];
    let mut len_out = vec![1u32; n];
    for &id in order {
        if let Some(to) = next[id as usize] {
            len_in[to as usize] = len_in[to as usize].max(len_in[id as usize] + 1);
        }
    }
    for &id in order.iter().rev() {
        if let Some(to) = next[id as usize] {
            len_out[id as usize] = len_out[id as usize].max(len_out[to as usize] + 1);
        }
    }
    (0..n)
        .filter(|&i| is_peeling(graph, i) && len_in[i] + len_out[i] > MIN_PEEL_CHAIN)
        .map(|i| i as u32)
        .collect()
}

/// Tainted fraction of a forward-reached tx's input value, from the flow already seen.
fn tainted_share(graph: &Graph, id: u32, inflow: f64) -> Option<f64> {
    let value_in = graph.nodes[id as usize].detail.as_ref()?.value_in;
    (value_in > 0).then(|| (inflow / value_in as f64).min(1.0))
}

/// Forward haircut taint: root 1.0, tx = tainted share of its input value, utxo = its tx's.
fn forward_taint(graph: &Graph, adj: &Adjacency, order: &[u32]) -> Vec<Option<f64>> {
    let mut taint: Vec<Option<f64>> = vec![None; graph.nodes.len()];
    let mut inflow = vec![0.0f64; graph.nodes.len()];
    for &id in order {
        let data = &graph.nodes[id as usize];
        let own = match (data.origin, data.node.kind) {
            (Origin::Root, _) => Some(1.0),
            (Origin::Forward, NodeKind::Tx) => tainted_share(graph, id, inflow[id as usize]),
            _ => taint[id as usize],
        };
        taint[id as usize] = own;
        let Some(share) = own else {
            continue;
        };
        for &edge_index in adj.out_of(id) {
            let edge = &graph.edges[edge_index as usize];
            let target = &graph.nodes[edge.target as usize];
            if target.origin != Origin::Forward {
                continue;
            }
            match target.node.kind {
                NodeKind::Utxo => taint[edge.target as usize] = Some(share),
                _ => inflow[edge.target as usize] += edge.value as f64 * share,
            }
        }
    }
    taint
}

/// Backward taint: root 1.0, node = sum over out-edges of (edge value / target value_in) x
/// target taint.
fn backward_taint(graph: &Graph, adj: &Adjacency, order: &[u32]) -> Vec<Option<f64>> {
    let mut taint: Vec<Option<f64>> = vec![None; graph.nodes.len()];
    for &id in order.iter().rev() {
        taint[id as usize] = match graph.nodes[id as usize].origin {
            Origin::Root => Some(1.0),
            Origin::Backward => backward_share(graph, adj, &taint, id),
            Origin::Forward => None,
        };
    }
    taint
}

fn backward_share(graph: &Graph, adj: &Adjacency, taint: &[Option<f64>], id: u32) -> Option<f64> {
    let mut total: Option<f64> = None;
    for &edge_index in adj.out_of(id) {
        let edge = &graph.edges[edge_index as usize];
        let target = &graph.nodes[edge.target as usize];
        let value_in = target.detail.as_ref().map_or(0, |d| d.value_in);
        let target_taint = taint[edge.target as usize];
        if target.origin == Origin::Forward || value_in == 0 {
            continue;
        }
        if let Some(target_taint) = target_taint {
            let part = edge.value as f64 / value_in as f64 * target_taint;
            total = Some(total.unwrap_or(0.0) + part);
        }
    }
    total.map(|sum| sum.min(1.0))
}
