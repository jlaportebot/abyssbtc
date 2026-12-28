//! The reconcile pass after a burst: how it reads what the pool lacks and when it runs again.

use crate::sources::MempoolSource;
use crate::testing::{pay, script, test_config, Harness, ScriptedMempool, World};
use abyss_core::explorer::Explorer;
use abyss_core::{OutPoint, Txid};
use bitcoin::hashes::Hash;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// Within this long a pass that left much missing is followed by the next.
const NEXT_PASS: Duration = Duration::from_secs(10);
const BURST: u32 = 3_000;

struct Rig {
    h: Harness,
    source: Arc<ScriptedMempool>,
    world: Arc<World>,
    _events: mpsc::Sender<abyss_net::P2pEvent>,
}

/// An engine that has loaded an empty pool.
async fn rig() -> Rig {
    let world = World::synthetic(12);
    let source = ScriptedMempool::new(world.clone(), Duration::ZERO, &[]);
    let (events, rx) = mpsc::channel(16);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    cfg.mempool_reconcile_secs = 86_400;
    let dyn_source: Arc<dyn MempoolSource> = source.clone();
    let h = Harness::start_with(world.clone(), cfg, dyn_source, Some(rx));
    tokio::time::sleep(Duration::from_secs(1)).await;
    Rig {
        h,
        source,
        world,
        _events: events,
    }
}

/// `count` transactions that reach the node without being announced.
fn burst(world: &World, count: u32) -> Vec<Txid> {
    (0..count)
        .map(|n| {
            let mut coin = [0x5a; 32];
            coin[..4].copy_from_slice(&n.to_be_bytes());
            let spend = OutPoint {
                txid: Txid::from_byte_array(coin),
                vout: 0,
            };
            world.add_mempool(pay(&[spend], &[(&script(1), 700)]), 300)
        })
        .collect()
}

async fn reconcile(rig: &Rig, wait: Duration) {
    rig.h.core().reconcile_now.notify_one();
    tokio::time::sleep(wait).await;
}

fn held(rig: &Rig, txids: &[Txid]) -> usize {
    let pool = &rig.h.core().mempool;
    txids.iter().filter(|t| pool.contains(t)).count()
}

fn asked(rig: &Rig) -> (usize, usize) {
    (
        rig.source.listings.load(Ordering::SeqCst),
        rig.source.snapshots.load(Ordering::SeqCst),
    )
}

#[tokio::test(start_paused = true)]
async fn a_burst_is_held_after_one_pass_with_one_snapshot_and_no_second_pass() {
    let rig = rig().await;
    let txids = burst(&rig.world, BURST);
    let before = asked(&rig);
    reconcile(&rig, Duration::from_secs(1)).await;
    assert_eq!(held(&rig, &txids), txids.len());
    tokio::time::sleep(NEXT_PASS * 3).await;
    assert_eq!(asked(&rig), (before.0 + 1, before.1 + 1));
    let coverage = rig.h.chain.mempool_coverage().expect("a pass ran");
    assert_eq!(
        (coverage.node_count, coverage.held, coverage.missing),
        (BURST, BURST, 0)
    );
}

#[tokio::test(start_paused = true)]
async fn a_few_missing_are_read_one_by_one() {
    let rig = rig().await;
    let txids = burst(&rig.world, 5);
    let snapshots = asked(&rig).1;
    reconcile(&rig, Duration::from_secs(1)).await;
    assert_eq!(held(&rig, &txids), 5);
    assert_eq!(asked(&rig).1, snapshots);
}

#[tokio::test(start_paused = true)]
async fn a_pass_that_leaves_many_missing_is_followed_by_another() {
    let rig = rig().await;
    let txids = burst(&rig.world, 300);
    txids[..200].iter().for_each(|t| rig.source.hide(*t, 1));
    reconcile(&rig, NEXT_PASS).await;
    assert_eq!(held(&rig, &txids), 300);
}

#[tokio::test(start_paused = true)]
async fn items_the_peer_never_has_do_not_keep_the_pass_running() {
    let rig = rig().await;
    let txids = burst(&rig.world, 300);
    txids[..200]
        .iter()
        .for_each(|t| rig.source.hide(*t, u32::MAX));
    let listings = asked(&rig).0;
    reconcile(&rig, NEXT_PASS * 12).await;
    assert_eq!(held(&rig, &txids), 100);
    assert_eq!(asked(&rig).0, listings + 2, "one more try, then the timer");
}
