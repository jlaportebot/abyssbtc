//! Block plans: summaries, tx lists and the `getblock v3` resolve.

use crate::core::Core;
use crate::digest::{
    block_facts, noncoinbase_weight, page_summaries, summary_of_row, tx_rows, BlockFacts,
};
use crate::feestats::{avg_fee_rate, exact_stats};
use crate::freshness::{settled_at, MEMPOOL_MAX_AGE};
use crate::headers::HeaderEntry;
use crate::phases::{timed, Phase};
use crate::pools::pool_name;
use crate::{in_lane, Lane};
use abyss_core::api::{BlockAudit, BlockStats, BlockSummary, BlockTxs, ResolveSource, TxPack};
use abyss_core::explorer::BlockBytes;
use abyss_core::parse::BlockView;
use abyss_core::{
    parse_block, BlockHash, BlockId, ExplorerError, ExplorerResult, Fresh, Freshness, Height,
    ScriptHash, Txid,
};
use abyss_store::{BlockRecord, CoinbaseInfo, Confirmation, Store, TxRecord, TxRow};
use bytes::Bytes;
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Largest page the API serves.
pub const MAX_PER_PAGE: u32 = 100;
/// Largest `blocks()` window.
pub const MAX_BLOCKS: u32 = 50;

/// What a block header does not carry.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockInfo {
    /// Size, weight, count, pool.
    pub facts: BlockFacts,
    /// `getblockstats`, when known.
    pub stats: Option<BlockStats>,
    /// The average in `stats` is `fees * 4 / non-coinbase weight`.
    pub weighted_avg: bool,
    /// The record's [`BlockRecord::fine_rates`].
    pub fine_rates: bool,
}

/// True when any rate of `stats` is below 1 sat/vB (0 for a whole number below it).
pub(crate) fn has_rate_below_one(stats: &BlockStats) -> bool {
    let extremes = [stats.fee_rate_min, stats.fee_rate_max, stats.fee_rate_avg];
    let mut rates = stats.fee_rate_percentiles.iter().chain(&extremes);
    rates.any(|rate| *rate < 1.0)
}

impl BlockInfo {
    pub(crate) fn from_record(record: &BlockRecord, pool: Option<String>) -> Self {
        Self {
            facts: BlockFacts {
                size: record.size,
                weight: record.weight,
                tx_count: record.tx_count,
                pool,
                coinbase: record.coinbase.clone(),
            },
            stats: record.stats.clone(),
            weighted_avg: record.weighted_avg,
            fine_rates: record.fine_rates,
        }
    }

    /// Exact statistics stored before the average used weights; they are re-read until healed.
    fn has_stale_avg(&self) -> bool {
        !self.weighted_avg && self.stats.as_ref().is_some_and(|s| s.exact)
    }

    /// Exact statistics with rates below 1 sat/vB kept to 2 decimals only.
    pub(crate) fn has_coarse_rates(&self) -> bool {
        let exact_and_low = |s: &BlockStats| s.exact && has_rate_below_one(s);
        !self.fine_rates && self.stats.as_ref().is_some_and(exact_and_low)
    }
}

/// Where the time of a cold block summary went: the two upstream calls run concurrently, each
/// duration is measured from the start of the load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockLoadTimings {
    /// Fetching the raw block (P2P).
    pub raw_block: std::time::Duration,
    /// `getblockstats` (RPC).
    pub block_stats: std::time::Duration,
    /// Size of the raw block.
    pub raw_bytes: usize,
}

/// A block summary and whether it still carries a pre-weight average, which a later read may
/// replace: such a summary must not be cached for long.
pub(crate) struct Summarised {
    summary: BlockSummary,
    stale_avg: bool,
}

/// Outcome of resolving a block through `getblock v3`.
pub(crate) struct Resolved {
    /// Distinct scriptPubKeys spent by the block's inputs.
    pub spent_scripts: Vec<Vec<u8>>,
}

pub(crate) fn summary_of(
    height: u32,
    entry: &HeaderEntry,
    next: Option<BlockHash>,
    info: &BlockInfo,
) -> BlockSummary {
    let header = &entry.header;
    BlockSummary {
        height,
        hash: entry.hash,
        prev_hash: (height > 0).then_some(header.prev_blockhash),
        next_hash: next,
        time: header.time,
        median_time: entry.median_time,
        version: header.version.to_consensus(),
        bits: format!("{:08x}", header.bits.to_consensus()),
        nonce: header.nonce,
        difficulty: header.difficulty_float(),
        merkle_root: header.merkle_root,
        tx_count: info.facts.tx_count,
        size: info.facts.size,
        weight: info.facts.weight,
        stats: info.stats.clone(),
        pool: info.facts.pool.clone(),
    }
}

