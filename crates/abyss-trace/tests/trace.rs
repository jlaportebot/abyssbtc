//! End-to-end behaviour of `start_trace` against a synthetic chain.

mod common;

use abyss_core::api::{EdgeKind, NodeFlag, NodeKind};
use abyss_core::script::ScriptType;
use abyss_core::{ExplorerError, Txid};
use abyss_trace::{start_trace, Direction, TraceParams};
use common::{collect, out, Chain, Collected, FakeSource, Out};
use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

const FUND: u64 = 1_000_000;

fn params(root: Txid, direction: Direction, depth: u32) -> TraceParams {
    let mut p = TraceParams::new(root);
    p.direction = direction;
    p.depth = depth;
    p
}

async fn run(source: FakeSource, p: TraceParams) -> (Arc<FakeSource>, Collected) {
    let source = Arc::new(source);
    let rx = start_trace(Arc::clone(&source), p)
        .await
        .expect("trace starts");
    let collected = collect(rx).await;
    (source, collected)
}

fn leaves(n: usize, value: u64) -> Vec<Out> {
    (0..n).map(|i| out(value, &format!("leaf{i}"))).collect()
}

#[tokio::test]
async fn forward_depth_one_adds_spender_and_utxo_and_leaves_frontier() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(
        &[(cb, 0)],
        &[out(100_000, "to-spender"), out(50_000, "to-utxo")],
    );
    let spender = c.spend(&[(root, 0)], &[out(90_000, "next")]);
    let (source, t) = run(c.source(), params(root, Direction::Forward, 1)).await;

    assert!(t.done);
    assert_eq!(t.nodes.len(), 3);
    assert_eq!(t.nodes[&0].txid, Some(root));
    assert!(t.has_flag(root, NodeFlag::Source));
    assert!(!t.has_flag(root, NodeFlag::Frontier));
    let spender_node = t.tx(spender);
    assert!(spender_node.flags.contains(&NodeFlag::Frontier));
    assert_eq!(spender_node.value, None);
    assert_eq!(spender_node.height, Some(800_001));
    let utxo = t.utxos()[0];
    assert_eq!((utxo.label.as_str(), utxo.value), ("to-utxo", Some(50_000)));
    assert_eq!(t.edge(root, 0).kind, EdgeKind::Output);
    assert_eq!(t.edge(root, 0).target, spender_node.id);
    assert_eq!(t.edge(root, 1).target, utxo.id);
    assert_eq!(
        source.tx_calls(),
        1,
        "nodes at the depth cut are never fetched"
    );
}

#[tokio::test]
async fn node_ids_are_dense_and_root_is_zero() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &leaves(5, 10_000));
    let (_, t) = run(c.source(), params(root, Direction::Forward, 2)).await;
    let ids: Vec<u32> = t.nodes.keys().copied().collect();
    assert_eq!(ids, (0..t.nodes.len() as u32).collect::<Vec<_>>());
    assert!(t.has_flag(root, NodeFlag::Source));
    assert_eq!(t.tx(root).id, 0);
}

#[tokio::test]
async fn utxo_label_falls_back_to_script_type_name() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let odd = Out {
        value: 5_000,
        address: None,
        script_type: ScriptType::Multisig,
    };
    let root = c.spend(&[(cb, 0)], &[odd]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 1)).await;
    let utxo = t.utxos()[0];
    assert_eq!(utxo.label, "multisig");
    assert_eq!(utxo.address, None);
}

#[tokio::test]
async fn op_return_outputs_are_not_followed() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let data = Out {
        value: 0,
        address: None,
        script_type: ScriptType::OpReturn,
    };
    let root = c.spend(&[(cb, 0)], &[data, out(5_000, "pay")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 1)).await;
    assert_eq!(t.utxos().len(), 1);
}

fn backward_chain() -> (Chain, Txid, Txid, Txid, Txid) {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "miner")]);
    let p = c.spend(&[(cb, 0)], &[out(900_000, "p-out")]);
    let q = c.spend(&[(p, 0)], &[out(800_000, "q-out")]);
    let root = c.spend(&[(q, 0)], &[out(700_000, "root-out")]);
    (c, cb, p, q, root)
}

