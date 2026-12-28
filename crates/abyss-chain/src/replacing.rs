//! Writing the replacement record: what the mempool reports, what a block conflicts out, the
//! stored copy and the events.

use crate::core::Core;
use crate::mempool::replacements::{Replacement, VersionFacts, KEPT_SECS, MAX_RECORDS};
use crate::mempool::Evicted;
use crate::mempool_feed::now_secs;
use crate::recorder::Recorder;
use crate::replacement_codec::{decode, encode};
use abyss_core::fee::signals_rbf;
use abyss_core::scan::{find_tx, scan_inputs};
use abyss_core::{parse_block, BlockHash, ChainEvent, OutPoint, Txid};
use abyss_store::ReplacementRow;
use bytes::Bytes;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// How often the record's mark is written and old records are dropped.
const HEARTBEAT: Duration = Duration::from_secs(60);

/// What a block says of a transaction that conflicted pool transactions out, but the fee.
struct Winner {
    facts: VersionFacts,
    spent: Vec<OutPoint>,
}

/// The block's transactions that spend `contested`, each once.
fn winners(raw: &[u8], contested: &[OutPoint], seen_at: u32) -> Vec<Winner> {
    let Ok(block) = parse_block(raw) else {
        return Vec::new();
    };
    let mut found: Vec<Winner> = Vec::new();
    for hit in scan_inputs(&block, contested) {
        if let Some(winner) = found.iter_mut().find(|w| w.facts.txid == hit.txid) {
            winner.spent.push(hit.prevout);
            continue;
        }
        let Some((_, tx)) = find_tx(&block, &hit.txid) else {
            continue;
        };
        let facts = VersionFacts {
            txid: hit.txid,
            fee: None,
            vsize: u32::try_from(tx.vsize()).unwrap_or(u32::MAX),
            value_out: tx.value_out(),
            first_seen: seen_at,
            signalled: signals_rbf(&tx),
        };
        found.push(Winner {
            facts,
            spent: vec![hit.prevout],
        });
    }
    found
}

impl Core {
    /// Restore the record and keep its mark and bounds until the engine stops.
    pub(crate) async fn start_recording(self: &Arc<Self>) {
        self.load_replacements().await;
        let core = Arc::clone(self);
        tokio::spawn(async move {
            let mut stop = core.stop_signal();
            let mut tick = tokio::time::interval(HEARTBEAT);
            loop {
                tokio::select! {
                    _ = tick.tick() => core.record_heartbeat(now_secs()).await,
                    _ = stop.changed() => return,
                }
            }
        });
    }

    pub(crate) async fn load_replacements(&self) {
        let stored = self
            .store_call(|s| Ok((s.replacements()?, s.replacement_mark()?)))
            .await;
        let (rows, mark) = match stored {
            Ok(stored) => stored,
            Err(e) => {
                tracing::warn!(error = %e, "failed to restore the replacement record");
                return;
            }
        };
        let last = rows.iter().map(|r| r.number).max();
        let records: Vec<Replacement> = rows
            .iter()
            .filter_map(|row| {
                decode(row.time, &row.record)
                    .map_err(|e| tracing::warn!(error = %e, "skipping a replacement record"))
                    .ok()
            })
            .collect();
        // New numbers go on above the stored ones.
        let first = last.map_or(0, |n| (n + 1).saturating_sub(records.len() as u64));
        let mut recorder = Recorder::restored(records, first, mark);
        recorder.record.trim(now_secs());
        *self.replaced.lock() = recorder;
    }

