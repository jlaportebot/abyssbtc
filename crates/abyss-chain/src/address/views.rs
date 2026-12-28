//! API answers built from an address' history plus its mempool activity.

use super::interest::Subscription;
use super::job::{scan_state, AddrJob, Phase, Target};
use super::state::{row_of, AddrView};
use super::{parse_target, CachedView};
use crate::core::Core;
use crate::freshness::MEMPOOL_MAX_AGE;
use crate::mempool::Touching;
use crate::txbuild::TxData;
use crate::{in_lane, Lane};
use abyss_core::api::{AddressInfo, AddressStats, AddressTx, AddressTxs, Utxo};
use abyss_core::explorer::AddressWatch;
use abyss_core::script::classify;
use abyss_core::{BlockHash, ExplorerError, Fresh, Freshness, OutPoint, ScriptHash, Txid};
use abyss_store::{AddressEntry, AddressRecord, AddressScan, FundedOutpoint, Store};
use futures_util::stream::{self, StreamExt};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cmp::Reverse;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// Largest history page.
pub const MAX_PAGE: u32 = 100;
/// Mempool transactions of one address that are resolved per request.
const MAX_MEMPOOL_TXS: usize = 100;
/// Reads of a record that reorgs may overtake before the caller is told to come back.
const RECORD_READ_ATTEMPTS: u32 = 3;
/// How many of them are resolved at once: the node's RPC slots.
const MEMPOOL_RESOLVE_CONCURRENCY: usize = 4;

/// What the mempool says about an address.
#[derive(Debug, Default)]
pub(crate) struct MempoolPart {
    pub rows: Vec<AddressTx>,
    pub stats: AddressStats,
    pub utxos: Vec<Utxo>,
    pub spent: FxHashSet<OutPoint>,
}

fn freshness() -> Freshness {
    Freshness::MaxAge(MEMPOOL_MAX_AGE)
}

impl Core {
    /// The history of `target` as far as the sync budget allows.
    pub(crate) async fn address_view(
        self: &Arc<Self>,
        target: &Target,
    ) -> Result<Arc<AddrView>, ExplorerError> {
        self.address_view_within(target, self.cfg.address_budget())
            .await
    }

    /// The history of `target` as far as `budget` allows; the scan goes on after that.
    pub(crate) async fn address_view_within(
        self: &Arc<Self>,
        target: &Target,
        budget: Duration,
    ) -> Result<Arc<AddrView>, ExplorerError> {
        let tip = self.headers.tip();
        let cached = self.addr.views.get(&target.sh);
        if let Some(hit) = cached.filter(|c| c.tip == tip.hash) {
            return Ok(hit.view);
        }
        let sh = target.sh;
        if let Some(record) = self.settled_record(sh, tip.height).await? {
            let view = AddrView::from_record(record);
            return Ok(self.keep_view(sh, tip.hash, view));
        }
        let (job, subscription) = self.start_or_join(target, true);
        job.loaded().await;
        let status = job
            .wait_budget(budget, self.cfg.address_budget_heights)
            .await;
        drop(subscription);
        let view = job.view();
        match status.phase {
            Phase::Failed(e) if view.entries.is_empty() && view.outpoints.is_empty() => Err(e),
            Phase::Done => Ok(self.keep_view(sh, tip.hash, view)),
            _ => Ok(Arc::new(view)),
        }
    }

    /// The stored record of `sh` with the reorg epoch it belongs to (see [`Self::read_unmoved`]).
    pub(crate) async fn current_record(
        &self,
        sh: ScriptHash,
    ) -> Result<(u64, Option<AddressRecord>), ExplorerError> {
        #[cfg(test)]
        self.faults.record_reads.fetch_add(1, Ordering::SeqCst);
        self.read_unmoved(move |s| s.address_all(&sh)).await
    }

    /// The stored record of `sh` if it needs no scan at `tip_height`. The scan state is read
    /// first: the rows of a record that is behind are left for the scan to read.
    pub(crate) async fn settled_record(
        &self,
        sh: ScriptHash,
        tip_height: u32,
    ) -> Result<Option<AddressRecord>, ExplorerError> {
        let settled = move |scan: &AddressScan| scan.complete && scan.as_of_height >= tip_height;
        let (_, scan) = self.read_unmoved(move |s| s.address_scan(&sh)).await?;
        if !scan.as_ref().is_some_and(settled) {
            return Ok(None);
        }
        let (_, record) = self.current_record(sh).await?;
        Ok(record.filter(|r| settled(&r.scan)))
    }

