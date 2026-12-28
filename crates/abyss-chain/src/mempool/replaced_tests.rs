//! What the model reports about transactions that push others out.

use super::departed::MAX_DEPARTED;
use super::*;
use abyss_core::hash::{OutPoint, Txid};
use bitcoin::hashes::Hash;
use smallvec::SmallVec;
use std::collections::HashSet;

fn txid(n: u64) -> Txid {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&n.to_le_bytes());
    bytes[31] = 0xcd;
    Txid::from_byte_array(bytes)
}

fn out(n: u64, vout: u32) -> OutPoint {
    OutPoint {
        txid: txid(n),
        vout,
    }
}

const EXTERNAL: u64 = 1_000_000;

fn entry(n: u64, spends: &[OutPoint]) -> MempoolEntry {
    MempoolEntry {
        txid: txid(n),
        fee: n * 100,
        vsize: 150,
        weight: 600,
        time: 1_700_000_000 + n as u32,
        value_out: 40_000,
        parents: SmallVec::new(),
        spends: spends.iter().copied().collect(),
        scripts: SmallVec::new(),
        outputs: vec![0, 0].into_boxed_slice(),
        rbf: n != 1,
    }
}

fn model(entries: Vec<MempoolEntry>) -> MempoolModel {
    let mut model = MempoolModel::new(MempoolConfig::default());
    assert!(model.bootstrap(entries).is_empty());
    model
}

fn evicted(outcome: InsertOutcome) -> Vec<Evicted> {
    match outcome {
        InsertOutcome::Inserted { evicted } => evicted,
        InsertOutcome::AlreadyPresent => panic!("expected an insert"),
    }
}

/// The evicted as `(txid, evicted_with)`.
fn pairs(evicted: &[Evicted]) -> Vec<(Txid, Option<Txid>)> {
    evicted
        .iter()
        .map(|e| (e.facts.txid, e.evicted_with))
        .collect()
}

/// 1 spends an outside coin; 2 spends 1 and 3 spends 2.
fn chain_of_three() -> MempoolModel {
    model(vec![
        entry(1, &[out(EXTERNAL, 0)]),
        entry(2, &[out(1, 0)]),
        entry(3, &[out(2, 1)]),
    ])
}

#[test]
fn direct_conflicts_are_told_apart_from_their_descendants() {
    let gone = evicted(chain_of_three().insert(entry(9, &[out(EXTERNAL, 0)])));
    let expected = [
        (txid(1), None),
        (txid(2), Some(txid(1))),
        (txid(3), Some(txid(2))),
    ];
    assert_eq!(pairs(&gone), expected);
    let first = &gone[0];
    assert_eq!(first.facts.fee, Some(100));
    assert_eq!(first.facts.vsize, 150);
    assert_eq!(first.facts.value_out, 40_000);
    assert_eq!(first.facts.first_seen, 1_700_000_001);
    assert!(!first.facts.signalled, "1 did not signal");
    assert!(gone.iter().all(|e| e.via == out(EXTERNAL, 0)));
}

#[test]
fn a_descendant_that_also_conflicts_is_a_direct_conflict() {
    let mut m = chain_of_three();
    let gone = evicted(m.insert(entry(9, &[out(EXTERNAL, 0), out(1, 0)])));
    assert!(pairs(&gone).contains(&(txid(2), None)), "{gone:?}");
    assert_eq!(gone.len(), 3, "each once");
}

#[test]
fn a_block_conflict_names_the_contested_outpoint() {
    let mut m = chain_of_three();
    let summary = m.remove_confirmed(&[txid(50)], &[out(EXTERNAL, 0)]);
    assert_eq!(summary.conflicted.len(), 3);
    assert!(summary.conflicted.iter().all(|e| e.via == out(EXTERNAL, 0)));
}

#[test]
fn a_bootstrap_batch_reports_what_it_replaced() {
    let mut m = chain_of_three();
    let replaced = m.bootstrap(vec![entry(9, &[out(EXTERNAL, 0)])]);
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].0.txid, txid(9));
    assert_eq!(replaced[0].1.len(), 3);
}

/// Reconcile against a node that holds only `kept`.
fn reconcile(m: &mut MempoolModel, kept: &[u64]) {
    let held: HashSet<Txid> = kept.iter().map(|&n| txid(n)).collect();
    m.reconcile(&held, m.generation());
}

#[test]
fn a_replacement_that_arrives_after_reconcile_dropped_the_old_one_is_still_named() {
    let mut m = chain_of_three();
    reconcile(&mut m, &[]);
    let gone = evicted(m.insert(entry(9, &[out(EXTERNAL, 0)])));
    let expected = [
        (txid(1), None),
        (txid(2), Some(txid(1))),
        (txid(3), Some(txid(2))),
    ];
    assert_eq!(pairs(&gone), expected);
    let again = evicted(m.insert(entry(10, &[out(77, 0)])));
    assert!(again.is_empty(), "claimed once");
}

#[test]
fn a_dropped_transaction_that_comes_back_or_is_mined_is_not_a_replacement() {
    let mut m = model(vec![entry(1, &[out(EXTERNAL, 0)])]);
    reconcile(&mut m, &[]);
    assert!(evicted(m.insert(entry(1, &[out(EXTERNAL, 0)]))).is_empty());
    reconcile(&mut m, &[]);
    let summary = m.remove_confirmed(&[txid(1)], &[out(EXTERNAL, 0)]);
    assert!(summary.conflicted.is_empty());
}

#[test]
fn only_so_many_dropped_transactions_are_remembered() {
    let count = MAX_DEPARTED as u64 + 1;
    let mut m = model(
        (1..=count)
            .map(|n| entry(n, &[out(EXTERNAL + n, 0)]))
            .collect(),
    );
    let before = m.estimated_bytes();
    // Two passes, so that the first one dropped is known.
    let rest: Vec<u64> = (2..=count).collect();
    reconcile(&mut m, &rest);
    reconcile(&mut m, &[]);
    assert!(m.estimated_bytes() > before, "departed bytes counted");
    let oldest = m.remove_confirmed(&[], &[out(EXTERNAL + 1, 0)]);
    let newest = m.remove_confirmed(&[], &[out(EXTERNAL + count, 0)]);
    assert!(oldest.conflicted.is_empty(), "forgotten");
    assert_eq!(newest.conflicted.len(), 1);
}