/// Build one pack from resolved rows in block order. The coinbase and
/// zero-vsize rows rate `0.0`; every other row carries its own fee rate.
/// A plain O(n) copy: microseconds even for the largest blocks.
fn build_tx_pack(rows: &[TxRow]) -> TxPack {
    let mut pack = TxPack {
        txids: Vec::with_capacity(rows.len()),
        vsizes: Vec::with_capacity(rows.len()),
        fee_rates: Vec::with_capacity(rows.len()),
        effective_rates: false,
        values: rows.iter().map(|row| row.value_out).collect(),
        spends: Vec::new(),
    };
    for row in rows {
        let rate = match row.fee {
            Some(fee) if !row.coinbase && row.vsize > 0 => fee as f32 / row.vsize as f32,
            _ => 0.0,
        };
        pack.txids.push(row.txid);
        pack.vsizes.push(row.vsize);
        pack.fee_rates.push(rate);
    }
    pack
}

/// `(parent, child)` positions of the block's transactions of which the second spends an output
/// of the first, ascending, each pair once. A parent always precedes its child in a block.
fn in_block_spends(raw: &[u8]) -> Result<Vec<(u32, u32)>, ExplorerError> {
    let block = parse_block(raw).map_err(|e| ExplorerError::Upstream(format!("block: {e}")))?;
    let mut position = FxHashMap::default();
    let mut spends = Vec::new();
    for (child, tx) in block.txs() {
        let parents = tx.prevouts().filter_map(|o| position.get(&o.txid).copied());
        spends.extend(parents.map(|parent| (parent, child)));
        position.insert(tx.txid(), child);
    }
    spends.sort_unstable();
    spends.dedup();
    Ok(spends)
}

/// A stored transaction list is complete once it is non-empty and every
/// row after the coinbase carries its fee.
pub(crate) fn tx_list_resolved(rows: &[TxRow]) -> bool {
    !rows.is_empty() && rows.iter().skip(1).all(|row| row.fee.is_some())
}

impl Core {
    /// Resolve a URL block id to its height and header.
    pub(crate) fn locate(&self, id: BlockId) -> Result<(u32, HeaderEntry), ExplorerError> {
        let found = match id {
            BlockId::Height(h) => self.headers.entry(h).map(|e| (h, e)),
            BlockId::Hash(hash) => self.headers.entry_of(&hash),
        };
        found.ok_or_else(|| ExplorerError::NotFound(format!("block {}", describe(id))))
    }

    /// The persisted audit of a block compared with its projection: `None` when the block arrived
    /// before Abyss had a loaded mempool (a reorg removes it with the block).
    pub(crate) async fn block_audit_query(
        self: &Arc<Self>,
        id: BlockId,
    ) -> Result<Fresh<Option<BlockAudit>>, ExplorerError> {
        let (height, entry) = self.locate(id)?;
        let hash = entry.hash;
        let tip = self.headers.tip_height();
        let audit = self.store_call(move |s| s.block_audit(&hash)).await?;
        Ok(Fresh::new(audit, settled_at(height, tip)))
    }

