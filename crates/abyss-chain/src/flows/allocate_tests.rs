//! Per-transaction attribution: every sat of the address's net change accounted exactly once.

use super::*;
use crate::flows::testkit::{coinbase_tx, tx};

const ME: &str = "me";

fn flow(inputs: &[(&str, u64)], outputs: &[(&str, u64)]) -> TxFlow {
    let flow = allocate(ME, &tx(inputs, outputs)).expect("analysable");
    assert_accounted(&flow, inputs, outputs);
    flow
}

/// The conservation rules, checked against the raw inputs and outputs.
fn assert_accounted(flow: &TxFlow, inputs: &[(&str, u64)], outputs: &[(&str, u64)]) {
    let own = |side: &[(&str, u64)]| -> i64 {
        side.iter()
            .filter(|(a, _)| *a == ME)
            .map(|(_, v)| *v as i64)
            .sum()
    };
    let net = own(outputs) - own(inputs);
    assert_eq!(flow.received as i64 - (flow.sent + flow.fee) as i64, net);
    let from: u64 = flow.parts.iter().map(|p| p.received_from).sum();
    let to: u64 = flow.parts.iter().map(|p| p.sent_to).sum();
    assert_eq!(
        from + flow.coinbase + flow.unattributed_received,
        flow.received
    );
    assert_eq!(to + flow.unattributed_sent, flow.sent);
    assert!(flow.parts.iter().all(|p| p.address != ME));
}

fn amounts(flow: &TxFlow) -> Vec<(&str, u64, u64)> {
    flow.parts
        .iter()
        .map(|p| (p.address.as_str(), p.received_from, p.sent_to))
        .collect()
}

#[test]
fn apportion_gives_leftovers_to_the_largest_remainders_then_lowest_index() {
    assert_eq!(apportion(10, &[1, 1, 1]), [4, 3, 3]);
    assert_eq!(apportion(10, &[1, 2]), [3, 7]);
    assert_eq!(apportion(2, &[1, 1, 1]), [1, 1, 0]);
    assert_eq!(apportion(5, &[0, 0]), [0, 0]);
    let huge = 2_100_000_000_000_000;
    assert_eq!(apportion(huge, &[huge, huge]), [huge / 2, huge / 2]);
}

#[test]
fn income_is_split_over_the_other_inputs_of_different_owners() {
    let f = flow(
        &[("alice", 600), ("bob", 300), ("alice", 100)],
        &[(ME, 500), ("alice", 480)],
    );
    assert_eq!(amounts(&f), [("alice", 350, 0), ("bob", 150, 0)]);
    assert_eq!((f.received, f.fee, f.sent), (500, 0, 0));
    assert_eq!(f.co_inputs.len(), 2);
}

#[test]
fn a_payment_with_change_takes_the_whole_fee_and_leaves_change_out() {
    let f = flow(&[(ME, 100_000)], &[("shop", 30_000), (ME, 69_000)]);
    assert_eq!((f.fee, f.sent), (1_000, 30_000));
    assert_eq!(amounts(&f), [("shop", 0, 30_000)]);
    assert!(f.co_inputs.is_empty());
}

#[test]
fn a_co_funded_payment_takes_only_the_proportional_fee_share() {
    let f = flow(
        &[(ME, 75_000), ("alice", 25_000)],
        &[("shop", 80_000), ("alice", 16_000)],
    );
    assert_eq!((f.fee, f.sent), (3_000, 72_000));
    assert_eq!(amounts(&f), [("shop", 0, 60_000), ("alice", 0, 12_000)]);
}

#[test]
fn the_fee_share_never_exceeds_what_the_address_lost() {
    let f = flow(&[(ME, 100), ("alice", 100)], &[(ME, 99), ("alice", 81)]);
    assert_eq!((f.fee, f.sent), (1, 0));
    assert!(f.parts.is_empty());
}

#[test]
fn a_payment_to_itself_only_costs_the_fee() {
    let f = flow(&[(ME, 5_000), (ME, 5_000)], &[(ME, 9_500)]);
    assert_eq!((f.fee, f.sent, f.received), (500, 0, 0));
    assert!(f.parts.is_empty());
}

