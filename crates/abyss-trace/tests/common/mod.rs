//! A synthetic chain behind a fake `TraceSource`, plus helpers to collect a trace.
#![allow(dead_code)]

use abyss_core::api::{
    GraphEdge, GraphFragment, GraphNode, NodeFlag, NodeKind, Outspend, SpentState, TraceProgress,
    TxDetail, TxInput, TxOutput, TxStatus,
};
use abyss_core::script::ScriptType;
use abyss_core::{BlockHash, ExplorerError, Txid, Wtxid};
use abyss_trace::{TraceEvent, TraceSource};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::Receiver;

const CHAIN_HEIGHT: u32 = 800_000;

/// One output to create.
#[derive(Clone)]
pub struct Out {
    pub value: u64,
    pub address: Option<String>,
    pub script_type: ScriptType,
}

/// A p2wpkh output paying `address`.
pub fn out(value: u64, address: &str) -> Out {
    Out {
        value,
        address: Some(address.to_owned()),
        script_type: ScriptType::P2wpkh,
    }
}

impl Out {
    pub fn kind(mut self, script_type: ScriptType) -> Self {
        self.script_type = script_type;
        self
    }
}

/// Builds transactions and the outspend map that goes with them.
#[derive(Default)]
pub struct Chain {
    txs: HashMap<Txid, TxDetail>,
    spends: HashMap<Txid, Vec<Outspend>>,
    counter: u64,
}

impl Chain {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_txid(&mut self) -> Txid {
        self.counter += 1;
        let mixed = self.counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        Txid::from_str(&format!("{mixed:016x}{:048x}", self.counter)).expect("64 hex chars")
    }

    fn make_outputs(outs: &[Out]) -> Vec<TxOutput> {
        outs.iter()
            .enumerate()
            .map(|(n, o)| TxOutput {
                n: n as u32,
                value: o.value,
                address: o.address.clone(),
                script_type: o.script_type,
                script_hex: None,
                spent: SpentState::Unspent,
                spent_height: None,
                spent_by: None,
            })
            .collect()
    }

    fn register(&mut self, txid: Txid, inputs: Vec<TxInput>, outs: &[Out], coinbase: bool) {
        let value_in = inputs.iter().filter_map(|i| i.value).sum::<u64>();
        let value_out = outs.iter().map(|o| o.value).sum::<u64>();
        let hex = txid.to_string();
        let detail = TxDetail {
            txid,
            wtxid: Wtxid::from_str(&hex).expect("64 hex chars"),
            version: 2,
            locktime: 0,
            size: 200,
            vsize: 150,
            weight: 600,
            fee: (!coinbase).then(|| value_in.saturating_sub(value_out)),
            fee_rate: None,
            value_in,
            value_out,
            coinbase,
            rbf: false,
            status: TxStatus::confirmed(
                CHAIN_HEIGHT,
                BlockHash::from_str(&"0".repeat(64)).expect("hash"),
                1,
            ),
            inputs,
            outputs: Self::make_outputs(outs),
            mined_twice_at: None,
            mempool: None,
        };
        self.spends.insert(
            txid,
            vec![
                Outspend {
                    spent: false,
                    height: None,
                    txid: None,
                    vin: None,
                    unspendable: false,
                };
                outs.len()
            ],
        );
        self.txs.insert(txid, detail);
    }

    /// A coinbase paying `outs`.
    pub fn coinbase(&mut self, outs: &[Out]) -> Txid {
        let txid = self.next_txid();
        let input = TxInput {
            txid: None,
            vout: None,
            value: None,
            address: None,
            script_type: ScriptType::Unknown,
            sequence: 0xffff_ffff,
            is_coinbase: true,
            coinbase_hex: Some("03".into()),
            witness_items: 0,
        };
        self.register(txid, vec![input], outs, true);
        txid
    }

    /// Spend registered outputs `(txid, vout)` plus `external` inputs from outside the chain.
    pub fn spend_with(&mut self, prevouts: &[(Txid, u32)], external: &[Out], outs: &[Out]) -> Txid {
        let txid = self.next_txid();
        let mut inputs: Vec<TxInput> = Vec::new();
        for (vin, &(prev, vout)) in prevouts.iter().enumerate() {
            let source = self.txs[&prev].outputs[vout as usize].clone();
            inputs.push(input_of(
                prev,
                vout,
                &source.value,
                source.address,
                source.script_type,
            ));
            self.mark_spent(prev, vout, txid, vin as u32);
        }
        for ext in external {
            let phantom = self.next_txid();
            inputs.push(input_of(
                phantom,
                0,
                &ext.value,
                ext.address.clone(),
                ext.script_type,
            ));
        }
        self.register(txid, inputs, outs, false);
        txid
    }

    /// Spend registered outputs only.
    pub fn spend(&mut self, prevouts: &[(Txid, u32)], outs: &[Out]) -> Txid {
        self.spend_with(prevouts, &[], outs)
    }

