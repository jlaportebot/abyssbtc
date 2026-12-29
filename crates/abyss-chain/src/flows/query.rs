//! `Explorer::address_flows`: wait up to the address budget, answer with what is analysed.

use super::history::{FlowItem, FlowSource};
use super::job::Results;
use super::{assemble, FlowRow, TxFlow};
use crate::address::{parse_target, AddrView, CachedView, Phase, Subscription, Target};
use crate::core::Core;
use crate::freshness::MEMPOOL_MAX_AGE;
use abyss_core::api::{AddressFlows, ScanState};
use abyss_core::{ExplorerError, Fresh, Freshness};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Parts and co-inputs summed without leaving the async thread.
const INLINE_ENTRIES: usize = 2_000;

type Found = Vec<(Option<u32>, Option<Arc<TxFlow>>)>;

fn entries_in(found: &Found) -> usize {
    let flows = found.iter().filter_map(|(_, flow)| flow.as_deref());
    flows.map(|f| f.parts.len() + f.co_inputs.len()).sum()
}

/// Each covered transaction's time and, once analysed, its attribution.
fn found_of(items: &[FlowItem], results: &Results) -> Found {
    let results = results.lock();
    items
        .iter()
        .map(|i| (i.time, results.get(&i.txid).cloned()))
        .collect()
}

impl Core {
    /// `Explorer::address_flows`.
    pub(crate) async fn address_flows_query(
        self: &Arc<Self>,
        address: &str,
        txs: u32,
        top: u32,
    ) -> Result<Fresh<AddressFlows>, ExplorerError> {
        let deadline = Instant::now() + self.cfg.address_budget();
        let target = parse_target(address)?;
        let (source, _scan_interest) = self.flow_source(&target).await?;
        let wanted = if txs == 0 { usize::MAX } else { txs as usize };
        let ticket = self.join_flow_job(&target, source.clone(), wanted);
        // Out of budget is not an error: the answer says how far the analysis got.
        let _ = tokio::time::timeout_at(deadline, ticket.finished()).await;
        let results = Arc::clone(&ticket.job.results);
        self.flows_answer(&target, &source, &results, (wanted, top as usize))
            .await
    }

    /// The address history: already complete at the tip, or the (started or joined) scan, held
    /// alive for as long as the returned subscription lives.
    async fn flow_source(
        self: &Arc<Self>,
        target: &Target,
    ) -> Result<(FlowSource, Option<Subscription>), ExplorerError> {
        let tip = self.headers.tip();
        let cached = self
            .addr
            .views
            .get(&target.sh)
            .filter(|c| c.tip == tip.hash);
        if let Some(hit) = cached {
            return Ok((FlowSource::Settled(hit.view), None));
        }
        let running = self.addr.jobs.lock().contains_key(&target.sh);
        let sh = target.sh;
        let settled = if running {
            None
        } else {
            self.settled_record(sh, tip.height).await?
        };
        if let Some(record) = settled {
            let view = Arc::new(AddrView::from_record(record));
            let cached = CachedView {
                tip: tip.hash,
                view: Arc::clone(&view),
            };
            self.addr.views.insert(sh, cached);
            return Ok((FlowSource::Settled(view), None));
        }
        let (job, subscription) = self.start_or_join(target, true);
        job.loaded().await;
        Ok((FlowSource::Scanning(job), subscription))
    }

    async fn flows_answer(
        &self,
        target: &Target,
        source: &FlowSource,
        results: &Results,
        (txs, top): (usize, usize),
    ) -> Result<Fresh<AddressFlows>, ExplorerError> {
        let history = self.flow_history(target, source, txs);
        if let FlowSource::Scanning(job) = source {
            if let (Phase::Failed(e), true) = (job.current().phase, history.items.is_empty()) {
                return Err(e);
            }
        }
        let found = found_of(&history.items, results);
        let scan = ScanState {
            complete: history.scan.complete,
            scanned_heights: history.scan.scanned_heights,
            total_heights: history.scan.total_heights,
            as_of_height: history.scan.as_of_height,
        };
        let flows = self
            .assemble_off_thread(target.address.clone(), found, scan, top)
            .await?;
        // The lifetime of `/api/address`, so a new unconfirmed payment shows on both together.
        let max_age = if flows.complete {
            MEMPOOL_MAX_AGE
        } else {
            Duration::ZERO
        };
        Ok(Fresh::new(flows, Freshness::MaxAge(max_age)))
    }

    /// [`assemble`], on the blocking pool when there is enough to sum to stall other requests.
    async fn assemble_off_thread(
        &self,
        address: String,
        found: Found,
        scan: ScanState,
        top: usize,
    ) -> Result<AddressFlows, ExplorerError> {
        let entries = entries_in(&found);
        let sum = move || {
            let rows: Vec<FlowRow<'_>> = found
                .iter()
                .map(|(time, flow)| FlowRow {
                    time: *time,
                    flow: flow.as_deref(),
                })
                .collect();
            assemble(&address, &rows, scan, top)
        };
        if entries <= INLINE_ENTRIES {
            return Ok(sum());
        }
        self.blocking(sum).await
    }
}