#[test]
fn inputs_and_outputs_without_an_address_are_unattributed() {
    let received = flow(
        &[("", 3_000), ("alice", 1_000)],
        &[(ME, 2_000), ("x", 1_900)],
    );
    assert_eq!(received.unattributed_received, 1_500);
    assert_eq!(amounts(&received), [("alice", 500, 0)]);

    let sent = flow(&[(ME, 10_000)], &[("", 3_000), ("bob", 6_000)]);
    assert_eq!((sent.fee, sent.sent), (1_000, 9_000));
    assert_eq!(sent.unattributed_sent, 3_000);
    assert_eq!(amounts(&sent), [("bob", 0, 6_000)]);
}

#[test]
fn every_coinjoin_amount_is_unattributed() {
    let inputs = [(ME, 1_100_000), ("a", 1_100_000), ("b", 1_100_000)];
    let outputs = [("x", 1_000_000), ("y", 1_000_000), ("z", 1_000_000)];
    let f = flow(&inputs, &outputs);
    assert_eq!((f.fee, f.unattributed_sent), (100_000, 1_000_000));
    assert!(f.parts.is_empty() && f.co_inputs.is_empty());

    let others = [("c", 1_100_000), ("a", 1_100_000), ("b", 1_100_000)];
    let mixed_back = [
        ("x", 1_000_000),
        ("y", 1_000_000),
        ("z", 1_000_000),
        (ME, 200_000),
    ];
    let f = flow(&others, &mixed_back);
    assert_eq!((f.received, f.unattributed_received), (200_000, 200_000));
    assert!(f.parts.is_empty() && f.co_inputs.is_empty());
}

#[test]
fn mined_coins_are_coinbase_income() {
    let f = allocate(ME, &coinbase_tx(&[(ME, 312_500_000), ("pool", 7)])).expect("flow");
    assert_eq!((f.received, f.coinbase), (312_500_000, 312_500_000));
    assert!(f.parts.is_empty() && f.co_inputs.is_empty());
}

#[test]
fn rounding_leaves_no_sat_behind() {
    let f = flow(&[("a", 1), ("b", 1), ("c", 1)], &[(ME, 2)]);
    assert_eq!(amounts(&f), [("a", 1, 0), ("b", 1, 0)]);
    let f = flow(&[(ME, 110)], &[("a", 33), ("b", 33), ("a", 34)]);
    assert_eq!((f.fee, f.sent), (10, 100));
    assert_eq!(amounts(&f), [("a", 0, 67), ("b", 0, 33)]);
}

#[test]
fn the_detected_change_output_is_marked() {
    let f = flow(
        &[(ME, 2_000_000)],
        &[("round", 1_000_000), ("odd", 987_654)],
    );
    let changes: Vec<(&str, u64)> = f
        .parts
        .iter()
        .map(|p| (p.address.as_str(), p.change))
        .collect();
    assert_eq!(changes, [("round", 0), ("odd", 987_654)]);
}

#[test]
fn an_unknown_input_value_means_no_analysis() {
    let mut unknown = tx(&[(ME, 10), ("a", 10)], &[("b", 15)]);
    unknown.inputs[1].value = None;
    assert_eq!(allocate(ME, &unknown), None);
}

proptest::proptest! {
    #[test]
    fn any_transaction_is_fully_accounted(
        inputs in proptest::collection::vec((0usize..5, 1u64..3_000_000), 1..8),
        outputs in proptest::collection::vec((0usize..5, 0u64..3_000_000), 1..8),
    ) {
        const NAMES: [&str; 5] = [ME, "a", "b", "c", ""];
        let inputs: Vec<(&str, u64)> = inputs.iter().map(|(n, v)| (NAMES[*n], *v)).collect();
        let total_in: u64 = inputs.iter().map(|i| i.1).sum();
        let mut left = total_in;
        let outputs: Vec<(&str, u64)> = outputs
            .iter()
            .map(|(n, v)| {
                let value = (*v).min(left);
                left -= value;
                (NAMES[*n], value)
            })
            .collect();
        let f = flow(&inputs, &outputs);
        for part in &f.parts {
            let brought: u64 = inputs.iter().filter(|i| i.0 == part.address).map(|i| i.1).sum();
            let got: u64 = outputs.iter().filter(|o| o.0 == part.address).map(|o| o.1).sum();
            proptest::prop_assert!(part.received_from <= brought);
            proptest::prop_assert!(part.sent_to <= got);
        }
    }
}