    fn mark_spent(&mut self, prev: Txid, vout: u32, by: Txid, vin: u32) {
        self.spends.get_mut(&prev).expect("registered")[vout as usize] = Outspend {
            spent: true,
            height: Some(CHAIN_HEIGHT + 1),
            txid: Some(by),
            vin: Some(vin),
            unspendable: false,
        };
    }

    /// Freeze into a source.
    pub fn source(self) -> FakeSource {
        FakeSource {
            txs: self.txs,
            spends: self.spends,
            failing: HashSet::new(),
            delay: Duration::ZERO,
            tx_calls: AtomicUsize::new(0),
            outspend_calls: AtomicUsize::new(0),
        }
    }
}

fn input_of(
    txid: Txid,
    vout: u32,
    value: &u64,
    address: Option<String>,
    script_type: ScriptType,
) -> TxInput {
    TxInput {
        txid: Some(txid),
        vout: Some(vout),
        value: Some(*value),
        address,
        script_type,
        sequence: 0xffff_fffd,
        is_coinbase: false,
        coinbase_hex: None,
        witness_items: 1,
    }
}

/// The fake `TraceSource`.
pub struct FakeSource {
    txs: HashMap<Txid, TxDetail>,
    spends: HashMap<Txid, Vec<Outspend>>,
    failing: HashSet<Txid>,
    delay: Duration,
    tx_calls: AtomicUsize,
    outspend_calls: AtomicUsize,
}

impl FakeSource {
    /// Make `tx()` of this txid fail with an upstream error.
    pub fn fail_on(mut self, txid: Txid) -> Self {
        self.failing.insert(txid);
        self
    }

    /// Every call takes this long (use with paused tokio time).
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn tx_calls(&self) -> usize {
        self.tx_calls.load(Ordering::SeqCst)
    }

    pub fn outspend_calls(&self) -> usize {
        self.outspend_calls.load(Ordering::SeqCst)
    }

    async fn pause(&self) {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
    }
}

impl TraceSource for FakeSource {
    async fn tx(&self, txid: Txid) -> Result<Arc<TxDetail>, ExplorerError> {
        self.tx_calls.fetch_add(1, Ordering::SeqCst);
        self.pause().await;
        if self.failing.contains(&txid) {
            return Err(ExplorerError::Upstream("injected failure".into()));
        }
        self.txs
            .get(&txid)
            .map(|tx| Arc::new(tx.clone()))
            .ok_or_else(|| ExplorerError::NotFound(txid.to_string()))
    }

    async fn outspends(&self, txid: Txid) -> Result<Arc<[Outspend]>, ExplorerError> {
        self.outspend_calls.fetch_add(1, Ordering::SeqCst);
        self.pause().await;
        self.spends
            .get(&txid)
            .map(|spends| Arc::from(spends.as_slice()))
            .ok_or_else(|| ExplorerError::NotFound(txid.to_string()))
    }
}

/// A whole trace, merged the way a client would.
pub struct Collected {
    pub fragments: Vec<GraphFragment>,
    pub nodes: BTreeMap<u32, GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub progress: Vec<TraceProgress>,
    pub events: usize,
    pub done: bool,
}

/// Drain the stream to its end.
pub async fn collect(mut rx: Receiver<TraceEvent>) -> Collected {
    let mut all = Collected {
        fragments: Vec::new(),
        nodes: BTreeMap::new(),
        edges: Vec::new(),
        progress: Vec::new(),
        events: 0,
        done: false,
    };
    while let Some(event) = rx.recv().await {
        all.events += 1;
        match event {
            TraceEvent::Graph(fragment) => {
                for node in &fragment.nodes {
                    all.nodes.insert(node.id, node.clone());
                }
                all.edges.extend(fragment.edges.iter().cloned());
                all.fragments.push(fragment);
            }
            TraceEvent::Progress(progress) => all.progress.push(progress),
            TraceEvent::Done => all.done = true,
        }
    }
    all
}

impl Collected {
    /// The tx node of `txid`.
    pub fn tx(&self, txid: Txid) -> &GraphNode {
        self.find_tx(txid).expect("tx node present")
    }

    pub fn find_tx(&self, txid: Txid) -> Option<&GraphNode> {
        self.nodes.values().find(|n| n.txid == Some(txid))
    }

    pub fn utxos(&self) -> Vec<&GraphNode> {
        self.nodes
            .values()
            .filter(|n| n.kind == NodeKind::Utxo)
            .collect()
    }

    pub fn has_flag(&self, txid: Txid, flag: NodeFlag) -> bool {
        self.tx(txid).flags.contains(&flag)
    }

    /// Edge from tx `from` with output index `vout`.
    pub fn edge(&self, from: Txid, vout: u32) -> &GraphEdge {
        let source = self.tx(from).id;
        self.edges
            .iter()
            .find(|e| e.source == source && e.vout == vout)
            .expect("edge present")
    }
}
