use super::*;

const DAY: u32 = SECONDS_PER_DAY;

fn point(height: u32, pool: Option<&str>) -> PoolPoint<'_> {
    PoolPoint {
        height,
        time: height * 600,
        tx_count: 100,
        fees: 1_000,
        avg_fee_rate: 2.0,
        pool,
    }
}

#[test]
fn shares_count_every_block_once_and_put_unknown_last() {
    let mut points = vec![
        point(10, None),
        point(9, None),
        point(8, None),
        point(7, Some("AntPool")),
        point(6, Some("Foundry USA")),
        point(5, Some("Foundry USA")),
    ];
    points[3].tx_count = 1;
    points[4].avg_fee_rate = 1.0;
    points[5].avg_fee_rate = 2.25;
    let window = pool_shares(1, 10, &points);
    assert_eq!((window.from, window.to, window.blocks), (1, 10, 6));
    let names: Vec<&str> = window.pools.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Foundry USA", "AntPool", "Unknown"]);
    let foundry = &window.pools[0];
    assert_eq!(foundry.slug, "foundry-usa");
    assert_eq!((foundry.blocks, foundry.share), (2, 33.33));
    assert_eq!((foundry.fees, foundry.avg_fee_rate), (2_000, 1.63));
    assert_eq!(foundry.last_height, 6);
    assert_eq!(window.pools[1].empty_blocks, 1);
    assert_eq!(
        (window.pools[2].slug.as_str(), window.pools[2].share),
        ("unknown", 50.0)
    );
}

#[test]
fn an_empty_window_has_no_pools() {
    let window = pool_shares(0, 0, &[]);
    assert_eq!((window.blocks, window.pools.len()), (0, 0));
}

#[test]
fn identity_comes_from_the_compiled_table() {
    let foundry = pool_identity("foundry-usa").expect("known");
    assert_eq!(foundry.name, "Foundry USA");
    assert!(!foundry.tags.is_empty() && !foundry.addresses.is_empty());
    let unknown = pool_identity("unknown").expect("always there");
    assert!(unknown.tags.is_empty() && unknown.addresses.is_empty());
    assert!(pool_identity("no-such-pool").is_none());
}

#[test]
fn detail_windows_end_at_the_newest_block_and_divide_by_counted_blocks() {
    let points: Vec<PoolPoint<'_>> = (0..2_000)
        .rev()
        .map(|h| point(h, (h % 4 == 0).then_some("AntPool")))
        .collect();
    let mut detail = pool_identity("antpool").expect("known");
    let _ = count_pool(&mut detail, 1_999, &points, 3);
    let windows: Vec<(u32, u32, f64)> = detail
        .windows
        .iter()
        .map(|w| (w.window, w.blocks, w.share))
        .collect();
    assert_eq!(
        windows,
        [(144, 36, 25.0), (1_008, 252, 25.0), (4_032, 500, 25.0)]
    );
    let listed: Vec<u32> = detail.blocks.iter().map(|b| b.height).collect();
    assert_eq!(listed, [1_996, 1_992, 1_988]);
}

#[test]
fn detail_days_cover_the_window_and_list_idle_days_with_zero() {
    let mut points = [point(3, None), point(2, Some("AntPool")), point(1, None)];
    points[0].time = 5 * DAY + 1;
    points[1].time = 3 * DAY;
    points[2].time = 3 * DAY - 1;
    let mut detail = pool_identity("antpool").expect("known");
    let _ = count_pool(&mut detail, 3, &points, 25);
    let days: Vec<(u32, u32, u32)> = detail
        .days
        .iter()
        .map(|d| (d.day, d.blocks, d.total))
        .collect();
    assert_eq!(days, [(2, 0, 1), (3, 1, 1), (4, 0, 0), (5, 0, 1)]);
}

#[test]
fn match_rates_average_the_audited_blocks_of_1008_not_the_listed_ones() {
    let points: Vec<PoolPoint<'_>> = (1..=1_100).rev().map(|h| point(h, None)).collect();
    let mut detail = pool_identity("unknown").expect("unknown");
    let window = count_pool(&mut detail, 1_100, &points, 2);
    assert_eq!(
        (window.len(), window.first(), window.last()),
        (1_008, Some(&1_100), Some(&93))
    );
    set_match_rates(&mut detail, &window, |_| None);
    assert_eq!((detail.avg_match_rate, detail.audited_blocks), (None, 0));
    let rate = |h: u32| match h {
        1_100 => Some(90.0),
        93 => Some(60.0),
        92 => Some(1.0),
        _ => None,
    };
    set_match_rates(&mut detail, &window, rate);
    assert_eq!(
        (detail.avg_match_rate, detail.audited_blocks),
        (Some(75.0), 2)
    );
    let listed: Vec<Option<f64>> = detail.blocks.iter().map(|b| b.match_rate).collect();
    assert_eq!(listed, [Some(90.0), None]);
}

#[test]
fn counting_4032_blocks_is_quick() {
    let names = ["Foundry USA", "AntPool", "ViaBTC", "F2Pool"];
    let points: Vec<PoolPoint<'_>> = (0..MAX_POOL_WINDOW)
        .rev()
        .map(|h| point(h, names.get(h as usize % 5).copied()))
        .collect();
    let mut detail = pool_identity("antpool").expect("known");
    let started = std::time::Instant::now();
    let window = pool_shares(0, MAX_POOL_WINDOW - 1, &points);
    let _ = count_pool(&mut detail, MAX_POOL_WINDOW - 1, &points, 100);
    let elapsed = started.elapsed();
    assert_eq!(window.blocks, MAX_POOL_WINDOW);
    assert!(
        elapsed < std::time::Duration::from_millis(100),
        "{elapsed:?}"
    );
}