#[tokio::test]
async fn backward_depth_four_reaches_coinbase_ancestor() {
    let (c, cb, p, q, root) = backward_chain();
    let (_, t) = run(c.source(), params(root, Direction::Backward, 4)).await;
    assert_eq!(t.nodes.len(), 4);
    assert!(t.has_flag(cb, NodeFlag::Coinbase));
    assert!(!t.has_flag(cb, NodeFlag::Frontier));
    let edge = t.edge(q, 0);
    assert_eq!((edge.kind, edge.target), (EdgeKind::Input, t.tx(root).id));
    assert_eq!(edge.address.as_deref(), Some("q-out"));
    assert_eq!(edge.value, 800_000);
    assert!(!t.has_flag(p, NodeFlag::Frontier));
}

#[tokio::test]
async fn backward_depth_two_stops_before_the_coinbase() {
    let (c, cb, p, _, root) = backward_chain();
    let (source, t) = run(c.source(), params(root, Direction::Backward, 2)).await;
    assert!(t.has_flag(p, NodeFlag::Frontier));
    assert!(t.find_tx(cb).is_none());
    assert_eq!(source.outspend_calls(), 0, "backward needs no outspends");
}

#[tokio::test]
async fn both_does_not_expand_backward_from_forward_nodes() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "a"), out(FUND, "b")]);
    let other_parent = c.coinbase(&[out(FUND, "x")]);
    let sibling = c.spend(&[(cb, 1)], &[out(1_000, "s")]);
    let root = c.spend(&[(cb, 0)], &[out(900_000, "r")]);
    let child = c.spend(&[(root, 0), (other_parent, 0)], &[out(1_500_000, "c")]);
    let (_, t) = run(c.source(), params(root, Direction::Both, 2)).await;

    assert!(t.find_tx(cb).is_some(), "root expands backward");
    assert!(t.find_tx(child).is_some(), "root expands forward");
    assert!(
        t.find_tx(other_parent).is_none(),
        "forward node must not expand backward"
    );
    assert!(
        t.find_tx(sibling).is_none(),
        "backward node must not expand forward"
    );
}

#[tokio::test]
async fn forward_diamond_has_one_node_and_one_edge_per_outpoint() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(400_000, "r0"), out(400_000, "r1")]);
    let a = c.spend(&[(root, 0)], &[out(390_000, "a")]);
    let b = c.spend(&[(root, 1)], &[out(390_000, "b")]);
    let d = c.spend(&[(a, 0), (b, 0)], &[out(700_000, "d")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 4)).await;

    let d_nodes = t.nodes.values().filter(|n| n.txid == Some(d)).count();
    assert_eq!(d_nodes, 1);
    assert_eq!(t.nodes.len(), 5);
    let keys: HashSet<_> = t.edges.iter().map(|e| (e.source, e.vout)).collect();
    assert_eq!(keys.len(), t.edges.len());
    assert_eq!(t.edges.len(), 5);
}

#[tokio::test]
async fn backward_diamond_shares_one_parent_node() {
    let mut c = Chain::new();
    let p = c.coinbase(&[out(500_000, "p0"), out(500_000, "p1")]);
    let root = c.spend(&[(p, 0), (p, 1)], &[out(900_000, "r")]);
    let (_, t) = run(c.source(), params(root, Direction::Backward, 2)).await;
    assert_eq!(t.nodes.len(), 2);
    assert_eq!(t.edges.len(), 2);
    assert_ne!(t.edge(p, 0).vout, t.edge(p, 1).vout);
}

#[tokio::test]
async fn max_nodes_is_never_exceeded_and_done_still_arrives() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &leaves(10, 10_000));
    let mut p = params(root, Direction::Forward, 2);
    p.max_nodes = 4;
    let (_, t) = run(c.source(), p).await;
    assert_eq!(t.nodes.len(), 4);
    assert!(t.done);
    assert_eq!(t.edges.len(), 3);
    assert_eq!(t.progress.last().map(|p| p.nodes), Some(4));
}

/// The `truncated` mark of every progress event, in order.
fn truncated_marks(t: &Collected) -> Vec<bool> {
    t.progress.iter().map(|p| p.truncated).collect()
}

async fn run_capped(c: Chain, root: Txid, direction: Direction, max_nodes: u32) -> Collected {
    let mut p = params(root, direction, 3);
    p.max_nodes = max_nodes;
    run(c.source(), p).await.1
}

