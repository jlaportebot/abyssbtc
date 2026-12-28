use super::reference::{actual_blocks, reference_blocks, TestPool};
use super::views::{bucket_index, fee_tiers, weighted_percentile, HISTOGRAM_EDGES};
use super::*;
use abyss_core::hash::{OutPoint, ScriptHash, Txid};
use bitcoin::hashes::Hash;
use proptest::prelude::*;
use smallvec::{smallvec, SmallVec};
use std::collections::HashSet;
use std::sync::Arc;

fn txid(n: u64) -> Txid {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&n.to_be_bytes());
    bytes[31] = 0xab;
    Txid::from_byte_array(bytes)
}

fn script(n: u8) -> ScriptHash {
    ScriptHash([n; 32])
}

fn outpoint(n: u64, vout: u32) -> OutPoint {
    OutPoint {
        txid: txid(n),
        vout,
    }
}

/// Entry `n` paying `fee` for `vsize` vB, spending `spends` (external prevouts need ids >= 1_000_000).
fn entry(n: u64, fee: u64, vsize: u32, spends: &[OutPoint]) -> MempoolEntry {
    MempoolEntry {
        txid: txid(n),
        fee,
        vsize,
        weight: vsize * 4,
        time: 1_700_000_000 + n as u32,
        value_out: 50_000,
        parents: SmallVec::new(),
        spends: spends.iter().copied().collect(),
        scripts: SmallVec::new(),
        outputs: Box::default(),
        rbf: true,
    }
}

fn ext(n: u64) -> OutPoint {
    outpoint(1_000_000 + n, 0)
}

fn model_with(entries: Vec<MempoolEntry>) -> MempoolModel {
    let mut m = MempoolModel::new(MempoolConfig::default());
    m.bootstrap(entries);
    m
}

fn small_cfg(limit_weight: u32, blocks: usize) -> MempoolConfig {
    MempoolConfig {
        max_block_weight: limit_weight,
        coinbase_reserved_weight: 0,
        max_projected_blocks: blocks,
        ..MempoolConfig::default()
    }
}

