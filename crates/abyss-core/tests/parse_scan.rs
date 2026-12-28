//! Conformance of the zero-copy parser and scanners against Bitcoin Core's
//! values (fixtures from the live node) and the `bitcoin` crate.

use std::collections::HashSet;
use std::path::PathBuf;

use abyss_core::fee::{block_subsidy, signals_rbf};
use abyss_core::hash::{OutPoint, Txid};
use abyss_core::height::Height;
use abyss_core::parse::{parse_block, parse_tx, ParseError};
use abyss_core::scan::{block_txids, find_tx, scan_inputs, scan_outputs, tx_summaries};
use bitcoin::consensus::deserialize;
use bitcoin::{Block, Transaction};
use proptest::prelude::*;
use serde_json::Value;

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn expected() -> Value {
    serde_json::from_slice(&fixture("expected.json")).expect("expected.json parses")
}

fn pizza_bytes() -> Vec<u8> {
    let text = String::from_utf8(fixture("pizza.hex")).expect("utf8");
    hex::decode(text.trim()).expect("pizza hex")
}

fn txid_of(s: &str) -> Txid {
    s.parse().expect("txid hex")
}

#[test]
fn recent_block_matches_core_block_summary() {
    let raw = fixture("recent.bin");
    let exp = &expected()["recent"];
    let block = parse_block(&raw).expect("parses");
    assert_eq!(
        block.block_hash().to_string(),
        exp["hash"].as_str().unwrap()
    );
    assert_eq!(u64::from(block.tx_count()), exp["nTx"].as_u64().unwrap());
    assert_eq!(raw.len() as u64, exp["size"].as_u64().unwrap());
}

#[test]
fn recent_block_weight_equals_core_weight() {
    let raw = fixture("recent.bin");
    let exp = &expected()["recent"];
    let block = parse_block(&raw).expect("parses");
    let tx_weight: u64 = block.txs().map(|(_, tx)| tx.weight()).sum();
    let count_varint_len = if block.tx_count() < 0xfd { 1 } else { 3 };
    let overhead = (80 + count_varint_len) * 4;
    assert_eq!(tx_weight + overhead, exp["weight"].as_u64().unwrap());
}

#[test]
fn recent_block_header_fields_match_core() {
    let raw = fixture("recent.bin");
    let exp = &expected()["recent"];
    let header = *parse_block(&raw).expect("parses").header();
    assert_eq!(
        header.version.to_consensus(),
        exp["version"].as_i64().unwrap() as i32
    );
    assert_eq!(u64::from(header.time), exp["time"].as_u64().unwrap());
    assert_eq!(u64::from(header.nonce), exp["nonce"].as_u64().unwrap());
    assert_eq!(
        header.merkle_root.to_string(),
        exp["merkleroot"].as_str().unwrap()
    );
    assert_eq!(
        header.prev_blockhash.to_string(),
        exp["previousblockhash"].as_str().unwrap()
    );
    assert_eq!(
        format!("{:08x}", header.bits.to_consensus()),
        exp["bits"].as_str().unwrap()
    );
}

#[test]
fn recent_block_txids_equal_core_txids_in_order() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let ours: Vec<String> = block_txids(&block)
        .iter()
        .map(ToString::to_string)
        .collect();
    let core: Vec<String> = expected()["recent"]["tx"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert!(ours.len() >= 3000);
    assert_eq!(ours, core);
}

#[test]
fn recent_block_merkle_root_recomputes_from_our_txids() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let reference: Block = deserialize(&raw).expect("bitcoin crate parses");
    assert_eq!(
        reference.compute_merkle_root(),
        Some(block.header().merkle_root)
    );
    assert!(reference.check_merkle_root());
}

