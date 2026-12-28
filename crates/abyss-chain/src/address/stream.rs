//! `address_stream`: progressive results of an address scan over a bounded channel.

use super::job::{scan_state, AddrJob, JobEvent, Phase, Target};
use super::state::{row_of, AddrView};
use super::views::address_info;
use crate::core::Core;
use crate::{in_lane, Lane};
use abyss_core::api::{AddressInfo, AddressTx};
use abyss_core::explorer::AddressStreamEvent;
use abyss_core::{ExplorerError, Txid};
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

/// Events buffered per stream before the producer waits for the consumer.
const STREAM_CAPACITY: usize = 32;
/// Rows per `Txs` event.
const ROWS_PER_EVENT: usize = 500;
/// Rows found during a scan wait this long for their `summary`, so that a batch comes as one.
const PAIR_DELAY: Duration = Duration::from_secs(1);
/// The least time between two summaries of a running scan.
const PAIR_GAP: Duration = Duration::from_secs(2);
/// The most time a costly pair adds before the next summary, inside the client's 10 s hold.
const PAIR_MAX_GAP: Duration = Duration::from_secs(8);
/// A pair that was costly to build (a long history is copied) is followed by a pause this many
/// times as long, so that pairs take a small share of the time.
const PAIR_COST_FACTOR: u32 = 20;

/// Start streaming `target` and return the receiving end.
pub(crate) fn spawn_address_stream(
    core: &Arc<Core>,
    target: Target,
) -> mpsc::Receiver<AddressStreamEvent> {
    let (tx, rx) = mpsc::channel(STREAM_CAPACITY);
    let core = Arc::clone(core);
    tokio::spawn(in_lane(Lane::Background, async move {
        let mut feed = Feed {
            tx,
            sent: SentRows::default(),
            pacer: Pacer::default(),
        };
        if let Err(e) = stream_scan(&core, &target, &mut feed).await {
            tracing::debug!(address = %target.address, error = %e, "address stream ended");
        }
    }));
    rx
}

/// Rows already delivered, so a resync after lag does not repeat them.
#[derive(Default)]
struct SentRows(FxHashMap<Txid, i64>);

impl SentRows {
    fn fresh(&mut self, rows: Vec<AddressTx>) -> Vec<AddressTx> {
        rows.into_iter()
            .filter(|r| self.0.insert(r.txid, r.delta) != Some(r.delta))
            .collect()
    }
}

/// When the next `summary` of a running scan is due: only after rows no summary has counted.
struct Pacer {
    due: Option<Instant>,
    last: Option<Instant>,
    gap: Duration,
}

impl Default for Pacer {
    fn default() -> Self {
        Self {
            due: None,
            last: None,
            gap: PAIR_GAP,
        }
    }
}

impl Pacer {
    /// New rows were sent.
    fn found(&mut self) {
        let soon = Instant::now() + PAIR_DELAY;
        let allowed = self.last.map_or(soon, |last| soon.max(last + self.gap));
        self.due.get_or_insert(allowed);
    }

    /// A summary that took `cost` to build was sent.
    fn paired(&mut self, cost: Duration) {
        self.last = Some(Instant::now());
        self.gap = cost
            .saturating_mul(PAIR_COST_FACTOR)
            .clamp(PAIR_GAP, PAIR_MAX_GAP);
        self.due = None;
    }
}

/// The consuming end of one stream and what it has been told.
struct Feed {
    tx: mpsc::Sender<AddressStreamEvent>,
    sent: SentRows,
    pacer: Pacer,
}

impl Feed {
    async fn emit(&self, event: AddressStreamEvent) -> Result<(), ExplorerError> {
        self.tx
            .send(event)
            .await
            .map_err(|_| ExplorerError::Upstream("stream consumer went away".into()))
    }

    async fn deliver(&mut self, rows: Vec<AddressTx>) -> Result<(), ExplorerError> {
        let fresh = self.sent.fresh(rows);
        if !fresh.is_empty() {
            self.pacer.found();
        }
        for chunk in fresh.chunks(ROWS_PER_EVENT) {
            self.emit(AddressStreamEvent::Txs(chunk.to_vec())).await?;
        }
        Ok(())
    }

    async fn pass_on(&mut self, event: JobEvent) -> Result<(), ExplorerError> {
        match event {
            JobEvent::Rows(rows) => self.deliver(rows).await,
            JobEvent::Progress(scan) => self.emit(AddressStreamEvent::Progress(scan)).await,
        }
    }

    /// Pass on everything already waiting.
    async fn drain(
        &mut self,
        events: &mut broadcast::Receiver<JobEvent>,
    ) -> Result<(), ExplorerError> {
        loop {
            match events.try_recv() {
                Ok(event) => self.pass_on(event).await?,
                // What was missed is in the view that is read next.
                Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => return Ok(()),
            }
        }
    }
}

async fn stream_scan(
    core: &Arc<Core>,
    target: &Target,
    feed: &mut Feed,
) -> Result<(), ExplorerError> {
    let tip = core.headers.tip();
    if let Some(record) = core.settled_record(target.sh, tip.height).await? {
        let view = Arc::new(AddrView::from_record(record));
        return finish(core, target, &view, feed).await;
    }
    let (job, _subscription) = core.start_or_join(target, true);
    job.loaded().await;
    let mut events = job.events.subscribe();
    send_snapshot(core, &job, feed).await?;
    follow(core, target, &job, &mut events, feed).await?;
    feed.drain(&mut events).await?;
    let view = Arc::new(job.view());
    finish(core, target, &view, feed).await
}