fn pool_strategy() -> impl Strategy<Value = TestPool> {
    (1usize..120).prop_flat_map(|n| {
        let per_tx = (
            0u64..60_000,
            100u32..3_000,
            proptest::collection::vec(any::<u32>(), 0..4),
        );
        proptest::collection::vec(per_tx, n).prop_map(|rows| {
            let mut pool = TestPool {
                fee: vec![],
                vsize: vec![],
                weight: vec![],
                parents: vec![],
            };
            for (i, (fee, vsize, picks)) in rows.into_iter().enumerate() {
                let mut parents: Vec<u32> = if i == 0 {
                    vec![]
                } else {
                    picks.iter().map(|p| p % i as u32).collect()
                };
                parents.sort_unstable();
                parents.dedup();
                pool.fee.push(fee);
                pool.vsize.push(vsize);
                pool.weight.push(vsize * 4);
                pool.parents.push(parents);
            }
            pool
        })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn package_selection_matches_reference(pool in pool_strategy(), limit in 20_000u32..400_000) {
        let cfg = small_cfg(limit, 4);
        prop_assert_eq!(actual_blocks(&pool, &cfg), reference_blocks(&pool, &cfg));
    }

    #[test]
    fn weighted_percentile_matches_sorting(
        rows in proptest::collection::vec((0u32..50, 1u32..2_000), 1..200),
        p in 0.01f64..1.0,
    ) {
        let mut items: Vec<(f64, u32)> = rows.iter().map(|&(r, v)| (f64::from(r), v)).collect();
        let total: u64 = items.iter().map(|i| u64::from(i.1)).sum();
        let mut sorted = items.clone();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let target = (total as f64 * p).ceil().max(1.0);
        let mut acc = 0.0;
        let expected = sorted.iter().find(|i| { acc += f64::from(i.1); acc >= target }).map(|i| i.0);
        prop_assert_eq!(Some(weighted_percentile(&mut items, total, p)), expected);
    }

    #[test]
    fn every_transaction_lands_in_exactly_one_block(pool in pool_strategy(), limit in 20_000u32..400_000) {
        let blocks = actual_blocks(&pool, &small_cfg(limit, 4));
        let total: usize = blocks.iter().map(|b| b.len()).sum();
        prop_assert_eq!(total, pool.fee.len());
    }

    #[test]
    fn parents_never_land_after_their_children(pool in pool_strategy(), limit in 20_000u32..400_000) {
        let blocks = actual_blocks(&pool, &small_cfg(limit, 4));
        let block_of = |v: u32| blocks.iter().position(|b| b.contains_key(&v)).expect("placed");
        for (child, parents) in pool.parents.iter().enumerate() {
            for &p in parents {
                prop_assert!(block_of(p) <= block_of(child as u32));
            }
        }
    }
}

#[test]
fn selects_low_fee_parent_with_high_fee_child_together() {
    let parent = entry(1, 200, 200, &[ext(1)]); // 1 sat/vB
    let child = entry(2, 40_000, 200, &[outpoint(1, 0)]); // 200 sat/vB
    let rich = entry(3, 3_000, 200, &[ext(2)]); // 15 sat/vB
    let mut m = model_with(vec![parent, child, rich]);
    let snap = m.snapshot(10);
    let block = &snap.info.projected_blocks[0];
    assert_eq!(block.n_tx, 3);
    // Package rate (40200 / 400 = 100.5) is what the parent is mined at.
    assert_eq!(block.fee_range, [15.0, 100.5]);
}

#[test]
fn cpfp_parent_outranks_standalone_mid_fee_tx_when_block_is_tight() {
    let cfg = small_cfg(1_600, 2); // room for 400 vB
    let mut m = MempoolModel::new(cfg);
    m.bootstrap(vec![
        entry(1, 200, 200, &[ext(1)]),
        entry(2, 40_000, 200, &[outpoint(1, 0)]),
        entry(3, 3_000, 200, &[ext(2)]),
    ]);
    let snap = m.snapshot(10);
    assert_eq!(snap.info.projected_blocks[0].n_tx, 2);
    assert_eq!(snap.info.projected_blocks[0].total_fees, 40_200);
    assert_eq!(snap.info.projected_blocks[1].total_fees, 3_000);
}

#[test]
fn projected_blocks_respect_weight_limit_except_the_last() {
    let cfg = small_cfg(4_000, 3); // 1000 vB per block
    let entries: Vec<_> = (0..30)
        .map(|i| entry(i, 10_000 - i * 10, 250, &[ext(i)]))
        .collect();
    let mut m = MempoolModel::new(cfg);
    m.bootstrap(entries);
    let blocks = m.snapshot(1).info.projected_blocks.clone();
    assert_eq!(blocks.len(), 3);
    assert!(blocks[0].vsize <= 1_000 && blocks[1].vsize <= 1_000);
    assert_eq!(blocks.iter().map(|b| b.n_tx).sum::<u32>(), 30);
    assert_eq!(blocks[2].n_tx, 22);
}

#[test]
fn coinbase_weight_is_reserved_in_default_config() {
    let cfg = MempoolConfig::default();
    assert_eq!(
        cfg.max_block_weight - cfg.coinbase_reserved_weight,
        3_996_000
    );
    let mut m = MempoolModel::new(cfg);
    // 4 x 250 000 vB packages cannot all fit one block (each 1 000 000 WU)
    m.bootstrap((0..4).map(|i| entry(i, 1_000_000 - i, 250_000, &[ext(i)])));
    let blocks = m.snapshot(1).info.projected_blocks.clone();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].n_tx, 3);
}

#[test]
fn rbf_insert_evicts_conflict_and_its_descendants() {
    let mut m = model_with(vec![
        entry(1, 500, 200, &[ext(1)]),
        entry(2, 500, 200, &[outpoint(1, 0)]),
        entry(3, 500, 200, &[outpoint(2, 0)]),
        entry(4, 500, 200, &[ext(9)]),
    ]);
    let outcome = m.insert(entry(5, 5_000, 200, &[ext(1)]));
    let InsertOutcome::Inserted { evicted } = outcome else {
        panic!("expected insertion");
    };
    let mut evicted: Vec<Txid> = evicted.iter().map(|e| e.facts.txid).collect();
    evicted.sort();
    let mut expected = vec![txid(1), txid(2), txid(3)];
    expected.sort();
    assert_eq!(evicted, expected);
    assert_eq!(m.len(), 2);
    assert_eq!(m.spender_of(&ext(1)), Some(txid(5)));
    assert_eq!(m.spender_of(&outpoint(1, 0)), None);
}

