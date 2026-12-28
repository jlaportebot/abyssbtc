use super::*;

/// Run a whole scan of a wallet whose used addresses are `used`.
fn scan(gap: u32, used: impl Fn(Chain, u32) -> bool) -> GapScan {
    let mut scan = GapScan::new(gap);
    loop {
        let batch = scan.next_batch();
        if batch.is_empty() {
            return scan;
        }
        scan.mark_used(batch.into_iter().filter(|(c, i)| used(*c, *i)));
    }
}

fn progress(scanned: u32, used: u32, last_used: Option<u32>) -> ChainProgress {
    ChainProgress {
        scanned,
        used,
        last_used,
    }
}

#[test]
fn an_unused_wallet_is_one_gap_per_chain() {
    let mut scan = GapScan::new(DEFAULT_GAP);
    let batch = scan.next_batch();
    assert_eq!(batch.len(), 40);
    assert_eq!(batch[0], (Chain::Receive, 0));
    assert_eq!(batch[20], (Chain::Change, 0));
    assert_eq!(batch[39], (Chain::Change, 19));
    assert!(scan.next_batch().is_empty());
    assert_eq!(scan.chain(Chain::Receive), progress(20, 0, None));
    assert_eq!(scan.chain(Chain::Receive).next_unused(), 0);
}

#[test]
fn an_address_used_at_the_edge_of_the_gap_extends_the_scan() {
    let scan = scan(20, |chain, i| chain == Chain::Receive && i == 19);
    assert_eq!(scan.chain(Chain::Receive), progress(40, 1, Some(19)));
    assert_eq!(scan.chain(Chain::Change), progress(20, 0, None));
    assert_eq!(scan.chain(Chain::Receive).next_unused(), 20);
}

#[test]
fn an_address_one_past_the_gap_is_never_reached() {
    let scan = scan(20, |_, i| i == 20);
    assert_eq!(scan.used_count(), 0);
    assert_eq!(scan.chain(Chain::Receive).scanned, 20);
}

#[test]
fn the_gap_counts_after_the_last_used_index_of_each_chain() {
    let scan = scan(20, |chain, i| {
        chain == Chain::Change && [5, 25, 45].contains(&i)
    });
    assert_eq!(scan.chain(Chain::Change), progress(66, 3, Some(45)));
    assert_eq!(scan.chain(Chain::Receive), progress(20, 0, None));
}

#[test]
fn the_next_batch_holds_only_what_was_not_looked_at() {
    let mut scan = GapScan::new(3);
    assert_eq!(scan.next_batch().len(), 6);
    scan.mark_used([(Chain::Receive, 1)]);
    assert_eq!(
        scan.next_batch(),
        [(Chain::Receive, 3), (Chain::Receive, 4)]
    );
}

#[test]
fn a_scan_stops_once_the_wallet_is_too_large() {
    let scan = scan(20, |_, _| true);
    assert!(scan.is_too_large());
    assert!(scan.used_count() <= MAX_USED_ADDRESSES + 2 * 20);
}

#[test]
fn exactly_the_limit_is_not_too_large() {
    let scan = scan(20, |chain, i| {
        chain == Chain::Receive && i < MAX_USED_ADDRESSES
    });
    assert_eq!(scan.used_count(), MAX_USED_ADDRESSES);
    assert!(!scan.is_too_large());
    assert_eq!(scan.chain(Chain::Receive).scanned, 1_020);
}

#[test]
fn the_gap_is_kept_within_bounds() {
    assert_eq!(GapScan::new(0).next_batch().len(), 2);
    assert_eq!(GapScan::new(u32::MAX).next_batch().len(), 200);
}