    /// Size/weight/count/stats of a block: memory, store, then Core (raw block plus `getblockstats`).
    pub(crate) async fn block_info(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<Arc<BlockInfo>, ExplorerError> {
        let core = Arc::clone(self);
        let loaded = self
            .block_info
            .try_get_with(hash, async move {
                core.load_block_info(height, hash).await.map(Arc::new)
            })
            .await
            .map_err(|e| (*e).clone())?;
        if loaded.stats.is_none() || loaded.has_stale_avg() || loaded.has_coarse_rates() {
            self.block_info.invalidate(&hash).await;
        }
        Ok(loaded)
    }

    async fn load_block_info(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<BlockInfo, ExplorerError> {
        if let Some(record) = self.store_call(move |s| s.block(&hash)).await? {
            if let Some(info) = self.refresh_stored_stats(height, hash, &record).await? {
                return Ok(info);
            }
            return Ok(BlockInfo::from_record(&record, pool_name(&record)));
        }
        self.load_from_core(height, hash).await
    }

    /// Size/weight/count/stats of a cold block: Core's raw block plus
    /// `getblockstats` (whose average is replaced with the weight-based one).
    async fn load_from_core(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<BlockInfo, ExplorerError> {
        timed(&self.phases, Phase::BlockInfo, async {
            let began = Instant::now();
            let ((raw, raw_took), (stats, stats_took)) = tokio::join!(
                async { (self.blocks.get(&hash).await, began.elapsed()) },
                async { (self.up.stats.block_stats(&hash).await, began.elapsed()) },
            );
            let raw = raw?;
            *self.last_block_timings.lock() = Some(BlockLoadTimings {
                raw_block: raw_took,
                block_stats: stats_took,
                raw_bytes: raw.len(),
            });
            let (facts, weight) = self.parse_facts(hash, raw).await?;
            let stats = stats
                .map_err(|e| tracing::warn!(%hash, error = %e, "getblockstats failed"))
                .ok()
                .map(|stats| BlockStats {
                    fee_rate_avg: avg_fee_rate(stats.fees, weight),
                    ..stats
                });
            let info = BlockInfo {
                facts,
                stats,
                weighted_avg: true,
                fine_rates: false,
            };
            self.persist_block_info(height, hash, &info).await;
            Ok(info)
        })
        .await
    }

    /// Size/weight/count/pool and non-coinbase weight of a raw block, parsed off the async workers.
    async fn parse_facts(
        &self,
        hash: BlockHash,
        raw: Bytes,
    ) -> Result<(BlockFacts, u64), ExplorerError> {
        self.blocking(move || {
            let block = parse_block(&raw)
                .map_err(|e| ExplorerError::Upstream(format!("block {hash}: {e}")))?;
            Ok((block_facts(&block), noncoinbase_weight(&block)))
        })
        .await?
    }

    /// [`Core::parse_facts`] of a stored block; `None` (logged) when the raw block is unavailable,
    /// so that the stored record is still served and re-read later.
    pub(crate) async fn stored_block_facts(&self, hash: BlockHash) -> Option<(BlockFacts, u64)> {
        let facts = match self.blocks.get(&hash).await {
            Ok(raw) => self.parse_facts(hash, raw).await,
            Err(e) => Err(e),
        };
        facts
            .map_err(|e| tracing::warn!(%hash, error = %e, "failed to re-read a stored block"))
            .ok()
    }

    /// Bring a stored record up to date; `None` when it already is, or cannot be.
    async fn refresh_stored_stats(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
        record: &BlockRecord,
    ) -> Result<Option<BlockInfo>, ExplorerError> {
        match &record.stats {
            Some(stats) if stats.exact => self.refresh_exact(height, hash, record, stats).await,
            // A block resolved before exact stats existed keeps Core's
            // whole-number rates: recompute exactly from the stored tx rows.
            _ => self.upgrade_stored_stats(height, hash, record).await,
        }
    }

    /// Recompute an exact record that predates the current rate precision or average.
    async fn refresh_exact(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
        record: &BlockRecord,
        stats: &BlockStats,
    ) -> Result<Option<BlockInfo>, ExplorerError> {
        if BlockInfo::from_record(record, None).has_coarse_rates() {
            let healed = self.upgrade_stored_stats(height, hash, record).await?;
            if healed.is_some() {
                return Ok(healed);
            }
        }
        if record.weighted_avg {
            return Ok(None);
        }
        Ok(self.heal_average(height, hash, record, stats).await)
    }

    /// Replace the vsize-based average of an old exact record with the weight-based one.
    async fn heal_average(
        &self,
        height: u32,
        hash: BlockHash,
        record: &BlockRecord,
        stats: &BlockStats,
    ) -> Option<BlockInfo> {
        let (facts, weight) = self.stored_block_facts(hash).await?;
        let healed = BlockStats {
            fee_rate_avg: avg_fee_rate(stats.fees, weight),
            ..stats.clone()
        };
        let updated = with_stats(record, healed);
        Some(self.rewrite_record(height, hash, updated, facts).await)
    }

    /// Recompute exact stats from a previously resolved block's stored tx rows
    /// and rewrite just its block record (tx list untouched).
    /// Returns `None` when the rows are missing, incomplete, or fee-less.
    async fn upgrade_stored_stats(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
        record: &BlockRecord,
    ) -> Result<Option<BlockInfo>, ExplorerError> {
        let Some(rows) = self.store_call(move |s| s.block_tx_list(&hash)).await? else {
            return Ok(None);
        };
        if rows.len() != record.tx_count as usize || !tx_list_resolved(&rows) {
            return Ok(None);
        }
        let Some((facts, weight, kept_avg)) = self.upgrade_inputs(hash, record).await else {
            return Ok(None);
        };
        let Some(mut exact) = exact_stats(&rows, height, weight) else {
            return Ok(None);
        };
        exact.fee_rate_avg = kept_avg.unwrap_or(exact.fee_rate_avg);
        let updated = BlockRecord {
            fine_rates: true,
            ..with_stats(record, exact)
        };
        Ok(Some(
            self.rewrite_record(height, hash, updated, facts).await,
        ))
    }

    /// What recomputing needs beside the rows: the block's facts and weight, or the stored
    /// average where it is already right. A weight-based average of 1 sat/vB or more has the
    /// served precision, and keeping it spares the fetch of the raw block.
    async fn upgrade_inputs(
        &self,
        hash: BlockHash,
        record: &BlockRecord,
    ) -> Option<(BlockFacts, u64, Option<f64>)> {
        let right = record
            .stats
            .as_ref()
            .filter(|s| s.exact && record.weighted_avg && s.fee_rate_avg >= 1.0);
        if let Some(stats) = right {
            let facts = BlockInfo::from_record(record, pool_name(record)).facts;
            // Any weight will do: the average computed from it is replaced.
            return Some((facts, u64::from(record.weight), Some(stats.fee_rate_avg)));
        }
        let (facts, weight) = self.stored_block_facts(hash).await?;
        Some((facts, weight, None))
    }

    /// Store what `updated` adds to a stored block, plus the coinbase data it lacks, and index it.
    /// `updated` was derived from a record read before a raw-block fetch, so the record is read
    /// again under the write gate and merged: better statistics stored meanwhile win. A failed
    /// write is logged; the fresh values are served either way.
    pub(crate) async fn rewrite_record(
        &self,
        height: u32,
        hash: BlockHash,
        updated: BlockRecord,
        facts: BlockFacts,
    ) -> BlockInfo {
        let _gate = self.chain_write_gate.lock().await;
        let current = self.store_call(move |s| s.block(&hash)).await;
        let current = current.unwrap_or_else(|e| {
            tracing::warn!(%hash, error = %e, "failed to re-read a block record");
            None
        });
        let updated = merged(current, updated, facts.coinbase, facts.pool);
        let copy = updated.clone();
        match self
            .store_call(move |s| s.update_block_record(&hash, &copy))
            .await
        {
            Ok(_) => self.note_on_chain(height, hash, &updated),
            Err(e) => tracing::warn!(%hash, error = %e, "failed to rewrite a block record"),
        }
        BlockInfo::from_record(&updated, pool_name(&updated))
    }

    /// Index a record's stats if its block is still the best chain's at `height`. Callers hold
    /// `chain_write_gate`, so a reorg cannot slip in between the check and the write.
    fn note_on_chain(&self, height: u32, hash: BlockHash, record: &BlockRecord) {
        if let Some(entry) = self.headers.entry(height).filter(|e| e.hash == hash) {
            self.stats_index
                .note(height, hash, entry.header.time, record);
        }
    }

    async fn persist_block_info(&self, height: u32, hash: BlockHash, info: &BlockInfo) {
        if info.stats.is_none() {
            return;
        }
        let _gate = self.chain_write_gate.lock().await;
        // A block that left the best chain while loading is neither stored nor indexed.
        let Some(entry) = self.headers.entry(height).filter(|e| e.hash == hash) else {
            return;
        };
        let record = block_record(height, entry.median_time, info);
        // A resolve may have stored the block while it was loading.
        let written = self
            .store_call(move |s| store_summary(s, &hash, record))
            .await;
        match written {
            Ok(record) => self.note_on_chain(height, hash, &record),
            Err(e) => tracing::warn!(%hash, error = %e, "failed to persist block summary"),
        }
    }

    /// The API summary of a block, with `next_hash` filled from the live chain.
    pub(crate) async fn summary(
        self: &Arc<Self>,
        height: u32,
        entry: &HeaderEntry,
    ) -> Result<Summarised, ExplorerError> {
        let info = self.block_info(height, entry.hash).await?;
        Ok(self.summarised(height, entry, &info))
    }

    fn summarised(&self, height: u32, entry: &HeaderEntry, info: &BlockInfo) -> Summarised {
        Summarised {
            summary: summary_of(height, entry, self.headers.next_hash(height), info),
            stale_avg: info.has_stale_avg(),
        }
    }

    /// `Explorer::block`.
    pub(crate) async fn block_query(
        self: &Arc<Self>,
        id: BlockId,
    ) -> Result<Fresh<BlockSummary>, ExplorerError> {
        let (height, entry) = self.locate(id)?;
        let read = self.summary(height, &entry).await?;
        let freshness = if read.stale_avg {
            Freshness::MaxAge(MEMPOOL_MAX_AGE)
        } else {
            block_freshness(&read.summary, self.headers.tip_height())
        };
        Ok(Fresh::new(read.summary, freshness))
    }

    /// `Explorer::blocks`: every row asked for, newest first, without waiting long. A block whose
    /// summary is not ready in time is listed from its header and loaded on for the next request.
    pub(crate) async fn blocks_query(
        self: &Arc<Self>,
        start: Option<u32>,
        limit: u32,
    ) -> Result<Fresh<Vec<BlockSummary>>, ExplorerError> {
        let tip = self.headers.tip_height();
        let start = start.map_or(tip.0, |s| s.min(tip.0));
        let count = limit.clamp(1, MAX_BLOCKS).min(start + 1);
        let deadline = Instant::now() + self.cfg.blocks_budget();
        let handles: Vec<_> = (0..count)
            .map(|i| start - i)
            .map(|h| self.spawn_summary(h))
            .collect();
        let mut out = Vec::with_capacity(handles.len());
        let (mut healed, mut late) = (true, false);
        for (height, handle) in (0..count).map(|i| start - i).zip(handles) {
            match tokio::time::timeout_at(deadline, handle).await {
                Ok(Ok(Ok(read))) => {
                    healed &= !read.stale_avg;
                    out.push(read.summary);
                }
                // The load goes on: a dropped handle does not stop its task.
                _ => {
                    late = true;
                    out.extend(self.header_summary(height));
                }
            }
        }
        let freshness = if late {
            Freshness::MaxAge(Duration::ZERO)
        } else {
            list_freshness(&out, tip, healed && out.len() == count as usize)
        };
        Ok(Fresh::new(out, freshness))
    }

    /// What the header says of a block whose summary is not ready: no statistics, and the size,
    /// weight and transaction count only if it is the block connected last (else zero).
    fn header_summary(&self, height: u32) -> Option<BlockSummary> {
        let entry = self.headers.entry(height)?;
        let facts = self
            .newest_facts
            .lock()
            .as_ref()
            .filter(|(hash, _)| *hash == entry.hash)
            .map(|(_, facts)| facts.clone());
        let info = BlockInfo {
            facts: facts.unwrap_or_default(),
            stats: None,
            weighted_avg: false,
            fine_rates: false,
        };
        let next = self.headers.next_hash(height);
        Some(summary_of(height, &entry, next, &info))
    }

    fn spawn_summary(
        self: &Arc<Self>,
        height: u32,
    ) -> tokio::task::JoinHandle<Result<Summarised, ExplorerError>> {
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            core.listed_summary(height).await
        }))
    }