#[test]
fn recent_block_every_tx_equals_bitcoin_crate() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let reference: Block = deserialize(&raw).expect("bitcoin crate parses");
    let mut witness_txs = 0;
    for ((index, view), tx) in block.txs().zip(&reference.txdata) {
        assert_eq!(view.txid(), tx.compute_txid(), "txid of tx {index}");
        assert_eq!(view.wtxid(), tx.compute_wtxid(), "wtxid of tx {index}");
        assert_eq!(view.size(), tx.total_size());
        assert_eq!(view.base_size(), tx.base_size());
        assert_eq!(view.weight(), tx.weight().to_wu());
        assert_eq!(view.vsize(), tx.vsize() as u64);
        assert_eq!(view.version(), tx.version.0);
        assert_eq!(view.locktime(), tx.lock_time.to_consensus_u32());
        assert_eq!(view.is_coinbase(), tx.is_coinbase());
        assert_eq!(signals_rbf(&view), tx.is_explicitly_rbf());
        assert_eq!(
            view.has_witness(),
            tx.input.iter().any(|i| !i.witness.is_empty())
        );
        witness_txs += usize::from(view.has_witness());
    }
    assert!(witness_txs > 1000, "fixture must exercise segwit");
}

#[test]
fn recent_block_inputs_and_outputs_equal_bitcoin_crate() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let reference: Block = deserialize(&raw).expect("bitcoin crate parses");
    for ((_, view), tx) in block.txs().zip(&reference.txdata) {
        assert_eq!(view.inputs().count(), tx.input.len());
        for (ours, theirs) in view.inputs().zip(&tx.input) {
            assert_eq!(ours.prevout(), theirs.previous_output);
            assert_eq!(ours.script_sig(), theirs.script_sig.as_bytes());
            assert_eq!(ours.sequence(), theirs.sequence.0);
            assert_eq!(ours.witness_items() as usize, theirs.witness.len());
        }
        assert!(view
            .prevouts()
            .eq(tx.input.iter().map(|i| i.previous_output)));
        assert_eq!(view.outputs().count(), tx.output.len());
        for (ours, theirs) in view.outputs().zip(&tx.output) {
            assert_eq!(ours.value(), theirs.value.to_sat());
            assert_eq!(ours.script_pubkey(), theirs.script_pubkey.as_bytes());
        }
    }
}

#[test]
fn recent_block_contains_taproot_outputs() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let taproot = block
        .txs()
        .flat_map(|(_, tx)| tx.outputs().collect::<Vec<_>>())
        .filter(|o| o.script_pubkey().len() == 34 && o.script_pubkey()[..2] == [0x51, 0x20])
        .count();
    assert!(taproot > 0);
}

#[test]
fn varied_transactions_match_core_getrawtransaction() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let exp = expected();
    let cases = exp["txs"].as_array().unwrap();
    assert!(cases.len() >= 5);
    for case in cases {
        let txid = txid_of(case["txid"].as_str().unwrap());
        let (_, tx) = find_tx(&block, &txid).expect("tx in block");
        assert_eq!(tx.wtxid().to_string(), case["hash"].as_str().unwrap());
        assert_eq!(tx.size() as u64, case["size"].as_u64().unwrap());
        assert_eq!(tx.vsize(), case["vsize"].as_u64().unwrap());
        assert_eq!(tx.weight(), case["weight"].as_u64().unwrap());
        assert_eq!(i64::from(tx.version()), case["version"].as_i64().unwrap());
        assert_eq!(u64::from(tx.locktime()), case["locktime"].as_u64().unwrap());
        assert_eq!(u64::from(tx.input_count()), case["n_in"].as_u64().unwrap());
        assert_eq!(
            u64::from(tx.output_count()),
            case["n_out"].as_u64().unwrap()
        );
    }
}

#[test]
fn tx_as_bytes_is_the_exact_subslice_of_the_block() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let mut expected_start = raw.len() - block.txs().map(|(_, tx)| tx.size()).sum::<usize>();
    let base = raw.as_ptr() as usize;
    for (_, tx) in block.txs() {
        let start = tx.as_bytes().as_ptr() as usize - base;
        assert_eq!(start, expected_start);
        expected_start += tx.size();
    }
    assert_eq!(expected_start, raw.len());
    assert_eq!(
        parse_tx(block.tx(7).unwrap().as_bytes()).unwrap().txid(),
        block.tx(7).unwrap().txid()
    );
}

