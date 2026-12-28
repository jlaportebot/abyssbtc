//! Block profiles in the engine: the query, the v3 pass that makes only a profile, the choice
//! of the next block to sweep, the failures and the start-up fill of the index.

use crate::blocks::tx_list_resolved;
use crate::core::Core;
use crate::freshness::settled_at;
use crate::profile::profile_of;
use crate::sources::ResolvedTx;
use crate::{in_lane, Lane};
use abyss_core::api::ResolveSource;
use abyss_core::profile::{BlockProfile, BlockProfileSeries};
use abyss_core::{parse_block, BlockHash, BlockId, ExplorerError, Fresh, Height};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const INCOMPLETE: &str = "the node does not give every prevout of this block";
/// Most failure entries held before resetting the map.
const MAX_FAILURES: usize = 4_096;

/// Blocks whose profile could not be made: why the next request is refused.
#[derive(Default)]
pub(crate) struct ProfileFailures {
    /// `None`: the node's answer lacks what a profile needs, so it stays. `Some`: the error of
    /// an attempt, reported once.
    inner: Mutex<HashMap<BlockHash, Option<String>>>,
}

impl ProfileFailures {
    pub(crate) fn lasting(&self, hash: BlockHash) {
        let mut inner = self.inner.lock();
        if !inner.contains_key(&hash) && inner.len() >= MAX_FAILURES {
            inner.clear();
            inner.shrink_to_fit();
        }
        inner.insert(hash, None);
    }

    pub(crate) fn passing(&self, hash: BlockHash, reason: String) {
        let mut inner = self.inner.lock();
        if !inner.contains_key(&hash) && inner.len() >= MAX_FAILURES {
            inner.clear();
            inner.shrink_to_fit();
        }
        inner.entry(hash).or_insert(Some(reason));
    }

    pub(crate) fn is_lasting(&self, hash: &BlockHash) -> bool {
        matches!(self.inner.lock().get(hash), Some(None))
    }

    /// Rough heap footprint in bytes (table capacity plus error strings).
    pub(crate) fn estimated_bytes(&self) -> usize {
        use std::mem::size_of;
        let inner = self.inner.lock();
        let table = inner.capacity() * (size_of::<(BlockHash, Option<String>)>() + 1);
        let strings: usize = inner.values().flatten().map(String::capacity).sum();
        table + strings
    }

    /// The reason to refuse a request with; an attempt's error is dropped, so that the request
    /// after this one tries again.
    fn take(&self, hash: &BlockHash) -> Option<String> {
        let mut inner = self.inner.lock();
        if is_passing(inner.get(hash)) {
            return inner.remove(hash).flatten();
        }
        inner.get(hash).map(|_| INCOMPLETE.to_owned())
    }

    fn forget(&self, hash: &BlockHash) {
        self.inner.lock().remove(hash);
    }
}

fn is_passing(found: Option<&Option<String>>) -> bool {
    matches!(found, Some(Some(_)))
}

impl Core {
    /// `Explorer::block_profile`: memory, then store; else the request starts making it.
    pub(crate) async fn block_profile_query(
        self: &Arc<Self>,
        id: BlockId,
    ) -> Result<Fresh<BlockProfile>, ExplorerError> {
        let (height, entry) = self.locate(id)?;
        let hash = entry.hash;
        let held = match self.profile_index.get(height, &hash) {
            Some(held) => Some(BlockProfile::clone(&held)),
            None => self.store_call(move |s| s.block_profile(&hash)).await?,
        };
        let Some(profile) = held else {
            if let Some(reason) = self.profile_failures.take(&hash) {
                return Err(ExplorerError::Upstream(format!(
                    "block {height} has no profile: {reason}"
                )));
            }
            self.start_profile(height, hash).await?;
            return Err(ExplorerError::Pending(format!(
                "block {height} is being profiled; retry shortly"
            )));
        };
        let freshness = settled_at(height, self.headers.tip_height());
        Ok(Fresh::new(profile, freshness))
    }

