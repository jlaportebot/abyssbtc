//! Network analytics computed from the in-memory header chain.
//!
//! [`compute`] makes a single O(n) pass over the headers: difficulty is resolved once per
//! distinct `bits` value (bits only change at epoch boundaries on mainnet), and the info,
//! epoch and day tables are built in that same pass. Everything is pure - no upstream calls.

use abyss_core::api::{
    EpochProgress, HalvingInfo, NetworkDay, NetworkEpoch, NetworkInfo, RecentWindows, SupplyInfo,
};
use bitcoin::{CompactTarget, Target};
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::sync::Arc;

/// One block's header fields used by the network analytics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderFacts {
    pub time: u32,
    pub bits: u32,
}

/// Everything `/api/network*` serves, computed in one pass over the chain.
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkData {
    pub info: NetworkInfo,
    pub epochs: Vec<NetworkEpoch>,
    pub days: Vec<NetworkDay>,
}

/// One cached `compute` result, split into reference-counted parts so a request clones one
/// [`Arc`] handle instead of copying thousands of rows.
#[derive(Debug, Clone)]
pub(crate) struct NetworkSnapshot {
    pub info: Arc<NetworkInfo>,
    pub epochs: Arc<Vec<NetworkEpoch>>,
    pub days: Arc<Vec<NetworkDay>>,
}

/// Blocks in a difficulty epoch.
const EPOCH_LEN: u32 = 2_016;
/// Seconds in a UTC day.
const SECONDS_PER_DAY: u32 = 86_400;
/// Blocks between subsidy halvings.
const HALVING_INTERVAL: u32 = 210_000;
/// `getnetworkhashps` window sizes, in blocks.
const DAY_WINDOW: u32 = 144;
const WEEK_WINDOW: u32 = 1_008;
const MONTH_WINDOW: u32 = 4_320;
/// Target length of an epoch, in seconds (2 016 blocks x 600 s).
const EPOCH_TARGET_SECONDS: f64 = 1_209_600.0;
/// Clamped actual-timespan bounds for the retarget projection.
const RETARGET_MIN_SECONDS: f64 = 302_400.0;
const RETARGET_MAX_SECONDS: f64 = 4_838_400.0;
/// Default block spacing used when the epoch average is unknown (600 s).
const DEFAULT_BLOCK_SPACING: f64 = 600.0;
/// Intervals measured per epoch (one per block except the first).
const INTERVALS_PER_EPOCH: f64 = 2_015.0;
/// Initial block subsidy, sats.
const INITIAL_SUBSIDY: u64 = 5_000_000_000;
/// Scheduled issuance ceiling, sats.
const MAX_SUPPLY: u64 = 2_099_999_997_690_000;
/// From the 64th halving on the subsidy is zero: shifts at or past 64 bits panic.
const MAX_SUBSIDY_ERA: u32 = 64;
/// Block work = `difficulty * 2^48 / 65535`.
const WORK_SCALE: f64 = 281_474_976_710_656.0 / 65_535.0;

/// Difficulty of one `bits` value, resolved once per distinct value.
fn difficulty_of(bits: u32, cache: &mut FxHashMap<u32, f64>) -> f64 {
    *cache.entry(bits).or_insert_with(|| {
        let compact = CompactTarget::from_consensus(bits);
        Target::from_compact(compact).difficulty_float()
    })
}

/// Block work for a difficulty.
#[must_use]
fn work_of(difficulty: f64) -> f64 {
    difficulty * WORK_SCALE
}

/// Subsidy paid at `height`, sats.
fn subsidy_at(height: u32) -> u64 {
    let era = height / HALVING_INTERVAL;
    if era >= MAX_SUBSIDY_ERA {
        return 0;
    }
    INITIAL_SUBSIDY >> era
}

/// All fields [`close_epoch`] needs to build one [`NetworkEpoch`] row.
struct EpochSpan {
    index: u32,
    start_height: u32,
    start_time: u32,
    start_difficulty: f64,
    end_height: u32,
    end_time: u32,
    end_difficulty: f64,
    previous_difficulty: Option<f64>,
    tip_height: u32,
}

