//! Attribution of one transaction's sats, seen from one address. Every sat of the address's net
//! change ends in exactly one place: a counterparty, `coinbase`, `unattributed` or the fee.

use abyss_core::api::{TxDetail, TxInput, TxKind, TxOutput};
use abyss_core::script::ScriptType;
use rustc_hash::FxHashMap;

/// What one transaction moved between the address and one other address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowPart {
    /// The other address.
    pub address: String,
    pub script_type: ScriptType,
    pub received_from: u64,
    pub sent_to: u64,
    /// The part of `sent_to` that went to the detected change output.
    pub change: u64,
}

/// One transaction's contribution to an address's flows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TxFlow {
    /// Net gain of the address (zero unless the balance grew).
    pub received: u64,
    /// Net loss of the address without its fee share.
    pub sent: u64,
    /// The address's share of the fee, when the balance shrank.
    pub fee: u64,
    /// Part of `received` that was newly mined.
    pub coinbase: u64,
    pub unattributed_received: u64,
    pub unattributed_sent: u64,
    /// Non-zero attributions, one per other address.
    pub parts: Vec<FlowPart>,
    /// Other input addresses of a transaction that is not a coinjoin: spent together.
    pub co_inputs: Vec<(String, ScriptType)>,
}

impl TxFlow {
    /// Approximate heap size, used as a cache weight.
    pub(crate) fn weight(&self) -> usize {
        const PER_ADDRESS: usize = 128;
        std::mem::size_of::<Self>() + (self.parts.len() + self.co_inputs.len()) * PER_ADDRESS
    }
}

/// Split `total` over `weights` in proportion, by largest remainder with ties to the lower index.
/// The shares add up to `total` whenever any weight is non-zero; otherwise all are zero.
fn apportion(total: u64, weights: &[u64]) -> Vec<u64> {
    let sum: u128 = weights.iter().map(|w| u128::from(*w)).sum();
    if sum == 0 {
        return vec![0; weights.len()];
    }
    let exact = |w: &u64| u128::from(total) * u128::from(*w);
    let mut shares: Vec<u64> = weights.iter().map(|w| (exact(w) / sum) as u64).collect();
    let left = total - shares.iter().sum::<u64>();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(exact(&weights[i]) % sum), i));
    for &i in order.iter().take(left as usize) {
        shares[i] += 1;
    }
    shares
}

/// Input and output totals of one transaction, split into the address's own and everything.
#[derive(Debug, Clone, Copy, Default)]
struct Sides {
    own_in: u64,
    own_out: u64,
    total_in: u64,
    total_out: u64,
}

fn sides(address: &str, tx: &TxDetail) -> Option<Sides> {
    let mut sides = Sides::default();
    if !tx.coinbase {
        for input in &tx.inputs {
            let value = input.value?;
            sides.total_in += value;
            if input.address.as_deref() == Some(address) {
                sides.own_in += value;
            }
        }
    }
    for output in &tx.outputs {
        sides.total_out += output.value;
        if output.address.as_deref() == Some(address) {
            sides.own_out += output.value;
        }
    }
    Some(sides)
}

/// Attribute `tx`'s effect on `address` (canonical form, as in the transaction's own addresses).
/// `None` when an input value is unknown: a transaction is analysed exactly or not at all.
#[must_use]
pub fn allocate(address: &str, tx: &TxDetail) -> Option<TxFlow> {
    let sides = sides(address, tx)?;
    let analysis = abyss_trace::analyze(tx, 0);
    let coinjoin = analysis.kind == TxKind::Coinjoin;
    let mut flow = TxFlow::default();
    if !coinjoin && !tx.coinbase {
        flow.co_inputs = other_inputs(address, tx);
    }
    if sides.own_out >= sides.own_in {
        flow.received = sides.own_out - sides.own_in;
        if tx.coinbase {
            flow.coinbase = flow.received;
        } else if coinjoin {
            flow.unattributed_received = flow.received;
        } else {
            attribute_received(&mut flow, address, &tx.inputs);
        }
    } else {
        let change = analysis.change.map(|c| c.vout);
        take_fee(&mut flow, sides);
        if coinjoin {
            flow.unattributed_sent = flow.sent;
        } else {
            attribute_sent(&mut flow, address, &tx.outputs, change);
        }
    }
    Some(flow)
}