#[test]
fn duplicate_insert_is_reported_and_ignored() {
    let mut m = model_with(vec![entry(1, 500, 200, &[ext(1)])]);
    assert_eq!(
        m.insert(entry(1, 999, 200, &[ext(1)])),
        InsertOutcome::AlreadyPresent
    );
    assert_eq!(m.get(&txid(1)).map(|e| e.fee), Some(500));
}

#[test]
fn remove_confirmed_drops_block_txs_and_conflicts_with_descendants() {
    let mut m = model_with(vec![
        entry(1, 500, 200, &[ext(1)]),
        entry(2, 500, 200, &[outpoint(1, 0)]),
        entry(3, 500, 200, &[ext(2)]),
        entry(4, 500, 200, &[outpoint(3, 0)]),
        entry(5, 500, 200, &[ext(5)]),
    ]);
    // Block confirms tx 1 and some other tx spending ext(2) (conflicting with 3).
    let summary = m.remove_confirmed(&[txid(1), txid(777)], &[ext(1), ext(2)]);
    assert_eq!(summary.confirmed, vec![txid(1)]);
    let mut conflicted: Vec<Txid> = summary.conflicted.iter().map(|e| e.facts.txid).collect();
    conflicted.sort();
    let mut expected = vec![txid(3), txid(4)];
    expected.sort();
    assert_eq!(conflicted, expected);
    assert_eq!(m.len(), 2);
    assert!(m.get(&txid(2)).is_some_and(|e| e.parents.is_empty()));
}

#[test]
fn reconcile_keeps_entries_inserted_after_the_snapshot_was_requested() {
    let mut m = model_with(vec![entry(1, 500, 200, &[ext(1)])]);
    let as_of = m.generation();
    m.insert(entry(2, 500, 200, &[ext(2)]));
    let core: HashSet<Txid> = HashSet::new();
    let diff = m.reconcile(&core, as_of);
    assert_eq!(diff.removed, vec![txid(1)]);
    assert!(m.get(&txid(2)).is_some());
    let later = m.reconcile(&core, m.generation());
    assert_eq!(later.removed, vec![txid(2)]);
}

#[test]
fn reconcile_drops_stale_and_reports_missing() {
    let mut m = model_with(vec![
        entry(1, 500, 200, &[ext(1)]),
        entry(2, 500, 200, &[ext(2)]),
    ]);
    let core: HashSet<Txid> = [txid(2), txid(3), txid(4)].into_iter().collect();
    let diff = m.reconcile(&core, m.generation());
    assert_eq!(diff.removed, vec![txid(1)]);
    let mut missing = diff.missing;
    missing.sort();
    assert_eq!(missing, vec![txid(3), txid(4)]);
    assert_eq!(m.len(), 1);
    assert_eq!(m.spender_of(&ext(1)), None);
}

#[test]
fn child_inserted_before_parent_is_linked_when_parent_arrives() {
    let mut m = MempoolModel::new(MempoolConfig::default());
    m.insert(entry(2, 40_000, 200, &[outpoint(1, 0), outpoint(1, 1)]));
    assert!(m.get(&txid(2)).is_some_and(|e| e.parents.is_empty()));
    m.insert(entry(1, 200, 200, &[ext(1)]));
    assert_eq!(
        m.get(&txid(2)).map(|e| e.parents.to_vec()),
        Some(vec![txid(1)])
    );
    let snap = m.snapshot(1);
    assert_eq!(snap.info.projected_blocks[0].fee_range, [100.5, 100.5]);
    m.remove_confirmed(&[txid(1)], &[]);
    assert!(m.get(&txid(2)).is_some_and(|e| e.parents.is_empty()));
}