/// Close the current epoch if `height` is its final block or the chain tip, appending it.
fn close_epoch(epochs: &mut Vec<NetworkEpoch>, span: &EpochSpan) -> bool {
    let is_final = span.end_height % EPOCH_LEN == EPOCH_LEN - 1;
    if !is_final && span.end_height != span.tip_height {
        return false;
    }
    let avg = (span.end_height > span.start_height)
        .then_some(())
        .and_then(|()| {
            let span_s = i64::from(span.end_time) - i64::from(span.start_time);
            let intervals = u64::from(span.end_height - span.start_height) as f64;
            (span_s > 0 && intervals > 0.0).then_some(span_s as f64 / intervals)
        });
    let change = span
        .previous_difficulty
        .and_then(|previous| (previous > 0.0).then_some(span.end_difficulty / previous - 1.0));
    epochs.push(NetworkEpoch {
        epoch: span.index,
        start_height: span.start_height,
        end_height: span.end_height,
        start_time: span.start_time,
        end_time: span.end_time,
        difficulty: span.start_difficulty,
        avg_block_time: avg,
        hashrate: avg.map(|avg| work_of(span.start_difficulty) / avg),
        change,
    });
    true
}

/// Record one block in its day bucket.
fn collect_day(days: &mut BTreeMap<u32, DayBucket>, time: u32, height: u32, difficulty: f64) {
    let day = time / SECONDS_PER_DAY;
    let bucket = days.entry(day).or_insert_with(|| DayBucket {
        first_height: height,
        last_height: height,
        blocks: 0,
        total_work: 0.0,
    });
    bucket.blocks += 1;
    bucket.last_height = height;
    bucket.total_work += work_of(difficulty);
}

/// Accumulated facts for one day bucket.
#[derive(Debug, Default)]
struct DayBucket {
    blocks: u32,
    first_height: u32,
    last_height: u32,
    total_work: f64,
}

/// Mutable context carried through the single [`compute`] pass.
struct PassCtx {
    difficulties: Vec<f64>,
    bits_cache: FxHashMap<u32, f64>,
    issued: u64,
    epochs: Vec<NetworkEpoch>,
    epoch_start_height: u32,
    epoch_start_time: u32,
    epoch_start_difficulty: f64,
    days: BTreeMap<u32, DayBucket>,
}

impl PassCtx {
    fn new(facts: &[HeaderFacts]) -> Self {
        Self {
            difficulties: Vec::with_capacity(facts.len()),
            bits_cache: FxHashMap::default(),
            issued: 0,
            epochs: Vec::new(),
            epoch_start_height: 0,
            epoch_start_time: facts[0].time,
            epoch_start_difficulty: 0.0,
            days: BTreeMap::new(),
        }
    }

    /// Process one block: record difficulty, subsidy, day bucket, and maybe close an epoch.
    fn record_block(&mut self, entry: &HeaderFacts, height: u32, tip_height: u32) {
        let difficulty = difficulty_of(entry.bits, &mut self.bits_cache);
        self.difficulties.push(difficulty);
        self.issued = self.issued.saturating_add(subsidy_at(height));
        if height % EPOCH_LEN == 0 {
            self.epoch_start_height = height;
            self.epoch_start_time = entry.time;
            self.epoch_start_difficulty = difficulty;
        }
        collect_day(&mut self.days, entry.time, height, difficulty);
        let previous_difficulty = (height >= EPOCH_LEN).then(|| {
            let previous_index = height - EPOCH_LEN;
            self.difficulties[usize::try_from(previous_index).expect("epoch start fits")]
        });
        let span = EpochSpan {
            index: height / EPOCH_LEN,
            start_height: self.epoch_start_height,
            start_time: self.epoch_start_time,
            start_difficulty: self.epoch_start_difficulty,
            end_height: height,
            end_time: entry.time,
            end_difficulty: difficulty,
            previous_difficulty,
            tip_height,
        };
        close_epoch(&mut self.epochs, &span);
    }
}

/// Assemble the `NetworkInfo` served at `GET /api/network`.
fn build_network_info(
    facts_tip: &HeaderFacts,
    tip_height: u32,
    difficulty: f64,
    issued: u64,
    facts: &[HeaderFacts],
    difficulties: &[f64],
) -> NetworkInfo {
    let (hashrate_day, block_time_day) = window_stats(facts, difficulties, tip_height, DAY_WINDOW);
    let (hashrate_week, block_time_week) =
        window_stats(facts, difficulties, tip_height, WEEK_WINDOW);
    let (hashrate_month, block_time_month) =
        window_stats(facts, difficulties, tip_height, MONTH_WINDOW);
    let epoch = tip_epoch_progress(tip_height, facts, difficulty, difficulties);
    let halving = halving_info(tip_height, facts);
    NetworkInfo {
        height: tip_height,
        time: facts_tip.time,
        difficulty,
        hashrate: RecentWindows {
            day: hashrate_day,
            week: hashrate_week,
            month: hashrate_month,
        },
        block_time: RecentWindows {
            day: block_time_day,
            week: block_time_week,
            month: block_time_month,
        },
        epoch,
        halving,
        supply: supply_info(issued),
    }
}

