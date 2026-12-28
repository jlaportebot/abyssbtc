use super::*;
use abyss_core::parse_block;
use abyss_store::Prevout;
use bitcoin::absolute::LockTime;
use bitcoin::block::{Header, Version};
use bitcoin::hashes::Hash;
use bitcoin::transaction::Version as TxVersion;
use bitcoin::{Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness};

const HEIGHT: u32 = 900_000;
const BLOCK_TIME: u32 = 1_800_000_000;
const DAY: u32 = 86_400;
const COIN: u64 = 100_000_000;
const FINAL: u32 = 0xffff_ffff;
const RBF: u32 = 0xffff_fffd;

fn script(prefix: &[u8], fill: usize, suffix: &[u8]) -> Vec<u8> {
    [prefix, &vec![0x11; fill], suffix].concat()
}

fn p2wpkh(n: u8) -> Vec<u8> {
    [&[0x00, 0x14][..], &[n; 20]].concat()
}

fn p2tr() -> Vec<u8> {
    script(&[0x51, 0x20], 32, &[])
}

fn p2pk() -> Vec<u8> {
    script(&[0x21], 33, &[0xac])
}

fn multisig() -> Vec<u8> {
    [&[0x51, 0x21][..], &[2; 33], &[0x51, 0xae]].concat()
}

fn op_return(len: usize) -> Vec<u8> {
    script(&[0x6a], len - 1, &[])
}

/// A spent output: value, script, height it was created at.
type Spent = (u64, Vec<u8>, u32);

struct TxSpec {
    spent: Vec<Spent>,
    outputs: Vec<(u64, Vec<u8>)>,
    sequence: u32,
    witness: bool,
}

fn spend(spent: Vec<Spent>, outputs: Vec<(u64, Vec<u8>)>) -> TxSpec {
    TxSpec {
        spent,
        outputs,
        sequence: FINAL,
        witness: false,
    }
}

fn transaction(inputs: Vec<TxIn>, outputs: &[(u64, Vec<u8>)]) -> Transaction {
    let output = outputs.iter().map(|(value, script)| TxOut {
        value: Amount::from_sat(*value),
        script_pubkey: ScriptBuf::from_bytes(script.clone()),
    });
    Transaction {
        version: TxVersion::TWO,
        lock_time: LockTime::ZERO,
        input: inputs,
        output: output.collect(),
    }
}

fn input(previous_output: OutPoint, sequence: u32, witness: bool) -> TxIn {
    TxIn {
        previous_output,
        script_sig: ScriptBuf::new(),
        sequence: Sequence(sequence),
        witness: if witness {
            Witness::from_slice(&[[1u8; 4]])
        } else {
            Witness::new()
        },
    }
}

fn coinbase(outputs: &[(u64, Vec<u8>)]) -> Transaction {
    transaction(vec![input(OutPoint::null(), FINAL, false)], outputs)
}

fn spending(index: usize, spec: &TxSpec) -> Transaction {
    let inputs = (0..spec.spent.len()).map(|n| {
        let previous = OutPoint {
            txid: bitcoin::Txid::from_byte_array([index as u8 + 1; 32]),
            vout: n as u32,
        };
        input(previous, spec.sequence, spec.witness)
    });
    transaction(inputs.collect(), &spec.outputs)
}

fn facts(tx: &Transaction, spec: &TxSpec) -> ResolvedTx {
    let value_in: u64 = spec.spent.iter().map(|s| s.0).sum();
    let value_out: u64 = spec.outputs.iter().map(|o| o.0).sum();
    let prevouts = spec.spent.iter().map(|(value, script, _)| Prevout {
        value: *value,
        script_pubkey: script.clone(),
    });
    ResolvedTx {
        txid: abyss_core::Txid::from_byte_array(tx.compute_txid().to_byte_array()),
        fee: Some(value_in.saturating_sub(value_out)),
        prevouts: Some(prevouts.collect()),
        prevout_heights: spec.spent.iter().map(|s| s.2).collect(),
    }
}

fn serialized(txs: Vec<Transaction>) -> Vec<u8> {
    let header = Header {
        version: Version::TWO,
        prev_blockhash: bitcoin::BlockHash::all_zeros(),
        merkle_root: bitcoin::TxMerkleNode::all_zeros(),
        time: BLOCK_TIME,
        bits: bitcoin::CompactTarget::from_consensus(0x1d00_ffff),
        nonce: 0,
    };
    bitcoin::consensus::serialize(&bitcoin::Block {
        header,
        txdata: txs,
    })
}

struct Hand {
    raw: Vec<u8>,
    resolved: Vec<ResolvedTx>,
}

fn hand(coinbase_outputs: &[(u64, Vec<u8>)], specs: &[TxSpec]) -> Hand {
    let first = coinbase(coinbase_outputs);
    let mut resolved = vec![ResolvedTx {
        txid: abyss_core::Txid::from_byte_array(first.compute_txid().to_byte_array()),
        fee: None,
        prevouts: None,
        prevout_heights: Vec::new(),
    }];
    let mut txs = vec![first];
    for (index, spec) in specs.iter().enumerate() {
        let tx = spending(index, spec);
        resolved.push(facts(&tx, spec));
        txs.push(tx);
    }
    Hand {
        raw: serialized(txs),
        resolved,
    }
}