    /// Note that the pool was in touch with the node and drop what has expired.
    pub(crate) async fn record_heartbeat(&self, now: u32) {
        let confirmed = self.mempool.confirmed_at.load(Ordering::Acquire);
        let (mark, full_from) = {
            let mut recorder = self.replaced.lock();
            recorder.record.trim(now);
            let mark = (confirmed > 0).then(|| recorder.beat(confirmed));
            // Only a full record has dropped edges younger than the age limit.
            let full = recorder.record.len() >= MAX_RECORDS;
            let oldest = recorder.record.oldest().filter(|_| full);
            (mark, oldest.map(|(at, _)| at))
        };
        // Never from what happens to be in memory: a failed restore must not erase the store.
        let keep_from = full_from.unwrap_or_else(|| now.saturating_sub(KEPT_SECS));
        let written = self
            .store_call(move |s| {
                if let Some((since, alive)) = mark {
                    s.put_replacement_mark(since, alive)?;
                }
                s.trim_replacements(keep_from)
            })
            .await;
        if let Err(e) = written {
            tracing::warn!(error = %e, "failed to maintain the replacement record");
        }
    }

    /// Record that each `new` pushed its `evicted` out, store that and tell the subscribers.
    pub(crate) async fn note_replaced(&self, replaced: Vec<(VersionFacts, Vec<Evicted>)>) {
        if replaced.is_empty() {
            return;
        }
        let at = now_secs();
        let (rows, events) = {
            let mut recorder = self.replaced.lock();
            let mut rows = Vec::new();
            let mut events = Vec::new();
            for (new, evicted) in replaced {
                for gone in evicted {
                    let replacement = Replacement {
                        at,
                        old: gone.facts,
                        new,
                        evicted_with: gone.evicted_with,
                    };
                    let number = recorder.record.add(replacement);
                    rows.push(ReplacementRow {
                        time: at,
                        number,
                        record: encode(&replacement),
                    });
                    events.push((gone.facts.txid, new.txid));
                }
            }
            recorder.record.trim(at);
            (rows, events)
        };
        for (txid, by) in events {
            self.emit(ChainEvent::TxReplaced { txid, by });
        }
        if let Err(e) = self.store_call(move |s| s.put_replacements(&rows)).await {
            tracing::warn!(error = %e, "failed to persist replacements");
        }
    }

    /// Record the replacements a connected block made: the transactions in it that spend what
    /// the `conflicted` pool transactions were spending. The fee needs the node, so this runs
    /// beside the follower.
    pub(crate) fn note_block_conflicts(
        self: &Arc<Self>,
        (height, hash): (u32, BlockHash),
        raw: Bytes,
        conflicted: Vec<Evicted>,
    ) {
        if conflicted.is_empty() {
            return;
        }
        let core = Arc::clone(self);
        tokio::spawn(async move {
            let contested: Vec<OutPoint> = conflicted.iter().map(|e| e.via).collect();
            let at = now_secs();
            let found = core
                .blocking(move || winners(&raw, &contested, at))
                .await
                .unwrap_or_default();
            let mut replaced = Vec::with_capacity(found.len());
            for mut winner in found {
                winner.facts.fee = core.mined_fee(&hash, &winner.facts).await;
                let evicted = conflicted
                    .iter()
                    .filter(|e| winner.spent.contains(&e.via))
                    .copied()
                    .collect();
                replaced.push((winner.facts, evicted));
            }
            let mined: Vec<Txid> = replaced.iter().map(|(new, _)| new.txid).collect();
            core.note_replaced(replaced).await;
            core.note_mined((height, hash), &mined);
        });
    }

    /// Remember which recorded versions a block holds.
    pub(crate) fn note_mined<'a>(
        &self,
        (height, hash): (u32, BlockHash),
        txids: impl IntoIterator<Item = &'a Txid>,
    ) {
        let mut recorder = self.replaced.lock();
        for txid in txids {
            recorder.note_mined(*txid, height, hash);
        }
    }

    /// The fee of a mined transaction from the outputs it spends; `None` when unresolved.
    async fn mined_fee(&self, hash: &BlockHash, facts: &VersionFacts) -> Option<u64> {
        let txid: Txid = facts.txid;
        let found = self.up.txs.tx_facts(&txid, Some(hash)).await;
        let prevouts = found
            .map_err(|e| tracing::debug!(%txid, error = %e, "replacement fee unresolved"))
            .ok()?
            .prevouts?;
        let spent: u64 = prevouts.iter().map(|p| p.value).sum();
        spent.checked_sub(facts.value_out)
    }
}