/// Once set, the mark stays, and the last event carries it.
fn assert_truncated(t: &Collected) {
    let marks = truncated_marks(t);
    assert_eq!(marks.last(), Some(&true), "{marks:?}");
    assert!(marks.windows(2).all(|w| !w[0] || w[1]), "{marks:?}");
}

#[tokio::test]
async fn a_graph_that_fits_exactly_is_not_truncated() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &leaves(3, 10_000));
    let t = run_capped(c, root, Direction::Forward, 4).await;
    assert_eq!((t.nodes.len(), t.edges.len()), (4, 3));
    assert!(!truncated_marks(&t).contains(&true));
}

#[tokio::test]
async fn a_known_spender_in_a_full_graph_is_not_a_refusal() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(400_000, "r0"), out(400_000, "r1")]);
    c.spend(&[(root, 0), (root, 1)], &[out(790_000, "joined")]);
    let mut p = params(root, Direction::Forward, 1);
    p.max_nodes = 2;
    let (_, t) = run(c.source(), p).await;
    assert_eq!((t.nodes.len(), t.edges.len()), (2, 2));
    assert!(!truncated_marks(&t).contains(&true));
}

#[tokio::test]
async fn one_output_more_than_fits_is_truncated() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &leaves(4, 10_000));
    let t = run_capped(c, root, Direction::Forward, 4).await;
    assert_eq!(t.nodes.len(), 4);
    assert_truncated(&t);
}

#[tokio::test]
async fn a_refused_input_is_truncated() {
    let mut c = Chain::new();
    let funds: Vec<_> = (0..3)
        .map(|i| (c.coinbase(&[out(FUND, &format!("fund{i}"))]), 0))
        .collect();
    let root = c.spend(&funds, &[out(2_900_000, "sum")]);
    let t = run_capped(c, root, Direction::Backward, 3).await;
    assert_eq!(t.nodes.len(), 3);
    assert_truncated(&t);
}

#[tokio::test]
async fn an_unexpanded_frontier_in_a_full_graph_is_truncated() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(400_000, "r0"), out(400_000, "r1")]);
    c.spend(&[(root, 0)], &[out(390_000, "a")]);
    c.spend(&[(root, 1)], &[out(390_000, "b")]);
    let t = run_capped(c, root, Direction::Forward, 3).await;
    assert_eq!(t.nodes.len(), 3);
    assert_truncated(&t);
}

#[tokio::test]
async fn a_depth_cut_is_not_truncated() {
    let (c, txs) = line(8);
    let (_, t) = run(c.source(), params(txs[0], Direction::Forward, 2)).await;
    assert!(t.has_flag(txs[2], NodeFlag::Frontier));
    assert!(!truncated_marks(&t).contains(&true));
}

#[tokio::test]
async fn max_nodes_stops_deeper_expansion() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(400_000, "r0"), out(400_000, "r1")]);
    let a = c.spend(&[(root, 0)], &[out(390_000, "a")]);
    let b = c.spend(&[(root, 1)], &[out(390_000, "b")]);
    let mut p = params(root, Direction::Forward, 3);
    p.max_nodes = 3;
    let (source, t) = run(c.source(), p).await;
    assert_eq!(t.nodes.len(), 3);
    assert!(t.has_flag(a, NodeFlag::Frontier) && t.has_flag(b, NodeFlag::Frontier));
    assert_eq!(source.tx_calls(), 1);
}

#[tokio::test]
async fn max_nodes_of_one_keeps_only_the_root() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &leaves(3, 1_000));
    let mut p = params(root, Direction::Forward, 3);
    p.max_nodes = 1;
    let (_, t) = run(c.source(), p).await;
    assert_eq!((t.nodes.len(), t.edges.len(), t.done), (1, 0, true));
    assert_eq!(t.nodes[&0].value, Some(3_000));
}