#[test]
fn script_index_tracks_insert_and_removal() {
    let mut a = entry(1, 500, 200, &[ext(1)]);
    a.scripts = smallvec![script(1), script(2), script(1)];
    let mut b = entry(2, 500, 200, &[ext(2)]);
    b.scripts = smallvec![script(2)];
    let mut m = model_with(vec![a, b]);
    assert_eq!(m.txids_for_script(&script(1)).to_vec(), vec![txid(1)]);
    assert_eq!(m.txids_for_script(&script(2)).len(), 2);
    m.remove_confirmed(&[txid(1)], &[]);
    assert!(m.txids_for_script(&script(1)).is_empty());
    assert_eq!(m.txids_for_script(&script(2)).to_vec(), vec![txid(2)]);
}

#[test]
fn histogram_bucket_edges_are_inclusive_lower_bounds() {
    assert_eq!(HISTOGRAM_EDGES[bucket_index(100, 100)], 1.0);
    assert_eq!(HISTOGRAM_EDGES[bucket_index(199, 100)], 1.0);
    assert_eq!(HISTOGRAM_EDGES[bucket_index(200, 100)], 2.0);
    assert_eq!(HISTOGRAM_EDGES[bucket_index(700, 100)], 6.0); // 7 sat/vB -> bucket 6
    assert_eq!(HISTOGRAM_EDGES[bucket_index(800, 100)], 8.0);
    assert_eq!(HISTOGRAM_EDGES[bucket_index(12_499, 100)], 100.0);
    assert_eq!(HISTOGRAM_EDGES[bucket_index(12_500, 100)], 125.0);
    assert_eq!(
        HISTOGRAM_EDGES[bucket_index(5, 100)],
        0.0,
        "below the first edge above zero"
    );
    assert_eq!(HISTOGRAM_EDGES[bucket_index(1_000_000, 100)], 2000.0);
    let edge = |fee, vsize| HISTOGRAM_EDGES[bucket_index(fee, vsize)];
    assert_eq!(edge(9, 100), 0.0);
    assert_eq!(edge(10, 100), 0.1);
    assert_eq!(edge(29, 100), 0.2);
    assert_eq!(edge(74, 100), 0.5);
    assert_eq!(edge(75, 100), 0.75);
}

#[test]
fn histogram_is_descending_and_sums_to_pool_vsize() {
    let mut m = model_with(vec![
        entry(1, 200, 200, &[ext(1)]),   // 1
        entry(2, 5_000, 250, &[ext(2)]), // 20
        entry(3, 5_100, 250, &[ext(3)]), // 20.4
        entry(4, 500_000, 250, &[ext(4)]),
    ]);
    let info = m.snapshot(1).info.clone();
    assert_eq!(
        info.fee_histogram,
        vec![[2000.0, 250.0], [20.0, 500.0], [1.0, 200.0]]
    );
    let total: f64 = info.fee_histogram.iter().map(|b| b[1]).sum();
    assert_eq!(total as u64, info.vsize);
}

#[test]
fn empty_pool_snapshot_is_all_zero_with_minimum_fee() {
    let mut m = MempoolModel::new(MempoolConfig::default());
    let snap = m.snapshot(42);
    assert_eq!(snap.stats.count, 0);
    assert_eq!(snap.stats.min_fee_rate, 0.0);
    assert!(snap.info.projected_blocks.is_empty());
    assert!(snap.info.fee_histogram.is_empty());
    assert!(snap.recent.is_empty());
    assert_eq!(snap.info.updated_at, 42);
    assert_eq!(snap.fees.fastest, 0.1);
    assert_eq!(snap.fees.minimum, 0.1);
}

#[test]
fn pool_fitting_one_block_collapses_all_fee_tiers_to_minimum() {
    let mut m = model_with(vec![
        entry(1, 20_000, 200, &[ext(1)]),
        entry(2, 600, 200, &[ext(2)]), // 3 sat/vB
    ]);
    let fees = m.snapshot(1).fees;
    assert_eq!(fees.minimum, 0.1);
    assert_eq!(
        [fees.fastest, fees.half_hour, fees.hour, fees.economy],
        [0.1; 4]
    );
}