/// Analytics of a chain whose element 0 is the genesis block and whose last element is the tip.
/// `None` for an empty slice.
pub fn compute(facts: &[HeaderFacts]) -> Option<NetworkData> {
    let tip = facts.len().checked_sub(1)?;
    let tip_height = u32::try_from(tip).expect("header count fits in u32");
    let mut ctx = PassCtx::new(facts);
    for (h, entry) in facts.iter().enumerate() {
        let height = u32::try_from(h).expect("header count fits in u32");
        ctx.record_block(entry, height, tip_height);
    }
    ctx.days.remove(&(facts[tip].time / SECONDS_PER_DAY));

    let facts_tip = &facts[tip];
    let difficulty = ctx.difficulties[tip];
    let info = build_network_info(
        facts_tip,
        tip_height,
        difficulty,
        ctx.issued,
        facts,
        &ctx.difficulties,
    );
    Some(NetworkData {
        info,
        epochs: ctx.epochs,
        days: build_days(ctx.days, &ctx.difficulties),
    })
}

/// Hashrate and mean block time over the last `n` blocks ending at the tip.
fn window_stats(
    facts: &[HeaderFacts],
    difficulties: &[f64],
    tip_height: u32,
    n: u32,
) -> (f64, f64) {
    let n = n.min(tip_height);
    if n == 0 {
        return (0.0, 0.0);
    }
    let start = tip_height - n;
    let first_time = i64::from(facts[start as usize].time);
    let mut sum_work = 0.0;
    let mut min_time = first_time;
    let mut max_time = first_time;
    // Work of the last `n` blocks (start+1..=tip) over the span from time[start] to time[tip].
    for h in (start + 1)..=tip_height {
        let entry = &facts[h as usize];
        sum_work += work_of(difficulties[h as usize]);
        let time = i64::from(entry.time);
        if time < min_time {
            min_time = time;
        } else if time > max_time {
            max_time = time;
        }
    }
    let span = max_time - min_time;
    let hashrate = if span == 0 {
        0.0
    } else {
        sum_work / span as f64
    };
    let block_time = i64::from(facts[tip_height as usize].time) - first_time;
    (hashrate, block_time as f64 / n as f64)
}

/// Epoch progress of the tip.
fn tip_epoch_progress(
    tip_height: u32,
    facts: &[HeaderFacts],
    difficulty: f64,
    difficulties: &[f64],
) -> EpochProgress {
    let index = tip_height / EPOCH_LEN;
    let start_height = index * EPOCH_LEN;
    let blocks_mined = tip_height - start_height + 1;
    let blocks_left = start_height + EPOCH_LEN - tip_height;
    let epoch_avg = epoch_avg_block_time(tip_height, start_height, facts);
    let difficulty_change = epoch_avg.map(retarget_change);
    let retarget_eta = retarget_eta(tip_height, blocks_left, facts, epoch_avg);
    let previous_change = previous_change(index, start_height, difficulty, difficulties);
    EpochProgress {
        index,
        start_height,
        retarget_height: start_height + EPOCH_LEN,
        blocks_mined,
        blocks_left,
        avg_block_time: epoch_avg,
        difficulty_change,
        retarget_eta,
        previous_change,
    }
}

/// Mean seconds per block inside the current epoch (from epoch start to tip).
fn epoch_avg_block_time(tip_height: u32, start_height: u32, facts: &[HeaderFacts]) -> Option<f64> {
    (tip_height > start_height).then_some(()).and_then(|()| {
        let span = i64::from(facts[tip_height as usize].time)
            - i64::from(facts[start_height as usize].time);
        let intervals = u64::from(tip_height - start_height) as f64;
        (span > 0 && intervals > 0.0).then_some(span as f64 / intervals)
    })
}

/// Projected difficulty change for the next retarget from the epoch average.
fn retarget_change(avg: f64) -> f64 {
    EPOCH_TARGET_SECONDS
        / (avg * INTERVALS_PER_EPOCH).clamp(RETARGET_MIN_SECONDS, RETARGET_MAX_SECONDS)
        - 1.0
}

