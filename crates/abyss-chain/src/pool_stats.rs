//! Mining pool shares and histories (`docs/API.md` "Mining pools"), aggregated from per-block
//! points already in memory. Pure: the engine and the demo count with the same code.

use crate::pools::PoolTable;
use abyss_core::api::{
    pool_slug, PoolBlock, PoolDay, PoolDetail, PoolShare, PoolWindowShare, PoolsWindow,
    UNKNOWN_POOL_SLUG,
};
use abyss_core::fee::round_rate;
use rustc_hash::FxHashMap;
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Windows of [`PoolDetail::windows`], in blocks.
pub const DETAIL_WINDOWS: [u32; 3] = [144, 1_008, 4_032];
/// The largest window, which also bounds `days` and `blocks` of a pool's detail.
pub const MAX_POOL_WINDOW: u32 = DETAIL_WINDOWS[2];
/// Blocks whose audits [`PoolDetail::avg_match_rate`] covers.
pub const MATCH_RATE_WINDOW: u32 = DETAIL_WINDOWS[1];
/// Display name of blocks no rule identifies.
const UNKNOWN_POOL_NAME: &str = "Unknown";
const SECONDS_PER_DAY: u32 = 86_400;

/// One block as the pool views count it: it has statistics and its miner is determined.
#[derive(Debug, Clone, Copy)]
pub struct PoolPoint<'a> {
    pub height: u32,
    /// Header time.
    pub time: u32,
    pub tx_count: u32,
    /// Total fees, sats.
    pub fees: u64,
    /// Average fee rate, sat/vB.
    pub avg_fee_rate: f64,
    /// Pool name; `None` when no rule identifies the block.
    pub pool: Option<&'a str>,
}