#[test]
fn fee_tiers_follow_block_medians_and_stay_monotonic() {
    let blocks = [(50.0, 40.0), (30.0, 20.0), (35.0, 10.0), (5.0, 2.0)];
    let fees = fee_tiers(&blocks, 1.0);
    assert_eq!(fees.fastest, 50.0);
    assert_eq!(fees.half_hour, 30.0);
    assert_eq!(fees.hour, 30.0, "clamped to half_hour");
    assert_eq!(fees.economy, 2.0);
    assert_eq!(fees.minimum, 1.0);
}

#[test]
fn fee_tiers_never_drop_below_minimum() {
    let fees = fee_tiers(&[(0.5, 0.2), (0.4, 0.1)], 0.0);
    assert!([fees.fastest, fees.half_hour, fees.hour, fees.economy]
        .iter()
        .all(|&f| f >= fees.minimum));
}

#[test]
fn congested_pool_fees_are_monotonic() {
    let cfg = small_cfg(40_000, 8); // 10 000 vB blocks
    let mut m = MempoolModel::new(cfg);
    m.bootstrap((0..400u64).map(|i| entry(i, 250 * (1 + (i * 37) % 97), 250, &[ext(i)])));
    let f = m.snapshot(1).fees;
    assert!(f.fastest >= f.half_hour && f.half_hour >= f.hour);
    assert!(f.hour >= f.economy && f.economy >= f.minimum);
    assert!(f.fastest > f.minimum);
}

#[test]
fn stats_match_pool_contents() {
    let mut m = model_with(vec![
        entry(1, 400, 200, &[ext(1)]),
        entry(2, 1_000, 250, &[ext(2)]),
    ]);
    let s = m.snapshot(1).stats;
    assert_eq!((s.count, s.vsize, s.total_fee), (2, 450, 1_400));
    assert_eq!(s.min_fee_rate, 2.0);
}

#[test]
fn recent_is_newest_first_and_capped() {
    let mut m = model_with((0..250).map(|i| entry(i, 500, 200, &[ext(i)])).collect());
    let recent = m.snapshot(1).recent.clone();
    assert_eq!(recent.len(), 200);
    assert_eq!(recent[0].txid, txid(249));
    assert_eq!(recent[199].txid, txid(50));
    assert!(recent.windows(2).all(|w| w[0].time >= w[1].time));
}

#[test]
fn snapshot_is_cached_until_the_pool_changes() {
    let mut m = model_with(vec![entry(1, 500, 200, &[ext(1)])]);
    assert!(m.is_dirty());
    let a = m.snapshot(1);
    assert!(!m.is_dirty());
    assert!(Arc::ptr_eq(&a, &m.snapshot(99)));
    m.insert(entry(2, 500, 200, &[ext(2)]));
    assert!(m.is_dirty());
    let b = m.snapshot(100);
    assert_eq!((b.stats.count, b.info.updated_at), (2, 100));
}

#[test]
fn slot_reuse_after_removal_keeps_indexes_consistent() {
    let mut m = model_with(vec![
        entry(1, 500, 200, &[ext(1)]),
        entry(2, 500, 200, &[outpoint(1, 0)]),
    ]);
    m.remove_confirmed(&[txid(1)], &[]);
    m.insert(entry(3, 700, 200, &[ext(3)]));
    assert_eq!(m.len(), 2);
    assert_eq!(m.snapshot(1).stats.count, 2);
    assert_eq!(m.spender_of(&ext(3)), Some(txid(3)));
    assert_eq!(m.spender_of(&ext(1)), None);
}

