//! Transaction plans: lookup across store, mempool, electrs and Core; output spend states;
//! outspend resolution by block scan.

use crate::chain_oddities::{mined_twice_at, never_spendable};
use crate::core::Core;
use crate::error::SourceError;
use crate::freshness::{tx_freshness, MEMPOOL_MAX_AGE};
use crate::inherit_lane;
use crate::phases::{timed, Phase};
use crate::sources::TxSource;
use crate::txbuild::{build_tx_detail, OutputSpend, TxData};
use crate::unconfirmed::place_of;
use abyss_core::api::{Outspend as ApiOutspend, SpentBy, SpentState, TxDetail, TxStatus};
use abyss_core::parse::parse_tx;
use abyss_core::scan::scan_inputs;
use abyss_core::{parse_block, ExplorerError, Fresh, Freshness, OutPoint, Txid};
use abyss_store::{Confirmation, Outspend as StoredSpend, Prevout};
use rustc_hash::FxHashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// Prevout lookups in flight for one unconfirmed transaction page.
const PREVOUT_LOOKUP_CONCURRENCY: usize = 4;

/// Output `vout` of the serialized transaction `raw`.
fn output_of(raw: &[u8], vout: u32) -> Option<Prevout> {
    let tx = parse_tx(raw).ok()?;
    let output = tx.outputs().nth(vout as usize)?;
    Some(Prevout {
        value: output.value(),
        script_pubkey: output.script_pubkey().to_vec(),
    })
}

/// A confirmed output through `gettxout ... false`, else the output of a pool parent.
async fn confirmed_or_pool_prevout(txs: &dyn TxSource, op: OutPoint) -> Option<Prevout> {
    match txs.confirmed_prevout(&op.txid, op.vout).await {
        Ok(Some(prevout)) => return Some(prevout),
        Ok(None) => {}
        Err(e) => tracing::debug!(outpoint = ?op, error = %e, "gettxout failed"),
    }
    let parent = txs.tx_raw(&op.txid, None).await.ok()?;
    output_of(&parent, op.vout)
}

/// Spender blocks fetched for one `tx_outspends` call; the remaining outputs are reported as
/// spent without their spender (a repeat call continues from what was persisted).
const MAX_OUTSPEND_BLOCKS: usize = 64;

impl Core {
    /// The transaction with everything the engine can learn about it (single-flight, cached).
    pub(crate) async fn resolve_tx(
        self: &Arc<Self>,
        txid: &Txid,
    ) -> Result<Arc<TxData>, ExplorerError> {
        let core = Arc::clone(self);
        let wanted = *txid;
        self.tx_cache
            .try_get_with(wanted, async move {
                timed(&core.phases, Phase::TxResolve, core.load_tx(&wanted))
                    .await
                    .map(Arc::new)
            })
            .await
            .map_err(|e| (*e).clone())
    }

    async fn load_tx(self: &Arc<Self>, txid: &Txid) -> Result<TxData, ExplorerError> {
        let wanted = *txid;
        if let Some(record) = self.store_call(move |s| s.get_tx(&wanted)).await? {
            return Ok(TxData::from_record(record));
        }
        if self.mempool.contains(txid) {
            if let Some(data) = self.load_mempool_tx(txid).await? {
                return Ok(data);
            }
        }
        if let Some(data) = self.load_confirmed_tx(txid).await? {
            return Ok(data);
        }
        self.load_mempool_tx(txid)
            .await?
            .ok_or_else(|| ExplorerError::NotFound(format!("transaction {txid}")))
    }