    /// The summary a list shows: stored values as they are, or else a load through the fetch gate.
    async fn listed_summary(self: &Arc<Self>, height: u32) -> Result<Summarised, ExplorerError> {
        let entry = self
            .headers
            .entry(height)
            .ok_or_else(|| ExplorerError::NotFound(format!("block {height}")))?;
        if let Some(info) = self.stored_info(height, entry.hash).await? {
            return Ok(self.summarised(height, &entry, &info));
        }
        let _permit = self
            .fetch_gate
            .acquire()
            .await
            .map_err(|_| ExplorerError::Upstream("engine stopped".into()))?;
        self.summary(height, &entry).await
    }

    /// `Explorer::block_txs`.
    pub(crate) async fn block_txs_query(
        self: &Arc<Self>,
        id: BlockId,
        page: u32,
        per_page: u32,
    ) -> Result<Fresh<BlockTxs>, ExplorerError> {
        let (height, entry) = self.locate(id)?;
        let per_page = per_page.clamp(1, MAX_PER_PAGE);
        let offset = page.saturating_mul(per_page);
        let hash = entry.hash;
        let info = self.block_info(height, hash).await?;
        let total = info.facts.tx_count;
        let settled = settled_at(height, self.headers.tip_height());
        if offset >= total {
            return Ok(Fresh::new(
                BlockTxs {
                    total,
                    page,
                    per_page,
                    txs: Vec::new(),
                },
                settled,
            ));
        }
        let rows = self
            .store_call(move |s| s.block_tx_page(&hash, offset as usize, per_page as usize))
            .await?;
        if let Some(rows) = rows.filter(|r| !r.is_empty()) {
            let txs = rows.iter().map(summary_of_row).collect();
            return Ok(Fresh::new(
                BlockTxs {
                    total,
                    page,
                    per_page,
                    txs,
                },
                settled,
            ));
        }
        let txs = self.unresolved_page(&hash, offset, per_page).await?;
        self.spawn_resolve(height, hash);
        Ok(Fresh::new(
            BlockTxs {
                total,
                page,
                per_page,
                txs,
            },
            Freshness::MaxAge(MEMPOOL_MAX_AGE),
        ))
    }