#[test]
fn pizza_block_matches_core_and_contains_pizza_tx() {
    let raw = fixture("block_57043.bin");
    let exp = &expected()["block_57043"];
    let block = parse_block(&raw).expect("parses");
    assert_eq!(
        block.block_hash().to_string(),
        exp["hash"].as_str().unwrap()
    );
    let ours: Vec<String> = block_txids(&block)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        ours,
        exp["tx"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>()
    );
    let pizza = pizza_bytes();
    let tx = parse_tx(&pizza).expect("pizza parses");
    assert_eq!(
        tx.txid().to_string(),
        "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d"
    );
    let (index, found) = find_tx(&block, &tx.txid()).expect("pizza tx in block");
    assert_eq!(found.as_bytes(), pizza.as_slice());
    assert_eq!(index, 1);
    assert!(!tx.has_witness());
    assert_eq!(tx.weight(), (pizza.len() as u64) * 4);
}

#[test]
fn genesis_block_matches_core_and_has_a_coinbase() {
    let raw = fixture("genesis.bin");
    let exp = &expected()["genesis"];
    let block = parse_block(&raw).expect("parses");
    assert_eq!(
        block.block_hash().to_string(),
        exp["hash"].as_str().unwrap()
    );
    assert_eq!(block.tx_count(), 1);
    let (_, coinbase) = block.txs().next().unwrap();
    assert!(coinbase.is_coinbase());
    assert_eq!(
        coinbase.txid().to_string(),
        exp["merkleroot"].as_str().unwrap()
    );
    assert_eq!(coinbase.value_out(), block_subsidy(Height(0)));
}

fn naive_funding(block: &Block, script: &[u8]) -> Vec<(u32, Txid, u32, u64)> {
    let mut hits = Vec::new();
    for (i, tx) in block.txdata.iter().enumerate() {
        for (vout, out) in tx.output.iter().enumerate() {
            if out.script_pubkey.as_bytes() == script {
                hits.push((i as u32, tx.compute_txid(), vout as u32, out.value.to_sat()));
            }
        }
    }
    hits
}

#[test]
fn scan_outputs_equals_naive_reference_for_varied_scripts() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let reference: Block = deserialize(&raw).expect("bitcoin crate parses");
    let mut scripts: Vec<Vec<u8>> = [1usize, 500, 1500, 3000, 5000]
        .iter()
        .map(|&i| reference.txdata[i].output[0].script_pubkey.to_bytes())
        .collect();
    scripts.push(reference.txdata[0].output[0].script_pubkey.to_bytes());
    scripts.push(vec![0xde, 0xad]);
    scripts.push(Vec::new());
    for script in scripts {
        let ours: Vec<_> = scan_outputs(&block, &script)
            .into_iter()
            .map(|h| (h.tx_index, h.txid, h.vout, h.value))
            .collect();
        assert_eq!(
            ours,
            naive_funding(&reference, &script),
            "script {}",
            hex::encode(&script)
        );
    }
}

#[test]
fn scan_outputs_returns_every_output_of_a_script_used_many_times() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let reference: Block = deserialize(&raw).expect("bitcoin crate parses");
    let mut counts = std::collections::HashMap::<Vec<u8>, usize>::new();
    for out in reference.txdata.iter().flat_map(|t| &t.output) {
        *counts.entry(out.script_pubkey.to_bytes()).or_default() += 1;
    }
    let (script, count) = counts.into_iter().max_by_key(|(_, c)| *c).unwrap();
    assert!(count > 1);
    assert_eq!(scan_outputs(&block, &script).len(), count);
}

fn naive_spends(block: &Block, wanted: &HashSet<OutPoint>) -> Vec<(u32, Txid, u32, OutPoint)> {
    let mut hits = Vec::new();
    for (i, tx) in block.txdata.iter().enumerate() {
        for (vin, input) in tx.input.iter().enumerate() {
            if wanted.contains(&input.previous_output) {
                hits.push((
                    i as u32,
                    tx.compute_txid(),
                    vin as u32,
                    input.previous_output,
                ));
            }
        }
    }
    hits
}

