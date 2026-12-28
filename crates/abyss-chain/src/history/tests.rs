use super::*;

/// A multiple of every step.
const T0: u32 = 1_800_000_000;

fn sample(at: u32, count: u64) -> Interval {
    let mut bands = [0; BAND_COUNT];
    bands[0] = count * 100;
    bands[BAND_COUNT - 1] = count * 50 + 1;
    Interval {
        start: at,
        samples: 1,
        count,
        total_fee: count * 1_000,
        bands,
        min_fee_rate: count as f64,
        fastest: 5.0,
        half_hour: 4.0,
        hour: 3.0,
    }
}

fn times(history: &History, range: HistoryRange, now: u32) -> Vec<u32> {
    history
        .render(range, now)
        .points
        .iter()
        .map(|p| p.0)
        .collect()
}

#[test]
fn samples_align_to_the_step_and_only_completed_intervals_show() {
    let mut history = History::default();
    history.add(&sample(T0 + 3, 10));
    history.add(&sample(T0 + 13, 20));
    assert_eq!(times(&history, HistoryRange::Hours2, T0 + 15), [T0]);
    assert_eq!(
        times(&history, HistoryRange::Hours2, T0 + 20),
        [T0, T0 + 10]
    );
    assert!(times(&history, HistoryRange::Hours24, T0 + 59).is_empty());
    assert_eq!(times(&history, HistoryRange::Hours24, T0 + 60), [T0]);
}

#[test]
fn a_coarser_point_is_the_mean_of_sizes_and_the_last_of_the_rates() {
    let mut history = History::default();
    history.add(&sample(T0, 10));
    history.add(&sample(T0 + 10, 21));
    let rendered = history.render(HistoryRange::Hours24, T0 + 60);
    let point = &rendered.points[0];
    assert_eq!((point.1, point.3), (16, 15_500));
    assert_eq!((point.4, point.5), (21.0, 5.0));
    assert_eq!(point.2, point.8.iter().sum::<u64>(), "bands sum to vsize");
    assert_eq!(point.8[0], 1_550);
}

#[test]
fn a_gap_stays_a_gap() {
    let mut history = History::default();
    history.add(&sample(T0, 1));
    history.add(&sample(T0 + 600, 2));
    assert_eq!(
        times(&history, HistoryRange::Hours24, T0 + 660),
        [T0, T0 + 600]
    );
}

#[test]
fn the_range_bounds_what_is_shown_and_kept() {
    let mut history = History::default();
    for i in 0..1_000u32 {
        history.add(&sample(T0 + i * 10, 1));
    }
    let now = T0 + 10_000;
    let two_hours = history.render(HistoryRange::Hours2, now);
    assert_eq!((two_hours.from, two_hours.to), (now - 7_200, now - 10));
    assert_eq!(two_hours.points.len(), 720);
    assert_eq!((two_hours.step, two_hours.bands.len()), (10, 14));
}

#[test]
fn a_clock_stepping_back_adds_nothing() {
    let mut history = History::default();
    history.add(&sample(T0 + 100, 1));
    history.add(&sample(T0, 9));
    assert_eq!(times(&history, HistoryRange::Hours2, T0 + 200), [T0 + 100]);
}

#[test]
fn a_minute_is_handed_out_once_when_it_is_over() {
    let mut history = History::default();
    history.add(&sample(T0 + 5, 1));
    assert_eq!(history.closed_minute(T0 + 59), None);
    let minute = history.closed_minute(T0 + 60).expect("over");
    assert_eq!((minute.start, minute.samples), (T0, 1));
    assert_eq!(history.closed_minute(T0 + 90), None);
}

#[test]
fn restored_minutes_weigh_by_their_samples() {
    let mut history = History::default();
    for (at, count) in [(T0, 10), (T0 + 10, 10), (T0 + 20, 10), (T0 + 60, 50)] {
        history.add(&sample(at, count));
    }
    let records: Vec<(u32, Vec<u8>)> = [T0 + 60, T0 + 120]
        .iter()
        .filter_map(|&now| history.closed_minute(now))
        .map(|m| (m.start, m.encode()))
        .collect();
    let mut restored = History::default();
    restored.restore(records.iter().filter_map(|(t, r)| Interval::decode(*t, r)));
    let now = T0 + 3_600;
    for range in [
        HistoryRange::Hours24,
        HistoryRange::Days7,
        HistoryRange::Days30,
    ] {
        assert_eq!(
            restored.render(range, now),
            history.render(range, now),
            "{range:?}"
        );
    }
    assert_eq!(restored.render(HistoryRange::Days7, now).points[0].1, 20);
    assert!(restored.render(HistoryRange::Hours2, now).points.is_empty());
    assert_eq!(restored.closed_minute(now), None, "not written again");
}

#[test]
fn a_record_of_another_size_is_refused() {
    assert_eq!(Interval::decode(T0, &[0; 8]), None);
}

#[test]
fn bands_split_at_their_lower_bounds() {
    assert_eq!(band_of(9, 100), 0, "below 0.1 sat/vB");
    assert_eq!(band_of(10, 100), 1, "0.1");
    assert_eq!(band_of(19, 100), 1);
    assert_eq!(band_of(20, 100), 2, "0.2");
    assert_eq!(band_of(99, 100), 3, "0.5 up to 1");
    assert_eq!(band_of(100, 100), 4, "1");
    assert_eq!(band_of(3_499, 100), 10);
    assert_eq!(band_of(20_000, 100), BAND_COUNT - 1);
    assert_eq!(band_of(u64::MAX, 1), BAND_COUNT - 1);
    assert_eq!(BAND_COUNT, 15);
}

/// A minute as the engine with 12 bands wrote it (printed by its own `encode`).
const OLD_RECORD: &str = "01000000000000000a000000000000001027000000000000e8030000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f5010000000000000000000000002440000000000000144000000000000010400000000000000840";

#[test]
fn a_record_with_the_old_bands_is_recognised_and_never_misread() {
    let record: Vec<u8> = (0..OLD_RECORD.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&OLD_RECORD[i..i + 2], 16).expect("hex"))
        .collect();
    assert_eq!(record.len(), 19 * 8);
    assert!(Interval::has_old_bands(&record));
    assert_eq!(Interval::decode(T0, &record), None);
    assert!(!Interval::has_old_bands(&sample(T0, 10).encode()));
}

#[test]
fn rendering_thirty_days_is_quick() {
    let mut history = History::default();
    for i in 0..43_200u32 {
        history.add(&sample(T0 + i * 60, u64::from(i % 1_000)));
    }
    let started = std::time::Instant::now();
    let month = history.render(HistoryRange::Days30, T0 + 30 * 86_400);
    let elapsed = started.elapsed();
    assert_eq!(month.points.len(), 720);
    assert!(
        elapsed < std::time::Duration::from_millis(50),
        "{elapsed:?}"
    );
}
