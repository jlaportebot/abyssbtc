//! The layered haircut walk, one direction at a time.

use super::fetch::{Fetcher, Lookup};
use super::tally::{Bucket, LabelBook, Tally};
use super::ExposureLabels;
use crate::heuristics::{is_coinjoin, is_exchange_like};
use crate::source::TraceSource;
use abyss_core::api::{TxDetail, TxInput, TxOutput};
use abyss_core::script::ScriptType;
use abyss_core::Txid;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Which way a walk goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// Towards where the money came from.
    In,
    /// Towards where the money went.
    Out,
}

/// Sats arriving at each transaction of one hop.
type Layer = BTreeMap<Txid, f64>;

/// The transaction being split.
#[derive(Clone, Copy)]
struct At {
    txid: Txid,
    hop: u32,
    mass: f64,
}

/// The state of one direction.
#[derive(Default)]
struct Trail {
    tally: Tally,
    /// `(hop, txid)` to the transaction that first sent it sats at that hop.
    parents: FxHashMap<(u32, Txid), Txid>,
    next: Layer,
}

impl Trail {
    /// The txids from a starting transaction to `at`, `at.hop` long.
    fn path(&self, at: At) -> Vec<Txid> {
        let mut path = vec![at.txid];
        let mut current = at.txid;
        for hop in (2..=at.hop).rev() {
            let Some(&parent) = self.parents.get(&(hop, current)) else {
                break;
            };
            path.push(parent);
            current = parent;
        }
        path.reverse();
        path
    }
}

/// What both directions share: the caches, the labels and whether a limit was hit.
pub(super) struct Walk<S, L> {
    pub fetcher: Fetcher<S>,
    pub book: LabelBook<L>,
    /// The node cap or the time budget left something unfollowed.
    pub cut: bool,
    address: String,
    depth: u32,
}

impl<S: TraceSource, L: ExposureLabels> Walk<S, L> {
    pub fn new(fetcher: Fetcher<S>, labels: Arc<L>, address: &str, depth: u8) -> Self {
        Self {
            fetcher,
            book: LabelBook::new(labels),
            cut: false,
            address: address.to_owned(),
            depth: u32::from(depth),
        }
    }

    /// Walk from the hop 1 `layer` until nothing is left to follow.
    pub async fn run(&mut self, way: Way, mut layer: Layer) -> Tally {
        let mut trail = Trail::default();
        let mut hop = 1;
        while !layer.is_empty() {
            if self.fetcher.expired() {
                self.cut = true;
                trail.tally.add(Bucket::Frontier, layer.values().sum());
                break;
            }
            self.prefetch(way, &layer).await;
            for (&txid, &mass) in &layer {
                self.split(way, At { txid, hop, mass }, &mut trail);
            }
            layer = std::mem::take(&mut trail.next);
            hop += 1;
        }
        trail.tally
    }

    async fn prefetch(&mut self, way: Way, layer: &Layer) {
        self.fetcher.prefetch_txs(layer.keys().copied()).await;
        if way == Way::In {
            return;
        }
        let spenders: Vec<Txid> = layer
            .keys()
            .copied()
            .filter(|&txid| self.needs_outspends(txid))
            .collect();
        self.fetcher.prefetch_outspends(spenders).await;
    }

    /// Whether splitting `txid` will have to know who spent one of its outputs.
    fn needs_outspends(&mut self, txid: Txid) -> bool {
        let Lookup::Found(tx) = self.fetcher.tx(txid) else {
            return false;
        };
        if barrier(Way::Out, tx).is_some() {
            return false;
        }
        tx.outputs.iter().any(|output| {
            let address = output.address.as_deref();
            output.value > 0
                && address != Some(self.address.as_str())
                && address.and_then(|a| self.book.lookup(a)).is_none()
        })
    }

    /// Distribute the sats that arrived at one transaction.
    fn split(&mut self, way: Way, at: At, trail: &mut Trail) {
        let tx = match self.fetcher.tx(at.txid) {
            Lookup::Found(tx) => Arc::clone(tx),
            Lookup::Failed => return trail.tally.add(Bucket::Errors, at.mass),
            Lookup::Skipped => {
                self.cut = true;
                return trail.tally.add(Bucket::Frontier, at.mass);
            }
        };
        if let Some(bucket) = barrier(way, &tx) {
            return trail.tally.add(bucket, at.mass);
        }
        match way {
            Way::In => self.split_inputs(at, &tx, trail),
            Way::Out => self.split_outputs(at, &tx, trail),
        }
    }

