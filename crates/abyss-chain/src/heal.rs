//! Listing stored blocks without waiting for them to be healed: the stored values are served at
//! once and records that are out of date are recomputed behind, in the Background RPC lane.

use crate::blocks::BlockInfo;
use crate::core::Core;
use crate::pools::pool_name;
use crate::{in_lane, Lane};
use abyss_core::{BlockHash, ExplorerError};
use std::sync::Arc;

/// Stored records healed at once: one raw block in flight keeps healing behind user requests.
pub(crate) const HEAL_CONCURRENCY: usize = 1;

impl Core {
    /// What the summary cache or the store holds for a block, as it stands; `None` when neither
    /// has it. A stored record that is out of date is served as stored and healed behind.
    pub(crate) async fn stored_info(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<Option<Arc<BlockInfo>>, ExplorerError> {
        if let Some(info) = self.block_info.get(&hash).await {
            return Ok(Some(info));
        }
        let Some(record) = self.store_call(move |s| s.block(&hash)).await? else {
            return Ok(None);
        };
        let current = record.weighted_avg && record.stats.as_ref().is_some_and(|s| s.exact);
        let current = current && record.coinbase.is_some();
        let info = Arc::new(BlockInfo::from_record(&record, pool_name(&record)));
        if current && !info.has_coarse_rates() {
            self.block_info.insert(hash, Arc::clone(&info)).await;
        } else {
            self.spawn_heal(height, hash);
        }
        Ok(Some(info))
    }

    /// Recompute a stored block behind (at most one task per block).
    fn spawn_heal(self: &Arc<Self>, height: u32, hash: BlockHash) {
        if !self.healing.lock().insert(hash) {
            return;
        }
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            core.heal(height, hash).await;
            core.healing.lock().remove(&hash);
        }));
    }

    async fn heal(self: &Arc<Self>, height: u32, hash: BlockHash) {
        let Ok(_permit) = self.heal_gate.acquire().await else {
            return;
        };
        if self.stopped() {
            return;
        }
        if let Err(e) = self.block_info(height, hash).await {
            tracing::warn!(%hash, height, error = %e, "failed to heal a stored block");
        }
        self.reread_coinbase(height, hash).await;
    }
}