    /// `Explorer::block_header`.
    pub(crate) fn block_header_query(&self, id: BlockId) -> ExplorerResult<BlockBytes> {
        let (height, entry) = self.locate(id)?;
        let bytes = Bytes::from(bitcoin::consensus::serialize(&entry.header));
        let block = BlockBytes {
            height,
            hash: entry.hash,
            bytes,
        };
        Ok(Fresh::new(
            block,
            settled_at(height, self.headers.tip_height()),
        ))
    }

    /// `Explorer::block_raw`.
    pub(crate) async fn block_raw_query(&self, id: BlockId) -> ExplorerResult<BlockBytes> {
        let (height, entry) = self.locate(id)?;
        let block = BlockBytes {
            height,
            hash: entry.hash,
            bytes: self.blocks.get(&entry.hash).await?,
        };
        Ok(Fresh::new(
            block,
            settled_at(height, self.headers.tip_height()),
        ))
    }

    /// `Explorer::block_txids`.
    pub(crate) async fn block_txids_query(&self, id: BlockId) -> ExplorerResult<Vec<Txid>> {
        let raw = self.block_raw_query(id).await?;
        let (hash, bytes) = (raw.value.hash, raw.value.bytes);
        let txids = self
            .blocking(move || {
                let block = parse_block(&bytes)
                    .map_err(|e| ExplorerError::Upstream(format!("block {hash}: {e}")))?;
                Ok::<_, ExplorerError>(abyss_core::scan::block_txids(&block))
            })
            .await??;
        Ok(Fresh::new(txids, raw.freshness))
    }

