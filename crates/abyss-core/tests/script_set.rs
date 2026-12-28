//! `scan_outputs_of` finds, for many scripts in one pass, what `scan_outputs` finds for each.

use abyss_core::parse::{parse_block, BlockView};
use abyss_core::scan::{scan_outputs, scan_outputs_of, FundingHit, ScriptSet};
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn fixture() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/recent.bin");
    std::fs::read(path).expect("fixture recent.bin")
}

/// Every distinct script the block pays, in block order.
fn paid_scripts(block: &BlockView<'_>) -> Vec<Vec<u8>> {
    let mut seen = BTreeSet::new();
    block
        .txs()
        .flat_map(|(_, tx)| {
            tx.outputs()
                .map(|o| o.script_pubkey().to_vec())
                .collect::<Vec<_>>()
        })
        .filter(|s| seen.insert(s.clone()))
        .collect()
}

fn one_by_one(block: &BlockView<'_>, scripts: &[Vec<u8>]) -> Vec<(usize, FundingHit)> {
    let mut hits: Vec<(usize, FundingHit)> = scripts
        .iter()
        .enumerate()
        .flat_map(|(i, s)| scan_outputs(block, s).into_iter().map(move |h| (i, h)))
        .collect();
    hits.sort_by_key(|(_, h)| (h.tx_index, h.vout));
    hits
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn a_set_finds_what_single_scans_find(
        picks in proptest::collection::vec(any::<proptest::sample::Index>(), 0..40),
        misses in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..80), 0..5),
    ) {
        let raw = fixture();
        let block = parse_block(&raw).expect("parses");
        let paid = paid_scripts(&block);
        let mut scripts: Vec<Vec<u8>> = picks.iter().map(|p| p.get(&paid).clone()).collect();
        scripts.extend(misses);
        let mut seen = BTreeSet::new();
        scripts.retain(|s| seen.insert(s.clone()));
        let set = ScriptSet::new(scripts.iter().map(Vec::as_slice));
        prop_assert_eq!(scan_outputs_of(&block, &set), one_by_one(&block, &scripts));
    }
}

#[test]
fn a_script_given_twice_is_reported_under_its_first_index() {
    let raw = fixture();
    let block = parse_block(&raw).expect("parses");
    let script = paid_scripts(&block).remove(0);
    let set = ScriptSet::new([script.as_slice(), script.as_slice()]);
    let hits = scan_outputs_of(&block, &set);
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|(i, _)| *i == 0));
}

#[test]
fn an_empty_set_finds_nothing() {
    let raw = fixture();
    let block = parse_block(&raw).expect("parses");
    assert!(scan_outputs_of(&block, &ScriptSet::new([])).is_empty());
}
