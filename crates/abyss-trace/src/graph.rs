//! The graph under construction: nodes, deduplicated edges, and the dirty set that drives
//! streaming. Expansion of a fetched transaction into neighbours lives here too.

use crate::heuristics::{detect_change, is_coinjoin, is_exchange_like};
use abyss_core::api::{
    EdgeKind, GraphEdge, GraphFragment, GraphNode, NodeFlag, NodeKind, Outspend, TxDetail, TxOutput,
};
use abyss_core::script::ScriptType;
use abyss_core::Txid;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

/// Characters of the txid shown in a tx node label.
const LABEL_TXID_CHARS: usize = 8;

/// How a node was first reached; decides which way it may expand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Root,
    Forward,
    Backward,
}

/// What the root expands towards.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reach {
    pub forward: bool,
    pub backward: bool,
}

/// A graph node plus the private state the wire type has no room for.
pub(crate) struct NodeData {
    pub node: GraphNode,
    pub depth: u32,
    pub origin: Origin,
    /// Set once the transaction was fetched.
    pub detail: Option<Arc<TxDetail>>,
    pub change_vout: Option<u32>,
    dirty: bool,
}

impl NodeData {
    pub fn has_flag(&self, flag: NodeFlag) -> bool {
        self.node.flags.contains(&flag)
    }
}

/// Limits the graph enforces on itself.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GraphLimits {
    /// `0` = unlimited depth.
    pub max_depth: u32,
    /// `0` = unlimited nodes.
    pub max_nodes: usize,
    pub min_value: u64,
}

pub(crate) struct Graph {
    pub nodes: Vec<NodeData>,
    pub edges: Vec<GraphEdge>,
    limits: GraphLimits,
    tx_index: FxHashMap<Txid, u32>,
    edge_keys: FxHashSet<(Txid, u32)>,
    dirty_ids: Vec<u32>,
    sent_edges: usize,
    /// New expandable tx nodes, drained by the walker into the next level.
    pub discovered: Vec<u32>,
    pub frontier: u32,
    pub errors: u32,
    /// The node limit left something out; never reset.
    pub truncated: bool,
}

impl Graph {
    pub fn new(root: &Arc<TxDetail>, limits: GraphLimits) -> Self {
        let capacity = if limits.max_nodes == 0 {
            1024
        } else {
            limits.max_nodes.min(1 << 14)
        };
        let mut graph = Self {
            nodes: Vec::with_capacity(capacity),
            edges: Vec::with_capacity(capacity * 2),
            limits,
            tx_index: FxHashMap::with_capacity_and_hasher(capacity, Default::default()),
            edge_keys: FxHashSet::with_capacity_and_hasher(capacity * 2, Default::default()),
            dirty_ids: Vec::with_capacity(capacity),
            sent_edges: 0,
            discovered: Vec::new(),
            frontier: 0,
            errors: 0,
            truncated: false,
        };
        graph.insert_tx(root.txid, 0, Origin::Root, root.status.height);
        graph.add_flag(0, NodeFlag::Source);
        graph
    }

    /// No room for another node.
    pub fn is_full(&self) -> bool {
        self.limits.max_nodes != 0 && self.nodes.len() >= self.limits.max_nodes
    }

    /// Items waiting to be sent.
    pub fn pending_items(&self) -> usize {
        self.dirty_ids.len() + self.edges.len() - self.sent_edges
    }

    /// Everything changed since the last call, as one fragment.
    pub fn take_fragment(&mut self) -> GraphFragment {
        let nodes = self
            .dirty_ids
            .drain(..)
            .map(|id| {
                let data = &mut self.nodes[id as usize];
                data.dirty = false;
                data.node.clone()
            })
            .collect();
        let edges = self.edges[self.sent_edges..].to_vec();
        self.sent_edges = self.edges.len();
        GraphFragment { nodes, edges }
    }

    /// Like [`Graph::take_fragment`] but at most `max_nodes` nodes (edges ride the first one).
    pub fn take_fragments(&mut self, max_nodes: usize) -> Vec<GraphFragment> {
        let mut first = self.take_fragment();
        let mut out = Vec::new();
        while first.nodes.len() > max_nodes {
            let rest = first.nodes.split_off(max_nodes);
            out.push(GraphFragment {
                nodes: std::mem::replace(&mut first.nodes, rest),
                edges: std::mem::take(&mut first.edges),
            });
        }
        if !first.nodes.is_empty() || !first.edges.is_empty() {
            out.push(first);
        }
        out
    }