/// Header times one day apart per height, ending at [`BLOCK_TIME`].
fn daily(height: u32) -> u32 {
    BLOCK_TIME.saturating_sub((HEIGHT - height).saturating_mul(DAY))
}

fn try_profile(hand: &Hand, header_time: impl Fn(u32) -> u32) -> Option<BlockProfile> {
    let block = parse_block(&hand.raw).expect("block");
    profile_of(HEIGHT, &block, &hand.resolved, header_time)
}

fn profile(hand: &Hand, header_time: impl Fn(u32) -> u32) -> BlockProfile {
    try_profile(hand, header_time).expect("profile")
}

fn total(script_type: ScriptType, count: u32, value: u64) -> ScriptTotal {
    ScriptTotal {
        script_type,
        count,
        value,
    }
}

#[test]
fn a_coinbase_only_block_has_outputs_and_nothing_spent() {
    let hand = hand(&[(50 * COIN, p2pk()), (0, op_return(38))], &[]);
    let got = profile(&hand, daily);
    assert_eq!(
        (got.height, got.time, got.tx_count),
        (HEIGHT, BLOCK_TIME, 1)
    );
    assert_eq!(
        got.outputs,
        vec![
            total(ScriptType::P2pk, 1, 50 * COIN),
            total(ScriptType::OpReturn, 1, 0)
        ]
    );
    assert_eq!(got.op_return_bytes, 38);
    assert!(got.inputs.is_empty() && got.largest.is_empty());
    assert_eq!(got.age_bands, [AgeBand::default(); AGE_BANDS]);
    assert_eq!((got.segwit_txs, got.rbf_txs), (0, 0));
    assert!(got.coin_days_destroyed.abs() < f64::EPSILON);
}

#[test]
fn counts_every_script_type_most_outputs_first_with_ties_in_type_order() {
    let outputs = vec![
        (1, p2tr()),
        (2, p2tr()),
        (3, multisig()),
        (4, p2pk()),
        (5, vec![0x75]),
    ];
    let spent = vec![(100, p2wpkh(1), HEIGHT - 1), (100, vec![0x75], HEIGHT - 1)];
    let got = profile(&hand(&[(7, p2wpkh(9))], &[spend(spent, outputs)]), daily);
    assert_eq!(
        got.outputs,
        vec![
            total(ScriptType::P2tr, 2, 3),
            total(ScriptType::P2pk, 1, 4),
            total(ScriptType::P2wpkh, 1, 7),
            total(ScriptType::Multisig, 1, 3),
            total(ScriptType::Unknown, 1, 5),
        ]
    );
    assert_eq!(
        got.inputs,
        vec![
            total(ScriptType::P2wpkh, 1, 100),
            total(ScriptType::Unknown, 1, 100)
        ]
    );
}

#[test]
fn every_age_band_includes_its_lower_edge() {
    let edges = [1, 7, 30, 182, 365, 730, 1_825];
    // Heights 1..=15 stand for one second either side of every edge, and age 0.
    let ages: Vec<u32> = std::iter::once(0)
        .chain(edges.iter().flat_map(|d| [d * DAY - 1, d * DAY]))
        .collect();
    let spent = (0..ages.len()).map(|n| (1u64 << n, p2wpkh(1), n as u32));
    let hand = hand(&[], &[spend(spent.collect(), vec![(1, p2tr())])]);
    let got = profile(&hand, |h| BLOCK_TIME - ages[h as usize]);
    let band = |first: usize| AgeBand {
        count: 2,
        value: (1 << first) | (1 << (first + 1)),
    };
    let mut want = [AgeBand::default(); AGE_BANDS];
    want[0] = band(0);
    for (slot, first) in (1..7).zip((2..).step_by(2)) {
        want[slot] = band(first);
    }
    want[7] = AgeBand {
        count: 1,
        value: 1 << 14,
    };
    assert_eq!(got.age_bands, want);
}

#[test]
fn coin_days_are_btc_times_days_to_two_decimals() {
    let spent = vec![
        (2 * COIN, p2wpkh(1), HEIGHT - 10),
        (COIN / 3, p2wpkh(1), HEIGHT - 1),
    ];
    let got = profile(&hand(&[], &[spend(spent, vec![(1, p2tr())])]), daily);
    assert!((got.coin_days_destroyed - 20.33).abs() < 1e-9);
}

#[test]
fn a_funding_header_later_than_the_spending_one_counts_as_age_zero() {
    let spent = vec![(COIN, p2wpkh(1), HEIGHT - 1)];
    let hand = hand(&[], &[spend(spent, vec![(1, p2tr())])]);
    let got = profile(&hand, |_| BLOCK_TIME + DAY);
    assert!(got.coin_days_destroyed.abs() < f64::EPSILON);
    assert_eq!(got.age_bands[0].count, 1);
}