    /// Start what gives the block a profile: the profile alone, or, while there is no REST and
    /// the block is unresolved, the resolve that makes both from one `getblock 3`.
    async fn start_profile(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<(), ExplorerError> {
        if self.rest.source() == ResolveSource::Rpc {
            let list = self.store_call(move |s| s.block_tx_list(&hash)).await?;
            if !list.is_some_and(|rows| tx_list_resolved(&rows)) {
                self.spawn_resolve(height, hash);
                return Ok(());
            }
        }
        self.spawn_profile(height, hash);
        Ok(())
    }

    /// Make the profile of a block in the background (at most once at a time per block). A
    /// failure is kept for the next request to report.
    fn spawn_profile(self: &Arc<Self>, height: u32, hash: BlockHash) {
        if !self.profiling.lock().insert(hash) {
            return;
        }
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            if let Err(e) = core.make_profile(height, hash).await {
                tracing::warn!(%hash, height, error = %e, "block profile failed");
                core.profile_failures.passing(hash, e.to_string());
            }
            core.profiling.lock().remove(&hash);
        }));
    }

    /// The profiles held for `from..=to`, off the async workers.
    pub(crate) async fn block_profile_series_query(
        self: &Arc<Self>,
        from: u32,
        to: u32,
    ) -> Result<BlockProfileSeries, ExplorerError> {
        let core = Arc::clone(self);
        self.blocking(move || core.profile_index.series(from, to))
            .await
    }

    /// The profile of a block being resolved, from the header times at hand.
    pub(crate) fn profile_from(
        &self,
        height: u32,
        raw: &[u8],
        resolved: &[ResolvedTx],
    ) -> Option<BlockProfile> {
        let block = parse_block(raw).ok()?;
        let block_time = block.header().time;
        profile_of(height, &block, resolved, |funded| {
            let entry = self.headers.entry(funded);
            entry.map_or(block_time, |e| e.header.time)
        })
    }

    /// Put a stored profile into the index. Callers hold `chain_write_gate` and have checked
    /// that its block is on the best chain.
    pub(crate) fn note_profile(&self, profile: BlockProfile) {
        let tip = self.headers.tip().height;
        self.profile_failures.forget(&profile.hash);
        self.profile_index.note(tip, profile);
    }

    /// Make the profile of a block, resolved or not: one `getblock v3` behind the gate and the
    /// raw block, and only the profile is written. `false` when Core's answer does not give what
    /// a profile needs; that block is not tried again.
    pub(crate) async fn make_profile(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<bool, ExplorerError> {
        if self.profile_failures.is_lasting(&hash) {
            return Ok(false);
        }
        let _permit = Arc::clone(&self.v3_gate)
            .acquire_owned()
            .await
            .map_err(|_| ExplorerError::Upstream("engine stopped".into()))?;
        // Whoever held the gate may have made it.
        if let Some(profile) = self.store_call(move |s| s.block_profile(&hash)).await? {
            self.keep_profile(height, profile, false).await?;
            return Ok(true);
        }
        let (resolved, raw) = tokio::try_join!(
            async { Ok::<_, ExplorerError>(self.up.stats.block_resolved(&hash).await?) },
            self.blocks.get(&hash),
        )?;
        let core = Arc::clone(self);
        let made = self
            .blocking(move || core.profile_from(height, &raw, &resolved))
            .await?;
        let Some(profile) = made else {
            tracing::warn!(height, %hash, "block profile: incomplete prevouts");
            self.profile_failures.lasting(hash);
            return Ok(false);
        };
        self.keep_profile(height, profile, true).await?;
        Ok(true)
    }

    /// Index a profile, writing it first when `new`, unless its block left the best chain.
    async fn keep_profile(
        &self,
        height: u32,
        profile: BlockProfile,
        new: bool,
    ) -> Result<(), ExplorerError> {
        let _gate = self.chain_write_gate.lock().await;
        if self.headers.hash_at(height) != Some(profile.hash) {
            return Ok(());
        }
        if new {
            let copy = profile.clone();
            self.store_call(move |s| s.put_block_profile(&copy)).await?;
        }
        self.note_profile(profile);
        Ok(())
    }

    /// The newest block of the profile window that has no profile, is not in `failed` and is
    /// not known to be without one for good. Reads memory only.
    pub(crate) fn next_to_profile(&self, failed: &HashSet<BlockHash>) -> Option<(u32, BlockHash)> {
        if self.cfg.profile_backfill_blocks == 0 {
            return None;
        }
        let tip = self.headers.tip().height;
        (self.profile_index.first_height(tip)..=tip)
            .rev()
            .filter(|h| !self.profile_index.holds(*h))
            .filter_map(|h| Some((h, self.headers.hash_at(h)?)))
            .find(|(_, hash)| !failed.contains(hash) && !self.profile_failures.is_lasting(hash))
    }

    /// Profile one block of the sweep; `false` when trying again is no use.
    pub(crate) async fn sweep_profile(self: &Arc<Self>, height: u32, hash: BlockHash) -> bool {
        if self.headers.hash_at(height) != Some(hash) {
            return true;
        }
        let made = in_lane(Lane::Background, self.make_profile(height, hash)).await;
        made.unwrap_or_else(|e| {
            tracing::warn!(height, %hash, error = %e, "block profile failed");
            true
        })
    }

    /// Fill the profile index from the store, once at start-up.
    pub(crate) async fn fill_profile_index_from_store(&self) {
        if self.cfg.profile_backfill_blocks == 0 {
            return;
        }
        let first = self.profile_index.first_height(self.headers.tip().height);
        let stored = self
            .store_call(move |s| s.block_profiles_from(Height(first)))
            .await;
        let profiles = match stored {
            Ok(profiles) => profiles,
            Err(e) => {
                tracing::warn!(error = %e, "profile index start-up fill failed");
                return;
            }
        };
        // A reorg since the read is caught by the hash check.
        let _gate = self.chain_write_gate.lock().await;
        for profile in profiles {
            if self.headers.hash_at(profile.height) == Some(profile.hash) {
                self.note_profile(profile);
            }
        }
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    use bitcoin::hashes::Hash;

    fn hash(n: u32) -> BlockHash {
        let mut bytes = [0u8; 32];
        bytes[..4].copy_from_slice(&n.to_le_bytes());
        BlockHash::from_byte_array(bytes)
    }

    #[test]
    fn profile_failures_stay_bounded_and_report_estimated_bytes() {
        let failures = ProfileFailures::default();
        assert_eq!(failures.estimated_bytes(), 0);
        for n in 0..MAX_FAILURES as u32 {
            if n % 2 == 0 {
                failures.lasting(hash(n));
            } else {
                failures.passing(hash(n), format!("rpc timeout on block {n}"));
            }
        }
        let peak = failures.estimated_bytes();
        assert!(peak > MAX_FAILURES * std::mem::size_of::<BlockHash>());
        assert!(failures.is_lasting(&hash(0)));
        failures.passing(hash(MAX_FAILURES as u32), "overflow".to_owned());
        assert!(!failures.is_lasting(&hash(0)));
        assert_eq!(
            failures.take(&hash(MAX_FAILURES as u32)).as_deref(),
            Some("overflow")
        );
        assert!(failures.estimated_bytes() < peak);
    }
}