    /// `GET /api/block/:id/txs.bin`: every transaction of a resolved block in
    /// block order with its own fee rate; `Pending` until the block is
    /// resolved. One store read, no Core call for a resolved block; served
    /// from the response cache afterwards.
    pub(crate) async fn block_tx_pack(
        self: &Arc<Self>,
        id: BlockId,
    ) -> Result<Fresh<Arc<TxPack>>, ExplorerError> {
        let (height, entry) = self.locate(id)?;
        let hash = entry.hash;
        let list = self.store_call(move |s| s.block_tx_list(&hash)).await?;
        let Some(rows) = list.filter(|rows| tx_list_resolved(rows)) else {
            self.spawn_resolve(height, hash);
            return Err(ExplorerError::Pending(format!(
                "block {height} transactions are being resolved; retry shortly"
            )));
        };
        let freshness = settled_at(height, self.headers.tip_height());
        Ok(Fresh::new(Arc::new(build_tx_pack(&rows)), freshness))
    }

    /// The block's pack with its in-block spends. The list and the spends are of one block: the
    /// height is resolved to a hash once.
    pub(crate) async fn block_tx_pack_linked(
        self: &Arc<Self>,
        id: BlockId,
    ) -> Result<Fresh<Arc<TxPack>>, ExplorerError> {
        let (_, entry) = self.locate(id)?;
        let hash = entry.hash;
        let listed = self.block_tx_pack(BlockId::Hash(hash)).await?;
        let raw = self.blocks.get(&hash).await?;
        let mut pack = TxPack::clone(&listed.value);
        pack.spends = self.blocking(move || in_block_spends(&raw)).await??;
        Ok(Fresh::new(Arc::new(pack), listed.freshness))
    }

