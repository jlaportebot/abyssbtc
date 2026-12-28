//! The engine side of `/api/pools` and `/api/pool/:slug`, and the re-reading of blocks stored
//! before their coinbase data was kept.

use crate::core::Core;
use crate::pool_stats::{count_pool, pool_identity, pool_shares, set_match_rates, MAX_POOL_WINDOW};
use abyss_core::api::{PoolDetail, PoolsWindow};
use abyss_core::{BlockHash, ExplorerError, Fresh, Freshness, Height};
use abyss_store::Store;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

/// Lifetime of the pool views: newly counted blocks show up within this.
const POOLS_MAX_AGE: Duration = Duration::from_secs(5);

impl Core {
    /// `Explorer::pools`: from memory alone.
    pub(crate) fn pools_query(&self, blocks: u32) -> Fresh<PoolsWindow> {
        let window = self.stats_index.read_window(blocks, pool_shares);
        Fresh::new(window, Freshness::MaxAge(POOLS_MAX_AGE))
    }

    /// `Explorer::pool`: counts from memory, match rates from the stored audits.
    pub(crate) async fn pool_query(
        self: &Arc<Self>,
        slug: &str,
        limit: u32,
    ) -> Result<Fresh<PoolDetail>, ExplorerError> {
        let mut detail =
            pool_identity(slug).ok_or_else(|| ExplorerError::NotFound(format!("pool {slug}")))?;
        let window = self
            .stats_index
            .read_window(MAX_POOL_WINDOW, |_, to, points| {
                count_pool(&mut detail, to, points, limit)
            });
        let mut heights: BTreeSet<u32> = window.iter().copied().collect();
        heights.extend(detail.blocks.iter().map(|b| b.height));
        let asked = heights
            .into_iter()
            .filter_map(|h| Some((h, self.headers.hash_at(h)?)))
            .collect();
        let rates = self.match_rates(asked).await?;
        set_match_rates(&mut detail, &window, |height| rates.get(&height).copied());
        Ok(Fresh::new(detail, Freshness::MaxAge(POOLS_MAX_AGE)))
    }

    /// Audited match rates by height. What the store says is remembered: an audit never changes,
    /// and a block buried without one never gets one.
    async fn match_rates(
        &self,
        blocks: Vec<(u32, BlockHash)>,
    ) -> Result<HashMap<u32, f64>, ExplorerError> {
        let (mut rates, unread) = self.known_rates(blocks);
        if unread.is_empty() {
            return Ok(rates);
        }
        let read = self.store_call(move |s| read_rates(s, &unread)).await?;
        let tip = self.headers.tip_height();
        let mut known = self.audit_rates.lock();
        for (height, hash, rate) in read {
            if rate.is_some() || Height(height).is_immutable(tip) {
                known.insert(hash, rate);
            }
            rates.extend(rate.map(|r| (height, r)));
        }
        Ok(rates)
    }

    /// The remembered rates of `blocks`, and the blocks still to be read from the store.
    fn known_rates(
        &self,
        blocks: Vec<(u32, BlockHash)>,
    ) -> (HashMap<u32, f64>, Vec<(u32, BlockHash)>) {
        let known = self.audit_rates.lock();
        let mut rates = HashMap::with_capacity(blocks.len());
        let mut unread = Vec::new();
        for (height, hash) in blocks {
            match known.get(&hash) {
                Some(rate) => rates.extend(rate.map(|r| (height, r))),
                None => unread.push((height, hash)),
            }
        }
        (rates, unread)
    }

    /// Re-read the coinbase of a block stored without it, so that the pool table decides its
    /// miner. Its statistics are kept. A block that cannot be read is tried again later.
    pub(crate) async fn reread_coinbase(&self, height: u32, hash: BlockHash) {
        let record = match self.store_call(move |s| s.block(&hash)).await {
            Ok(Some(record)) if record.coinbase.is_none() => record,
            Ok(_) => return,
            Err(e) => {
                tracing::warn!(%hash, error = %e, "failed to read a block record");
                return;
            }
        };
        let Some((facts, _)) = self.stored_block_facts(hash).await else {
            return;
        };
        self.rewrite_record(height, hash, record, facts).await;
        self.block_info.invalidate(&hash).await;
    }
}

/// Each block's audited match rate, `None` for a block without an audit.
fn read_rates(
    store: &Store,
    blocks: &[(u32, BlockHash)],
) -> abyss_store::Result<Vec<(u32, BlockHash, Option<f64>)>> {
    blocks
        .iter()
        .map(|&(height, hash)| {
            let rate = store.block_audit(&hash)?.map(|audit| audit.match_rate);
            Ok((height, hash, rate))
        })
        .collect()
}