#[test]
fn incremental_aggregates_match_a_recount_after_churn() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let all: Vec<MempoolEntry> = (0..400u64)
        .map(|n| {
            let mut spends = vec![ext(n)];
            if n > 5 && rng.next() % 3 == 0 {
                spends.push(outpoint(n - 1 - rng.next() % 5, n as u32));
            }
            entry(
                n,
                200 + rng.next() % 40_000,
                110 + (rng.next() % 900) as u32,
                &spends,
            )
        })
        .collect();
    let mut m = MempoolModel::new(MempoolConfig::default());
    m.bootstrap(all.iter().cloned());
    m.snapshot(1);
    let confirmed: Vec<Txid> = (0..400).step_by(7).map(txid).collect();
    m.remove_confirmed(&confirmed, &[ext(3), ext(100)]);
    let snapshot_generation = m.generation();
    let late = entry(900, 90_000, 150, &[ext(5), ext(6)]);
    m.insert(late.clone());
    m.reconcile(
        &all.iter().skip(40).map(|e| e.txid).collect::<HashSet<_>>(),
        snapshot_generation,
    );
    let snap = m.snapshot(2);

    let live: Vec<&MempoolEntry> = all.iter().filter(|e| m.get(&e.txid).is_some()).collect();
    assert_eq!(snap.stats.count as usize, m.len());
    assert_eq!(
        snap.stats.vsize,
        live.iter().map(|e| u64::from(e.vsize)).sum::<u64>() + 150
    );
    let lowest = live
        .iter()
        .map(|e| e.fee_rate())
        .fold(f64::INFINITY, f64::min);
    assert_eq!(snap.stats.min_fee_rate, abyss_core::fee::round_rate(lowest));
    let mut newest: Vec<u32> = live.iter().map(|e| e.time).collect();
    newest.push(late.time);
    newest.sort_unstable_by(|a, b| b.cmp(a));
    newest.truncate(RECENT_LIMIT);
    let got: Vec<u32> = snap.recent.iter().map(|r| r.time).collect();
    assert_eq!(got, newest);
    let hist_total: f64 = snap.info.fee_histogram.iter().map(|b| b[1]).sum();
    assert_eq!(hist_total as u64, snap.stats.vsize);
}

/// Deterministic xorshift for the benchmark.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn synthetic_entries(count: u64) -> Vec<MempoolEntry> {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut out: Vec<MempoolEntry> = Vec::with_capacity(count as usize);
    for n in 0..count {
        let vsize = (110.0 + 140.0 * (-rng.unit().ln())).min(40_000.0) as u32;
        let rate = (1.0 + (rng.unit() * 4.0).exp2() * rng.unit() * 6.0).min(3_000.0);
        let mut spends = vec![ext(n)];
        if n > 10 && rng.unit() < 0.25 {
            let parent = n - 1 - rng.next() % 10;
            spends.push(outpoint(parent, n as u32));
        }
        let mut e = entry(n, (rate * f64::from(vsize)) as u64, vsize, &spends);
        e.scripts = smallvec![script((n % 251) as u8), script((n % 241) as u8)];
        out.push(e);
    }
    out
}

fn resident_kb() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: u64 = statm
        .split_whitespace()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    pages * 4
}

#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn bench_snapshot_of_60k_entries() {
    const COUNT: u64 = 60_000;
    let entries = synthetic_entries(COUNT);
    let rss_before = resident_kb();
    let started = std::time::Instant::now();
    let mut m = MempoolModel::new(MempoolConfig::default());
    m.bootstrap(entries);
    let load = started.elapsed();
    let rss_after = resident_kb();
    let mut times = Vec::new();
    for round in 0..15 {
        m.insert(entry(COUNT + round, 1_000, 200, &[ext(COUNT + round)]));
        let t = std::time::Instant::now();
        let snap = m.snapshot(1);
        times.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(snap.stats.count as u64, COUNT + round + 1);
    }
    let snap = m.snapshot(1);
    times.sort_by(f64::total_cmp);
    println!(
        "BENCH n={} load={:?} snapshot ms: min={:.1} median={:.1} max={:.1} blocks={} vsize={}",
        m.len(),
        load,
        times[0],
        times[times.len() / 2],
        times[times.len() - 1],
        snap.info.projected_blocks.len(),
        snap.info.vsize
    );
    println!(
        "BENCH fees={:?} est_bytes/entry={} rss_delta_kb/entry={:.0}",
        snap.fees,
        m.estimated_bytes() / m.len(),
        (rss_after.saturating_sub(rss_before)) as f64 * 1024.0 / m.len() as f64
    );
}