#[tokio::test]
async fn min_value_drops_small_flows_in_both_directions() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(1_000, "dust"), out(FUND, "big")]);
    let root = c.spend(
        &[(cb, 0), (cb, 1)],
        &[out(1_000, "o-dust"), out(900_000, "o-big")],
    );
    let small = c.spend(&[(root, 0)], &[out(500, "s")]);
    let big = c.spend(&[(root, 1)], &[out(800_000, "b")]);
    let mut p = params(root, Direction::Both, 2);
    p.min_value = 5_000;
    let (_, t) = run(c.source(), p).await;
    assert!(t.find_tx(small).is_none());
    assert!(t.find_tx(big).is_some());
    assert_eq!(
        t.edges.len(),
        3,
        "big input, big output, and its onward utxo"
    );
    assert!(t.edges.iter().all(|e| e.value >= 5_000));
}

#[tokio::test]
async fn coinjoin_is_flagged_and_not_expanded() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(
        &[(cb, 0)],
        &[out(300_000, "a1"), out(300_000, "a2"), out(300_000, "a3")],
    );
    let mixed = [
        out(250_000, "m1"),
        out(250_000, "m2"),
        out(250_000, "m3"),
        out(30_000, "chg"),
    ];
    let join = c.spend(&[(root, 0), (root, 1), (root, 2)], &mixed);
    let after = c.spend(&[(join, 0)], &[out(240_000, "z")]);
    let (source, t) = run(c.source(), params(root, Direction::Forward, 4)).await;

    assert!(t.has_flag(join, NodeFlag::Coinjoin));
    assert!(!t.has_flag(join, NodeFlag::Frontier));
    assert_eq!(t.tx(join).value, Some(780_000));
    assert!(t.find_tx(after).is_none());
    assert_eq!(
        t.tx(join).cluster,
        None,
        "no common-input ownership through a coinjoin"
    );
    assert_eq!(source.outspend_calls(), 1);
}

#[tokio::test]
async fn few_equal_outputs_or_inputs_are_not_a_coinjoin() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(300_000, "a1"), out(300_000, "a2")]);
    let fanout = [out(100_000, "m1"), out(100_000, "m2"), out(100_000, "m3")];
    let not_join = c.spend(&[(root, 0), (root, 1)], &fanout);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 3)).await;
    assert!(
        !t.has_flag(not_join, NodeFlag::Coinjoin),
        "three outputs but only two inputs"
    );
}

#[tokio::test]
async fn coinjoin_root_is_still_expanded() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let mixed = [out(250_000, "m1"), out(250_000, "m2"), out(250_000, "m3")];
    let root = c.spend_with(&[(cb, 0)], &[out(FUND, "e1"), out(FUND, "e2")], &mixed);
    let child = c.spend(&[(root, 0)], &[out(240_000, "z")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 2)).await;
    assert!(t.has_flag(root, NodeFlag::Coinjoin) && t.has_flag(root, NodeFlag::Source));
    assert!(t.find_tx(child).is_some());
}

#[tokio::test]
async fn exchange_like_by_fan_out_is_flagged_and_not_expanded() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(900_000, "r")]);
    let exchange = c.spend(&[(root, 0)], &leaves(101, 1_000));
    let (source, t) = run(c.source(), params(root, Direction::Forward, 3)).await;
    assert!(t.has_flag(exchange, NodeFlag::ExchangeLike));
    assert!(!t.has_flag(exchange, NodeFlag::Frontier));
    assert!(t.utxos().is_empty());
    assert_eq!(source.outspend_calls(), 1);
}

#[tokio::test]
async fn exchange_like_by_fan_in_stops_backward_walk() {
    let mut c = Chain::new();
    let cb = c.coinbase(&leaves(101, 10_000));
    let prevouts: Vec<(Txid, u32)> = (0..101).map(|n| (cb, n)).collect();
    let consolidation = c.spend(&prevouts, &[out(1_000_000, "pool")]);
    let root = c.spend(&[(consolidation, 0)], &[out(990_000, "r")]);
    let (_, t) = run(c.source(), params(root, Direction::Backward, 4)).await;
    assert!(t.has_flag(consolidation, NodeFlag::ExchangeLike));
    assert!(t.find_tx(cb).is_none());
    assert_eq!(t.nodes.len(), 2);
}