    async fn load_mempool_tx(&self, txid: &Txid) -> Result<Option<TxData>, ExplorerError> {
        let raw = match timed(&self.phases, Phase::TxRpc, self.up.txs.tx_raw(txid, None)).await {
            Ok(raw) => raw,
            Err(SourceError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let prevouts = self.mempool_prevouts(txid, &raw).await;
        let first_seen = self.mempool.first_seen(txid).or_else(|| Some(unix_now()));
        Ok(Some(TxData {
            raw,
            prevouts,
            confirmation: None,
            first_seen,
        }))
    }

    /// Prevouts of an unconfirmed transaction (Core has no undo data for it); `None` unless every
    /// input resolves.
    async fn mempool_prevouts(&self, txid: &Txid, raw: &[u8]) -> Option<Vec<Prevout>> {
        let spends: Vec<OutPoint> = parse_tx(raw).ok()?.prevouts().collect();
        let parents = self.fetch_mempool_parents(&spends).await;
        let gate = Arc::new(Semaphore::new(PREVOUT_LOOKUP_CONCURRENCY));
        let mut lookups: JoinSet<(usize, Option<Prevout>)> = JoinSet::new();
        let mut resolved: Vec<Option<Prevout>> = vec![None; spends.len()];
        for (index, op) in spends.iter().enumerate() {
            if let Some(prevout) = parents.get(&op.txid).and_then(|tx| output_of(tx, op.vout)) {
                resolved[index] = Some(prevout);
                continue;
            }
            let (txs, gate, op) = (Arc::clone(&self.up.txs), Arc::clone(&gate), *op);
            lookups.spawn(inherit_lane(async move {
                let Ok(_permit) = gate.acquire_owned().await else {
                    return (index, None);
                };
                (index, confirmed_or_pool_prevout(txs.as_ref(), op).await)
            }));
        }
        while let Some(done) = lookups.join_next().await {
            let (index, prevout) = done.ok()?;
            resolved[index] = prevout;
        }
        let all: Option<Vec<Prevout>> = resolved.into_iter().collect();
        if all.is_none() {
            tracing::debug!(%txid, "some prevouts of the mempool tx are unresolved");
        }
        all
    }

    /// Raw transactions of the distinct parents that are in the pool, fetched once each.
    async fn fetch_mempool_parents(&self, spends: &[OutPoint]) -> FxHashMap<Txid, Vec<u8>> {
        let parents: BTreeSet<Txid> = spends
            .iter()
            .map(|op| op.txid)
            .filter(|parent| self.mempool.contains(parent))
            .collect();
        let gate = Arc::new(Semaphore::new(PREVOUT_LOOKUP_CONCURRENCY));
        let mut fetches: JoinSet<Option<(Txid, Vec<u8>)>> = JoinSet::new();
        for parent in parents {
            let (txs, gate) = (Arc::clone(&self.up.txs), Arc::clone(&gate));
            fetches.spawn(inherit_lane(async move {
                let _permit = gate.acquire_owned().await.ok()?;
                txs.tx_raw(&parent, None)
                    .await
                    .ok()
                    .map(|raw| (parent, raw))
            }));
        }
        let mut out = FxHashMap::default();
        while let Some(done) = fetches.join_next().await {
            out.extend(done.ok().flatten());
        }
        out
    }

    async fn load_confirmed_tx(
        self: &Arc<Self>,
        txid: &Txid,
    ) -> Result<Option<TxData>, ExplorerError> {
        self.up
            .index
            .wait_ready(self.cfg.electrs_wait())
            .await
            .map_err(|e| ExplorerError::TooBusy(format!("electrs index: {e}")))?;
        let candidates = self.up.index.txid_heights(txid).await?;
        let tip = self.headers.tip().height;
        for height in candidates.into_iter().map(|h| h.0).filter(|h| *h <= tip) {
            if let Some(data) = self.fetch_confirmed(txid, height).await? {
                self.persist_tx(txid, &data).await;
                return Ok(Some(data));
            }
        }
        Ok(None)
    }

    /// Fetch `txid` assuming it confirmed at `height`; `None` when that candidate is a false positive.
    async fn fetch_confirmed(
        &self,
        txid: &Txid,
        height: u32,
    ) -> Result<Option<TxData>, ExplorerError> {
        let Some(hash) = self.headers.hash_at(height) else {
            return Ok(None);
        };
        let (raw_block, facts) = tokio::join!(
            self.blocks.get(&hash),
            self.up.txs.tx_facts(txid, Some(&hash))
        );
        let facts = match facts {
            Ok(facts) => facts,
            Err(SourceError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let wanted = *txid;
        let raw_block = raw_block?;
        let located = self
            .blocking(move || {
                let block = parse_block(&raw_block).map_err(|e| {
                    tracing::warn!(%hash, %wanted, error = %e, "block failed to parse while looking up a tx");
                    ExplorerError::Upstream(format!("block {hash}: {e}"))
                })?;
                Ok::<_, ExplorerError>(
                    abyss_core::scan::find_tx(&block, &wanted)
                        .map(|(pos, tx)| (pos, tx.as_bytes().to_vec())),
                )
            })
            .await??;
        Ok(located.map(|(tx_pos, raw)| TxData {
            raw,
            prevouts: facts.prevouts,
            confirmation: Some(Confirmation { height, tx_pos }),
            first_seen: None,
        }))
    }

    /// Keep a confirmed transaction for later requests; a failed write is only logged.
    pub(crate) async fn persist_tx(&self, txid: &Txid, data: &TxData) {
        let entry = (*txid, data.to_record());
        if let Err(e) = self.store_call(move |s| s.put_txs(&[entry])).await {
            tracing::warn!(%txid, error = %e, "failed to persist transaction");
        }
    }

    /// Status of a transaction from its confirmation.
    fn status_of(&self, data: &TxData, rbf: bool) -> Result<TxStatus, ExplorerError> {
        let Some(confirmation) = data.confirmation else {
            return Ok(TxStatus::mempool(
                data.first_seen.unwrap_or_else(unix_now),
                rbf,
            ));
        };
        let entry = self.headers.entry(confirmation.height).ok_or_else(|| {
            ExplorerError::NotFound("transaction block is no longer on the best chain".into())
        })?;
        Ok(TxStatus::confirmed(
            confirmation.height,
            entry.hash,
            entry.header.time,
        ))
    }

    /// `Explorer::tx`.
    pub(crate) async fn tx_query(
        self: &Arc<Self>,
        txid: Txid,
    ) -> Result<Fresh<TxDetail>, ExplorerError> {
        let data = self.resolve_tx(&txid).await?;
        let view = data.view()?;
        let (n_outputs, rbf) = (view.output_count(), abyss_core::fee::signals_rbf(&view));
        let unspendable: Vec<bool> = view
            .outputs()
            .map(|o| never_spendable(&txid, o.script_pubkey()))
            .collect();
        let status = self.status_of(&data, rbf)?;
        let spends = self
            .output_spends(&txid, &data, n_outputs, &unspendable)
            .await;
        let mut detail = build_tx_detail(&data, status, &spends)?;
        detail.mined_twice_at = mined_twice_at(&txid);
        if data.confirmation.is_none() {
            let pool = Arc::clone(&self.mempool);
            // The first lookup after a snapshot sorts an index over the whole pool.
            let place = self.blocking(move || place_of(&pool, &txid)).await?;
            detail.mempool = place.map(Box::new);
        }
        let freshness = tx_freshness(
            data.confirmation.map(|c| c.height),
            &spends,
            &unspendable,
            self.headers.tip_height(),
        );
        Ok(Fresh::new(detail, freshness))
    }

    /// `Explorer::tx_raw`.
    pub(crate) async fn tx_raw_query(
        self: &Arc<Self>,
        txid: Txid,
    ) -> Result<Fresh<Arc<[u8]>>, ExplorerError> {
        let data = self.resolve_tx(&txid).await?;
        let freshness = match data.confirmation {
            Some(c) => crate::freshness::settled_at(c.height, self.headers.tip_height()),
            None => Freshness::MaxAge(MEMPOOL_MAX_AGE),
        };
        Ok(Fresh::new(Arc::from(data.raw.as_slice()), freshness))
    }

    /// Spend state of every output; never fails (unknown when no source can answer).
    async fn output_spends(
        self: &Arc<Self>,
        txid: &Txid,
        data: &TxData,
        n: u32,
        unspendable: &[bool],
    ) -> Vec<OutputSpend> {
        let mut spends = match data.confirmation {
            Some(c) => self.confirmed_spends(txid, c, n, unspendable).await,
            None => vec![OutputSpend::UNSPENT; n as usize],
        };
        // A confirmed answer is kept until the next block: too long to name a pool spender.
        let name_spender = data.confirmation.is_none();
        for (vout, spend) in (0u32..).zip(spends.iter_mut()) {
            if spend.state != SpentState::Unspent || unspendable[vout as usize] {
                continue;
            }
            let op = OutPoint { txid: *txid, vout };
            if let Some(input) = self.mempool.spending_input(&op) {
                *spend = OutputSpend {
                    state: SpentState::Spent,
                    height: None,
                    by: name_spender.then_some(input),
                };
            }
        }
        spends
    }

    async fn confirmed_spends(
        self: &Arc<Self>,
        txid: &Txid,
        at: Confirmation,
        n: u32,
        unspendable: &[bool],
    ) -> Vec<OutputSpend> {
        let wanted = *txid;
        let stored = self
            .store_call(move |s| s.outspends_for_tx(&wanted, n))
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(%txid, error = %e, "outspend read failed");
                vec![None; n as usize]
            });
        let all_known = stored
            .iter()
            .zip(unspendable)
            .all(|(s, dead)| s.is_some() || *dead);
        let candidates = if all_known {
            None
        } else {
            self.spend_candidates(txid, n, at.height).await
        };
        (0..n as usize)
            .map(|i| match (stored[i], &candidates) {
                (Some(s), _) => spend_from_store(s),
                (None, _) if unspendable[i] => OutputSpend::UNSPENT,
                (None, Some(c)) => spend_from_candidates(&c[i]),
                (None, None) => OutputSpend::UNKNOWN,
            })
            .collect()
    }

    /// Candidate spend heights per output (above the tx's own height, up to the tip); `None` when electrs cannot answer.
    async fn spend_candidates(
        &self,
        txid: &Txid,
        n: u32,
        min_height: u32,
    ) -> Option<Vec<Vec<u32>>> {
        self.up
            .index
            .wait_ready(self.cfg.electrs_wait())
            .await
            .ok()?;
        let rows = self
            .up
            .index
            .spending_heights_for_tx(txid, n)
            .await
            .map_err(|e| tracing::warn!(%txid, error = %e, "spending lookup failed"))
            .ok()?;
        let tip = self.headers.tip().height;
        Some(
            rows.into_iter()
                .map(|hs| {
                    hs.into_iter()
                        .map(|h| h.0)
                        .filter(|h| (min_height..=tip).contains(h))
                        .collect()
                })
                .collect(),
        )
    }

    /// `Explorer::tx_outspends`.
    pub(crate) async fn outspends_query(
        self: &Arc<Self>,
        txid: Txid,
    ) -> Result<Fresh<Vec<ApiOutspend>>, ExplorerError> {
        let data = self.resolve_tx(&txid).await?;
        let view = data.view()?;
        let n = view.output_count();
        let unspendable: Vec<bool> = view
            .outputs()
            .map(|o| never_spendable(&txid, o.script_pubkey()))
            .collect();
        let tip = self.headers.tip_height();
        let Some(confirmation) = data.confirmation else {
            let out = (0..n)
                .map(|vout| self.mempool_outspend(&OutPoint { txid, vout }))
                .collect();
            return Ok(Fresh::new(out, Freshness::MaxAge(MEMPOOL_MAX_AGE)));
        };
        let mut resolved = timed(
            &self.phases,
            Phase::TxOutspends,
            self.resolve_outspends(&txid, confirmation, n, &unspendable),
        )
        .await?;
        for (out, dead) in resolved.iter_mut().zip(&unspendable) {
            out.unspendable = *dead;
        }
        let spends: Vec<OutputSpend> = resolved.iter().map(outspend_state).collect();
        let freshness = if resolved
            .iter()
            .zip(&unspendable)
            .any(|(o, dead)| o.spent && o.txid.is_none() && !dead)
        {
            Freshness::MaxAge(MEMPOOL_MAX_AGE)
        } else {
            tx_freshness(Some(confirmation.height), &spends, &unspendable, tip)
        };
        Ok(Fresh::new(resolved, freshness))
    }

    fn mempool_outspend(&self, op: &OutPoint) -> ApiOutspend {
        let spender = self.mempool.spender_of(op);
        ApiOutspend {
            spent: spender.is_some(),
            height: None,
            txid: spender,
            vin: None,
            unspendable: false,
        }
    }

    async fn resolve_outspends(
        self: &Arc<Self>,
        txid: &Txid,
        at: Confirmation,
        n: u32,
        unspendable: &[bool],
    ) -> Result<Vec<ApiOutspend>, ExplorerError> {
        let wanted = *txid;
        let stored = self
            .store_call(move |s| s.outspends_for_tx(&wanted, n))
            .await?;
        let need_scan: Vec<bool> = stored
            .iter()
            .zip(unspendable)
            .map(|(s, dead)| s.is_none() && !dead)
            .collect();
        let candidates = if need_scan.iter().any(|b| *b) {
            self.spend_candidates(txid, n, at.height).await
        } else {
            None
        };
        let (found, scanned_ok) = match &candidates {
            Some(c) => self.scan_for_spenders(txid, c, &need_scan).await,
            None => (BTreeMap::new(), BTreeSet::new()),
        };
        let found_spends: Vec<(OutPoint, StoredSpend)> = found
            .iter()
            .map(|(vout, s)| {
                (
                    OutPoint {
                        txid: *txid,
                        vout: *vout,
                    },
                    *s,
                )
            })
            .collect();
        if !found_spends.is_empty() {
            self.store_call(move |s| s.put_outspends(&found_spends))
                .await?;
        }
        Ok((0..n)
            .map(|vout| {
                let i = vout as usize;
                let known = stored[i].or_else(|| found.get(&vout).copied());
                let cands = candidates.as_ref().map(|c| c[i].as_slice());
                let scan = SpenderScan {
                    candidates: cands,
                    scanned: need_scan[i],
                    ok: &scanned_ok,
                };
                outspend_of(known, &scan, || {
                    self.mempool_outspend(&OutPoint { txid: *txid, vout })
                })
            })
            .collect())
    }

    /// Fetch the blocks that may hold spenders and scan them; returns `vout -> spend`.
    async fn scan_for_spenders(
        self: &Arc<Self>,
        txid: &Txid,
        candidates: &[Vec<u32>],
        need: &[bool],
    ) -> (BTreeMap<u32, StoredSpend>, BTreeSet<u32>) {
        let mut by_height: BTreeMap<u32, Vec<OutPoint>> = BTreeMap::new();
        for (vout, heights) in (0u32..).zip(candidates) {
            if !need[vout as usize] {
                continue;
            }
            for height in heights {
                by_height
                    .entry(*height)
                    .or_default()
                    .push(OutPoint { txid: *txid, vout });
            }
        }
        let mut tasks = JoinSet::new();
        for (height, mut wanted) in by_height.into_iter().take(MAX_OUTSPEND_BLOCKS) {
            wanted.sort_unstable();
            let core = Arc::clone(self);
            tasks.spawn(inherit_lane(async move {
                core.scan_one_block(height, wanted)
                    .await
                    .map(|hits| (height, hits))
            }));
        }
        let (mut found, mut ok) = (BTreeMap::new(), BTreeSet::new());
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(Ok((height, hits))) => {
                    ok.insert(height);
                    found.extend(hits.into_iter().map(|(op, s)| (op.vout, s)));
                }
                Ok(Err(e)) => tracing::warn!(%txid, error = %e, "spender block scan failed"),
                Err(e) => tracing::warn!(%txid, error = %e, "spender scan task failed"),
            }
        }
        (found, ok)
    }

