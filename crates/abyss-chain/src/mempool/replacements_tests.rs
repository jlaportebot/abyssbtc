use super::*;
use bitcoin::hashes::Hash;

fn txid(n: u32) -> Txid {
    let mut bytes = [0u8; 32];
    bytes[..4].copy_from_slice(&n.to_le_bytes());
    Txid::from_byte_array(bytes)
}

fn facts(n: u32) -> VersionFacts {
    VersionFacts {
        txid: txid(n),
        fee: Some(u64::from(n) * 100),
        vsize: 200,
        value_out: 50_000,
        first_seen: 1_000 + n,
        signalled: true,
    }
}

fn edge(old: u32, new: u32, at: u32) -> Replacement {
    Replacement {
        at,
        old: facts(old),
        new: facts(new),
        evicted_with: None,
    }
}

fn record(edges: &[(u32, u32)]) -> Replacements {
    let mut all = Replacements::default();
    for (at, &(old, new)) in (10..).zip(edges) {
        all.add(edge(old, new, at));
    }
    all
}

fn ids(lineage: &Lineage) -> Vec<Txid> {
    lineage.versions.iter().map(|v| v.facts.txid).collect()
}

#[test]
fn an_unknown_txid_has_no_versions_and_is_its_own_current() {
    let lineage = record(&[(1, 2)]).versions(&txid(9));
    assert_eq!(lineage.current, txid(9));
    assert!(lineage.versions.is_empty() && lineage.replaced_by.is_none());
}

#[test]
fn a_chain_lists_every_version_newest_first_whichever_is_asked() {
    let all = record(&[(1, 2), (2, 3)]);
    for asked in 1..=3 {
        let lineage = all.versions(&txid(asked));
        assert_eq!(ids(&lineage), [txid(3), txid(2), txid(1)], "asked {asked}");
        assert_eq!(lineage.current, txid(3));
    }
    let lineage = all.versions(&txid(1));
    assert_eq!(lineage.replaced_by, Some(txid(2)));
    assert_eq!(lineage.versions[2].replaced_at, Some(10));
    assert_eq!(lineage.versions[2].replaced_by, Some(txid(2)));
    assert_eq!(lineage.versions[0].replaced_at, None);
}

#[test]
fn one_new_transaction_replacing_two_payments_lists_both_only_from_its_side() {
    let all = record(&[(1, 3), (2, 3)]);
    assert_eq!(ids(&all.versions(&txid(3))), [txid(3), txid(2), txid(1)]);
    assert_eq!(ids(&all.versions(&txid(1))), [txid(3), txid(1)]);
}

#[test]
fn an_evicted_descendant_is_not_a_version_of_the_payment_unless_asked() {
    let mut all = record(&[(1, 2)]);
    let mut child = edge(7, 2, 10);
    child.evicted_with = Some(txid(1));
    all.add(child);
    assert_eq!(ids(&all.versions(&txid(1))), [txid(2), txid(1)]);
    assert_eq!(ids(&all.versions(&txid(2))), [txid(2), txid(1)]);
    let lineage = all.versions(&txid(7));
    assert_eq!(lineage.replaced_by, Some(txid(2)));
    assert_eq!(lineage.current, txid(7));
    assert_eq!(ids(&lineage), [txid(7)]);
    assert_eq!(lineage.versions[0].evicted_with, Some(txid(1)));
}

#[test]
fn a_transaction_that_wins_the_race_back_is_current_again() {
    // 2 replaced 1 in the pool, then a block mined 1, which conflicted 2 out.
    let all = record(&[(1, 2), (2, 1)]);
    for asked in [1, 2] {
        let lineage = all.versions(&txid(asked));
        assert_eq!(lineage.current, txid(1));
        assert_eq!(ids(&lineage), [txid(1), txid(2)]);
    }
    assert_eq!(all.versions(&txid(1)).replaced_by, None);
}

#[test]
fn a_version_without_a_known_fee_takes_it_from_another_record() {
    let mut all = Replacements::default();
    all.add(edge(1, 2, 5));
    let mut blind = edge(3, 2, 6);
    blind.new.fee = None;
    all.add(blind);
    assert_eq!(all.versions(&txid(2)).versions[0].facts.fee, Some(200));
}

#[test]
fn newest_returns_the_latest_edges_first() {
    let all = record(&[(1, 2), (3, 4), (5, 6)]);
    let olds: Vec<Txid> = all.newest(2).map(|r| r.old.txid).collect();
    assert_eq!(olds, [txid(5), txid(3)]);
}

#[test]
fn edges_older_than_seven_days_are_trimmed_and_forgotten() {
    let mut all = Replacements::default();
    all.add(edge(1, 2, 100));
    all.add(edge(2, 3, 100 + KEPT_SECS));
    all.trim(101 + KEPT_SECS);
    assert_eq!(all.len(), 1);
    assert_eq!(all.oldest(), Some((100 + KEPT_SECS, 1)));
    assert!(all.versions(&txid(1)).versions.is_empty());
    assert_eq!(ids(&all.versions(&txid(3))), [txid(3), txid(2)]);
}

#[test]
fn the_record_never_holds_more_than_its_bound() {
    let mut all = Replacements::starting_at(40);
    for n in 0..MAX_RECORDS as u32 + 5 {
        assert_eq!(all.add(edge(2 * n, 2 * n + 1, 1)), 40 + u64::from(n));
    }
    all.trim(1);
    assert_eq!(all.len(), MAX_RECORDS);
    assert_eq!(all.oldest(), Some((1, 45)));
    assert!(all.versions(&txid(0)).versions.is_empty());
    assert_eq!(all.as_old.len(), MAX_RECORDS);
    assert_eq!(all.as_new.len(), MAX_RECORDS);
}

#[test]
fn a_very_long_chain_is_cut_at_the_version_limit() {
    let mut all = Replacements::default();
    for n in 0..300 {
        all.add(edge(n, n + 1, n));
    }
    assert_eq!(all.versions(&txid(0)).versions.len(), MAX_VERSIONS);
    assert_eq!(all.versions(&txid(300)).versions.len(), MAX_VERSIONS);
}
