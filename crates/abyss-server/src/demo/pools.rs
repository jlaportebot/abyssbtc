//! The demo's mining pools: its blocks rotate through a few pools of the real table, and the
//! views count them with the engine's own code.

use super::{demo_block_audit, demo_block_hash, demo_packs, DemoExplorer, DEMO_AUDIT_WINDOW};
use abyss_chain::pool_stats::{
    count_pool, pool_identity, pool_shares, set_match_rates, PoolPoint, MAX_POOL_WINDOW,
};
use abyss_core::api::{PoolDetail, PoolsWindow};
use abyss_core::ExplorerError;
use std::sync::OnceLock;

/// Who mined the demo blocks, by height modulo the length; `None` is unidentified.
const ROTATION: [Option<&str>; 8] = [
    Some("Foundry USA"),
    Some("AntPool"),
    Some("Foundry USA"),
    Some("ViaBTC"),
    Some("Foundry USA"),
    Some("AntPool"),
    Some("F2Pool"),
    None,
];

/// The pool of the demo block at `height`.
pub(super) fn demo_pool_name(height: u32) -> Option<&'static str> {
    ROTATION[height as usize % ROTATION.len()]
}

impl DemoExplorer {
    /// The window of `blocks` heights ending at the tip, newest first.
    fn pool_window(&self, blocks: u32) -> (u32, u32, Vec<PoolPoint<'static>>) {
        let to = self.tip_height();
        let from = to.saturating_sub(blocks.saturating_sub(1));
        let points = (from..=to)
            .rev()
            .filter_map(|height| {
                let summary = self.summary_row(height, to);
                let stats = summary.stats?;
                Some(PoolPoint {
                    height,
                    time: summary.time,
                    tx_count: summary.tx_count,
                    fees: stats.fees,
                    avg_fee_rate: stats.fee_rate_avg,
                    pool: demo_pool_name(height),
                })
            })
            .collect();
        (from, to, points)
    }

    pub(super) fn demo_pool_shares(&self, blocks: u32) -> PoolsWindow {
        let (from, to, points) = self.pool_window(blocks);
        pool_shares(from, to, &points)
    }

    pub(super) fn demo_pool_detail(
        &self,
        slug: &str,
        limit: u32,
    ) -> Result<PoolDetail, ExplorerError> {
        let mut detail =
            pool_identity(slug).ok_or_else(|| ExplorerError::NotFound(format!("pool {slug}")))?;
        let (_, to, points) = self.pool_window(MAX_POOL_WINDOW);
        let window = count_pool(&mut detail, to, &points, limit);
        set_match_rates(&mut detail, &window, |height| {
            (height >= to.saturating_sub(DEMO_AUDIT_WINDOW))
                .then(demo_match_rate)
                .flatten()
        });
        Ok(detail)
    }
}

/// Every demo audit compares the same projection with the same shape of block.
fn demo_match_rate() -> Option<f64> {
    static RATE: OnceLock<Option<f64>> = OnceLock::new();
    *RATE.get_or_init(|| {
        let template = demo_packs().first()?;
        Some(demo_block_audit(0, demo_block_hash(0), template).match_rate)
    })
}