/// ETA (unix seconds) for the next retarget.
fn retarget_eta(
    tip_height: u32,
    blocks_left: u32,
    facts: &[HeaderFacts],
    epoch_avg: Option<f64>,
) -> u32 {
    let spacing = epoch_avg.unwrap_or(DEFAULT_BLOCK_SPACING);
    (facts[tip_height as usize].time as f64 + u64::from(blocks_left) as f64 * spacing).round()
        as u32
}

/// Difficulty change versus the previous epoch, if any.
fn previous_change(
    index: u32,
    start_height: u32,
    difficulty: f64,
    difficulties: &[f64],
) -> Option<f64> {
    (index > 0).then_some(()).and_then(|()| {
        let previous_index = u64::from(start_height) - u64::from(EPOCH_LEN);
        let previous = difficulties[usize::try_from(previous_index).expect("epoch start fits")];
        (previous > 0.0).then_some(difficulty / previous - 1.0)
    })
}

/// The next subsidy halving relative to the tip.
fn halving_info(tip_height: u32, facts: &[HeaderFacts]) -> HalvingInfo {
    let halving_height = (tip_height / HALVING_INTERVAL + 1) * HALVING_INTERVAL;
    let halving_blocks_left = halving_height - tip_height;
    let halving_eta = facts[tip_height as usize]
        .time
        .saturating_add(halving_blocks_left.saturating_mul(600));
    HalvingInfo {
        height: halving_height,
        blocks_left: halving_blocks_left,
        eta: halving_eta,
        subsidy: subsidy_at(tip_height),
        next_subsidy: subsidy_at(halving_height),
    }
}

/// Scheduled issuance.
fn supply_info(issued: u64) -> SupplyInfo {
    SupplyInfo {
        issued,
        max: MAX_SUPPLY,
    }
}