/// Two decimals, as the API reports shares.
fn rounded(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// `part` of `whole` as a percentage; 0 of nothing.
fn percent(part: u32, whole: u32) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    rounded(f64::from(part) * 100.0 / f64::from(whole))
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Running totals of one pool.
#[derive(Default)]
struct Tally {
    blocks: u32,
    empty_blocks: u32,
    fees: u64,
    rate_sum: f64,
    last_height: u32,
}

impl Tally {
    fn add(&mut self, point: &PoolPoint<'_>) {
        self.blocks += 1;
        self.empty_blocks += u32::from(point.tx_count <= 1);
        self.fees += point.fees;
        self.rate_sum += point.avg_fee_rate;
        self.last_height = self.last_height.max(point.height);
    }

    fn share_of(self, name: Option<&str>, total: u32) -> PoolShare {
        let name = name.unwrap_or(UNKNOWN_POOL_NAME);
        PoolShare {
            name: name.to_owned(),
            slug: pool_slug(name),
            blocks: self.blocks,
            share: percent(self.blocks, total),
            empty_blocks: self.empty_blocks,
            fees: self.fees,
            avg_fee_rate: round_rate(self.rate_sum / f64::from(self.blocks.max(1))),
            last_height: self.last_height,
        }
    }
}

/// Shares of the window `from..=to`, whose counted blocks are `points`.
#[must_use]
pub fn pool_shares(from: u32, to: u32, points: &[PoolPoint<'_>]) -> PoolsWindow {
    let mut tallies: FxHashMap<Option<&str>, Tally> = FxHashMap::default();
    for point in points {
        tallies.entry(point.pool).or_default().add(point);
    }
    let total = count(points.len());
    let mut ordered: Vec<(Option<&str>, Tally)> = tallies.into_iter().collect();
    ordered.sort_by_key(|(name, tally)| (name.is_none(), Reverse(tally.blocks), *name));
    PoolsWindow {
        from,
        to,
        blocks: total,
        pools: ordered
            .into_iter()
            .map(|(name, tally)| tally.share_of(name, total))
            .collect(),
    }
}

/// A pool's identification rules, with nothing counted yet; `None` for a slug no pool of the
/// compiled table has (and that is not "unknown").
#[must_use]
pub fn pool_identity(slug: &str) -> Option<PoolDetail> {
    let mut detail = PoolDetail {
        name: UNKNOWN_POOL_NAME.to_owned(),
        slug: UNKNOWN_POOL_SLUG.to_owned(),
        link: None,
        tags: Vec::new(),
        addresses: Vec::new(),
        windows: Vec::new(),
        days: Vec::new(),
        blocks: Vec::new(),
        avg_match_rate: None,
        audited_blocks: 0,
    };
    if slug == UNKNOWN_POOL_SLUG {
        return Some(detail);
    }
    let entry = PoolTable::builtin().by_slug(slug)?;
    detail.name = entry.name.clone();
    detail.slug = entry.slug.clone();
    detail.link = entry.link.clone();
    detail.tags = entry.tags.clone();
    detail.addresses = entry.addresses.clone();
    Some(detail)
}

/// Fill `detail` from the counted blocks of the [`MAX_POOL_WINDOW`] ending at `to`, newest
/// first, listing at most `limit` of the pool's blocks. Returns the heights of the pool's blocks
/// in the [`MATCH_RATE_WINDOW`], whose match rates [`set_match_rates`] takes.
#[must_use]
pub fn count_pool(
    detail: &mut PoolDetail,
    to: u32,
    points: &[PoolPoint<'_>],
    limit: u32,
) -> Vec<u32> {
    let name = (detail.slug != UNKNOWN_POOL_SLUG).then(|| detail.name.clone());
    let mined = |p: &PoolPoint<'_>| p.pool == name.as_deref();
    detail.windows = DETAIL_WINDOWS
        .iter()
        .map(|&window| window_share(window, to, points, mined))
        .collect();
    detail.days = days(points, mined);
    detail.blocks = points
        .iter()
        .filter(|p| mined(p))
        .take(limit as usize)
        .map(|p| PoolBlock {
            height: p.height,
            time: p.time,
            tx_count: p.tx_count,
            fees: p.fees,
            avg_fee_rate: p.avg_fee_rate,
            match_rate: None,
        })
        .collect();
    let from = to.saturating_sub(MATCH_RATE_WINDOW - 1);
    points
        .iter()
        .take_while(|p| p.height >= from)
        .filter(|p| mined(p))
        .map(|p| p.height)
        .collect()
}

fn window_share(
    window: u32,
    to: u32,
    points: &[PoolPoint<'_>],
    mined: impl Fn(&PoolPoint<'_>) -> bool,
) -> PoolWindowShare {
    let from = to.saturating_sub(window - 1);
    let inside = points.iter().take_while(|p| p.height >= from);
    let (blocks, total) = inside.fold((0, 0), |(blocks, total), p| {
        (blocks + u32::from(mined(p)), total + 1)
    });
    PoolWindowShare {
        window,
        blocks,
        share: percent(blocks, total),
    }
}

/// Every UTC day from the oldest counted block to the newest, with the pool's and all blocks.
fn days(points: &[PoolPoint<'_>], mined: impl Fn(&PoolPoint<'_>) -> bool) -> Vec<PoolDay> {
    let mut by_day: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    for point in points {
        let day = by_day.entry(point.time / SECONDS_PER_DAY).or_default();
        day.0 += u32::from(mined(point));
        day.1 += 1;
    }
    let (Some((&first, _)), Some((&last, _))) = (by_day.first_key_value(), by_day.last_key_value())
    else {
        return Vec::new();
    };
    (first..=last)
        .map(|day| {
            let (blocks, total) = by_day.get(&day).copied().unwrap_or_default();
            PoolDay { day, blocks, total }
        })
        .collect()
}

/// Attach each listed block's audit match rate, and the mean over the audited blocks among
/// `window` (the heights [`count_pool`] returned).
pub fn set_match_rates(
    detail: &mut PoolDetail,
    window: &[u32],
    rate_of: impl Fn(u32) -> Option<f64>,
) {
    for block in &mut detail.blocks {
        block.match_rate = rate_of(block.height);
    }
    let rates = window.iter().filter_map(|&height| rate_of(height));
    let (sum, audited) = rates.fold((0.0, 0u32), |(sum, n), rate| (sum + rate, n + 1));
    detail.audited_blocks = audited;
    detail.avg_match_rate = (audited > 0).then(|| rounded(sum / f64::from(audited)));
}

#[cfg(test)]
mod tests;