/// Change vout detected for a one-input transaction with these outputs, if any.
async fn detected_change(input: Out, outs: Vec<Out>) -> Option<u32> {
    let mut c = Chain::new();
    let cb = c.coinbase(&[input]);
    let root = c.spend(&[(cb, 0)], &outs);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 1)).await;
    let flagged: Vec<u32> = t
        .edges
        .iter()
        .filter(|e| e.change)
        .map(|e| e.vout)
        .collect();
    let flagged_utxos = t
        .utxos()
        .iter()
        .filter(|u| u.flags.contains(&NodeFlag::Change))
        .count();
    assert_eq!(flagged.len(), flagged_utxos);
    flagged.first().copied()
}

#[tokio::test]
async fn change_rule_one_output_back_to_an_input_address() {
    let found = detected_change(out(FUND, "x"), vec![out(123_456, "y"), out(50_000, "x")]).await;
    assert_eq!(found, Some(1));
}

#[tokio::test]
async fn change_rule_two_only_output_of_the_inputs_script_type() {
    let input = out(FUND, "in").kind(ScriptType::P2tr);
    let outs = vec![out(200_000, "z").kind(ScriptType::P2tr), out(300_000, "w")];
    assert_eq!(detected_change(input, outs).await, Some(0));
}

#[tokio::test]
async fn change_rule_three_only_non_round_output() {
    let found = detected_change(
        out(FUND, "in"),
        vec![out(100_000, "pay"), out(33_333, "chg")],
    )
    .await;
    assert_eq!(found, Some(1));
}

#[tokio::test]
async fn change_is_none_when_ambiguous() {
    let outs = vec![out(123_456, "a"), out(654_321, "b")];
    assert_eq!(detected_change(out(FUND, "in"), outs).await, None);
    let all_round = vec![out(200_000, "a"), out(300_000, "b")];
    assert_eq!(detected_change(out(FUND, "in"), all_round).await, None);
}

#[tokio::test]
async fn change_is_none_for_a_single_output() {
    assert_eq!(
        detected_change(out(FUND, "in"), vec![out(33_333, "only")]).await,
        None
    );
}

#[tokio::test]
async fn change_address_rule_beats_roundness_rule() {
    let outs = vec![out(100_000, "x"), out(33_333, "other")];
    assert_eq!(detected_change(out(FUND, "x"), outs).await, Some(0));
}

#[tokio::test]
async fn change_is_none_when_inputs_have_mixed_script_types_and_no_other_hint() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(500_000, "a"), out(500_000, "b").kind(ScriptType::P2tr)]);
    let root = c.spend(&[(cb, 0), (cb, 1)], &[out(200_000, "p"), out(300_000, "q")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 1)).await;
    assert!(t.edges.iter().all(|e| !e.change));
}

#[tokio::test]
async fn clusters_merge_inputs_that_share_an_address() {
    let mut c = Chain::new();
    let a = c.coinbase(&[out(400_000, "a")]);
    let b = c.coinbase(&[out(400_000, "b")]);
    let root = c.spend(&[(a, 0), (b, 0)], &[out(790_000, "a")]);
    let child = c.spend_with(&[(root, 0)], &[out(10_000, "e")], &[out(790_000, "z")]);
    let unrelated = c.coinbase(&[out(1, "u")]);
    let other = c.spend(&[(unrelated, 0)], &[out(1, "u2")]);
    let _ = other;
    let (_, t) = run(c.source(), params(root, Direction::Forward, 2)).await;
    assert_eq!(t.tx(root).cluster, Some(0));
    assert_eq!(t.tx(child).cluster, t.tx(root).cluster);
}

#[tokio::test]
async fn clusters_join_a_detected_change_address_to_the_input_set() {
    let mut c = Chain::new();
    let a = c.coinbase(&[out(400_000, "a")]);
    let b = c.coinbase(&[out(400_000, "b")]);
    let root = c.spend(
        &[(a, 0), (b, 0)],
        &[out(100_000, "pay"), out(699_999, "chg")],
    );
    let from_change = c.spend_with(&[(root, 1)], &[out(5_000, "e")], &[out(600_000, "z")]);
    let from_payment = c.spend(&[(root, 0)], &[out(90_000, "y")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 2)).await;
    assert_eq!(t.tx(from_change).cluster, t.tx(root).cluster);
    assert_ne!(t.tx(from_payment).cluster, t.tx(root).cluster);
    assert_eq!(
        t.tx(from_payment).cluster,
        Some(1),
        "ids are dense in node order"
    );
}