    async fn unresolved_page(
        &self,
        hash: &BlockHash,
        offset: u32,
        per_page: u32,
    ) -> Result<Vec<abyss_core::api::TxSummary>, ExplorerError> {
        let raw = self.blocks.get(hash).await?;
        let hash = *hash;
        self.blocking(move || {
            let block = parse_block(&raw)
                .map_err(|e| ExplorerError::Upstream(format!("block {hash}: {e}")))?;
            Ok(page_summaries(&block, offset, per_page))
        })
        .await?
    }

    /// Start the background resolve of a block (at most one per block).
    pub(crate) fn spawn_resolve(self: &Arc<Self>, height: u32, hash: BlockHash) {
        if !self.resolving.lock().insert(hash) {
            return;
        }
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            let result = core.resolve_unless_stored(height, hash).await;
            core.resolving.lock().remove(&hash);
            if let Err(e) = result {
                tracing::warn!(%hash, height, error = %e, "block resolve failed");
                // Without REST a profile request waits for this resolve: tell it.
                if core.rest.source() == ResolveSource::Rpc {
                    core.profile_failures.passing(hash, e.to_string());
                }
            }
        }));
    }

    /// [`Self::resolve_block`], unless the store has the resolved list by now: the caller
    /// looked before an earlier resolve of this block finished.
    async fn resolve_unless_stored(
        self: &Arc<Self>,
        height: u32,
        hash: BlockHash,
    ) -> Result<(), ExplorerError> {
        let list = self.store_call(move |s| s.block_tx_list(&hash)).await?;
        if list.is_some_and(|rows| tx_list_resolved(&rows)) {
            return Ok(());
        }
        self.resolve_block(height, hash).await.map(drop)
    }

    /// Median header time at `height`, or 0 when the header is not yet known.
    pub(crate) fn median_time_at(&self, height: u32) -> u32 {
        self.headers.entry(height).map_or(0, |e| e.median_time)
    }

    /// Refresh the summary cache with the resolved block's stats.
    pub(crate) async fn refresh_summary_cache(
        self: &Arc<Self>,
        hash: BlockHash,
        record: &BlockRecord,
    ) {
        if record.stats.is_none() {
            return;
        }
        self.block_info
            .insert(
                hash,
                Arc::new(BlockInfo::from_record(record, pool_name(record))),
            )
            .await;
        self.note_on_chain(record.height.0, hash, record);
    }
}

/// Store a first-load summary of a block and return what the store then holds. A record already
/// there is merged with it and rewritten alone, so its transaction list stays. Callers hold
/// `chain_write_gate`.
fn store_summary(
    store: &Store,
    hash: &BlockHash,
    record: BlockRecord,
) -> abyss_store::Result<BlockRecord> {
    let Some(current) = store.block(hash)? else {
        // The store has no block-only insert; an empty tx list marks "not resolved yet".
        store.put_block_bundle(hash, &record, &[], &[])?;
        return Ok(record);
    };
    let (coinbase, pool) = (record.coinbase.clone(), record.pool.clone());
    let merged = merged(Some(current), record, coinbase, pool);
    store.update_block_record(hash, &merged)?;
    Ok(merged)
}

/// How much a record's statistics are worth: none, Core's, exact with the old average, exact.
fn stats_rank(record: &BlockRecord) -> u8 {
    match &record.stats {
        None => 0,
        Some(stats) if !stats.exact => 1,
        Some(_) if !record.weighted_avg => 2,
        Some(_) if BlockInfo::from_record(record, None).has_coarse_rates() => 3,
        Some(_) => 4,
    }
}

/// The record to store: `current` (what the store holds now) with the better statistics of the
/// two, and `coinbase`/`pool` if it has no coinbase data.
fn merged(
    current: Option<BlockRecord>,
    updated: BlockRecord,
    coinbase: Option<CoinbaseInfo>,
    pool: Option<String>,
) -> BlockRecord {
    let mut record = match current {
        Some(current) if stats_rank(&current) >= stats_rank(&updated) => current,
        Some(current) => BlockRecord {
            stats: updated.stats,
            weighted_avg: updated.weighted_avg,
            fine_rates: updated.fine_rates,
            ..current
        },
        None => updated,
    };
    if record.coinbase.is_none() {
        record.coinbase = coinbase;
        record.pool = pool;
    }
    record
}

/// `record` with exact statistics whose average is weight-based.
fn with_stats(record: &BlockRecord, stats: BlockStats) -> BlockRecord {
    BlockRecord {
        stats: Some(stats),
        weighted_avg: true,
        ..record.clone()
    }
}