    pub fn mark_dirty(&mut self, id: u32) {
        let data = &mut self.nodes[id as usize];
        if !data.dirty {
            data.dirty = true;
            self.dirty_ids.push(id);
        }
    }

    pub fn add_flag(&mut self, id: u32, flag: NodeFlag) {
        if self.nodes[id as usize].has_flag(flag) {
            return;
        }
        self.nodes[id as usize].node.flags.push(flag);
        self.mark_dirty(id);
    }

    fn remove_flag(&mut self, id: u32, flag: NodeFlag) {
        let flags = &mut self.nodes[id as usize].node.flags;
        let Some(at) = flags.iter().position(|&f| f == flag) else {
            return;
        };
        flags.remove(at);
        self.mark_dirty(id);
    }

    pub fn set_cluster(&mut self, id: u32, cluster: Option<u32>) {
        if self.nodes[id as usize].node.cluster != cluster {
            self.nodes[id as usize].node.cluster = cluster;
            self.mark_dirty(id);
        }
    }

    pub fn set_taint(&mut self, id: u32, taint: Option<f64>) {
        if self.nodes[id as usize].node.taint != taint {
            self.nodes[id as usize].node.taint = taint;
            self.mark_dirty(id);
        }
    }

    fn insert_tx(&mut self, txid: Txid, depth: u32, origin: Origin, height: Option<u32>) -> u32 {
        let id = self.nodes.len() as u32;
        let node = GraphNode {
            id,
            kind: NodeKind::Tx,
            label: tx_label(&txid),
            txid: Some(txid),
            address: None,
            value: None,
            height,
            flags: vec![NodeFlag::Frontier],
            cluster: None,
            taint: None,
        };
        self.push_node(node, depth, origin);
        self.tx_index.insert(txid, id);
        self.frontier += 1;
        if self.limits.max_depth == 0 || depth < self.limits.max_depth {
            self.discovered.push(id);
        }
        id
    }

    fn push_node(&mut self, node: GraphNode, depth: u32, origin: Origin) {
        let id = node.id;
        self.nodes.push(NodeData {
            node,
            depth,
            origin,
            detail: None,
            change_vout: None,
            dirty: true,
        });
        self.dirty_ids.push(id);
    }

    /// Existing node for `txid`, or a new one if there is room.
    fn tx_node(
        &mut self,
        txid: Txid,
        depth: u32,
        origin: Origin,
        height: Option<u32>,
    ) -> Option<u32> {
        if let Some(&id) = self.tx_index.get(&txid) {
            return Some(id);
        }
        self.has_room()
            .then(|| self.insert_tx(txid, depth, origin, height))
    }

    /// Whether a new node may be added; a refusal marks the graph as truncated.
    fn has_room(&mut self) -> bool {
        let room = !self.is_full();
        self.truncated |= !room;
        room
    }

    fn utxo_node(&mut self, output: &TxOutput, is_change: bool, depth: u32) -> Option<u32> {
        if !self.has_room() {
            return None;
        }
        let id = self.nodes.len() as u32;
        let label = output
            .address
            .clone()
            .unwrap_or_else(|| script_type_name(output.script_type).to_owned());
        let flags = if is_change {
            vec![NodeFlag::Change]
        } else {
            Vec::new()
        };
        let node = GraphNode {
            id,
            kind: NodeKind::Utxo,
            label,
            txid: None,
            address: output.address.clone(),
            value: Some(output.value),
            height: None,
            flags,
            cluster: None,
            taint: None,
        };
        self.push_node(node, depth, Origin::Forward);
        Some(id)
    }

    /// Record a fetched transaction on its node and clear its `frontier` mark.
    pub fn apply_fetched(&mut self, id: u32, detail: &Arc<TxDetail>) {
        let change = detect_change(detail);
        let data = &mut self.nodes[id as usize];
        data.node.value = Some(detail.value_out);
        data.node.height = detail.status.height.or(data.node.height);
        data.change_vout = change;
        data.detail = Some(Arc::clone(detail));
        self.mark_dirty(id);
        self.remove_flag(id, NodeFlag::Frontier);
        self.frontier = self.frontier.saturating_sub(1);
        if detail.coinbase {
            self.add_flag(id, NodeFlag::Coinbase);
        }
        if is_coinjoin(detail) {
            self.add_flag(id, NodeFlag::Coinjoin);
        }
        if is_exchange_like(detail) {
            self.add_flag(id, NodeFlag::ExchangeLike);
        }
    }

