//! The network analytics requests read: computed when a block arrives, off the request path,
//! and swapped in whole.

use crate::core::Core;
use crate::network::{compute, NetworkSnapshot};
use abyss_core::{BlockHash, ChainEvent, ExplorerError, ExplorerResult, Fresh, Freshness};
use arc_swap::ArcSwapOption;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::{self, error::RecvError, error::TryRecvError};

/// How long an answer that is a block behind may be cached: the next one is being computed.
const STALE_MAX_AGE: Duration = Duration::from_secs(1);

/// The latest analytics and the tip they were computed at.
#[derive(Debug, Default)]
pub(crate) struct NetworkView {
    current: ArcSwapOption<Computed>,
    /// Held while computing: concurrent refreshes do the work once.
    gate: tokio::sync::Mutex<()>,
}

/// Analytics of the chain ending in `tip`.
#[derive(Debug)]
struct Computed {
    tip: BlockHash,
    snapshot: Arc<NetworkSnapshot>,
}

impl NetworkView {
    /// The snapshot held, if any.
    pub(crate) fn snapshot(&self) -> Option<Arc<NetworkSnapshot>> {
        self.current
            .load_full()
            .map(|held| Arc::clone(&held.snapshot))
    }
}

impl Core {
    /// The analytics held, without computing. Only before the first computation has finished
    /// (or on a chain that cannot have any) does a caller wait for one.
    pub(crate) async fn network_snapshot(&self) -> ExplorerResult<Arc<NetworkSnapshot>> {
        if self.network.current.load().is_none() {
            self.refresh_network().await?;
        }
        let held =
            self.network.current.load_full().ok_or_else(|| {
                ExplorerError::Upstream("network analytics unavailable".to_owned())
            })?;
        let freshness = if held.tip == self.headers.tip().hash {
            Freshness::UntilNextBlock
        } else {
            Freshness::MaxAge(STALE_MAX_AGE)
        };
        Ok(Fresh::new(Arc::clone(&held.snapshot), freshness))
    }

    /// Bring the analytics up to the current tip, unless they are there already.
    pub(crate) async fn refresh_network(&self) -> Result<(), ExplorerError> {
        let _gate = self.network.gate.lock().await;
        let tip = self.headers.tip().hash;
        if self
            .network
            .current
            .load()
            .as_ref()
            .is_some_and(|held| held.tip == tip)
        {
            return Ok(());
        }
        let facts = self.headers.network_facts().ok_or_else(|| {
            ExplorerError::NotFound(
                "network analytics need the header chain from genesis".to_owned(),
            )
        })?;
        let data = self
            .blocking(move || compute(&facts))
            .await?
            .ok_or_else(|| {
                ExplorerError::Upstream("network analytics: header chain is empty".to_owned())
            })?;
        let snapshot = Arc::new(NetworkSnapshot {
            info: Arc::new(data.info),
            epochs: Arc::new(data.epochs),
            days: Arc::new(data.days),
        });
        self.network
            .current
            .store(Some(Arc::new(Computed { tip, snapshot })));
        Ok(())
    }
}

/// Refresh the analytics at start and after every block or reorg. Events that queued up while
/// computing are taken together, so a burst of blocks costs one computation.
pub(crate) async fn run_network_refresher(
    core: Arc<Core>,
    mut events: broadcast::Receiver<ChainEvent>,
) {
    let mut stop = core.stop_signal();
    let mut due = true;
    loop {
        if due {
            match core.refresh_network().await {
                Ok(()) | Err(ExplorerError::NotFound(_)) => {}
                Err(e) => tracing::warn!(error = %e, "network analytics: refresh failed"),
            }
        }
        let first = tokio::select! {
            _ = stop.changed() => return,
            event = events.recv() => event,
        };
        due = match first {
            Ok(event) => moves_the_tip(&event),
            Err(RecvError::Lagged(_)) => true,
            Err(RecvError::Closed) => return,
        };
        due |= drain(&mut events);
    }
}

fn moves_the_tip(event: &ChainEvent) -> bool {
    matches!(event, ChainEvent::Block { .. } | ChainEvent::Reorg { .. })
}

/// Take every queued event; true when one of them moved the tip.
fn drain(events: &mut broadcast::Receiver<ChainEvent>) -> bool {
    let mut moved = false;
    loop {
        match events.try_recv() {
            Ok(event) => moved |= moves_the_tip(&event),
            Err(TryRecvError::Lagged(_)) => moved = true,
            Err(TryRecvError::Empty | TryRecvError::Closed) => return moved,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::engine_tests::eventually;
    use crate::headers::tests::header;
    use crate::testing::{test_config, Harness, World};
    use abyss_core::explorer::Explorer;
    use abyss_core::{BlockHash, Freshness};
    use bitcoin::block::Header;
    use bitcoin::hashes::Hash;

    const HEADERS: u32 = 3_000;
    /// Ample for background work the harness does after a block.
    const SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

    fn headers() -> Vec<Header> {
        let mut prev = BlockHash::all_zeros();
        (0..HEADERS)
            .map(|n| {
                let next = header(prev, 1_231_006_505 + n * 600, n);
                prev = next.block_hash();
                next
            })
            .collect()
    }

    #[tokio::test]
    async fn an_answer_a_block_behind_expires_with_time_not_with_the_next_block() {
        let chain = headers();
        let h = Harness::with_headers(World::synthetic(1), test_config(), &chain);
        h.chain.network().await.expect("first computation");
        let tip = chain[chain.len() - 1];
        let next = header(tip.block_hash(), tip.time + 600, HEADERS);
        // No event: the refresher does not know yet, so the held analytics stay a block behind.
        h.core().headers.connect(next).expect("connect");
        let behind = Freshness::MaxAge(super::STALE_MAX_AGE);
        let info = h.chain.network().await.expect("network");
        let epochs = h.chain.network_epochs().await.expect("epochs");
        let days = h.chain.network_days().await.expect("days");
        assert_eq!(
            [info.freshness, epochs.freshness, days.freshness],
            [behind; 3]
        );
    }

    /// Upstream requests made so far: raw blocks, block statistics, transactions and outputs.
    fn upstream_calls(world: &World) -> [usize; 4] {
        use std::sync::atomic::Ordering::SeqCst;
        [
            world.block_fetches.lock().values().sum(),
            world.stats_calls.load(SeqCst),
            world.facts_calls.load(SeqCst),
            world.txout_calls.lock().len(),
        ]
    }

    /// What pre-rendering asks of the engine beyond memory: it must cost the node nothing.
    #[tokio::test]
    async fn block_views_of_the_home_page_cost_no_upstream_calls_after_a_block() {
        let world = World::synthetic(30);
        let h = Harness::start(std::sync::Arc::clone(&world), test_config());
        h.chain.blocks(None, 12).await.expect("warm");
        let (_, hash) = world.push_block(Vec::new());
        h.chain.sync_now().await.expect("sync");
        eventually("the follower stored the block", || async {
            h.store.block(&hash).expect("store").is_some()
        })
        .await;
        tokio::time::sleep(SETTLE).await;
        let before = upstream_calls(&world);
        h.chain.blocks(None, 12).await.expect("blocks");
        h.chain.pools(1_008).await.expect("pools");
        tokio::time::sleep(SETTLE).await;
        assert_eq!(upstream_calls(&world), before);
    }
}