    fn split_inputs(&mut self, at: At, tx: &TxDetail, trail: &mut Trail) {
        let total: u64 = tx.inputs.iter().filter_map(|i| i.value).sum();
        for input in &tx.inputs {
            let value = input.value.unwrap_or(0);
            if value > 0 {
                let share = at.mass * (value as f64 / total as f64);
                self.route_input(at, input, share, trail);
            }
        }
    }

    fn route_input(&mut self, at: At, input: &TxInput, share: f64, trail: &mut Trail) {
        let address = input.address.as_deref();
        if address == Some(self.address.as_str()) {
            return trail.tally.add(Bucket::Own, share);
        }
        if input.is_coinbase {
            return trail.tally.add(Bucket::Coinbase, share);
        }
        if self.credit(at, address, share, trail) {
            return;
        }
        match input.txid {
            Some(previous) => self.follow(at, previous, share, trail),
            None => trail.tally.add(Bucket::Errors, share),
        }
    }

    fn split_outputs(&mut self, at: At, tx: &TxDetail, trail: &mut Trail) {
        let value_in = tx.value_in as f64;
        let fee = tx.value_in.saturating_sub(paid_out(tx));
        trail
            .tally
            .add(Bucket::Fees, at.mass * (fee as f64 / value_in));
        for output in tx.outputs.iter().filter(|o| o.value > 0) {
            let share = at.mass * (output.value as f64 / value_in);
            self.route_output(at, output, share, trail);
        }
    }

    fn route_output(&mut self, at: At, output: &TxOutput, share: f64, trail: &mut Trail) {
        let address = output.address.as_deref();
        if address == Some(self.address.as_str()) {
            return trail.tally.add(Bucket::Own, share);
        }
        if self.credit(at, address, share, trail) {
            return;
        }
        if output.script_type == ScriptType::OpReturn {
            return trail.tally.add(Bucket::Burned, share);
        }
        let spends = match self.fetcher.outspends(at.txid) {
            Lookup::Found(spends) => spends,
            Lookup::Failed => return trail.tally.add(Bucket::Errors, share),
            Lookup::Skipped => {
                self.cut = true;
                return trail.tally.add(Bucket::Frontier, share);
            }
        };
        match spends.get(output.n as usize).map(|s| (s.spent, s.txid)) {
            Some((false, _)) => trail.tally.add(Bucket::Unspent, share),
            Some((true, Some(spender))) => self.follow(at, spender, share, trail),
            _ => trail.tally.add(Bucket::Errors, share),
        }
    }

    /// Credit `share` to the label of `address`; `false` when it has none.
    fn credit(&mut self, at: At, address: Option<&str>, share: f64, trail: &mut Trail) -> bool {
        let Some(address) = address else {
            return false;
        };
        let Some(label) = self.book.lookup(address) else {
            return false;
        };
        if !trail.tally.has(label) {
            let path = trail.path(at);
            trail.tally.open(label, path);
        }
        trail.tally.credit(label, address, share, at.hop);
        true
    }

    /// Carry `share` on to the transaction `to`, or to the frontier at the depth limit.
    fn follow(&self, at: At, to: Txid, share: f64, trail: &mut Trail) {
        if at.hop >= self.depth {
            return trail.tally.add(Bucket::Frontier, share);
        }
        trail.parents.entry((at.hop + 1, to)).or_insert(at.txid);
        *trail.next.entry(to).or_default() += share;
    }
}

fn paid_out(tx: &TxDetail) -> u64 {
    tx.outputs.iter().map(|o| o.value).sum()
}

/// The bucket that takes all of a transaction's sats when it must not be split.
fn barrier(way: Way, tx: &TxDetail) -> Option<Bucket> {
    if is_coinjoin(tx) {
        return Some(Bucket::Coinjoin);
    }
    if is_exchange_like(tx) {
        return Some(Bucket::ExchangeLike);
    }
    if way == Way::In && tx.coinbase {
        return Some(Bucket::Coinbase);
    }
    let unknown = tx
        .inputs
        .iter()
        .any(|i| !i.is_coinbase && i.value.is_none());
    let unsplittable = match way {
        Way::In => tx.inputs.iter().filter_map(|i| i.value).all(|v| v == 0),
        Way::Out => tx.value_in == 0 || paid_out(tx) > tx.value_in,
    };
    (unknown || unsplittable).then_some(Bucket::Errors)
}