#[test]
fn projected_block_packs_match_the_summary() {
    let mut m = MempoolModel::new(small_cfg(4_000_000, 2));
    let entries: Vec<_> = (0..40)
        .map(|i| entry(i, 10_000 - i * 200, 200, &[ext(i)]))
        .collect();
    m.bootstrap(entries);
    let snap = m.snapshot(1);
    assert_eq!(snap.info.projected_blocks.len(), 1);
    assert_eq!(snap.packs.len(), 1);
    let block = &snap.info.projected_blocks[0];
    let pack = &snap.packs[0];
    assert_eq!(pack.txids.len(), block.n_tx as usize);
    assert_eq!(pack.vsizes.iter().sum::<u32>() as u64, block.vsize);
    assert!(pack.effective_rates);
    // Independent txs are selected at their own rate, highest first.
    assert!(pack.fee_rates.windows(2).all(|w| w[0] >= w[1]));
    assert_eq!(pack.txids, (0..40).map(txid).collect::<Vec<_>>());
}

#[test]
fn cpfp_pair_carries_the_package_rate_for_both() {
    let mut m = MempoolModel::new(small_cfg(1_600, 1));
    m.bootstrap(vec![
        entry(1, 200, 200, &[ext(1)]),
        entry(2, 40_000, 200, &[outpoint(1, 0)]),
    ]);
    let snap = m.snapshot(10);
    assert_eq!(snap.info.projected_blocks.len(), 1);
    assert_eq!(snap.packs.len(), 1);
    let block = &snap.info.projected_blocks[0];
    assert_eq!(block.n_tx, 2);
    assert_eq!(block.vsize, 400);
    let pack = &snap.packs[0];
    assert_eq!(pack.txids.len(), 2);
    assert_eq!(pack.vsizes.iter().sum::<u32>() as u64, block.vsize);
    assert!(pack.effective_rates);
    // Both members of the package were selected at the package rate.
    let pkg = 40_200.0 / 400.0;
    assert!((pack.fee_rates[0] as f64 - pkg).abs() < 0.01);
    assert!((pack.fee_rates[1] as f64 - pkg).abs() < 0.01);
}

#[test]
fn a_recommended_rate_is_rounded_up_never_down() {
    let blocks = [(2.001, 2.0), (0.20501, 0.2), (0.015_001, 0.012_301)];
    let fees = fee_tiers(&blocks, 0.010_01);
    assert_eq!(fees.fastest, 2.01);
    assert_eq!(fees.half_hour, 0.206);
    assert_eq!(fees.hour, 0.0151);
    assert_eq!(fees.economy, 0.0124);
    assert_eq!(fees.minimum, 0.0101);
}

#[test]
fn a_projected_block_recommends_its_exact_median_rounded_up() {
    let mut m = MempoolModel::new(small_cfg(400_000, 8));
    // 0.20501 sat/vB fills the first block; a cheaper transaction needs a second one.
    m.bootstrap(vec![
        entry(1, 20_501, 100_000, &[ext(1)]),
        entry(2, 10_000, 100_000, &[ext(2)]),
    ]);
    m.set_fee_floor(100);
    let snap = m.snapshot(1);
    assert!(snap.info.projected_blocks.len() >= 2, "two blocks");
    assert_eq!(snap.info.projected_blocks[0].median_fee_rate, 0.205);
    assert_eq!(snap.fees.fastest, 0.206);
}

/// How long probing an address' unspent outputs takes; run with `--ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn time_probing_100_000_outpoints() {
    let pool = (0..50_000u64).map(|n| entry(n, 500, 200, &[ext(n)]));
    let m = model_with(pool.collect());
    let sh = abyss_core::ScriptHash([9; 32]);
    for (label, first) in [("no hits", 1_000_000), ("every one spent", 0)] {
        let probes = (first..first + 100_000).map(ext);
        let started = std::time::Instant::now();
        let found = m.touching(&sh, probes).txids.len();
        println!("{label}: {found} found in {:?}", started.elapsed());
    }
}

#[test]
fn the_purge_floor_is_rounded_up_like_the_minimum_fee() {
    let mut m = MempoolModel::new(MempoolConfig::default());
    m.set_fee_floor(1_234);
    let snap = m.snapshot(1);
    assert_eq!(snap.info.purge_fee_rate, 1.24, "1.23 would be refused");
    assert_eq!(snap.fees.minimum, snap.info.purge_fee_rate);
}