    /// One read of the store that no reorg touched, with its epoch; refused while a reorg's
    /// store rollback is outstanding, when the rows still include replaced blocks.
    ///
    /// The chain gate is not taken, so a long history holds up nobody. This is sound because
    /// `reorg_to` sets `pending_rollback` first, then moves the headers, then raises
    /// `reorg_epoch`, and the pending mark is cleared only after the store is rolled back. A
    /// reader that sees the same epoch before and after its one snapshot, with nothing pending
    /// after it, saw no rollback write: had one begun, the mark would still be set or the epoch
    /// would have moved. Every other reader of the epoch (the scan jobs) takes it from here.
    pub(crate) async fn read_unmoved<T: Send + 'static>(
        &self,
        read: impl Fn(&Store) -> abyss_store::Result<T> + Clone + Send + 'static,
    ) -> Result<(u64, T), ExplorerError> {
        for _ in 0..RECORD_READ_ATTEMPTS {
            let epoch = self.epoch();
            if self.pending_rollback.lock().is_some() {
                break;
            }
            let value = self.store_call(read.clone()).await?;
            #[cfg(test)]
            self.faults.pause_after_record_read().await;
            if self.epoch() == epoch && self.pending_rollback.lock().is_none() {
                return Ok((epoch, value));
            }
        }
        Err(ExplorerError::Upstream("a reorg is being applied".into()))
    }

    /// Cache a finished `view` of `sh` for as long as `tip` is the tip.
    pub(crate) fn keep_view(
        &self,
        sh: ScriptHash,
        tip: BlockHash,
        view: AddrView,
    ) -> Arc<AddrView> {
        let view = Arc::new(view);
        let cached = CachedView {
            tip,
            view: Arc::clone(&view),
        };
        self.addr.views.insert(sh, cached);
        view
    }

    /// The shared job of `target`, started if none is running. With `watch`, the caller's interest
    /// is registered before the jobs lock is released, so the job cannot pause under it.
    ///
    /// A new job reads the stored record itself, after it is registered: a record read by the
    /// caller could be older than what a job that has just ended wrote.
    pub(crate) fn start_or_join(
        self: &Arc<Self>,
        target: &Target,
        watch: bool,
    ) -> (Arc<AddrJob>, Option<Subscription>) {
        let mut jobs = self.addr.jobs.lock();
        if let Some(job) = jobs.get(&target.sh) {
            let job = Arc::clone(job);
            let subscription = watch.then(|| job.subscribe());
            return (job, subscription);
        }
        let job = Arc::new(AddrJob::new(target.clone()));
        let subscription = watch.then(|| job.subscribe());
        jobs.insert(target.sh, Arc::clone(&job));
        drop(jobs);
        self.spawn_address_job(Arc::clone(&job));
        (job, subscription)
    }

    /// Scan the address of `job`, which is in the jobs map, on a task of its own.
    pub(super) fn spawn_address_job(self: &Arc<Self>, running: Arc<AddrJob>) {
        let core = Arc::clone(self);
        tokio::spawn(in_lane(Lane::Background, async move {
            let result = core.run_address_job(&running).await;
            if let Err(e) = &result {
                tracing::warn!(address = %running.target.address, error = %e, "address job ended early");
            }
            core.finish_job(&running, result);
        }));
    }

    /// `Explorer::address`.
    pub(crate) async fn address_query(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Fresh<AddressInfo>, ExplorerError> {
        let target = parse_target(address)?;
        let view = self.address_view(&target).await?;
        let mempool = self.mempool_part(&target, &view).await;
        Ok(Fresh::new(
            address_info(&target, &view, mempool.stats),
            freshness(),
        ))
    }

    /// `Explorer::address_txs`.
    pub(crate) async fn address_txs_query(
        self: &Arc<Self>,
        address: &str,
        before: Option<u32>,
        limit: u32,
    ) -> Result<Fresh<AddressTxs>, ExplorerError> {
        let target = parse_target(address)?;
        let view = self.address_view(&target).await?;
        let (mut txs, next_before) = self.confirmed_page(&view, before, limit.clamp(1, MAX_PAGE));
        if before.is_none() {
            let mut rows = self.mempool_part(&target, &view).await.rows;
            rows.append(&mut txs);
            txs = rows;
        }
        Ok(Fresh::new(
            AddressTxs {
                txs,
                next_before,
                scan: scan_state(&view.scan),
            },
            freshness(),
        ))
    }

    /// Resolve `txids`, a few at a time, keeping their order.
    async fn resolve_side_by_side(
        self: &Arc<Self>,
        txids: impl Iterator<Item = Txid>,
    ) -> Vec<(Txid, Result<Arc<TxData>, ExplorerError>)> {
        stream::iter(txids)
            .map(|txid| {
                let core = Arc::clone(self);
                async move { (txid, core.resolve_tx(&txid).await) }
            })
            .buffered(MEMPOOL_RESOLVE_CONCURRENCY)
            .collect()
            .await
    }

    /// Newest-first rows below `before`; a page never splits one height.
    fn confirmed_page(
        &self,
        view: &AddrView,
        before: Option<u32>,
        limit: u32,
    ) -> (Vec<AddressTx>, Option<u32>) {
        let older: Vec<_> = view
            .entries
            .iter()
            .rev()
            .filter(|e| before.is_none_or(|b| e.height < b))
            .collect();
        let mut take = (limit as usize).min(older.len());
        while take < older.len() && older[take].height == older[take - 1].height {
            take += 1;
        }
        let rows = older[..take]
            .iter()
            .map(|e| row_of(e, self.headers.entry(e.height).map(|h| h.header.time)))
            .collect();
        let next = (take < older.len()).then(|| older[take - 1].height);
        (rows, next)
    }

    /// `Explorer::address_utxos`.
    pub(crate) async fn address_utxos_query(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Fresh<Vec<Utxo>>, ExplorerError> {
        let target = parse_target(address)?;
        let view = self.address_view(&target).await?;
        let mempool = self.mempool_part(&target, &view).await;
        let mut utxos = mempool.utxos;
        let confirmed = view
            .outpoints
            .iter()
            .rev()
            .filter(|o| o.spent.is_none() && !mempool.spent.contains(&o.outpoint));
        utxos.extend(confirmed.map(|o| Utxo {
            txid: o.outpoint.txid,
            vout: o.outpoint.vout,
            value: o.value,
            height: Some(o.height),
        }));
        Ok(Fresh::new(utxos, freshness()))
    }

    /// `Explorer::address_watch`.
    pub(crate) async fn address_watch_query(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<AddressWatch, ExplorerError> {
        let target = parse_target(address)?;
        let view = self.address_view(&target).await?;
        let pooled = self.mempool_part(&target, &view).await;
        let unspent = view.outpoints.iter().filter(|o| o.spent.is_none());
        let mut outpoints: Vec<OutPoint> = unspent.clone().map(|o| o.outpoint).collect();
        let touching = self.mempool_touching(&target.sh, unspent.map(|o| o.outpoint));
        outpoints.extend(pooled.utxos.iter().map(|u| OutPoint {
            txid: u.txid,
            vout: u.vout,
        }));
        Ok(AddressWatch {
            outpoints,
            pool_txids: touching.txids,
        })
    }

    /// The mempool transactions that pay the script or spend one of `unspent`, newest first.
    pub(crate) fn mempool_touching(
        &self,
        sh: &ScriptHash,
        unspent: impl Iterator<Item = OutPoint>,
    ) -> Touching {
        let mut found = self.mempool.touching(sh, unspent);
        found
            .txids
            .sort_by_cached_key(|txid| (Reverse(self.mempool.first_seen(txid)), *txid));
        found
    }

    /// Mempool transactions paying or spending the address. Every one is counted and every
    /// unspent output is checked for a pool spend; the newest [`MAX_MEMPOOL_TXS`] are resolved
    /// for the sums and rows.
    pub(crate) async fn mempool_part(
        self: &Arc<Self>,
        target: &Target,
        view: &AddrView,
    ) -> MempoolPart {
        // Nothing below may cost in proportion to the history while the pool has nothing for
        // the address, which is the usual case.
        let unspent = view.outpoints.iter().filter(|o| o.spent.is_none());
        let Touching { mut txids, spent } =
            self.mempool_touching(&target.sh, unspent.map(|o| o.outpoint));
        drop_confirmed(&mut txids, &view.entries);
        let found = txids.len();
        let mut part = MempoolPart::default();
        part.spent.extend(spent);
        part.stats.complete = Some(true);
        if found == 0 {
            return part;
        }
        let wanted = txids.into_iter().take(MAX_MEMPOOL_TXS);
        let resolved = self.resolve_side_by_side(wanted).await;
        let mut known = spent_values(&resolved, &view.outpoints);
        // What the pool pays the address can be spent by the pool again.
        known.extend(pool_outputs(&resolved, target));
        for (txid, resolved) in resolved {
            match resolved {
                Ok(data) => accumulate(&mut part, target, &txid, &data, &known),
                Err(e) => tracing::debug!(%txid, error = %e, "mempool tx of address unavailable"),
            }
        }
        self.drop_spent_outputs(&mut part);
        part.stats.complete = Some(part.rows.len() == found);
        part.stats.tx_count = u32::try_from(found).unwrap_or(u32::MAX);
        part.stats.balance = i64::try_from(part.stats.funded_sum).unwrap_or(i64::MAX)
            - i64::try_from(part.stats.spent_sum).unwrap_or(i64::MAX);
        part
    }

    /// What the pool spends again of its own payments, also by transactions that were not
    /// resolved: none of it may be listed as unspent.
    fn drop_spent_outputs(&self, part: &mut MempoolPart) {
        part.utxos.retain(|u| {
            let outpoint = OutPoint {
                txid: u.txid,
                vout: u.vout,
            };
            !part.spent.contains(&outpoint) && self.mempool.spender_of(&outpoint).is_none()
        });
    }
}

/// Remove what the history already holds: the pool can still name it around a new block. It
/// names a handful of transactions and a history may hold hundreds of thousands, so the few are
/// looked for in the many.
fn drop_confirmed(txids: &mut Vec<Txid>, entries: &[AddressEntry]) {
    if txids.is_empty() {
        return;
    }
    let pool: FxHashSet<Txid> = txids.iter().copied().collect();
    let held: FxHashSet<Txid> = entries
        .iter()
        .map(|e| e.txid)
        .filter(|txid| pool.contains(txid))
        .collect();
    txids.retain(|txid| !held.contains(txid));
}

/// The values of the history's outputs that the resolved pool transactions spend.
fn spent_values(
    resolved: &[(Txid, Result<Arc<TxData>, ExplorerError>)],
    outpoints: &[FundedOutpoint],
) -> FxHashMap<OutPoint, u64> {
    let inputs: FxHashSet<OutPoint> = resolved
        .iter()
        .filter_map(|(_, data)| data.as_ref().ok()?.view().ok())
        .flat_map(|tx| tx.inputs().map(|i| i.prevout()).collect::<Vec<_>>())
        .collect();
    outpoints
        .iter()
        .filter(|o| inputs.contains(&o.outpoint))
        .map(|o| (o.outpoint, o.value))
        .collect()
}

/// The outputs of the resolved pool transactions that pay `target`, with their values.
fn pool_outputs(
    resolved: &[(Txid, Result<Arc<TxData>, ExplorerError>)],
    target: &Target,
) -> Vec<(OutPoint, u64)> {
    let script = target.script.as_bytes();
    let mut paid = Vec::new();
    for (txid, data) in resolved {
        let Some(tx) = data.as_ref().ok().and_then(|d| d.view().ok()) else {
            continue;
        };
        for (vout, output) in (0u32..).zip(tx.outputs()) {
            if output.script_pubkey() == script {
                paid.push((OutPoint { txid: *txid, vout }, output.value()));
            }
        }
    }
    paid
}

fn accumulate(
    part: &mut MempoolPart,
    target: &Target,
    txid: &Txid,
    data: &crate::txbuild::TxData,
    known: &FxHashMap<OutPoint, u64>,
) {
    let Ok(tx) = data.view() else { return };
    let script = target.script.as_bytes();
    let (mut funded, mut spent) = (0u64, 0u64);
    for (vout, output) in (0u32..).zip(tx.outputs()) {
        if output.script_pubkey() == script {
            funded += output.value();
            part.stats.funded_count += 1;
            part.utxos.push(Utxo {
                txid: *txid,
                vout,
                value: output.value(),
                height: None,
            });
        }
    }
    for (i, input) in tx.inputs().enumerate() {
        let outpoint = input.prevout();
        part.spent.insert(outpoint);
        let from_prevout = data
            .prevouts
            .as_ref()
            .and_then(|p| p.get(i))
            .filter(|p| p.script_pubkey == script)
            .map(|p| p.value);
        if let Some(value) = from_prevout.or_else(|| {
            known
                .get(&outpoint)
                .copied()
                .filter(|_| data.prevouts.is_none())
        }) {
            spent += value;
            part.stats.spent_count += 1;
        }
    }
    part.stats.funded_sum += funded;
    part.stats.spent_sum += spent;
    let delta =
        i64::try_from(funded).unwrap_or(i64::MAX) - i64::try_from(spent).unwrap_or(i64::MAX);
    part.rows.push(AddressTx {
        txid: *txid,
        height: None,
        time: data.first_seen,
        delta,
    });
}

/// The `/api/address/:addr` object.
pub(crate) fn address_info(target: &Target, view: &AddrView, mempool: AddressStats) -> AddressInfo {
    AddressInfo {
        address: target.address.clone(),
        script_type: classify(target.script.as_bytes()),
        scripthash: target.sh.electrum_hex(),
        confirmed: view.stats,
        mempool,
        first_seen_height: view.entries.first().map(|e| e.height),
        last_seen_height: view.entries.last().map(|e| e.height),
        scan: scan_state(&view.scan),
        labels: Vec::new(),
    }
}
