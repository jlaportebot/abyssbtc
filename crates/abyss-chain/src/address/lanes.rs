//! Who may scan now. A scan opens (plans and reads its newest heights) in the urgent lane; a
//! long one then takes turns, one batch at a time, in the bulk lane.

use crate::Lane;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::{oneshot, OwnedSemaphorePermit};

/// Openings that run at once.
const MAX_OPENINGS: usize = 8;
/// How many of them may belong to long scans; the rest stay free for short ones.
const MAX_LONG_OPENINGS: usize = 6;
/// A scan with at most this many heights to read stays urgent throughout.
pub(crate) const SHORT_SCAN_HEIGHTS: usize = 32;
/// Newest heights a long scan reads in the urgent lane.
pub(crate) const OPENING_HEIGHTS: u32 = 8;

/// The priority of one block fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanClass {
    /// A short scan somebody is waiting for.
    Short,
    /// The newest heights of a long scan.
    Opening,
    /// The rest of a long scan.
    Bulk,
}

impl ScanClass {
    /// The upstream lane: a reader waits for everything but bulk.
    pub(crate) fn rpc_lane(self) -> Lane {
        match self {
            Self::Short | Self::Opening => Lane::Interactive,
            Self::Bulk => Lane::Background,
        }
    }
}

/// Admits openings: short scans before long ones, and among equals the newest request first,
/// because that is the page the reader is looking at.
#[derive(Default)]
pub(crate) struct Openings {
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    running: usize,
    long_running: usize,
    short: Vec<oneshot::Sender<Opening>>,
    long: Vec<oneshot::Sender<Opening>>,
}

impl Queue {
    /// The waiter to admit now, if there is room for one.
    fn next(&mut self) -> Option<(oneshot::Sender<Opening>, ScanClass)> {
        if self.running >= MAX_OPENINGS {
            return None;
        }
        if let Some(waiter) = self.short.pop() {
            self.running += 1;
            return Some((waiter, ScanClass::Short));
        }
        if self.long_running >= MAX_LONG_OPENINGS {
            return None;
        }
        let waiter = self.long.pop()?;
        self.running += 1;
        self.long_running += 1;
        Some((waiter, ScanClass::Opening))
    }

    fn leave(&mut self, class: ScanClass) {
        self.running -= 1;
        self.long_running -= usize::from(class == ScanClass::Opening);
    }
}

/// One admitted opening; dropping it admits the next.
pub(crate) struct Opening {
    pub(crate) class: ScanClass,
    /// `None` once the place has been given back without a successor being admitted here.
    openings: Option<Arc<Openings>>,
}

impl Drop for Opening {
    fn drop(&mut self) {
        if let Some(openings) = self.openings.take() {
            openings.queue.lock().leave(self.class);
            openings.admit();
        }
    }
}

impl Openings {
    /// Wait for a place; `heights` is what the scan has to read. `None` only if the queue is gone.
    pub(crate) async fn enter(self: &Arc<Self>, heights: usize) -> Option<Opening> {
        let (waiter, admitted) = oneshot::channel();
        {
            let mut queue = self.queue.lock();
            if heights <= SHORT_SCAN_HEIGHTS {
                queue.short.push(waiter);
            } else {
                queue.long.push(waiter);
            }
        }
        self.admit();
        admitted.await.ok()
    }

    fn admit(self: &Arc<Self>) {
        loop {
            let Some((waiter, class)) = self.queue.lock().next() else {
                return;
            };
            let opening = Opening {
                class,
                openings: Some(Arc::clone(self)),
            };
            // A waiter that stopped waiting hands its place to the next one.
            if let Err(mut unused) = waiter.send(opening) {
                unused.openings = None;
                self.queue.lock().leave(class);
            }
        }
    }
}

/// The long scans that are past their opening and share the slots and the rate.
#[derive(Default)]
pub(crate) struct BulkScans(AtomicUsize);

/// Membership of [`BulkScans`], for as long as one job run lasts.
pub(crate) struct BulkMember(Arc<BulkScans>);

impl Drop for BulkMember {
    fn drop(&mut self) {
        self.0 .0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl BulkScans {
    pub(crate) fn join(self: &Arc<Self>) -> BulkMember {
        self.0.fetch_add(1, Ordering::AcqRel);
        BulkMember(Arc::clone(self))
    }

    /// True when a member shares the lane with another scan.
    pub(crate) fn contended(&self) -> bool {
        self.0.load(Ordering::Acquire) > 1
    }
}

/// The permits of one bulk batch, given back when it ends.
pub(crate) struct BulkTurn {
    pub(crate) _heavy: Option<OwnedSemaphorePermit>,
    pub(crate) _slot: OwnedSemaphorePermit,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_newest_waiting_opening_goes_first_and_short_before_long() {
        let openings = Arc::new(Openings::default());
        let mut held = Vec::new();
        for _ in 0..MAX_OPENINGS {
            held.push(openings.enter(1).await.expect("place"));
        }
        let (order, mut admitted) = tokio::sync::mpsc::unbounded_channel();
        for (name, heights) in [("old", 1), ("long", 100), ("new", 1)] {
            let (openings, order) = (Arc::clone(&openings), order.clone());
            tokio::spawn(async move {
                let place = openings.enter(heights).await;
                order.send(name).expect("receiver");
                drop(place);
            });
            tokio::task::yield_now().await;
        }
        held.pop();
        let got = [
            admitted.recv().await,
            admitted.recv().await,
            admitted.recv().await,
        ];
        assert_eq!(got, [Some("new"), Some("old"), Some("long")]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_abandoned_wait_does_not_lose_a_place() {
        let openings = Arc::new(Openings::default());
        let mut held = Vec::new();
        for _ in 0..MAX_OPENINGS {
            held.push(openings.enter(1).await.expect("place"));
        }
        let gave_up = tokio::time::timeout(std::time::Duration::from_secs(1), openings.enter(1));
        assert!(gave_up.await.is_err());
        held.pop();
        assert!(openings.enter(1).await.is_some());
    }
}
