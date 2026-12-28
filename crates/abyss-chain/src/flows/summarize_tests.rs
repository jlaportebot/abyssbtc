//! Summing attributions: totals, ordering, `others`, groups, links, change and completeness.

use super::*;
use crate::flows::allocate;
use crate::flows::testkit::{coinbase_tx, tx};

const ME: &str = "me";

fn scan(complete: bool) -> ScanState {
    ScanState {
        complete,
        scanned_heights: 4,
        total_heights: 4,
        as_of_height: 9,
    }
}

fn history() -> Vec<TxFlow> {
    let txs = [
        coinbase_tx(&[(ME, 50_000)]),
        tx(&[("a", 6_000), ("b", 4_000)], &[(ME, 9_000)]),
        tx(&[("b", 3_000), ("c", 3_000)], &[(ME, 5_000)]),
        tx(&[(ME, 40_000)], &[("d", 20_000), ("a", 19_000)]),
        tx(&[("", 2_000)], &[(ME, 1_500)]),
        tx(&[(ME, 8_000)], &[(ME, 7_800)]),
    ];
    txs.iter().map(|t| allocate(ME, t).expect("flow")).collect()
}

fn rows(flows: &[TxFlow]) -> Vec<FlowRow<'_>> {
    (0u32..)
        .zip(flows)
        .map(|(i, flow)| FlowRow {
            time: Some(1_000 - i),
            flow: Some(flow),
        })
        .collect()
}

/// The sums every answer must satisfy.
fn assert_sums(out: &AddressFlows) {
    let from: u64 = out.counterparties.iter().map(|c| c.received_from).sum();
    let to: u64 = out.counterparties.iter().map(|c| c.sent_to).sum();
    assert_eq!(
        from + out.others.received_from + out.coinbase + out.unattributed.received,
        out.received
    );
    assert_eq!(to + out.others.sent_to + out.unattributed.sent, out.sent);
}

#[test]
fn totals_cover_every_transaction_once() {
    let flows = history();
    let out = assemble(ME, &rows(&flows), scan(true), 60);
    assert_sums(&out);
    assert_eq!((out.txs, out.resolved, out.complete), (6, 6, true));
    assert_eq!(out.received, 50_000 + 9_000 + 5_000 + 1_500);
    assert_eq!((out.sent, out.fees), (39_000, 1_200));
    let balance = 50_000 + 9_000 + 5_000 - 40_000 + 1_500 - 200;
    assert_eq!(out.received - out.sent - out.fees, balance);
    assert_eq!(out.coinbase, 50_000);
    assert_eq!(out.unattributed.received, 1_500);
    assert_eq!((out.first_time, out.last_time), (Some(995), Some(1_000)));
}

#[test]
fn counterparties_are_ordered_by_volume_then_address() {
    let flows = history();
    let out = assemble(ME, &rows(&flows), scan(true), 60);
    let listed: Vec<(&str, u64, u64, u32)> = out
        .counterparties
        .iter()
        .map(|c| (c.address.as_str(), c.received_from, c.sent_to, c.txs))
        .collect();
    assert_eq!(
        listed,
        [
            ("a", 5_400, 19_000, 2),
            ("d", 0, 20_000, 1),
            ("b", 6_100, 0, 2),
            ("c", 2_500, 0, 1),
        ]
    );
    let a = &out.counterparties[0];
    assert_eq!((a.first_time, a.last_time), (Some(997), Some(999)));
    assert!(a.labels.is_empty());
}

#[test]
fn counterparties_beyond_top_are_summed_into_others() {
    let flows = history();
    let out = assemble(ME, &rows(&flows), scan(true), 1);
    assert_sums(&out);
    assert_eq!(out.counterparties.len(), 1);
    assert_eq!(out.others.count, 3);
    assert_eq!(out.others.received_from, 6_100 + 2_500);
    assert_eq!(out.others.sent_to, 20_000);
    assert!(out.links.is_empty());
}