#[tokio::test]
async fn forward_taint_is_the_tainted_share_of_input_value() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(100_000, "a")]);
    let root = c.spend(&[(cb, 0)], &[out(100_000, "b")]);
    let mixed = c.spend_with(&[(root, 0)], &[out(100_000, "ext")], &[out(190_000, "c")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 3)).await;
    assert_eq!(t.tx(root).taint, Some(1.0));
    assert_eq!(t.tx(mixed).taint, Some(0.5));
    assert_eq!(t.utxos()[0].taint, Some(0.5));
}

#[tokio::test]
async fn forward_taint_of_root_outputs_is_one() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "a")]);
    let root = c.spend(&[(cb, 0)], &leaves(2, 100_000));
    let (_, t) = run(c.source(), params(root, Direction::Forward, 1)).await;
    assert!(t.utxos().iter().all(|u| u.taint == Some(1.0)));
}

#[tokio::test]
async fn unexpanded_frontier_nodes_get_no_taint() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "a")]);
    let root = c.spend(&[(cb, 0)], &[out(900_000, "b")]);
    let next = c.spend(&[(root, 0)], &[out(800_000, "c")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 1)).await;
    assert_eq!(t.tx(next).taint, None);
}

#[tokio::test]
async fn backward_taint_is_each_parents_share_of_the_root() {
    let mut c = Chain::new();
    let big = c.coinbase(&[out(75_000, "a")]);
    let small = c.coinbase(&[out(25_000, "b")]);
    let root = c.spend(&[(big, 0), (small, 0)], &[out(100_000, "r")]);
    let (_, t) = run(c.source(), params(root, Direction::Backward, 1)).await;
    assert_eq!(t.tx(root).taint, Some(1.0));
    assert_eq!(t.tx(big).taint, Some(0.75));
    assert_eq!(t.tx(small).taint, Some(0.25));
}

#[tokio::test]
async fn backward_taint_compounds_over_two_hops() {
    let mut c = Chain::new();
    let grand = c.coinbase(&[out(100_000, "g")]);
    let other = c.coinbase(&[out(100_000, "o")]);
    let parent = c.spend(&[(grand, 0), (other, 0)], &[out(200_000, "p")]);
    let root = c.spend_with(&[(parent, 0)], &[out(200_000, "ext")], &[out(400_000, "r")]);
    let (_, t) = run(c.source(), params(root, Direction::Backward, 3)).await;
    assert_eq!(t.tx(parent).taint, Some(0.5));
    assert_eq!(t.tx(grand).taint, Some(0.25));
}

/// `len` txs, each paying 100 000 out and passing a non-round change to the next.
fn peel_chain(len: usize) -> (Chain, Vec<Txid>) {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let mut txs = vec![c.spend(&[(cb, 0)], &[out(100_000, "pay0"), out(899_999, "chg0")])];
    for i in 1..len {
        let remaining = 900_000 - 100_000 * i as u64 - i as u64;
        let outs = [
            out(100_000, &format!("pay{i}")),
            out(remaining, &format!("chg{i}")),
        ];
        let prev = *txs.last().expect("non-empty");
        txs.push(c.spend(&[(prev, 1)], &outs));
    }
    (c, txs)
}

#[tokio::test]
async fn peel_chain_of_four_is_flagged_on_every_tx() {
    let (c, txs) = peel_chain(4);
    let (_, t) = run(c.source(), params(txs[0], Direction::Forward, 6)).await;
    for tx in &txs {
        assert!(t.has_flag(*tx, NodeFlag::Peel), "{tx} should be a peel hop");
    }
}

#[tokio::test]
async fn peel_chain_of_two_is_not_flagged() {
    let (c, txs) = peel_chain(2);
    let (_, t) = run(c.source(), params(txs[0], Direction::Forward, 6)).await;
    assert!(txs.iter().all(|tx| !t.has_flag(*tx, NodeFlag::Peel)));
}

#[tokio::test]
async fn peel_chain_is_found_walking_backward_too() {
    let (c, txs) = peel_chain(4);
    let (_, t) = run(c.source(), params(txs[3], Direction::Backward, 6)).await;
    assert!(txs.iter().all(|tx| t.has_flag(*tx, NodeFlag::Peel)));
}

