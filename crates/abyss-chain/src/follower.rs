//! The chain follower: new headers and blocks from P2P (plus a slow RPC safety poll), reorgs,
//! and the background work that follows each connected block.

use crate::blocks::BlockInfo;
use crate::core::Core;
use crate::digest::{block_facts, digest_block};
use crate::headers::{raw_header, ConnectError};
use crate::mempool::RemovedSummary;
use crate::mempool_feed::now_secs;
use crate::phases::{timed, Phase};
use abyss_core::api::BlockAudit;
use abyss_core::explorer::BlockDigest;
use abyss_core::{parse_block, BlockHash, ChainEvent, ExplorerError, Height, ScriptHash};
use abyss_net::{in_lane, Lane, P2pEvent, TxInvItem};
use abyss_store::Tip;
use bitcoin::block::Header;
use bytes::Bytes;
use rustc_hash::FxHashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// How long the post-connect task waits for electrs to index a new block.
const ELECTRS_CATCH_UP_TIMEOUT: Duration = Duration::from_secs(5);
const ELECTRS_CATCH_UP_POLL: Duration = Duration::from_millis(150);
/// Pending post-connect jobs before the follower waits.
const POST_CONNECT_QUEUE: usize = 64;
/// Stored address records refreshed per connected block (the rest refresh lazily on request).
const MAX_ADDRESS_REFRESHES: usize = 200;
/// Headers attempted per `sync_chain` round trip before giving up on a misbehaving peer.
const MAX_SYNC_ROUNDS: usize = 5_000;
/// Store rollback attempts per reorg, with `ROLLBACK_BACKOFF * attempt` between them.
const ROLLBACK_ATTEMPTS: u32 = 3;
const ROLLBACK_BACKOFF: Duration = Duration::from_millis(500);

pub(crate) struct PostConnect {
    pub(crate) height: u32,
    pub(crate) hash: BlockHash,
}