fn wanted_outpoints(reference: &Block) -> HashSet<OutPoint> {
    let mut wanted: HashSet<OutPoint> = reference
        .txdata
        .iter()
        .skip(1)
        .flat_map(|t| t.input.iter())
        .step_by(37)
        .take(100)
        .map(|i| i.previous_output)
        .collect();
    wanted.insert(OutPoint {
        txid: reference.txdata[1].compute_txid(),
        vout: 0,
    });
    wanted
}

#[test]
fn scan_inputs_equals_naive_reference_for_hashset_and_sorted_slice() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let reference: Block = deserialize(&raw).expect("bitcoin crate parses");
    let wanted = wanted_outpoints(&reference);
    let expected_hits = naive_spends(&reference, &wanted);
    assert!(expected_hits.len() >= 100);
    let project = |hits: Vec<abyss_core::scan::SpendingHit>| -> Vec<_> {
        hits.into_iter()
            .map(|h| (h.tx_index, h.txid, h.vin, h.prevout))
            .collect()
    };
    assert_eq!(project(scan_inputs(&block, &wanted)), expected_hits);
    let mut sorted: Vec<OutPoint> = wanted.iter().copied().collect();
    sorted.sort();
    assert_eq!(
        project(scan_inputs(&block, sorted.as_slice())),
        expected_hits
    );
}

#[test]
fn scan_inputs_returns_nothing_for_empty_or_unrelated_sets() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    assert!(scan_inputs(&block, &HashSet::<OutPoint>::new()).is_empty());
    let unrelated = [OutPoint {
        txid: Txid::from_byte_array_for_test(),
        vout: 3,
    }];
    assert!(scan_inputs(&block, &unrelated[..]).is_empty());
}

trait TestTxid {
    fn from_byte_array_for_test() -> Txid;
}

impl TestTxid for Txid {
    fn from_byte_array_for_test() -> Txid {
        txid_of("1111111111111111111111111111111111111111111111111111111111111111")
    }
}

#[test]
fn find_tx_returns_none_for_unknown_txid() {
    let raw = fixture("block_57043.bin");
    let block = parse_block(&raw).expect("parses");
    assert!(find_tx(&block, &Txid::from_byte_array_for_test()).is_none());
}

#[test]
fn tx_summaries_match_bitcoin_crate() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let reference: Block = deserialize(&raw).expect("bitcoin crate parses");
    let summaries = tx_summaries(&block);
    assert_eq!(summaries.len(), reference.txdata.len());
    for (s, tx) in summaries.iter().zip(&reference.txdata) {
        assert_eq!(s.txid, tx.compute_txid());
        assert_eq!(s.vsize, tx.vsize() as u64);
        assert_eq!(s.weight, tx.weight().to_wu());
        assert_eq!(
            s.value_out,
            tx.output.iter().map(|o| o.value.to_sat()).sum::<u64>()
        );
        assert_eq!(
            (s.n_in as usize, s.n_out as usize),
            (tx.input.len(), tx.output.len())
        );
        assert_eq!(s.coinbase, tx.is_coinbase());
    }
    assert!(summaries[0].coinbase && !summaries[1].coinbase);
}

#[test]
fn parse_tx_rejects_trailing_bytes() {
    let mut bytes = pizza_bytes();
    bytes.push(0);
    assert_eq!(
        parse_tx(&bytes).unwrap_err(),
        ParseError::TrailingBytes { count: 1 }
    );
}