    async fn scan_one_block(
        self: &Arc<Self>,
        height: u32,
        wanted: Vec<OutPoint>,
    ) -> Result<Vec<(OutPoint, StoredSpend)>, ExplorerError> {
        let hash = self
            .headers
            .hash_at(height)
            .ok_or_else(|| ExplorerError::NotFound(format!("block {height}")))?;
        let _permit = self
            .fetch_gate
            .acquire()
            .await
            .map_err(|_| ExplorerError::Upstream("engine stopped".into()))?;
        let raw = self.blocks.get(&hash).await?;
        self.blocking(move || {
            let block = parse_block(&raw)
                .map_err(|e| ExplorerError::Upstream(format!("block {hash}: {e}")))?;
            let hits = scan_inputs(&block, wanted.as_slice());
            Ok(hits
                .into_iter()
                .map(|h| {
                    (
                        h.prevout,
                        StoredSpend {
                            spender: h.txid,
                            vin: h.vin,
                            height,
                        },
                    )
                })
                .collect())
        })
        .await?
    }
}

fn spend_from_store(s: StoredSpend) -> OutputSpend {
    OutputSpend {
        state: SpentState::Spent,
        height: Some(s.height),
        by: Some(SpentBy {
            txid: s.spender,
            vin: s.vin,
        }),
    }
}