#[test]
fn co_spent_addresses_share_a_group_and_a_link() {
    let flows = history();
    let out = assemble(ME, &rows(&flows), scan(true), 60);
    let groups: Vec<(&str, u32)> = out
        .counterparties
        .iter()
        .map(|c| (c.address.as_str(), c.group))
        .collect();
    assert_eq!(groups, [("a", 0), ("d", 1), ("b", 0), ("c", 0)]);
    let links: Vec<(&str, &str, u32)> = out
        .links
        .iter()
        .map(|l| (l.a.as_str(), l.b.as_str(), l.txs))
        .collect();
    assert_eq!(links, [("a", "b", 1), ("b", "c", 1)]);
}

#[test]
fn an_unlisted_address_still_joins_the_groups_it_was_spent_with() {
    let flows = history();
    // Listed: a, d, b. `c` is in `others`.
    let out = assemble(ME, &rows(&flows), scan(true), 3);
    assert_eq!(out.counterparties[0].group, out.counterparties[2].group);
    assert_eq!(out.links.len(), 1);
}

#[test]
fn change_means_most_of_what_was_sent_there_looked_like_change() {
    let pay = tx(
        &[(ME, 2_000_000)],
        &[("round", 1_000_000), ("odd", 987_654)],
    );
    let flows = [allocate(ME, &pay).expect("flow")];
    let out = assemble(ME, &rows(&flows), scan(true), 60);
    let marked: Vec<(&str, bool)> = out
        .counterparties
        .iter()
        .map(|c| (c.address.as_str(), c.change))
        .collect();
    assert_eq!(marked, [("round", false), ("odd", true)]);
}

#[test]
fn unresolved_rows_or_an_incomplete_scan_are_not_complete() {
    let flows = history();
    let mut pending = rows(&flows);
    pending[1].flow = None;
    let out = assemble(ME, &pending, scan(true), 60);
    assert_sums(&out);
    assert_eq!((out.txs, out.resolved, out.complete), (6, 5, false));
    assert!(!assemble(ME, &rows(&flows), scan(false), 60).complete);
    assert!(assemble(ME, &[], scan(true), 60).complete);
}

const SPENDERS: usize = 200;

fn spenders(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("s{i:03}")).collect()
}

/// One attributed payment to me funded together by `names`, each bringing 1 000 sats.
fn consolidation(names: &[&str]) -> TxFlow {
    let inputs: Vec<(&str, u64)> = names.iter().map(|n| (*n, 1_000)).collect();
    let value = 1_000 * names.len() as u64;
    allocate(ME, &tx(&inputs, &[(ME, value)])).expect("flow")
}

#[test]
fn links_are_capped_most_shared_first_and_the_total_is_reported() {
    let names = spenders(40);
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    let twice = consolidation(&all[38..]);
    let flows = [consolidation(&all), twice];
    let out = assemble(ME, &rows(&flows), scan(true), 200);
    assert_eq!((out.links.len(), out.links_total), (400, 780));
    let first = &out.links[0];
    assert_eq!(
        (first.a.as_str(), first.b.as_str(), first.txs),
        ("s038", "s039", 2)
    );
    // Then listing order: the two that brought more are listed first.
    let second = &out.links[1];
    assert_eq!(
        (second.a.as_str(), second.b.as_str(), second.txs),
        ("s038", "s000", 1)
    );
    assert!(out.counterparties.iter().all(|c| c.group == 0));
}

#[test]
fn the_worst_case_of_links_is_counted_exactly() {
    let names = spenders(SPENDERS);
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    let flows = vec![consolidation(&all); 200];
    let started = std::time::Instant::now();
    let out = assemble(ME, &rows(&flows), scan(true), 200);
    println!("assembled the worst case in {:?}", started.elapsed());
    assert_eq!(out.links_total, 19_900);
    assert_eq!(out.links.len(), 400);
    assert!(out.links.iter().all(|l| l.txs == 200));
}
