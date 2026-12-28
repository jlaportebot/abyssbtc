use super::*;
use abyss_core::profile::{AgeBand, AGE_BANDS, SCRIPT_TYPES};
use abyss_core::{ScriptType, Txid};
use bitcoin::hashes::Hash;

fn hash(n: u32) -> BlockHash {
    let mut bytes = [0; 32];
    bytes[..4].copy_from_slice(&n.to_be_bytes());
    BlockHash::from_byte_array(bytes)
}

fn total(script_type: ScriptType, count: u32) -> ScriptTotal {
    ScriptTotal {
        script_type,
        count,
        value: u64::from(count) * 10,
    }
}

fn profile(height: u32) -> BlockProfile {
    BlockProfile {
        height,
        hash: hash(height),
        time: 1_000 + height,
        outputs: vec![total(ScriptType::P2tr, 2)],
        inputs: Vec::new(),
        op_return_bytes: u64::from(height),
        segwit_txs: 1,
        rbf_txs: 2,
        tx_count: 3,
        coin_days_destroyed: 0.5,
        age_bands: [AgeBand::default(); AGE_BANDS],
        largest: Vec::new(),
    }
}

fn filled(window: u32, heights: impl IntoIterator<Item = u32>, tip: u32) -> ProfileIndex {
    let index = ProfileIndex::new(window);
    for height in heights {
        index.note(tip, profile(height));
    }
    index
}

#[test]
fn keeps_only_the_window_below_the_tip() {
    let index = filled(3, 1..=10, 10);
    assert_eq!(index.series(0, 100).height, vec![8, 9, 10]);
    index.note(12, profile(12));
    assert_eq!(index.series(0, 100).height, vec![10, 12]);
    index.note(12, profile(2));
    assert!(!index.holds(2));
}

#[test]
fn a_window_of_nothing_keeps_nothing() {
    let index = filled(0, 1..=3, 3);
    assert!(index.series(0, 10).height.is_empty());
    assert_eq!(index.coverage(3), BlockProfileCoverage::default());
}

#[test]
fn coverage_counts_the_window_below_the_tip() {
    let index = filled(5, [6, 8, 10], 10);
    let want = BlockProfileCoverage {
        from: 7,
        to: 11,
        known: 2,
    };
    assert_eq!(index.coverage(11), want);
}

#[test]
fn a_fork_forgets_the_blocks_above_it_and_a_hash_must_match() {
    let index = filled(10, 1..=5, 5);
    index.forget_above(3);
    assert!(index.get(3, &hash(3)).is_some());
    assert!(index.get(3, &hash(4)).is_none());
    assert!(!index.holds(4));
}

#[test]
fn series_has_one_array_per_type_and_band() {
    let index = ProfileIndex::new(10);
    let mut first = profile(1);
    first.inputs = vec![total(ScriptType::P2wpkh, 4)];
    first.age_bands[7] = AgeBand {
        count: 4,
        value: 40,
    };
    let mut second = profile(3);
    second.outputs = vec![total(ScriptType::P2wpkh, 5), total(ScriptType::P2tr, 1)];
    index.note(3, first);
    index.note(3, second);
    let series = index.series(1, 3);
    assert_eq!(series.height, vec![1, 3]);
    assert_eq!(
        series.script_types,
        vec![ScriptType::P2wpkh, ScriptType::P2tr]
    );
    assert_eq!(series.outputs_count, vec![vec![0, 5], vec![2, 1]]);
    assert_eq!(series.outputs_value, vec![vec![0, 50], vec![20, 10]]);
    assert_eq!(series.inputs_count, vec![vec![4, 0], vec![0, 0]]);
    assert_eq!(series.age_count.len(), AGE_BANDS);
    assert_eq!(series.age_value[7], vec![40, 0]);
    assert_eq!(series.op_return_bytes, vec![1, 3]);
    assert!(index.series(3, 1).height.is_empty());
}

#[test]
fn a_full_window_of_full_profiles_stays_within_a_few_megabytes() {
    let large = LargeTx {
        txid: Txid::from_byte_array([1; 32]),
        value_out: 1,
        to_self: 0,
        fee: 1,
        vsize: 1,
        n_in: 1,
        n_out: 1,
    };
    let index = ProfileIndex::new(1_008);
    for height in 1..=1_008 {
        let mut full = profile(height);
        full.outputs = SCRIPT_TYPES.iter().map(|&k| total(k, 1)).collect();
        full.inputs = full.outputs.clone();
        full.largest = vec![large.clone(); 20];
        index.note(1_008, full);
    }
    let bytes = index.estimated_bytes();
    assert!(bytes < 4 * 1024 * 1024, "{bytes} bytes");
}

#[test]
fn a_range_without_profiles_answers_empty_arrays() {
    let series = filled(10, [5], 5).series(1, 4);
    assert!(series.height.is_empty() && series.script_types.is_empty());
    assert!(series.outputs_count.is_empty() && series.inputs_value.is_empty());
    assert_eq!(series.age_value, vec![Vec::<u64>::new(); AGE_BANDS]);
}