impl Core {
    /// Start the follower and post-connect worker.
    pub(crate) fn spawn_follower(
        self: &Arc<Self>,
        events: Option<mpsc::Receiver<P2pEvent>>,
        announce: Option<mpsc::Sender<Vec<TxInvItem>>>,
    ) {
        let (post_tx, post_rx) = mpsc::channel(POST_CONNECT_QUEUE);
        *self.post.lock() = Some(post_tx);
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            core.post_connect_loop(post_rx).await
        }));
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            core.follow_loop(events, announce).await
        }));
    }

    async fn follow_loop(
        self: Arc<Self>,
        mut events: Option<mpsc::Receiver<P2pEvent>>,
        announce: Option<mpsc::Sender<Vec<TxInvItem>>>,
    ) {
        let mut poll = tokio::time::interval(Duration::from_secs(self.cfg.safety_poll_secs));
        let mut stop = self.stop_signal();
        let mut warmed = false;
        loop {
            tokio::select! {
                _ = stop.changed() => return,
                _ = poll.tick() => self.safety_poll().await,
                event = recv_event(&mut events) => match event {
                    Some(event) => self.on_p2p_event(event, announce.as_ref()).await,
                    None => events = None,
                },
            }
            if !warmed {
                warmed = true;
                let core = Arc::clone(&self);
                tokio::spawn(in_lane(Lane::Background, async move {
                    core.warm_recent().await
                }));
            }
        }
    }

    async fn on_p2p_event(
        self: &Arc<Self>,
        event: P2pEvent,
        announce: Option<&mpsc::Sender<Vec<TxInvItem>>>,
    ) {
        match event {
            P2pEvent::Connected { .. } => {
                self.p2p_up.store(true, Ordering::Release);
                self.sync_logged().await;
            }
            P2pEvent::Disconnected { .. } => self.p2p_up.store(false, Ordering::Release),
            P2pEvent::Headers(_) | P2pEvent::BlockInv(_) => self.sync_logged().await,
            P2pEvent::TxInv(items) => {
                if let Some(tx) = announce {
                    self.queue_announcement(tx, items);
                }
            }
        }
    }

    /// Hand announced items to the mempool feed; a full queue is counted and warned about.
    fn queue_announcement(&self, tx: &mpsc::Sender<Vec<TxInvItem>>, items: Vec<TxInvItem>) {
        let count = items.len() as u64;
        let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(items) else {
            return;
        };
        if let Some(dropped) = self.announce_drops.record(count, std::time::Instant::now()) {
            tracing::warn!(
                dropped,
                "mempool announcement queue full; the reconcile pass will catch up"
            );
        }
    }

    async fn sync_logged(self: &Arc<Self>) {
        if let Err(e) = self.sync_chain().await {
            tracing::warn!(error = %e, "chain sync failed");
        }
    }

    /// `getbestblockhash` safety net: catches missed announcements and node-side reorgs.
    async fn safety_poll(self: &Arc<Self>) {
        let Ok(best) = self.up.chain.best_block_hash().await else {
            return;
        };
        let tip = self.headers.tip();
        if best == tip.hash {
            return;
        }
        match self.headers.height_of(&best) {
            Some(height) if height < tip.height => self.rewind_to_node_best(best, height).await,
            _ => self.sync_logged().await,
        }
    }

    /// Roll back to `height` when the node's best block `best` is still an ancestor of our tip.
    async fn rewind_to_node_best(self: &Arc<Self>, best: BlockHash, height: u32) {
        let _guard = self.sync_lock.lock().await;
        if self.headers.hash_at(height) != Some(best) || height >= self.headers.tip().height {
            return;
        }
        tracing::warn!(
            height,
            "node's best block is below ours; treating as a reorg"
        );
        if let Err(e) = self.reorg_to(height).await {
            tracing::warn!(error = %e, "reorg handling failed");
        }
    }

    /// Pull headers after our tip until the node has nothing newer, connecting each block.
    ///
    /// Single-flight: concurrent callers queue on [`Core::sync_lock`], so a block is never connected twice.
    pub(crate) async fn sync_chain(self: &Arc<Self>) -> Result<(), ExplorerError> {
        let _guard = self.sync_lock.lock().await;
        self.retry_pending_rollback().await?;
        self.retry_unpersisted().await;
        for _ in 0..MAX_SYNC_ROUNDS {
            let locator = self.headers.locator();
            let mut new = self.up.chain.headers_after(&locator).await?;
            new.retain_unknown(self);
            if new.is_empty() {
                return Ok(());
            }
            self.apply_headers(new).await?;
        }
        Err(ExplorerError::Upstream(
            "header sync did not converge".into(),
        ))
    }

    async fn apply_headers(self: &Arc<Self>, new: Vec<Header>) -> Result<(), ExplorerError> {
        let parent = new[0].prev_blockhash;
        let fork = self.headers.height_of(&parent).ok_or_else(|| {
            ExplorerError::Upstream(format!(
                "headers do not connect to our chain (parent {parent})"
            ))
        })?;
        if fork < self.headers.tip().height {
            self.reorg_to(fork).await?;
        }
        for header in new {
            self.connect_block(header).await?;
        }
        Ok(())
    }

    /// Disconnect everything above `fork_height`.
    ///
    /// # Errors
    /// The store rollback failed on every attempt; it is remembered and retried by the next sync, which
    /// must not connect new blocks over stale rows.
    pub(crate) async fn reorg_to(self: &Arc<Self>, fork_height: u32) -> Result<(), ExplorerError> {
        let _gate = self.chain_write_gate.lock().await;
        // Marked before the headers move and the epoch rises: `current_record` relies on it.
        {
            let mut pending = self.pending_rollback.lock();
            *pending = Some(pending.map_or(fork_height, |p| p.min(fork_height)));
        }
        let dropped = self.headers.disconnect_to(fork_height);
        self.stats_index.forget_above(fork_height);
        self.profile_index.forget_above(fork_height);
        self.reorg_epoch.fetch_add(1, Ordering::AcqRel);
        self.blocks.invalidate(&dropped).await;
        self.block_info.invalidate_all();
        self.tx_cache.invalidate_all();
        self.addr.views.invalidate_all();
        {
            let mut unpersisted = self.unpersisted_from.lock();
            *unpersisted = unpersisted.filter(|from| *from <= fork_height);
        }
        let outcome = self.rollback_pending(dropped.len()).await;
        self.emit(ChainEvent::Reorg { fork_height });
        self.reconcile_now.notify_one();
        outcome
    }

    /// Retry a store rollback that failed earlier (the reorg's memory side is already done).
    async fn retry_pending_rollback(&self) -> Result<(), ExplorerError> {
        if self.pending_rollback.lock().is_none() {
            return Ok(());
        }
        let _gate = self.chain_write_gate.lock().await;
        self.rollback_pending(0).await
    }

    /// Roll the store back to the lowest pending fork height, retrying with backoff.
    async fn rollback_pending(&self, dropped: usize) -> Result<(), ExplorerError> {
        let Some(fork_height) = *self.pending_rollback.lock() else {
            return Ok(());
        };
        let mut last = None;
        for attempt in 1..=ROLLBACK_ATTEMPTS {
            match self.rollback_store(fork_height).await {
                Ok(r) => {
                    *self.pending_rollback.lock() = None;
                    tracing::warn!(
                        fork_height,
                        dropped,
                        blocks = r.blocks,
                        txs = r.txs,
                        "reorg: rolled back"
                    );
                    return Ok(());
                }
                Err(e) => {
                    tracing::error!(fork_height, attempt, error = %e, "reorg: store rollback failed");
                    last = Some(e);
                    if attempt < ROLLBACK_ATTEMPTS {
                        tokio::time::sleep(ROLLBACK_BACKOFF * attempt).await;
                    }
                }
            }
        }
        Err(last.unwrap_or_else(|| ExplorerError::Upstream("store rollback failed".into())))
    }

    async fn rollback_store(
        &self,
        fork_height: u32,
    ) -> Result<abyss_store::RollbackReport, ExplorerError> {
        #[cfg(test)]
        if crate::testing::Faults::take(&self.faults.rollback) {
            return Err(ExplorerError::Upstream("injected rollback failure".into()));
        }
        #[cfg(test)]
        let _held = self.faults.hold_rollback.lock().await;
        self.store_call(move |s| s.rollback_above(Height(fork_height)))
            .await
    }

    async fn connect_block(self: &Arc<Self>, header: Header) -> Result<(), ExplorerError> {
        let hash = header.block_hash();
        if self.headers.height_of(&hash).is_some() {
            return Ok(());
        }
        let raw = self.blocks.get(&hash).await?;
        let parsed = {
            let raw = raw.clone();
            self.blocking(move || {
                let block = parse_block(&raw)
                    .map_err(|e| ExplorerError::Upstream(format!("block {hash}: {e}")))?;
                Ok::<_, ExplorerError>((block_facts(&block), digest_block(&block)))
            })
            .await??
        };
        let (facts, digest) = parsed;
        let height = self
            .headers
            .connect(header)
            .map_err(|ConnectError::NotTip| {
                ExplorerError::Upstream(format!("block {hash} does not extend our tip"))
            })?;
        self.persist_connected(height, hash).await;
        self.blocks.pin(hash, raw.clone()).await;
        let now = now_secs();
        if let Some(audit) = self.mempool.audit(height, hash, &digest.txids, now) {
            Self::persist_block_audit(self, height, hash, audit);
        }
        let removed = self.mempool.remove_confirmed(&digest.txids, &digest.spent);
        self.invalidate_connected(&digest, &removed).await;
        *self.newest_facts.lock() = Some((hash, facts.clone()));
        self.announce_gone(removed.conflicted.iter().map(|e| e.facts.txid).collect());
        self.note_mined((height, hash), &digest.txids);
        self.note_block_conflicts((height, hash), raw, removed.conflicted);
        let info = BlockInfo {
            facts,
            stats: None,
            weighted_avg: false,
            fine_rates: false,
        };
        let entry = self
            .headers
            .entry(height)
            .ok_or_else(|| ExplorerError::Upstream("connected header vanished".into()))?;
        let summary = crate::blocks::summary_of(height, &entry, None, &info);
        let digest = BlockDigest {
            txids: digest.txids.into_iter().collect(),
            scripts: digest.scripts.into_iter().collect(),
            spent: digest.spent.into_iter().collect(),
        };
        self.emit(ChainEvent::Block {
            summary: Arc::new(summary),
            digest: Arc::new(digest),
        });
        let queue = self.post.lock().clone();
        if let Some(queue) = queue {
            queue
                .send(PostConnect { height, hash })
                .await
                .map_err(|_| ExplorerError::Upstream("follower stopped".into()))?;
        }
        Ok(())
    }

    /// Store a block's audit unless the block has left the best chain: the write gate orders it
    /// against a reorg, so the rollback removes it together with the block's record.
    pub(crate) async fn store_block_audit(&self, height: u32, hash: BlockHash, audit: BlockAudit) {
        let _gate = self.chain_write_gate.lock().await;
        if self.headers.hash_at(height) != Some(hash) {
            return;
        }
        if let Err(e) = self
            .store_call(move |s| s.put_block_audit(Height(height), &hash, &audit))
            .await
        {
            tracing::warn!(height, %hash, error = %e, "block audit: persist failed");
        }
    }

    /// Persist a block audit on the background pool so block arrival is never blocked on disk I/O.
    /// Writes never fail the connection: a store error is logged and dropped.
    fn persist_block_audit(this: &Arc<Self>, height: u32, hash: BlockHash, audit: BlockAudit) {
        let this = Arc::clone(this);
        tokio::spawn(in_lane(Lane::Background, async move {
            this.store_block_audit(height, hash, audit).await;
        }));
    }

    /// Drop exactly what a connected block changes: the status of its transactions (and of the pool
    /// transactions it conflicts with) and the views of the scripts it funded. Block summaries are
    /// immutable and `next_hash` is filled when a summary is served, so `block_info` stays.
    async fn invalidate_connected(
        &self,
        digest: &crate::digest::BlockDigestData,
        removed: &RemovedSummary,
    ) {
        let conflicted = removed.conflicted.iter().map(|e| &e.facts.txid);
        for txid in digest.txids.iter().chain(conflicted) {
            self.tx_cache.invalidate(txid).await;
        }
        for script in &digest.scripts {
            self.addr.views.invalidate(script);
        }
    }

    /// Write the headers from the first one that failed to persist (or `height`) through `height`,
    /// then the tip. A failure is remembered and retried by the next sync instead of being forgotten.
    async fn persist_connected(&self, height: u32, hash: BlockHash) {
        let from = self
            .unpersisted_from
            .lock()
            .map_or(height, |pending| pending.min(height));
        let batch: Vec<_> = (from..=height)
            .filter_map(|h| {
                self.headers
                    .entry(h)
                    .map(|e| (Height(h), raw_header(&e.header)))
            })
            .collect();
        let tip = Tip {
            height: Height(height),
            hash,
        };
        #[cfg(test)]
        let injected = crate::testing::Faults::take(&self.faults.persist);
        #[cfg(not(test))]
        let injected = false;
        let saved = if injected {
            Err(ExplorerError::Upstream("injected persist failure".into()))
        } else {
            self.store_call(move |s| {
                s.put_headers(&batch)?;
                s.set_tip(tip)
            })
            .await
        };
        let mut pending = self.unpersisted_from.lock();
        match saved {
            Ok(()) => *pending = None,
            Err(e) => {
                tracing::warn!(height, from, error = %e, "failed to persist headers; retrying on the next sync");
                *pending = Some(from);
            }
        }
    }

    /// Persist headers a failed write left behind, up to the current tip.
    async fn retry_unpersisted(&self) {
        if self.unpersisted_from.lock().is_none() {
            return;
        }
        let tip = self.headers.tip();
        self.persist_connected(tip.height, tip.hash).await;
    }

    async fn post_connect_loop(self: Arc<Self>, mut jobs: mpsc::Receiver<PostConnect>) {
        let mut stop = self.stop_signal();
        loop {
            let job = tokio::select! {
                _ = stop.changed() => return,
                job = jobs.recv() => match job { Some(job) => job, None => return },
            };
            self.after_connect(&job).await;
        }
    }

    /// Block stats, tx-list resolve and stored-address refresh for one block. Only the refresh
    /// reads the electrs index, so the rest does not wait for electrs to catch up.
    async fn after_connect(self: &Arc<Self>, job: &PostConnect) {
        if self.headers.hash_at(job.height) != Some(job.hash) {
            return;
        }
        let caught_up = timed(
            &self.phases,
            Phase::ElectrsCatchUp,
            self.wait_for_electrs(job.hash, job.height),
        );
        let (spent, ()) = tokio::join!(self.stats_and_resolve(job), caught_up);
        spent
            .iter()
            .for_each(|script| self.addr.views.invalidate(&ScriptHash::of(script)));
        if let Err(e) = self.refresh_stored_addresses(job.hash, spent).await {
            tracing::warn!(height = job.height, error = %e, "address refresh failed");
        }
    }

    /// Load the block's statistics and resolve it; returns the scripts it spent.
    async fn stats_and_resolve(self: &Arc<Self>, job: &PostConnect) -> Vec<Vec<u8>> {
        if let Err(e) = self.block_info(job.height, job.hash).await {
            tracing::warn!(height = job.height, error = %e, "block stats failed");
        }
        match self.resolve_block(job.height, job.hash).await {
            Ok(resolved) => resolved.spent_scripts,
            Err(e) => {
                tracing::warn!(height = job.height, error = %e, "block resolve failed");
                Vec::new()
            }
        }
    }

    async fn wait_for_electrs(&self, hash: BlockHash, height: u32) {
        if !self.up.index.is_ready() {
            return;
        }
        // One RPC best-hash per job. If electrs sits at the chain tip every
        // block is indexed and the wait is pointless — the catch-up case,
        // where electrs is ~1000 blocks ahead and hash equality can never
        // match (and the header store trails behind, so a height probe of
        // electrs's tip finds nothing either).
        let node_best = self.up.chain.best_block_hash().await.ok();
        let started = Instant::now();
        while started.elapsed() < ELECTRS_CATCH_UP_TIMEOUT {
            if let Ok(Some(tip)) = self.up.index.catch_up().await {
                if tip == hash || node_best == Some(tip) {
                    return;
                }
                // electrs indexes sequentially, so a tip at or above this
                // block's height means the block is already indexed. Covers
                // late jobs when electrs trails the best hash by a block or
                // two but is still past this one.
                if let Some(tip_height) = self.headers.height_of(&tip) {
                    if tip_height >= height {
                        return;
                    }
                }
            }
            tokio::time::sleep(ELECTRS_CATCH_UP_POLL).await;
        }
        tracing::warn!(%hash, "electrs did not index the new block in time");
    }

    /// Start incremental jobs for stored address records (complete or paused) that the block touched.
    async fn refresh_stored_addresses(
        self: &Arc<Self>,
        hash: BlockHash,
        spent: Vec<Vec<u8>>,
    ) -> Result<(), ExplorerError> {
        let raw = self.blocks.get(&hash).await?;
        let store = Arc::clone(&self.store);
        let touched = self
            .blocking(move || stored_scripts_touched(&store, &raw, &spent))
            .await??;
        for script in touched.into_iter().take(MAX_ADDRESS_REFRESHES) {
            let target = crate::address::Target {
                address: String::new(),
                sh: ScriptHash::of(script.as_bytes()),
                script,
            };
            self.start_or_join(&target, false);
        }
        Ok(())
    }

    /// Fill the caches the home page needs: summaries, pinned blocks, a few tx lists.
    pub(crate) async fn warm_recent(self: &Arc<Self>) {
        let tip = self.headers.tip().height;
        let count = self.cfg.warm_blocks.min(tip + 1);
        for offset in 0..count {
            let height = tip - offset;
            let Some(hash) = self.headers.hash_at(height) else {
                continue;
            };
            if let Err(e) = self.block_info(height, hash).await {
                tracing::debug!(height, error = %e, "warm-up: block info failed");
            }
            if (offset as usize) < self.cfg.pinned_blocks {
                if let Ok(bytes) = self.blocks.get(&hash).await {
                    self.blocks.pin(hash, bytes).await;
                }
            }
            if offset < self.cfg.warm_resolve_blocks {
                self.spawn_resolve_if_missing(height, hash).await;
            }
            if self.stopped() {
                return;
            }
        }
    }

    async fn spawn_resolve_if_missing(self: &Arc<Self>, height: u32, hash: BlockHash) {
        let stored = self
            .store_call(move |s| s.block_tx_page(&hash, 0, 1))
            .await
            .ok()
            .flatten();
        if stored.is_none_or(|rows| rows.is_empty()) {
            self.spawn_resolve(height, hash);
        }
    }
}