#[test]
fn parse_tx_rejects_every_truncation_of_a_segwit_transaction() {
    let raw = fixture("recent.bin");
    let block = parse_block(&raw).expect("parses");
    let tx = block
        .txs()
        .map(|(_, t)| t)
        .find(|t| t.has_witness())
        .unwrap();
    let bytes = tx.as_bytes();
    for cut in 0..bytes.len() {
        assert!(parse_tx(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    assert!(parse_tx(bytes).is_ok());
}

#[test]
fn parse_tx_rejects_bad_segwit_flag_and_superfluous_witness() {
    let segwit = {
        let raw = fixture("recent.bin");
        let block = parse_block(&raw).expect("parses");
        block
            .txs()
            .map(|(_, t)| t.as_bytes().to_vec())
            .find(|b| b[4] == 0)
            .unwrap()
    };
    let mut bad_flag = segwit.clone();
    bad_flag[5] = 2;
    assert_eq!(
        parse_tx(&bad_flag).unwrap_err(),
        ParseError::BadSegwitFlag { flag: 2 }
    );
    let tx = parse_tx(&segwit).unwrap();
    let witness_start = segwit.len() - 4 - witness_len(&tx);
    let mut superfluous = segwit[..witness_start].to_vec();
    superfluous.extend(std::iter::repeat_n(0u8, tx.input_count() as usize));
    superfluous.extend_from_slice(&segwit[segwit.len() - 4..]);
    assert_eq!(
        parse_tx(&superfluous).unwrap_err(),
        ParseError::SuperfluousWitness
    );
}

fn witness_len(tx: &abyss_core::parse::TxView<'_>) -> usize {
    tx.size() - tx.base_size() - 2
}

#[test]
fn parse_tx_rejects_non_canonical_compact_size() {
    let mut bytes = pizza_bytes();
    // Replace the single-byte input count 0x01 with the 3-byte form 0xfd 0x01 0x00.
    bytes.splice(4..5, [0xfd, 0x01, 0x00]);
    assert_eq!(
        parse_tx(&bytes).unwrap_err(),
        ParseError::NonCanonicalCompactSize
    );
}

#[test]
fn parse_tx_rejects_absurd_counts_without_allocating() {
    let mut bytes = vec![1, 0, 0, 0, 0xff];
    bytes.extend_from_slice(&u64::MAX.to_le_bytes());
    assert!(matches!(
        parse_tx(&bytes),
        Err(ParseError::NonCanonicalCompactSize | ParseError::CountTooLarge { .. })
    ));
    let mut bytes = vec![1, 0, 0, 0, 0xfe];
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        parse_tx(&bytes),
        Err(ParseError::CountTooLarge { .. })
    ));
}

#[test]
fn parse_block_rejects_truncation_trailing_bytes_and_bad_counts() {
    let raw = fixture("block_57043.bin");
    assert!(parse_block(&raw[..79]).is_err());
    assert!(parse_block(&raw[..raw.len() - 1]).is_err());
    let mut trailing = raw.clone();
    trailing.push(0);
    assert_eq!(
        parse_block(&trailing).unwrap_err(),
        ParseError::TrailingBytes { count: 1 }
    );
    let mut huge = raw[..80].to_vec();
    huge.extend_from_slice(&[0xfe, 0xff, 0xff, 0xff, 0x7f]);
    assert!(matches!(
        parse_block(&huge),
        Err(ParseError::CountTooLarge { .. })
    ));
}

fn exercise(bytes: &[u8]) {
    if let Ok(tx) = parse_tx(bytes) {
        let _ = (
            tx.txid(),
            tx.wtxid(),
            tx.weight(),
            tx.is_coinbase(),
            tx.value_out(),
        );
        assert_eq!(tx.inputs().count() as u32, tx.input_count());
        assert_eq!(tx.outputs().count() as u32, tx.output_count());
    }
    if let Ok(block) = parse_block(bytes) {
        let _ = block_txids(&block);
    }
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
        exercise(&bytes);
    }

    #[test]
    fn truncated_pizza_block_never_panics_and_errors(cut in 0usize..23_835) {
        let raw = fixture("block_57043.bin");
        prop_assert!(parse_block(&raw[..cut]).is_err());
        exercise(&raw[..cut]);
    }

    #[test]
    fn mutated_pizza_tx_never_panics(index in 0usize..23_800, value in any::<u8>()) {
        let mut bytes = pizza_bytes();
        let index = index % bytes.len();
        bytes[index] = value;
        exercise(&bytes);
    }

    #[test]
    fn roundtrip_matches_bitcoin_crate_for_accepted_mutations(index in 0usize..23_800, value in any::<u8>()) {
        let mut bytes = pizza_bytes();
        let index = index % bytes.len();
        bytes[index] = value;
        if let Ok(view) = parse_tx(&bytes) {
            if let Ok(tx) = deserialize::<Transaction>(&bytes) {
                prop_assert_eq!(view.txid(), tx.compute_txid());
            }
        }
    }
}