#[tokio::test]
async fn unknown_root_is_not_found() {
    let source = Arc::new(Chain::new().source());
    let unknown = Txid::from_str(&"ab".repeat(32)).expect("txid");
    let err = start_trace(source, TraceParams::new(unknown))
        .await
        .expect_err("unknown root");
    assert!(matches!(err, ExplorerError::NotFound(_)));
}

#[tokio::test]
async fn root_fetch_error_is_returned_as_is() {
    let mut c = Chain::new();
    let root = c.coinbase(&[out(1, "a")]);
    let source = Arc::new(c.source().fail_on(root));
    let err = start_trace(source, TraceParams::new(root))
        .await
        .expect_err("fails");
    assert!(matches!(err, ExplorerError::Upstream(_)));
}

#[tokio::test]
async fn invalid_params_are_bad_requests_and_make_no_source_calls() {
    let mut c = Chain::new();
    let root = c.coinbase(&[out(1, "a")]);
    let source = Arc::new(c.source());
    let tweaks: [fn(&mut TraceParams); 2] = [|p| p.concurrency = 0, |p| p.concurrency = 65];
    for tweak in tweaks {
        let mut p = TraceParams::new(root);
        tweak(&mut p);
        let err = start_trace(Arc::clone(&source), p)
            .await
            .expect_err("invalid");
        assert!(matches!(err, ExplorerError::BadRequest(_)), "{err}");
    }
    assert_eq!(source.tx_calls(), 0);
}

#[test]
fn defaults_and_bounds_match_the_contract() {
    let root = Txid::from_str(&"cd".repeat(32)).expect("txid");
    let p = TraceParams::new(root);
    assert_eq!(
        (p.direction, p.depth, p.max_nodes, p.min_value),
        (Direction::Forward, 3, 500, 0)
    );
    assert_eq!((p.concurrency, p.time_budget), (4, Duration::from_secs(60)));
    assert!(p.validate().is_ok());
    let mut edge = p.clone();
    (edge.depth, edge.max_nodes, edge.concurrency) = (0, 0, 64);
    assert!(edge.validate().is_ok());
    (edge.depth, edge.max_nodes) = (25, 50_000);
    assert!(edge.validate().is_ok());
}

#[tokio::test]
async fn unlimited_depth_and_nodes_walk_entire_chain() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "a0")]);
    let mut prev = cb;
    for i in 1..=12 {
        prev = c.spend(&[(prev, 0)], &[out(FUND - i * 1_000, &format!("a{i}"))]);
    }
    let mut p = TraceParams::new(cb);
    p.direction = Direction::Forward;
    p.depth = 0;
    p.max_nodes = 0;
    let (_, t) = run(c.source(), p).await;
    assert!(t.done);
    assert!(t.find_tx(prev).is_some(), "reaches hop 12 with depth=0");
    assert_eq!(t.progress.last().map(|pr| pr.truncated), Some(false));
}

#[tokio::test]
async fn source_error_mid_walk_keeps_frontier_counts_error_and_finishes() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(400_000, "r0"), out(400_000, "r1")]);
    let broken = c.spend(&[(root, 0)], &[out(390_000, "a")]);
    let fine = c.spend(&[(root, 1)], &[out(390_000, "b")]);
    let source = c.source().fail_on(broken);
    let (_, t) = run(source, params(root, Direction::Forward, 3)).await;
    assert!(t.done);
    assert!(t.has_flag(broken, NodeFlag::Frontier));
    assert!(!t.has_flag(fine, NodeFlag::Frontier));
    assert_eq!(t.progress.last().map(|p| p.errors), Some(1));
}

#[tokio::test]
async fn progress_frontier_matches_flagged_nodes() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(400_000, "r0"), out(400_000, "r1")]);
    c.spend(&[(root, 0)], &[out(390_000, "a")]);
    c.spend(&[(root, 1)], &[out(390_000, "b")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 1)).await;
    let flagged = t
        .nodes
        .values()
        .filter(|n| n.flags.contains(&NodeFlag::Frontier))
        .count();
    let last = t.progress.last().expect("progress sent");
    assert_eq!(last.frontier as usize, flagged);
    assert_eq!(
        (last.nodes as usize, last.edges as usize),
        (t.nodes.len(), t.edges.len())
    );
    assert!(
        t.progress.len() >= 2,
        "one progress per level plus the final one"
    );
}