async fn recv_event(events: &mut Option<mpsc::Receiver<P2pEvent>>) -> Option<P2pEvent> {
    match events {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

trait RetainUnknown {
    fn retain_unknown(&mut self, core: &Core);
}

impl RetainUnknown for Vec<Header> {
    /// Drop leading headers we already have (a peer may repeat the locator block).
    fn retain_unknown(&mut self, core: &Core) {
        let skip = self
            .iter()
            .take_while(|h| core.headers.height_of(&h.block_hash()).is_some())
            .count();
        self.drain(..skip);
    }
}

/// Stored address records among the scripts a block funded or spent.
fn stored_scripts_touched(
    store: &abyss_store::Store,
    raw: &Bytes,
    spent: &[Vec<u8>],
) -> Result<Vec<bitcoin::ScriptBuf>, ExplorerError> {
    let block = parse_block(raw).map_err(|e| ExplorerError::Upstream(format!("block: {e}")))?;
    let mut scripts: FxHashMap<ScriptHash, Vec<u8>> = FxHashMap::default();
    for (_, tx) in block.txs() {
        for output in tx.outputs() {
            scripts
                .entry(ScriptHash::of(output.script_pubkey()))
                .or_insert_with(|| output.script_pubkey().to_vec());
        }
    }
    for script in spent {
        scripts
            .entry(ScriptHash::of(script))
            .or_insert_with(|| script.clone());
    }
    let mut out = Vec::new();
    for (sh, script) in scripts {
        let stored = store
            .address_scan(&sh)
            .map_err(|e| crate::error::store_err(&e))?;
        if stored.is_some() {
            out.push(bitcoin::ScriptBuf::from_bytes(script));
        }
        if out.len() >= MAX_ADDRESS_REFRESHES {
            break;
        }
    }
    Ok(out)
}