/// Build day rows from the buckets, oldest first.
fn build_days(days: BTreeMap<u32, DayBucket>, difficulties: &[f64]) -> Vec<NetworkDay> {
    days.into_iter()
        .map(|(day, bucket)| NetworkDay {
            day,
            blocks: bucket.blocks,
            first_height: bucket.first_height,
            difficulty: difficulties[usize::try_from(bucket.last_height).expect("height fits")],
            hashrate: bucket.total_work / SECONDS_PER_DAY as f64,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_halving_tile_shows_the_subsidy_before_and_after_whatever_the_tip() {
        let h = super::HALVING_INTERVAL;
        let facts: Vec<super::HeaderFacts> = vec![header(1, 0x1d00_ffff); h as usize + 2];
        let subsidies = |tip: u32| {
            let info = super::halving_info(tip, &facts);
            (info.subsidy, info.next_subsidy)
        };
        let first = (5_000_000_000, 2_500_000_000);
        assert_eq!(subsidies(h - 2), first);
        assert_eq!(subsidies(h - 1), first, "the next block halves");
        let second = (2_500_000_000, 1_250_000_000);
        assert_eq!(subsidies(h), second);
        assert_eq!(subsidies(h + 1), second);
    }

    use super::*;

    const GENESIS_TIME: u32 = 1_231_006_505;
    const BITS_1: u32 = 0x1d00_ffff; // difficulty 1
    const BITS_4: u32 = 0x1c3f_ffc0; // difficulty 4
    const BITS_8: u32 = 0x1c1f_ffe0; // difficulty 8

    fn header(time: u32, bits: u32) -> HeaderFacts {
        HeaderFacts { time, bits }
    }

    #[test]
    fn empty_input_is_none() {
        assert!(compute(&[]).is_none());
    }

    #[test]
    fn genesis_only_chain_has_no_rates() {
        let data = compute(&[header(GENESIS_TIME, BITS_1)]).expect("one block");
        assert_eq!(data.info.height, 0);
        assert_eq!(data.info.difficulty, 1.0);
        assert_eq!(data.info.hashrate.day, 0.0);
        assert_eq!(data.info.block_time.month, 0.0);
        let e = &data.info.epoch;
        assert_eq!((e.blocks_mined, e.blocks_left), (1, 2016));
        assert!(e.avg_block_time.is_none() && e.difficulty_change.is_none());
        assert!(e.previous_change.is_none());
        assert_eq!(e.retarget_eta, GENESIS_TIME + 2016 * 600);
        assert_eq!(data.epochs.len(), 1);
        assert!(data.epochs[0].avg_block_time.is_none() && data.epochs[0].hashrate.is_none());
        assert!(data.epochs[0].change.is_none());
        assert!(data.days.is_empty(), "the tip's own day is never complete");
        assert_eq!(data.info.supply.issued, INITIAL_SUBSIDY);
    }

    #[test]
    fn full_epochs_have_difficulty_and_change() {
        // 3 epochs: difficulty 1, 4, 8 at 600, 300, 1200 s spacing.
        let mut times = Vec::new();
        let mut bitss = Vec::new();
        let mut time = GENESIS_TIME;
        for (spacing, b) in [(600, BITS_1), (300, BITS_4), (1200, BITS_8)] {
            for h in 0..EPOCH_LEN {
                if h > 0 {
                    time += spacing;
                }
                times.push(time);
                bitss.push(b);
            }
        }
        let chain: Vec<HeaderFacts> = times
            .iter()
            .zip(bitss)
            .map(|(t, b)| header(*t, b))
            .collect();
        let data = compute(&chain).expect("chain");
        assert_eq!(data.epochs.len(), 3);
        let expected = [
            (1.0, 600.0, None as Option<f64>),
            (4.0, 300.0, Some(3.0)),
            (8.0, 1200.0, Some(1.0)),
        ];
        for (row, (diff, avg, change)) in data.epochs.iter().zip(expected) {
            assert!(
                (row.difficulty - diff).abs() < 1e-9,
                "epoch {} difficulty",
                row.epoch
            );
            assert!(
                (row.avg_block_time.expect("avg") - avg).abs() < 1e-9,
                "epoch {} avg",
                row.epoch
            );
            assert!(
                (row.hashrate.expect("hashrate") - work_of(diff) / avg).abs() < 1e-9,
                "epoch {} hashrate",
                row.epoch
            );
            assert_eq!(row.change, change, "epoch {} change", row.epoch);
        }
        assert_eq!(data.epochs[0].change, None);
        assert_eq!(data.epochs[1].change, Some(3.0)); // 4 / 1 - 1
        assert_eq!(data.epochs[2].change, Some(1.0)); // 8 / 4 - 1
    }

    #[test]
    fn difficulty_change_is_clamped_both_ways() {
        // Epoch 0 at 600 s, epoch 1 at 1 s per block: raw +600x, clamped to +300 %.
        let mut times = Vec::new();
        let mut bitss = Vec::new();
        let mut time = GENESIS_TIME;
        for h in 0..2 * EPOCH_LEN {
            if h > 0 {
                time += if h < EPOCH_LEN { 600 } else { 1 };
            }
            times.push(time);
            bitss.push(if h < EPOCH_LEN { BITS_1 } else { BITS_8 });
        }
        let chain: Vec<HeaderFacts> = times
            .iter()
            .zip(bitss)
            .map(|(t, b)| header(*t, b))
            .collect();
        let data = compute(&chain).expect("chain");
        let e = &data.epochs[1];
        assert_eq!(e.avg_block_time, Some(1.0));
        assert!((e.change.expect("change") - 7.0).abs() < 1e-9); // 8 / 1 - 1
        let info = &data.info;
        assert_eq!(info.epoch.index, 1);
        assert_eq!(info.epoch.blocks_mined, EPOCH_LEN);
        assert_eq!(info.epoch.blocks_left, 1); // retarget at the very next block
    }

    #[test]
    fn backwards_timestamps_do_not_break_windows() {
        let mut times: Vec<u32> = (0..300).map(|h| GENESIS_TIME + h * 600).collect();
        times[200] = GENESIS_TIME + 100 * 600; // block 200 goes back in time
        let facts: Vec<HeaderFacts> = times.iter().map(|&t| header(t, BITS_1)).collect();
        let data = compute(&facts).expect("chain");
        assert_eq!(data.info.height, 299);
        assert!(data.info.hashrate.day.is_finite());
        assert!(data.info.block_time.day.is_finite());
        let tip_day = facts[299].time / SECONDS_PER_DAY;
        assert!(!data.days.iter().any(|d| d.day == tip_day));
        let days: Vec<u32> = data.days.iter().map(|d| d.day).collect();
        let mut sorted = days.clone();
        sorted.sort_unstable();
        assert_eq!(days, sorted);
    }

    #[test]
    fn hashrate_matches_per_block_work() {
        let facts: Vec<HeaderFacts> = (0..2_016)
            .map(|h| header(GENESIS_TIME + h * 600, BITS_1))
            .collect();
        let data = compute(&facts).expect("chain");
        assert_eq!(data.info.difficulty, 1.0);
        // 144 blocks of work over a 144 * 600 s span (time window is tip-n..=tip).
        let expected = 144_f64 * WORK_SCALE / (144 * 600) as f64;
        assert!((data.info.hashrate.day - expected).abs() < 1e-6 * expected);
    }
}
