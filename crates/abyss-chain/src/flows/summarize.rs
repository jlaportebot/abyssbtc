//! Summing per-transaction attributions into [`AddressFlows`].

use super::allocate::TxFlow;
use abyss_core::api::{
    AddressFlows, FlowAmounts, FlowCounterparty, FlowLink, FlowOthers, ScanState, MAX_FLOW_LINKS,
};
use abyss_core::script::ScriptType;
use rustc_hash::FxHashMap;
use std::cmp::Reverse;

/// One covered transaction: its time and, once analysed, its attribution.
#[derive(Debug, Clone, Copy)]
pub struct FlowRow<'a> {
    pub time: Option<u32>,
    pub flow: Option<&'a TxFlow>,
}

/// Running totals of one counterparty.
struct Account<'a> {
    address: &'a str,
    script_type: ScriptType,
    received_from: u64,
    sent_to: u64,
    change: u64,
    txs: u32,
    first_time: Option<u32>,
    last_time: Option<u32>,
}

impl Account<'_> {
    fn volume(&self) -> u64 {
        self.received_from + self.sent_to
    }
}

/// Widen a `(first, last)` range with `time`.
fn widen(first: &mut Option<u32>, last: &mut Option<u32>, time: Option<u32>) {
    let Some(time) = time else { return };
    *first = Some(first.map_or(time, |f| f.min(time)));
    *last = Some(last.map_or(time, |l| l.max(time)));
}

/// The answer over `rows` (the covered transactions, newest first), listing at most `top`
/// counterparties. `complete` needs every row analysed and a complete history.
#[must_use]
pub fn assemble(address: &str, rows: &[FlowRow<'_>], scan: ScanState, top: usize) -> AddressFlows {
    let mut out = empty(address, scan);
    out.txs = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let flows = rows.iter().filter_map(|r| r.flow.map(|f| (r.time, f)));
    for (time, flow) in flows.clone() {
        add_totals(&mut out, time, flow);
    }
    out.complete = scan.complete && out.resolved == out.txs;
    let mut accounts = accounts_of(flows.clone());
    accounts.sort_by(|a, b| {
        b.volume()
            .cmp(&a.volume())
            .then_with(|| a.address.cmp(b.address))
    });
    let listed = accounts.len().min(top);
    out.others = others_of(&accounts[listed..]);
    accounts.truncate(listed);
    let flows: Vec<&TxFlow> = flows.map(|(_, f)| f).collect();
    (out.links, out.links_total) = links_of(&accounts, &flows);
    out.counterparties = counterparties(accounts, &flows);
    out
}

fn empty(address: &str, scan: ScanState) -> AddressFlows {
    AddressFlows {
        address: address.to_owned(),
        txs: 0,
        resolved: 0,
        complete: false,
        scan,
        received: 0,
        sent: 0,
        fees: 0,
        first_time: None,
        last_time: None,
        counterparties: Vec::new(),
        others: FlowOthers::default(),
        coinbase: 0,
        unattributed: FlowAmounts::default(),
        links: Vec::new(),
        links_total: 0,
    }
}

fn add_totals(out: &mut AddressFlows, time: Option<u32>, flow: &TxFlow) {
    out.resolved += 1;
    out.received += flow.received;
    out.sent += flow.sent;
    out.fees += flow.fee;
    out.coinbase += flow.coinbase;
    out.unattributed.received += flow.unattributed_received;
    out.unattributed.sent += flow.unattributed_sent;
    widen(&mut out.first_time, &mut out.last_time, time);
}

fn accounts_of<'a>(flows: impl Iterator<Item = (Option<u32>, &'a TxFlow)>) -> Vec<Account<'a>> {
    let mut index: FxHashMap<&str, usize> = FxHashMap::default();
    let mut accounts: Vec<Account<'a>> = Vec::new();
    for (time, flow) in flows {
        for part in &flow.parts {
            let at = *index.entry(&part.address).or_insert(accounts.len());
            if at == accounts.len() {
                accounts.push(Account {
                    address: &part.address,
                    script_type: part.script_type,
                    received_from: 0,
                    sent_to: 0,
                    change: 0,
                    txs: 0,
                    first_time: None,
                    last_time: None,
                });
            }
            let account = &mut accounts[at];
            account.received_from += part.received_from;
            account.sent_to += part.sent_to;
            account.change += part.change;
            account.txs += 1;
            widen(&mut account.first_time, &mut account.last_time, time);
        }
    }
    accounts
}