/// `len` txs in a line, each spending the previous one's only output.
fn line(len: usize) -> (Chain, Vec<Txid>) {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let mut txs = vec![c.spend(&[(cb, 0)], &[out(FUND - 1_000, "n0")])];
    for i in 1..len {
        let prev = txs[i - 1];
        txs.push(c.spend(
            &[(prev, 0)],
            &[out(FUND - 1_000 * (i as u64 + 1), &format!("n{i}"))],
        ));
    }
    (c, txs)
}

#[tokio::test(start_paused = true)]
async fn time_budget_returns_a_partial_graph_and_done() {
    let (c, txs) = line(8);
    let mut p = params(txs[0], Direction::Forward, 8);
    p.concurrency = 1;
    p.time_budget = Duration::from_millis(3_500);
    let (_, t) = run(c.source().with_delay(Duration::from_secs(1)), p).await;
    assert!(t.done);
    assert!(
        t.nodes.len() < 8,
        "walk should have been cut short, got {}",
        t.nodes.len()
    );
    assert!(t.has_flag(txs[2], NodeFlag::Frontier));
    assert!(!t.has_flag(txs[1], NodeFlag::Frontier));
    assert!(
        !truncated_marks(&t).contains(&true),
        "time is not the node limit"
    );
}

#[tokio::test(start_paused = true)]
async fn dropped_receiver_stops_source_calls() {
    let (c, txs) = line(8);
    let mut p = params(txs[0], Direction::Forward, 8);
    p.concurrency = 1;
    let source = Arc::new(c.source().with_delay(Duration::from_secs(1)));
    let mut rx = start_trace(Arc::clone(&source), p).await.expect("starts");
    rx.recv().await.expect("first event");
    drop(rx);
    let before = source.tx_calls() + source.outspend_calls();
    tokio::time::sleep(Duration::from_secs(100)).await;
    assert_eq!(source.tx_calls() + source.outspend_calls(), before);
}

#[tokio::test]
async fn large_traces_stream_in_fragments_of_at_most_1000_nodes() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND * 2, "fund")]);
    let root = c.spend(&[(cb, 0)], &leaves(1_400, 100));
    let mut p = params(root, Direction::Forward, 1);
    p.max_nodes = 2_000;
    let (_, t) = run(c.source(), p).await;
    assert_eq!(t.nodes.len(), 1_401);
    assert!(t.fragments.iter().all(|f| f.nodes.len() <= 1_000));
    assert!(t
        .nodes
        .values()
        .filter(|n| n.kind == NodeKind::Utxo)
        .all(|n| n.taint == Some(1.0)));
}

#[tokio::test]
async fn first_fragment_json_matches_the_api_shape() {
    let mut c = Chain::new();
    let cb = c.coinbase(&[out(FUND, "fund")]);
    let root = c.spend(&[(cb, 0)], &[out(100_000, "addr1")]);
    let (_, t) = run(c.source(), params(root, Direction::Forward, 1)).await;
    let json = serde_json::to_value(&t.fragments[0]).expect("serialize");
    let hex = root.to_string();
    assert_eq!(
        json["nodes"][0],
        serde_json::json!({"id": 0, "kind": "tx", "label": format!("{}…", &hex[..8]),
            "txid": hex, "value": 100_000, "height": 800_000, "flags": ["source"]})
    );
    assert_eq!(
        json["nodes"][1],
        serde_json::json!({"id": 1, "kind": "utxo", "label": "addr1", "address": "addr1",
            "value": 100_000})
    );
    assert_eq!(
        json["edges"][0],
        serde_json::json!({"source": 0, "target": 1, "value": 100_000, "kind": "output",
            "vout": 0, "address": "addr1"})
    );
    let last = serde_json::to_value(t.fragments.last().expect("fragment")).expect("serialize");
    assert_eq!(last["nodes"][0]["taint"], 1.0);
    assert_eq!(last["edges"], serde_json::json!([]));
}

#[test]
fn direction_deserializes_from_snake_case() {
    let parsed: Direction = serde_json::from_str("\"both\"").expect("direction");
    assert_eq!(parsed, Direction::Both);
    assert!(serde_json::from_str::<Direction>("\"sideways\"").is_err());
}
