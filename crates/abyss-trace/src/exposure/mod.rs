//! Exposure: where an address's money came from and went to, attributed to labels.
//!
//! The walk follows `docs/API.md` "Exposure": starting at the address's own transactions (hop 1),
//! each transaction's attributed sats are split in proportion to value over its inputs (incoming)
//! or its outputs and fee (outgoing), so every sat ends in exactly one label or `other` part.

mod fetch;
mod tally;
mod walk;

use crate::source::TraceSource;
use abyss_core::api::{
    Exposure, ExposureDirection, ExposureSide, Label, TxDetail, EXPOSURE_TIME_BUDGET_SECS,
    MAX_EXPOSURE_NODES,
};
use abyss_core::{ExplorerError, Txid};
use fetch::{Fetcher, Limits};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use walk::{Walk, Way};

/// Source calls a production analysis keeps in flight.
const DEFAULT_CONCURRENCY: usize = 4;

/// Longer time budgets are cut to this, so that the deadline is always a valid instant.
const LONGEST_BUDGET: Duration = Duration::from_secs(24 * 60 * 60);

/// With both directions asked for, incoming gets one part in this many of the nodes and the time the
/// roots left.
const DIRECTIONS: u32 = 2;

/// Where the walk gets its labels from.
pub trait ExposureLabels: Send + Sync + 'static {
    /// The label to credit for `address` (its first in `sort_labels` order), if any.
    fn label(&self, address: &str) -> Option<Label>;
}

impl<F> ExposureLabels for F
where
    F: Fn(&str) -> Option<Label> + Send + Sync + 'static,
{
    fn label(&self, address: &str) -> Option<Label> {
        self(address)
    }
}

/// One exposure analysis to run.
#[derive(Debug, Clone)]
pub struct ExposureRequest {
    /// The analysed address.
    pub address: String,
    /// Which side or sides to walk.
    pub direction: ExposureDirection,
    /// Most transactions walked on one path, the address's own included.
    pub depth: u8,
    /// The address's newest confirmed txids, newest first.
    pub roots: Vec<Txid>,
    /// `roots` are all of the address's confirmed transactions (copied to both sides' `all_txs`).
    pub all_txs: bool,
    /// Tip height, copied to `Exposure::height`.
    pub height: u32,
    /// Most distinct transactions to fetch; the roots are fetched regardless.
    pub max_nodes: u32,
    /// Wall-clock time after which nothing further is fetched or followed and no source call is
    /// waited for. With both directions, incoming stops after half of what is left once the starting
    /// transactions are fetched.
    pub time_budget: Duration,
    /// Source calls in flight at once.
    pub concurrency: usize,
}

impl ExposureRequest {
    /// Production limits: [`MAX_EXPOSURE_NODES`], [`EXPOSURE_TIME_BUDGET_SECS`], 4 source calls in
    /// flight.
    #[must_use]
    pub fn new(
        address: String,
        direction: ExposureDirection,
        depth: u8,
        roots: Vec<Txid>,
        all_txs: bool,
        height: u32,
    ) -> Self {
        Self {
            address,
            direction,
            depth,
            roots,
            all_txs,
            height,
            max_nodes: MAX_EXPOSURE_NODES,
            time_budget: Duration::from_secs(EXPOSURE_TIME_BUDGET_SECS),
            concurrency: DEFAULT_CONCURRENCY,
        }
    }
}

/// Walk the graph around `req.address` and attribute its funds to labels.
///
/// # Errors
/// Only when a root transaction cannot be fetched, or not within the time budget (the message names
/// the txid); every other failure is counted in `other.errors`.
pub async fn analyze_exposure<S: TraceSource, L: ExposureLabels>(
    source: Arc<S>,
    labels: Arc<L>,
    req: ExposureRequest,
) -> Result<Exposure, ExplorerError> {
    let start = Instant::now();
    let budget = req.time_budget.min(LONGEST_BUDGET);
    let limits = Limits {
        max_nodes: req.max_nodes,
        deadline: start + budget,
        concurrency: req.concurrency.max(1),
    };
    let mut fetcher = Fetcher::new(source, limits);
    let roots = fetch_roots(&mut fetcher, &req.roots).await?;
    let mut walk = Walk::new(fetcher, labels, &req.address, req.depth);
    let first = match req.direction {
        ExposureDirection::Both => first_share(limits, &walk),
        _ => limits,
    };
    walk.fetcher.limit(first);
    let incoming = side(&mut walk, Way::In, &roots, &req).await;
    walk.fetcher.limit(limits);
    let outgoing = side(&mut walk, Way::Out, &roots, &req).await;
    Ok(Exposure {
        height: req.height,
        depth: req.depth,
        txs: u32::try_from(roots.len()).unwrap_or(u32::MAX),
        incoming,
        outgoing,
        nodes: walk.fetcher.nodes(),
        complete: !walk.cut,
        elapsed_ms: u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX),
        address: req.address,
    })
}

/// The limits of incoming when outgoing follows it: half of the nodes and of the time the roots left.
fn first_share<S: TraceSource, L: ExposureLabels>(full: Limits, walk: &Walk<S, L>) -> Limits {
    let used = walk.fetcher.nodes();
    let now = Instant::now();
    let halfway = now + full.deadline.saturating_duration_since(now) / DIRECTIONS;
    Limits {
        max_nodes: used + full.max_nodes.saturating_sub(used) / DIRECTIONS,
        deadline: halfway,
        ..full
    }
}

/// The distinct root transactions, fetched whatever the node cap says.
async fn fetch_roots<S: TraceSource>(
    fetcher: &mut Fetcher<S>,
    txids: &[Txid],
) -> Result<Vec<Arc<TxDetail>>, ExplorerError> {
    let mut seen = HashSet::new();
    let distinct: Vec<Txid> = txids.iter().copied().filter(|t| seen.insert(*t)).collect();
    fetcher.fetch_roots(&distinct).await
}

/// One direction's result, or `None` when the request does not ask for it.
async fn side<S: TraceSource, L: ExposureLabels>(
    walk: &mut Walk<S, L>,
    way: Way,
    roots: &[Arc<TxDetail>],
    req: &ExposureRequest,
) -> Option<ExposureSide> {
    let unwanted = match way {
        Way::In => ExposureDirection::Outgoing,
        Way::Out => ExposureDirection::Incoming,
    };
    if req.direction == unwanted {
        return None;
    }
    let masses = root_masses(way, roots, &req.address);
    let total = masses.values().sum();
    let txs = u32::try_from(masses.len()).unwrap_or(u32::MAX);
    let layer = masses
        .into_iter()
        .map(|(t, sats)| (t, sats as f64))
        .collect();
    let tally = walk.run(way, layer).await;
    Some(ExposureSide {
        total,
        txs,
        all_txs: req.all_txs,
        ..tally.finish(walk.book.labels())
    })
}

/// Sats each root paid `address` (incoming) or spent from it (outgoing); zero entries are left out.
fn root_masses(way: Way, roots: &[Arc<TxDetail>], address: &str) -> BTreeMap<Txid, u64> {
    let own = |a: &Option<String>| a.as_deref() == Some(address);
    roots
        .iter()
        .filter_map(|tx| {
            let sats: u64 = match way {
                Way::In => tx
                    .outputs
                    .iter()
                    .filter(|o| own(&o.address))
                    .map(|o| o.value)
                    .sum(),
                Way::Out => tx
                    .inputs
                    .iter()
                    .filter(|i| own(&i.address))
                    .filter_map(|i| i.value)
                    .sum(),
            };
            (sats > 0).then_some((tx.txid, sats))
        })
        .collect()
}
