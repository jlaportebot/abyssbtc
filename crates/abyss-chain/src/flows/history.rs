//! Which transactions a flow answer covers: the mempool's, then the newest confirmed ones.

use crate::address::{AddrJob, AddrView, JobStatus, Phase, Target};
use crate::core::Core;
use abyss_core::{OutPoint, Txid};
use abyss_store::{AddressEntry, AddressScan};
use rustc_hash::FxHashSet;
use std::sync::Arc;
use tokio::sync::watch;

/// Where a confirmed transaction sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Position {
    pub height: u32,
    pub tx_pos: u32,
}

/// One covered transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FlowItem {
    pub txid: Txid,
    /// `None` while in the mempool.
    pub at: Option<Position>,
    pub time: Option<u32>,
}

/// The covered transactions, newest first, and how complete the history behind them is.
pub(crate) struct History {
    pub items: Vec<FlowItem>,
    pub scan: AddressScan,
}

/// The address history, finished or still being scanned.
#[derive(Clone)]
pub(crate) enum FlowSource {
    Settled(Arc<AddrView>),
    Scanning(Arc<AddrJob>),
}

/// The part of a history a flow answer needs.
struct Newest {
    entries: Vec<AddressEntry>,
    unspent: Vec<OutPoint>,
    scan: AddressScan,
}

fn newest_of<'a>(
    entries: impl DoubleEndedIterator<Item = &'a AddressEntry>,
    n: usize,
) -> Vec<AddressEntry> {
    entries.rev().take(n).copied().collect()
}

impl FlowSource {
    /// Progress of the address scan, if one is still running. Subscribe before reading the
    /// history, so that nothing published afterwards is missed.
    pub(crate) fn running_scan(&self) -> Option<watch::Receiver<JobStatus>> {
        let Self::Scanning(job) = self else {
            return None;
        };
        let mut status = job.status.subscribe();
        let running = matches!(status.borrow_and_update().phase, Phase::Running);
        running.then_some(status)
    }

    fn newest(&self, n: usize) -> Newest {
        match self {
            Self::Settled(view) => Newest {
                entries: newest_of(view.entries.iter(), n),
                unspent: view
                    .outpoints
                    .iter()
                    .filter(|o| o.spent.is_none())
                    .map(|o| o.outpoint)
                    .collect(),
                scan: view.scan,
            },
            Self::Scanning(job) => {
                let shared = job.shared.lock();
                Newest {
                    entries: newest_of(shared.state.entries(), n),
                    unspent: shared.state.unspent(),
                    scan: shared.scan,
                }
            }
        }
    }
}

impl Core {
    /// The newest `n` transactions of `target`: unconfirmed ones first, each txid once.
    pub(crate) fn flow_history(&self, target: &Target, source: &FlowSource, n: usize) -> History {
        let newest = source.newest(n);
        let mut seen: FxHashSet<Txid> = newest.entries.iter().map(|e| e.txid).collect();
        let pool = self
            .mempool_touching(&target.sh, newest.unspent.into_iter())
            .txids;
        let mut items: Vec<FlowItem> = pool
            .into_iter()
            .filter(|txid| !seen.contains(txid))
            .map(|txid| FlowItem {
                txid,
                at: None,
                time: self.mempool.first_seen(&txid),
            })
            .collect();
        seen.clear();
        let confirmed = newest.entries.into_iter().filter(|e| seen.insert(e.txid));
        items.extend(confirmed.map(|e| FlowItem {
            txid: e.txid,
            at: Some(Position {
                height: e.height,
                tx_pos: e.tx_pos,
            }),
            time: self.headers.entry(e.height).map(|h| h.header.time),
        }));
        items.truncate(n);
        History {
            items,
            scan: newest.scan,
        }
    }
}