fn others_of(rest: &[Account<'_>]) -> FlowOthers {
    FlowOthers {
        count: u32::try_from(rest.len()).unwrap_or(u32::MAX),
        received_from: rest.iter().map(|a| a.received_from).sum(),
        sent_to: rest.iter().map(|a| a.sent_to).sum(),
    }
}

/// The representative of `node`, halving paths on the way.
fn root(parents: &mut [usize], mut node: usize) -> usize {
    while parents[node] != node {
        parents[node] = parents[parents[node]];
        node = parents[node];
    }
    node
}

/// For each listed account, the representative of the addresses it was spent together with,
/// directly or through other (listed or not) addresses.
fn clusters(accounts: &[Account<'_>], flows: &[&TxFlow]) -> Vec<usize> {
    let mut index: FxHashMap<&str, usize> = FxHashMap::default();
    let mut parents: Vec<usize> = Vec::new();
    let mut node = |parents: &mut Vec<usize>, address| {
        *index.entry(address).or_insert_with(|| {
            parents.push(parents.len());
            parents.len() - 1
        })
    };
    let listed: Vec<usize> = accounts
        .iter()
        .map(|a| node(&mut parents, a.address))
        .collect();
    for flow in flows {
        let mut inputs = flow.co_inputs.iter();
        let Some((first, _)) = inputs.next() else {
            continue;
        };
        let first = node(&mut parents, first.as_str());
        for (other, _) in inputs {
            let other = node(&mut parents, other.as_str());
            let (a, b) = (root(&mut parents, first), root(&mut parents, other));
            parents[b] = a;
        }
    }
    listed.into_iter().map(|n| root(&mut parents, n)).collect()
}

fn counterparties(accounts: Vec<Account<'_>>, flows: &[&TxFlow]) -> Vec<FlowCounterparty> {
    let roots = clusters(&accounts, flows);
    let mut groups: FxHashMap<usize, u32> = FxHashMap::default();
    accounts
        .into_iter()
        .zip(roots)
        .map(|(a, root)| {
            let next = groups.len() as u32;
            FlowCounterparty {
                address: a.address.to_owned(),
                script_type: a.script_type,
                received_from: a.received_from,
                sent_to: a.sent_to,
                txs: a.txs,
                first_time: a.first_time,
                last_time: a.last_time,
                group: *groups.entry(root).or_insert(next),
                change: a.change.saturating_mul(2) > a.sent_to,
                // The server knows the label sets and fills these in.
                labels: Vec::new(),
            }
        })
        .collect()
}

/// Position of the pair `a < b` of `n` accounts in a flat triangle.
fn pair_at(n: usize, a: usize, b: usize) -> usize {
    a * (2 * n - a - 1) / 2 + b - a - 1
}

/// For every pair of listed accounts, the transactions in which both were inputs.
fn count_pairs(accounts: &[Account<'_>], flows: &[&TxFlow]) -> Vec<u32> {
    let n = accounts.len();
    let rank: FxHashMap<&str, usize> = accounts
        .iter()
        .enumerate()
        .map(|(i, a)| (a.address, i))
        .collect();
    let mut counts = vec![0u32; n * n.saturating_sub(1) / 2];
    for flow in flows {
        // An address appears once among a transaction's co-inputs.
        let mut inputs: Vec<usize> = flow
            .co_inputs
            .iter()
            .filter_map(|(a, _)| rank.get(a.as_str()).copied())
            .collect();
        inputs.sort_unstable();
        for (i, &a) in inputs.iter().enumerate() {
            for &b in &inputs[i + 1..] {
                counts[pair_at(n, a, b)] += 1;
            }
        }
    }
    counts
}

/// The most shared [`MAX_FLOW_LINKS`] pairs (then listing order), and how many pairs there are.
fn links_of(accounts: &[Account<'_>], flows: &[&TxFlow]) -> (Vec<FlowLink>, u32) {
    let counts = count_pairs(accounts, flows);
    let n = accounts.len();
    let every = (0..n).flat_map(|a| (a + 1..n).map(move |b| (a, b)));
    // The triangle is laid out in the order this walks the pairs.
    let mut pairs: Vec<(u32, usize, usize)> = every
        .zip(counts)
        .filter(|(_, txs)| *txs > 0)
        .map(|((a, b), txs)| (txs, a, b))
        .collect();
    let total = u32::try_from(pairs.len()).unwrap_or(u32::MAX);
    pairs.sort_unstable_by_key(|&(txs, a, b)| (Reverse(txs), a, b));
    pairs.truncate(MAX_FLOW_LINKS);
    let links = pairs
        .into_iter()
        .map(|(txs, a, b)| FlowLink {
            a: accounts[a].address.to_owned(),
            b: accounts[b].address.to_owned(),
            txs,
        })
        .collect();
    (links, total)
}

#[cfg(test)]
#[path = "summarize_tests.rs"]
mod tests;