#[test]
fn an_output_spent_in_its_own_block_has_age_zero() {
    let spent = vec![(COIN, p2wpkh(1), HEIGHT)];
    let hand = hand(&[], &[spend(spent, vec![(1, p2tr())])]);
    // The header chain is not asked about the block being profiled.
    let got = profile(&hand, |_| 0);
    assert!(got.coin_days_destroyed.abs() < f64::EPSILON);
    assert_eq!(
        got.age_bands[0],
        AgeBand {
            count: 1,
            value: COIN
        }
    );
}

#[test]
fn segwit_and_rbf_count_the_transactions_that_carry_them() {
    let one = || vec![(10, p2wpkh(1), HEIGHT - 1)];
    let both = TxSpec {
        sequence: RBF,
        witness: true,
        ..spend(one(), vec![(1, p2tr())])
    };
    let witness_only = TxSpec {
        witness: true,
        ..spend(one(), vec![(1, p2tr())])
    };
    let neither = TxSpec {
        sequence: 0xffff_fffe,
        ..spend(one(), vec![(1, p2tr())])
    };
    let got = profile(&hand(&[], &[both, witness_only, neither]), daily);
    assert_eq!((got.segwit_txs, got.rbf_txs, got.tx_count), (2, 1, 4));
}

#[test]
fn to_self_sums_the_outputs_that_pay_a_spent_script() {
    let spent = vec![
        (500, p2wpkh(2), HEIGHT - 1),
        (500, p2wpkh(1), HEIGHT - 1),
        (500, p2wpkh(2), HEIGHT - 1),
    ];
    let outputs = vec![(100, p2wpkh(1)), (200, p2wpkh(3)), (300, p2wpkh(2))];
    let got = profile(&hand(&[], &[spend(spent, outputs)]), daily);
    let large = &got.largest[0];
    assert_eq!((large.value_out, large.to_self, large.fee), (600, 400, 900));
    assert_eq!((large.n_in, large.n_out), (3, 3));
}

#[test]
fn a_script_of_another_transaction_is_not_to_self() {
    let first = spend(vec![(500, p2wpkh(1), 1)], vec![(100, p2tr())]);
    let second = spend(vec![(500, p2wpkh(2), 1)], vec![(100, p2wpkh(1))]);
    let got = profile(&hand(&[], &[first, second]), daily);
    assert!(got.largest.iter().all(|tx| tx.to_self == 0));
}

#[test]
fn largest_is_the_twenty_that_moved_most_ties_in_block_order() {
    let tx = |value: u64, back: u64| {
        let outputs = vec![(value, p2tr()), (back, p2wpkh(1))];
        spend(vec![(10_000, p2wpkh(1), 1)], outputs)
    };
    let mut specs: Vec<TxSpec> = (0..25).map(|n| tx(100 + n, 0)).collect();
    specs.push(tx(124, 9_000));
    specs.push(tx(5_000, 1));
    let hand = hand(&[(1_000_000, p2tr())], &specs);
    let got = profile(&hand, daily);
    let txid = |position: usize| hand.resolved[position].txid;
    let listed: Vec<_> = got.largest.iter().map(|t| t.txid).collect();
    // Positions count the coinbase: spec n is at n + 1.
    let want: Vec<_> = [27, 25, 26]
        .into_iter()
        .chain((8..=24).rev())
        .map(txid)
        .collect();
    assert_eq!(listed, want);
    assert_eq!(got.largest.len(), LARGEST_LIMIT);
    assert!(got.largest.iter().all(|t| t.vsize > 0));
}

#[test]
fn output_and_input_totals_add_up_to_the_block() {
    let spent = vec![(900, p2wpkh(1), 1), (100, p2tr(), 2)];
    let spec = spend(spent, vec![(600, p2tr()), (300, op_return(5))]);
    let got = profile(&hand(&[(50, p2wpkh(9))], &[spec]), daily);
    let value = |totals: &[ScriptTotal]| totals.iter().map(|t| t.value).sum::<u64>();
    let count = |totals: &[ScriptTotal]| totals.iter().map(|t| t.count).sum::<u32>();
    assert_eq!((value(&got.outputs), count(&got.outputs)), (950, 3));
    assert_eq!((value(&got.inputs), count(&got.inputs)), (1_000, 2));
    assert_eq!(got.age_bands.iter().map(|b| b.count).sum::<u32>(), 2);
    assert_eq!(got.age_bands.iter().map(|b| b.value).sum::<u64>(), 1_000);
}

#[test]
fn there_is_no_profile_without_every_prevout_fee_and_height() {
    let whole = || {
        let spent = vec![(10, p2wpkh(1), 1), (10, p2wpkh(1), 1)];
        hand(&[], &[spend(spent, vec![(1, p2tr())])])
    };
    let mut no_heights = whole();
    no_heights.resolved[1].prevout_heights.clear();
    let mut no_fee = whole();
    no_fee.resolved[1].fee = None;
    let mut no_prevouts = whole();
    no_prevouts.resolved[1].prevouts = None;
    let mut too_short = whole();
    too_short.resolved.pop();
    for hand in [no_heights, no_fee, no_prevouts, too_short] {
        assert_eq!(try_profile(&hand, daily), None);
    }
}