/// The distinct addresses of the inputs that are not the address's own, in input order.
fn other_inputs(address: &str, tx: &TxDetail) -> Vec<(String, ScriptType)> {
    let mut seen: FxHashMap<&str, ()> = FxHashMap::default();
    tx.inputs
        .iter()
        .filter_map(|i| i.address.as_deref().map(|a| (a, i.script_type)))
        .filter(|(a, _)| *a != address && seen.insert(a, ()).is_none())
        .map(|(a, kind)| (a.to_owned(), kind))
        .collect()
}

/// The address's proportional share of the fee comes off its loss; the rest was sent.
fn take_fee(flow: &mut TxFlow, sides: Sides) {
    let lost = sides.own_in - sides.own_out;
    let fee = sides.total_in.saturating_sub(sides.total_out);
    let others_in = sides.total_in - sides.own_in;
    let share = apportion(fee, &[sides.own_in, others_in])[0];
    flow.fee = share.min(lost);
    flow.sent = lost - flow.fee;
}

/// The value the other inputs brought, per address (`None` = inputs without one), in the order of
/// each one's first input.
fn input_buckets<'a>(
    address: &str,
    inputs: &'a [TxInput],
) -> Vec<(Option<&'a str>, ScriptType, u64)> {
    let mut index: FxHashMap<Option<&str>, usize> = FxHashMap::default();
    let mut buckets: Vec<(Option<&str>, ScriptType, u64)> = Vec::new();
    for input in inputs {
        let other = input.address.as_deref();
        if other == Some(address) {
            continue;
        }
        let at = *index.entry(other).or_insert(buckets.len());
        if at == buckets.len() {
            buckets.push((other, input.script_type, 0));
        }
        buckets[at].2 += input.value.unwrap_or(0);
    }
    buckets
}

fn attribute_received(flow: &mut TxFlow, address: &str, inputs: &[TxInput]) {
    let buckets = input_buckets(address, inputs);
    let weights: Vec<u64> = buckets.iter().map(|b| b.2).collect();
    let shares = apportion(flow.received, &weights);
    for ((other, script_type, _), share) in buckets.into_iter().zip(&shares) {
        let Some(other) = other.filter(|_| *share > 0) else {
            continue;
        };
        flow.parts.push(FlowPart {
            address: other.to_owned(),
            script_type,
            received_from: *share,
            sent_to: 0,
            change: 0,
        });
    }
    let named: u64 = flow.parts.iter().map(|p| p.received_from).sum();
    flow.unattributed_received = flow.received - named;
}

/// Split `flow.sent` over the other outputs in proportion to their values.
fn attribute_sent(flow: &mut TxFlow, address: &str, outputs: &[TxOutput], change: Option<u32>) {
    let others: Vec<&TxOutput> = outputs
        .iter()
        .filter(|o| o.address.as_deref() != Some(address))
        .collect();
    let weights: Vec<u64> = others.iter().map(|o| o.value).collect();
    let shares = apportion(flow.sent, &weights);
    let mut index: FxHashMap<&str, usize> = FxHashMap::default();
    for (output, share) in others.into_iter().zip(shares) {
        let Some(other) = output.address.as_deref().filter(|_| share > 0) else {
            continue;
        };
        let at = *index.entry(other).or_insert(flow.parts.len());
        if at == flow.parts.len() {
            flow.parts.push(FlowPart {
                address: other.to_owned(),
                script_type: output.script_type,
                received_from: 0,
                sent_to: 0,
                change: 0,
            });
        }
        flow.parts[at].sent_to += share;
        if change == Some(output.n) {
            flow.parts[at].change += share;
        }
    }
    let named: u64 = flow.parts.iter().map(|p| p.sent_to).sum();
    flow.unattributed_sent = flow.sent - named;
}

#[cfg(test)]
#[path = "allocate_tests.rs"]
mod tests;