/// Pass on what a running job says, with a `summary` now and then, until it ends.
async fn follow(
    core: &Arc<Core>,
    target: &Target,
    job: &Arc<AddrJob>,
    events: &mut broadcast::Receiver<JobEvent>,
    feed: &mut Feed,
) -> Result<(), ExplorerError> {
    let mut status = job.status.subscribe();
    loop {
        if !matches!(status.borrow_and_update().phase, Phase::Running) {
            return Ok(());
        }
        let due = feed.pacer.due;
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => feed.pass_on(event).await?,
                Err(broadcast::error::RecvError::Lagged(_)) => send_snapshot(core, job, feed).await?,
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            },
            () = pair_due(due) => send_pair(core, target, job, events, feed).await?,
            changed = status.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
        }
    }
}

async fn pair_due(due: Option<Instant>) {
    match due {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The rows of the job's view and the `summary` that counts exactly them.
async fn send_pair(
    core: &Arc<Core>,
    target: &Target,
    job: &Arc<AddrJob>,
    events: &mut broadcast::Receiver<JobEvent>,
    feed: &mut Feed,
) -> Result<(), ExplorerError> {
    // What waits is older than the view: sent afterwards it would undo newer rows.
    feed.drain(events).await?;
    let started = std::time::Instant::now();
    let pair = read_pair(core, target, job).await;
    let cost = started.elapsed();
    feed.deliver(pair.rows).await?;
    feed.deliver(pair.pool_rows).await?;
    feed.emit(AddressStreamEvent::Summary(pair.info)).await?;
    feed.pacer.paired(cost);
    Ok(())
}

/// One view of a job, ready to send.
struct Pair {
    rows: Vec<AddressTx>,
    pool_rows: Vec<AddressTx>,
    info: AddressInfo,
}

async fn read_pair(core: &Arc<Core>, target: &Target, job: &AddrJob) -> Pair {
    let view = job.view();
    let rows = view_rows(core, &view);
    let mempool = core.mempool_part(target, &view).await;
    Pair {
        rows,
        pool_rows: mempool.rows,
        info: address_info(target, &view, mempool.stats),
    }
}

async fn send_snapshot(
    core: &Arc<Core>,
    job: &Arc<AddrJob>,
    feed: &mut Feed,
) -> Result<(), ExplorerError> {
    let view = job.view();
    feed.emit(AddressStreamEvent::Progress(scan_state(&view.scan)))
        .await?;
    feed.deliver(view_rows(core, &view)).await
}

fn view_rows(core: &Core, view: &AddrView) -> Vec<AddressTx> {
    view.entries
        .iter()
        .rev()
        .map(|e| row_of(e, core.headers.entry(e.height).map(|h| h.header.time)))
        .collect()
}

async fn finish(
    core: &Arc<Core>,
    target: &Target,
    view: &Arc<AddrView>,
    feed: &mut Feed,
) -> Result<(), ExplorerError> {
    feed.emit(AddressStreamEvent::Progress(scan_state(&view.scan)))
        .await?;
    feed.deliver(view_rows(core, view)).await?;
    let mempool = core.mempool_part(target, view).await;
    feed.deliver(mempool.rows).await?;
    let info = address_info(target, view, mempool.stats);
    feed.emit(AddressStreamEvent::Summary(info)).await?;
    feed.emit(AddressStreamEvent::Done).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::parse_target;
    use crate::testing::{pay, script, test_config, Harness, World};
    use abyss_core::explorer::Explorer;
    use abyss_core::script::address_of;
    use abyss_core::OutPoint;
    use bitcoin::hashes::Hash;

    #[tokio::test(start_paused = true)]
    async fn a_costly_pair_is_still_followed_by_the_next_within_eight_seconds() {
        for cost in [Duration::from_secs(1), Duration::from_secs(2)] {
            let mut pacer = Pacer::default();
            pacer.paired(cost);
            pacer.found();
            let wait = pacer.due.expect("due") - Instant::now();
            assert_eq!(wait, PAIR_MAX_GAP, "cost={cost:?} wait={wait:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn pair_gap_scales_between_min_and_max() {
        let mut pacer = Pacer::default();
        pacer.paired(Duration::from_millis(10));
        assert_eq!(pacer.gap, PAIR_GAP);
        pacer.paired(Duration::from_millis(250));
        assert_eq!(pacer.gap, Duration::from_secs(5));
        pacer.paired(Duration::from_secs(1));
        assert_eq!(pacer.gap, PAIR_MAX_GAP);
    }

    /// `cargo test -p abyss-chain -j 2 -- --ignored --nocapture what_a_pair_costs`.
    #[tokio::test]
    #[ignore = "timing: an address with 20 000 transactions"]
    async fn what_a_pair_costs() {
        for (blocks, per_block) in [(501u32, 1u32), (200, 100)] {
            let world = World::synthetic(3);
            for b in 0..blocks {
                let txs = (0..per_block).map(|n| {
                    let mut txid = [0x44; 32];
                    txid[..4].copy_from_slice(&(b * per_block + n).to_le_bytes());
                    let coin = OutPoint {
                        txid: Txid::from_byte_array(txid),
                        vout: 0,
                    };
                    pay(&[coin], &[(&script(7), 1_000)])
                });
                world.push_block(txs.collect());
            }
            let h = Harness::start(world, test_config());
            let address = address_of(script(7).as_bytes()).expect("address");
            while !h
                .chain
                .address(&address)
                .await
                .expect("scan")
                .value
                .scan
                .complete
            {
                tokio::time::sleep(PAIR_DELAY).await;
            }
            let target = parse_target(&address).expect("target");
            let job = AddrJob::new(target.clone());
            job.resume(h.store.address_all(&target.sh).expect("read"));
            let started = std::time::Instant::now();
            let pair = read_pair(h.core(), &target, &job).await;
            println!(
                "{} rows: a pair took {:?}",
                pair.rows.len(),
                started.elapsed()
            );
        }
    }
}