/// Replaces Core's whole-number rates with exact stats when the rows support them;
/// otherwise the record is returned unchanged.
fn with_exact_stats(
    record: BlockRecord,
    rows: &[TxRow],
    height: u32,
    noncoinbase_weight: u64,
) -> BlockRecord {
    match exact_stats(rows, height, noncoinbase_weight) {
        Some(exact) => BlockRecord {
            stats: Some(exact),
            weighted_avg: true,
            fine_rates: true,
            ..record
        },
        None => record,
    }
}

pub(crate) type Bundle = (
    BlockRecord,
    Vec<abyss_store::TxRow>,
    Vec<(abyss_core::Txid, TxRecord)>,
    Vec<Vec<u8>>,
);

/// The raw block of a resolve, checked to hold as many transactions as the v3 answer.
fn parse_resolved(
    raw: &[u8],
    height: u32,
    resolved: usize,
) -> Result<BlockView<'_>, ExplorerError> {
    let block =
        parse_block(raw).map_err(|e| ExplorerError::Upstream(format!("block at {height}: {e}")))?;
    if resolved != block.tx_count() as usize {
        return Err(ExplorerError::Upstream(format!(
            "v3 block has {resolved} txs, raw block {}",
            block.tx_count()
        )));
    }
    Ok(block)
}

pub(crate) fn build_bundle(
    raw: &[u8],
    height: u32,
    record: BlockRecord,
    resolved: &[crate::sources::ResolvedTx],
) -> Result<Bundle, ExplorerError> {
    let block = parse_resolved(raw, height, resolved.len())?;
    let rows = tx_rows(&block, Some(resolved));
    let record = with_exact_stats(record, &rows, height, noncoinbase_weight(&block));
    let mut txs = Vec::with_capacity(resolved.len());
    let mut spent_scripts: rustc_hash::FxHashMap<ScriptHash, Vec<u8>> =
        rustc_hash::FxHashMap::default();
    for (index, tx) in block.txs() {
        let facts = &resolved[index as usize];
        for prevout in facts.prevouts.iter().flatten() {
            spent_scripts
                .entry(ScriptHash::of(&prevout.script_pubkey))
                .or_insert_with(|| prevout.script_pubkey.clone());
        }
        txs.push((
            rows[index as usize].txid,
            TxRecord {
                raw: tx.as_bytes().to_vec(),
                prevouts: facts.prevouts.clone(),
                confirmation: Some(Confirmation {
                    height,
                    tx_pos: index,
                }),
            },
        ));
    }
    Ok((record, rows, txs, spent_scripts.into_values().collect()))
}

pub(crate) fn block_record(height: u32, median_time: u32, info: &BlockInfo) -> BlockRecord {
    BlockRecord {
        height: Height(height),
        size: info.facts.size,
        weight: info.facts.weight,
        tx_count: info.facts.tx_count,
        median_time,
        stats: info.stats.clone(),
        pool: info.facts.pool.clone(),
        coinbase: info.facts.coinbase.clone(),
        weighted_avg: info.weighted_avg,
        fine_rates: info.fine_rates,
    }
}

fn describe(id: BlockId) -> String {
    match id {
        BlockId::Height(h) => h.to_string(),
        BlockId::Hash(h) => h.to_string(),
    }
}

/// A summary is immutable once 6 deep with exact stats and a successor.
fn block_freshness(summary: &BlockSummary, tip: Height) -> Freshness {
    let Some(stats) = &summary.stats else {
        return Freshness::MaxAge(MEMPOOL_MAX_AGE);
    };
    if !stats.exact {
        return Freshness::MaxAge(MEMPOOL_MAX_AGE);
    }
    match settled_at(summary.height, tip) {
        Freshness::Immutable if summary.next_hash.is_some() => Freshness::Immutable,
        Freshness::Immutable => Freshness::UntilNextBlock,
        other => other,
    }
}

fn list_freshness(blocks: &[BlockSummary], tip: Height, settled: bool) -> Freshness {
    if !settled
        || blocks
            .iter()
            .any(|b| b.stats.is_none() || !b.stats.as_ref().is_some_and(|s| s.exact))
    {
        return Freshness::MaxAge(MEMPOOL_MAX_AGE);
    }
    let all_settled = blocks
        .iter()
        .all(|b| block_freshness(b, tip) == Freshness::Immutable);
    if all_settled {
        Freshness::Immutable
    } else {
        Freshness::UntilNextBlock
    }
}