    /// Whether the walk must not follow this node's flows (the root is always followed).
    pub fn is_stop_node(&self, id: u32) -> bool {
        let data = &self.nodes[id as usize];
        data.origin != Origin::Root
            && (data.has_flag(NodeFlag::Coinjoin) || data.has_flag(NodeFlag::ExchangeLike))
    }

    /// Which directions node `id` expands in.
    pub fn reach(&self, id: u32, root_reach: Reach) -> Reach {
        match self.nodes[id as usize].origin {
            Origin::Root => root_reach,
            Origin::Forward => Reach {
                forward: true,
                backward: false,
            },
            Origin::Backward => Reach {
                forward: false,
                backward: true,
            },
        }
    }

    /// Follow spent and unspent outputs of expanded node `id`.
    pub fn expand_forward(&mut self, id: u32, spends: &[Outspend]) {
        let Some(detail) = self.nodes[id as usize].detail.clone() else {
            return;
        };
        let change = self.nodes[id as usize].change_vout;
        let depth = self.nodes[id as usize].depth.saturating_add(1);
        for output in &detail.outputs {
            if output.value < self.limits.min_value || output.script_type == ScriptType::OpReturn {
                continue;
            }
            if self.edge_keys.contains(&(detail.txid, output.n)) {
                continue;
            }
            let spend = spends.get(output.n as usize);
            let is_change = change == Some(output.n);
            self.follow_output(id, depth, &detail, output, spend, is_change);
        }
    }

    fn follow_output(
        &mut self,
        id: u32,
        depth: u32,
        detail: &TxDetail,
        output: &TxOutput,
        spend: Option<&Outspend>,
        is_change: bool,
    ) {
        let target = match spend {
            Some(Outspend {
                spent: true,
                txid: Some(spender),
                height,
                ..
            }) => self.tx_node(*spender, depth, Origin::Forward, *height),
            Some(Outspend { spent: false, .. }) => self.utxo_node(output, is_change, depth),
            _ => return,
        };
        let Some(target) = target else {
            return;
        };
        self.edge_keys.insert((detail.txid, output.n));
        self.edges.push(GraphEdge {
            source: id,
            target,
            value: output.value,
            kind: EdgeKind::Output,
            vout: output.n,
            address: output.address.clone(),
            change: is_change,
        });
    }

    /// Follow the non-coinbase inputs of expanded node `id`.
    pub fn expand_backward(&mut self, id: u32) {
        let Some(detail) = self.nodes[id as usize].detail.clone() else {
            return;
        };
        let depth = self.nodes[id as usize].depth.saturating_add(1);
        for input in &detail.inputs {
            let (Some(prev), Some(vout), Some(value)) = (input.txid, input.vout, input.value)
            else {
                continue;
            };
            if input.is_coinbase || value < self.limits.min_value {
                continue;
            }
            if self.edge_keys.contains(&(prev, vout)) {
                continue;
            }
            let Some(source) = self.tx_node(prev, depth, Origin::Backward, None) else {
                continue;
            };
            self.edge_keys.insert((prev, vout));
            self.edges.push(GraphEdge {
                source,
                target: id,
                value,
                kind: EdgeKind::Input,
                vout,
                address: input.address.clone(),
                change: false,
            });
        }
    }
}

fn tx_label(txid: &Txid) -> String {
    let mut label = txid.to_string();
    label.truncate(LABEL_TXID_CHARS);
    label.push('…');
    label
}

/// The snake_case wire name of a script type.
pub(crate) fn script_type_name(script_type: ScriptType) -> &'static str {
    match script_type {
        ScriptType::P2pk => "p2pk",
        ScriptType::P2pkh => "p2pkh",
        ScriptType::P2sh => "p2sh",
        ScriptType::P2wpkh => "p2wpkh",
        ScriptType::P2wsh => "p2wsh",
        ScriptType::P2tr => "p2tr",
        ScriptType::P2a => "p2a",
        ScriptType::OpReturn => "op_return",
        ScriptType::Multisig => "multisig",
        ScriptType::Unknown => "unknown",
    }
}