fn spend_from_candidates(heights: &[u32]) -> OutputSpend {
    match heights {
        [] => OutputSpend::UNSPENT,
        [only] => OutputSpend {
            state: SpentState::Spent,
            height: Some(*only),
            by: None,
        },
        _ => OutputSpend {
            state: SpentState::Spent,
            height: None,
            by: None,
        },
    }
}

fn outspend_state(o: &ApiOutspend) -> OutputSpend {
    if !o.spent {
        return OutputSpend::UNSPENT;
    }
    OutputSpend {
        state: SpentState::Spent,
        height: o.height,
        by: o.txid.zip(o.vin).map(|(txid, vin)| SpentBy { txid, vin }),
    }
}

/// What the block scan learned about one output's candidates.
struct SpenderScan<'a> {
    candidates: Option<&'a [u32]>,
    scanned: bool,
    ok: &'a BTreeSet<u32>,
}

fn outspend_of(
    known: Option<StoredSpend>,
    scan: &SpenderScan<'_>,
    mempool: impl FnOnce() -> ApiOutspend,
) -> ApiOutspend {
    if let Some(s) = known {
        return ApiOutspend {
            spent: true,
            height: Some(s.height),
            txid: Some(s.spender),
            vin: Some(s.vin),
            unspendable: false,
        };
    }
    let Some(candidates) = scan.candidates.filter(|c| scan.scanned && !c.is_empty()) else {
        return mempool();
    };
    if candidates.iter().all(|h| scan.ok.contains(h)) {
        return mempool();
    }
    ApiOutspend {
        spent: true,
        height: (candidates.len() == 1).then(|| candidates[0]),
        txid: None,
        vin: None,
        unspendable: false,
    }
}

fn unix_now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}
