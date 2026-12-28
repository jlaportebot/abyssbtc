//! The node's fee floor, read in the background and never on a request.

use crate::mempool_feed::MempoolHub;
use crate::sources::MempoolSource;
use std::time::Duration;
use tokio::sync::watch;

/// Interval between two reads of the floor.
const FLOOR_POLL: Duration = Duration::from_secs(30);

/// Read the floor now and every [`FLOOR_POLL`] until `stop` changes. A failed read keeps the
/// last known floor.
pub(crate) async fn poll_fee_floor(
    hub: &MempoolHub,
    source: &dyn MempoolSource,
    mut stop: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(FLOOR_POLL);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        match source.fee_floor().await {
            Ok(floor) => hub.set_fee_floor(floor),
            Err(e) => tracing::warn!(error = %e, "failed to read the node's fee floor"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::World;
    use std::sync::Arc;

    /// The floor the views report after the next read.
    async fn floor_after_one_read(hub: &MempoolHub) -> (f64, f64) {
        tokio::time::sleep(FLOOR_POLL).await;
        hub.refresh(1);
        let snapshot = hub.snapshot();
        (snapshot.info.purge_fee_rate, snapshot.fees.minimum)
    }

    #[tokio::test(start_paused = true)]
    async fn the_floor_is_read_from_the_node_and_kept_when_a_read_fails() {
        let world = World::synthetic(1);
        let hub = Arc::new(MempoolHub::new());
        assert_eq!(hub.snapshot().fees.minimum, 0.1, "before the first answer");
        let (_stop, stopped) = watch::channel(false);
        let task = {
            let (world, hub) = (Arc::clone(&world), Arc::clone(&hub));
            tokio::spawn(async move { poll_fee_floor(&hub, world.as_ref(), stopped).await })
        };
        assert_eq!(floor_after_one_read(&hub).await, (0.1, 0.1), "read failed");
        *world.fee_floor.lock() = Some(184);
        assert_eq!(floor_after_one_read(&hub).await, (0.184, 0.184));
        *world.fee_floor.lock() = None;
        assert_eq!(floor_after_one_read(&hub).await, (0.184, 0.184));
        task.abort();
    }
}
