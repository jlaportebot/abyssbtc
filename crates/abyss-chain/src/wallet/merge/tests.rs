use super::*;
use abyss_core::Txid;
use bitcoin::hashes::Hash;
use proptest::prelude::*;
use std::collections::BTreeSet;

const TIME_PER_BLOCK: u32 = 600;

fn time_of(height: u32) -> u32 {
    height * TIME_PER_BLOCK
}

fn txid(height: u32, tx_pos: u32) -> Txid {
    let mut bytes = [0; 32];
    bytes[..4].copy_from_slice(&height.to_le_bytes());
    bytes[4..8].copy_from_slice(&tx_pos.to_le_bytes());
    Txid::from_byte_array(bytes)
}

fn entry(height: u32, tx_pos: u32, funded: u64, spent: u64) -> AddressEntry {
    AddressEntry {
        height,
        tx_pos,
        txid: txid(height, tx_pos),
        funded,
        spent,
    }
}

fn merged(addresses: &[Vec<AddressEntry>], height: u32) -> Merged {
    merge(addresses.iter().map(Vec::as_slice), height, time_of)
}

fn point(height: u32, balance: u64) -> WalletBalancePoint {
    WalletBalancePoint {
        height,
        time: time_of(height),
        balance,
    }
}

#[test]
fn a_transfer_inside_the_wallet_is_one_transaction_whose_net_is_the_fee() {
    let first = vec![entry(5, 1, 1_000, 0), entry(9, 3, 0, 1_000)];
    let second = vec![entry(9, 3, 990, 0)];
    let got = merged(&[first, second], 100);
    assert_eq!((got.funded_sum, got.spent_sum), (1_990, 1_000));
    assert_eq!(got.transactions.len(), 2);
    let newest = &got.transactions[0];
    assert_eq!(
        (newest.height, newest.funded, newest.spent),
        (9, 990, 1_000)
    );
    assert_eq!(newest.net, -10);
    assert_eq!(newest.time, time_of(9));
    assert_eq!(got.history, [point(5, 1_000), point(9, 990)]);
}

#[test]
fn blocks_above_the_height_do_not_leak_in() {
    let entries = vec![entry(5, 1, 1_000, 0), entry(9, 3, 0, 1_000)];
    let got = merged(&[entries], 8);
    assert_eq!((got.funded_sum, got.spent_sum), (1_000, 0));
    assert_eq!(got.transactions.len(), 1);
    assert_eq!(got.history, [point(5, 1_000)]);
}

#[test]
fn a_block_that_leaves_the_balance_alone_has_no_point() {
    let first = vec![entry(5, 1, 700, 0), entry(6, 1, 0, 700)];
    let second = vec![entry(6, 2, 700, 0)];
    assert_eq!(merged(&[first, second], 10).history, [point(5, 700)]);
}

#[test]
fn an_empty_wallet_merges_to_nothing() {
    assert_eq!(merged(&[], 10), Merged::default());
}

#[test]
fn a_long_history_is_thinned_keeping_the_ends_and_the_extremes() {
    let mut entries: Vec<AddressEntry> = (1..=3_000).map(|h| entry(h, 0, 10, 0)).collect();
    // A spike up at 1234 and a dip at 1235.
    entries[1_233].funded = 1_000_000;
    // 1233 blocks of 10 and the spike, less this, leaves 5: below every other point.
    entries[1_234] = entry(1_235, 0, 0, 1_012_325);
    let history = merged(&[entries], 3_000).history;
    assert!(history.len() <= MAX_HISTORY_POINTS, "{}", history.len());
    assert!(history.len() > MAX_HISTORY_POINTS - 10);
    let heights: Vec<u32> = history.iter().map(|p| p.height).collect();
    for wanted in [1, 1_234, 1_235, 3_000] {
        assert!(heights.contains(&wanted), "{wanted}");
    }
    assert!(heights.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn a_history_of_exactly_the_limit_is_kept_whole() {
    let entries: Vec<AddressEntry> = (1..=500).map(|h| entry(h, 0, 10, 0)).collect();
    assert_eq!(merged(&[entries], 500).history.len(), 500);
}

/// Per address: `(height, position, funded)` of outputs, each possibly spent some blocks later.
fn wallet_strategy() -> impl Strategy<Value = Vec<Vec<AddressEntry>>> {
    let output = (
        1u32..40,
        0u32..4,
        1u64..1_000,
        proptest::option::of(0u32..10),
    );
    let address = proptest::collection::vec(output, 0..12).prop_map(address_of);
    proptest::collection::vec(address, 0..6)
}

fn address_of(outputs: Vec<(u32, u32, u64, Option<u32>)>) -> Vec<AddressEntry> {
    let mut entries = BTreeMap::new();
    for (height, tx_pos, value, spent_after) in outputs {
        let funding = entries
            .entry((height, tx_pos))
            .or_insert_with(|| entry(height, tx_pos, 0, 0));
        funding.funded += value;
        if let Some(after) = spent_after {
            let spending = (height + after, tx_pos + 4);
            entries
                .entry(spending)
                .or_insert_with(|| entry(spending.0, spending.1, 0, 0))
                .spent += value;
        }
    }
    entries.into_values().collect()
}

/// The same answers, by looking at every entry again for each thing asked.
fn naive(addresses: &[Vec<AddressEntry>], height: u32) -> Merged {
    let all: Vec<AddressEntry> = addresses
        .iter()
        .flatten()
        .filter(|e| e.height <= height)
        .copied()
        .collect();
    let places: BTreeSet<(u32, u32)> = all.iter().map(|e| (e.height, e.tx_pos)).collect();
    let transactions = places.iter().rev().map(|(h, pos)| {
        let here = |e: &&AddressEntry| e.height == *h && e.tx_pos == *pos;
        let funded: u64 = all.iter().filter(here).map(|e| e.funded).sum();
        let spent: u64 = all.iter().filter(here).map(|e| e.spent).sum();
        let net = signed(funded) - signed(spent);
        let txid = txid(*h, *pos);
        WalletTransaction {
            txid,
            height: *h,
            time: time_of(*h),
            funded,
            spent,
            net,
        }
    });
    Merged {
        funded_sum: all.iter().map(|e| e.funded).sum(),
        spent_sum: all.iter().map(|e| e.spent).sum(),
        transactions: transactions.collect(),
        history: naive_history(&all),
    }
}

fn naive_history(all: &[AddressEntry]) -> Vec<WalletBalancePoint> {
    let balance_at = |h: u32| -> u64 {
        let upto = || all.iter().filter(move |e| e.height <= h);
        upto().map(|e| e.funded).sum::<u64>() - upto().map(|e| e.spent).sum::<u64>()
    };
    let heights: BTreeSet<u32> = all.iter().map(|e| e.height).collect();
    heights
        .into_iter()
        .filter(|h| balance_at(*h) != balance_at(h - 1))
        .map(|h| point(h, balance_at(h)))
        .collect()
}

proptest! {
    #[test]
    fn merging_agrees_with_the_naive_version(wallet in wallet_strategy(), height in 0u32..60) {
        let got = merged(&wallet, height);
        prop_assert_eq!(&got, &naive(&wallet, height));
        let balance = got.funded_sum - got.spent_sum;
        let net: i64 = got.transactions.iter().map(|t| t.net).sum();
        prop_assert_eq!(net, signed(balance));
        prop_assert_eq!(got.history.last().map_or(0, |p| p.balance), balance);
    }
}
