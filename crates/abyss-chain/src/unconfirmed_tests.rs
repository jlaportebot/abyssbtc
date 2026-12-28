use super::*;
use crate::mempool::{MempoolEntry, MAX_RELATIVES};
use abyss_core::OutPoint;
use bitcoin::hashes::Hash;
use smallvec::SmallVec;

fn txid(n: u32) -> Txid {
    let mut bytes = [0x5a; 32];
    bytes[..4].copy_from_slice(&n.to_le_bytes());
    Txid::from_byte_array(bytes)
}

/// Transaction `n` of 100 vB paying `fee`, spending output `vout` of each listed parent; with
/// no parent, an outside coin of its own.
fn entry(n: u32, fee: u64, parents: &[(u32, u32)]) -> MempoolEntry {
    let outside = [(1_000_000 + n, 0)];
    let spends = if parents.is_empty() {
        &outside
    } else {
        parents
    };
    MempoolEntry {
        txid: txid(n),
        fee,
        vsize: 100,
        weight: 400,
        time: 1_700_000_000,
        value_out: 10_000,
        parents: SmallVec::new(),
        spends: spends
            .iter()
            .map(|&(t, vout)| OutPoint {
                txid: txid(t),
                vout,
            })
            .collect(),
        scripts: SmallVec::new(),
        outputs: vec![0; 4].into_boxed_slice(),
        rbf: true,
    }
}

fn pool(entries: Vec<MempoolEntry>) -> MempoolHub {
    let hub = MempoolHub::new();
    hub.bootstrap(entries);
    hub.refresh(1);
    hub
}

fn place(hub: &MempoolHub, n: u32) -> MempoolPlace {
    place_of(hub, &txid(n)).expect("in the pool")
}

fn listed(place: &MempoolPlace) -> Vec<Txid> {
    place.package.iter().map(|p| p.txid).collect()
}

#[test]
fn a_lone_transaction_is_rated_by_itself_and_placed_after_the_better_ones() {
    let hub = pool(vec![entry(1, 333, &[]), entry(2, 900, &[])]);
    let lone = place(&hub, 1);
    assert_eq!(lone.effective_fee_rate, 3.33);
    assert_eq!((lone.block, lone.vsize_ahead), (Some(0), Some(100)));
    assert_eq!(place(&hub, 2).vsize_ahead, Some(0));
    assert_eq!(lone.ancestors, Relatives::default());
    assert!(lone.package.is_empty());
    assert_eq!(lone.package_total, 0);
}

#[test]
fn a_child_that_pays_lifts_its_parent_to_the_rate_of_the_package() {
    let hub = pool(vec![
        entry(1, 100, &[]),
        entry(2, 1_900, &[(1, 0)]),
        entry(3, 500, &[]),
    ]);
    let parent = place(&hub, 1);
    assert_eq!(parent.effective_fee_rate, 10.0);
    assert_eq!(place(&hub, 2).effective_fee_rate, 10.0);
    // The package goes before the 5 sat/vB transaction.
    assert_eq!(place(&hub, 3).vsize_ahead, Some(200));
    assert_eq!(
        parent.descendants,
        Relatives {
            count: 1,
            vsize: 100,
            fees: 1_900
        }
    );
    assert_eq!(parent.package[0].relation, Relation::Descendant);
    assert_eq!(parent.package[0].fee_rate, 19.0);
}

/// 1 -> {2, 3} -> 4: the ancestor shared by both sides.
fn diamond() -> MempoolHub {
    pool(vec![
        entry(4, 400, &[(2, 0), (3, 0)]),
        entry(2, 200, &[(1, 0)]),
        entry(3, 300, &[(1, 1)]),
        entry(1, 100, &[]),
    ])
}

#[test]
fn a_shared_ancestor_counts_once_and_parents_come_before_children() {
    let hub = diamond();
    let bottom = place(&hub, 4);
    assert_eq!(
        bottom.ancestors,
        Relatives {
            count: 3,
            vsize: 300,
            fees: 600
        }
    );
    assert_eq!(listed(&bottom)[0], txid(1));
    assert_eq!(bottom.package_total, 3);
    let top = place(&hub, 1);
    assert_eq!(top.descendants.count, 3);
    assert_eq!(top.descendants.fees, 900);
    assert_eq!(listed(&top)[2], txid(4));
}

fn chain(length: u32) -> Vec<MempoolEntry> {
    (1..=length)
        .map(|n| {
            let parents = [(n - 1, 0)];
            let parents: &[_] = if n == 1 { &[] } else { &parents };
            entry(n, 100 * u64::from(n), parents)
        })
        .collect()
}

#[test]
fn a_chain_of_25_is_walked_in_order_from_its_middle() {
    let hub = pool(chain(25));
    let middle = place(&hub, 13);
    assert_eq!(middle.ancestors.count, 12);
    assert_eq!(middle.descendants.count, 12);
    let expected: Vec<Txid> = (1..=12).chain(14..=25).map(txid).collect();
    assert_eq!(listed(&middle), expected);
}

#[test]
fn a_long_family_is_cut_at_the_walk_and_row_limits() {
    let hub = pool(chain(MAX_RELATIVES as u32 + 20));
    let top = place(&hub, 1);
    assert_eq!(top.descendants.count, MAX_RELATIVES as u32);
    assert_eq!(top.package.len(), MAX_PACKAGE_ROWS);
    assert_eq!(top.package_total, MAX_RELATIVES as u32);
}

#[test]
fn a_transaction_newer_than_the_snapshot_has_no_block_and_its_ancestor_rate() {
    let hub = pool(vec![entry(1, 100, &[])]);
    hub.insert(entry(2, 1_900, &[(1, 0)]));
    let child = place(&hub, 2);
    assert_eq!((child.block, child.vsize_ahead), (None, None));
    assert_eq!(child.effective_fee_rate, 10.0);
    // A cheap child of a rich parent is not rated above itself.
    hub.insert(entry(3, 2, &[(2, 0)]));
    assert_eq!(place(&hub, 3).effective_fee_rate, 0.02);
}

#[test]
fn a_transaction_that_left_has_no_place_and_leaves_no_trace_in_its_family() {
    let hub = diamond();
    hub.remove_confirmed(&[txid(1)], &[]);
    assert_eq!(place_of(&hub, &txid(1)), None);
    let bottom = place(&hub, 4);
    assert_eq!(bottom.ancestors.count, 2);
    // The snapshot still places it; the walk already knows its parent is mined.
    assert_eq!(bottom.block, Some(0));
    assert_eq!(place(&hub, 2).ancestors.count, 0);
}
