//! Mempool bootstrap behaviour: concurrency with live relay, per-batch visibility, the first-`inv`
//! wait and the single `notfound` retry. Time is paused, so nothing sleeps for real.

use crate::sources::MempoolSource;
use crate::testing::{pay, script, test_config, Harness, ScriptedMempool, World};
use abyss_core::{OutPoint, Txid};
use abyss_net::{P2pEvent, TxInvItem};
use bitcoin::hashes::Hash;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

const BATCH: usize = 2;
const SLOW: Duration = Duration::from_secs(10);
const INV_WAIT_MS: u64 = 15_000;

struct Rig {
    h: Harness,
    source: Arc<ScriptedMempool>,
    world: Arc<World>,
    events: mpsc::Sender<P2pEvent>,
    boot: Vec<Txid>,
    started: Instant,
}

fn boot_txid(world: &World, n: u8) -> Txid {
    let spend = OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    };
    world.add_mempool(pay(&[spend], &[(&script(n), 700)]), 300)
}

fn rig(boot_count: u8, hide: &[(usize, u32)]) -> Rig {
    let world = World::synthetic(12);
    let boot: Vec<Txid> = (1..=boot_count).map(|n| boot_txid(&world, n)).collect();
    let source = ScriptedMempool::new(world.clone(), SLOW, &boot);
    for &(index, times) in hide {
        source.hide(boot[index], times);
    }
    let (events, rx) = mpsc::channel(16);
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    cfg.mempool_bootstrap_batch = BATCH;
    cfg.mempool_reconcile_secs = 86_400;
    cfg.mempool_first_inv_wait_ms = INV_WAIT_MS;
    let dyn_source: Arc<dyn MempoolSource> = source.clone();
    let h = Harness::start_with(world.clone(), cfg, dyn_source, Some(rx));
    Rig {
        h,
        source,
        world,
        events,
        boot,
        started: Instant::now(),
    }
}

async fn announce(rig: &Rig, txid: Txid) {
    let items = vec![TxInvItem::Txid(txid)];
    rig.events
        .send(P2pEvent::TxInv(items))
        .await
        .expect("engine is listening");
}

/// A transaction `inv` for a txid Core no longer has (only the signal matters).
async fn ping(rig: &Rig) {
    announce(rig, Txid::from_byte_array([0xEE; 32])).await;
}

async fn advance(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

fn loaded(rig: &Rig) -> usize {
    rig.boot
        .iter()
        .filter(|t| rig.h.core().mempool.contains(t))
        .count()
}

#[tokio::test(start_paused = true)]
async fn live_announcements_are_processed_while_a_slow_bootstrap_runs() {
    let rig = rig(6, &[]);
    announce(&rig, rig.boot[0]).await;
    advance(1).await;
    let fresh = boot_txid(&rig.world, 100);
    announce(&rig, fresh).await;
    advance(1).await;
    assert!(rig.h.core().mempool.contains(&fresh), "live relay starved");
    assert!(loaded(&rig) < rig.boot.len(), "bootstrap should still run");
}

#[tokio::test(start_paused = true)]
async fn bootstrap_entries_become_visible_batch_by_batch() {
    let rig = rig(6, &[]);
    ping(&rig).await;
    advance(5).await;
    assert_eq!(loaded(&rig), 0);
    advance(SLOW.as_secs()).await;
    assert_eq!(loaded(&rig), BATCH);
    advance(SLOW.as_secs()).await;
    assert_eq!(loaded(&rig), 2 * BATCH);
    advance(SLOW.as_secs()).await;
    assert_eq!(loaded(&rig), rig.boot.len());
}

#[tokio::test(start_paused = true)]
async fn bootstrap_waits_for_the_first_inv_then_goes() {
    let rig = rig(2, &[]);
    advance(3).await;
    assert!(rig.source.calls().is_empty(), "fetched before any inv");
    ping(&rig).await;
    advance(1).await;
    let calls = rig.source.calls();
    let first = calls.iter().find(|c| c.txids.contains(&rig.boot[0]));
    let waited = first.expect("bootstrap fetch").at - rig.started;
    assert!(waited < Duration::from_secs(5), "waited {waited:?}");
}

#[tokio::test(start_paused = true)]
async fn bootstrap_proceeds_after_the_bounded_wait_without_any_inv() {
    let rig = rig(2, &[]);
    advance(INV_WAIT_MS / 1000 - 1).await;
    assert!(rig.source.calls().is_empty());
    advance(2).await;
    let first = rig
        .source
        .calls()
        .first()
        .expect("fetch after the bound")
        .at;
    assert!(first - rig.started >= Duration::from_millis(INV_WAIT_MS));
}

fn fetches_of(rig: &Rig, txid: &Txid) -> usize {
    rig.source
        .calls()
        .iter()
        .filter(|c| c.txids.contains(txid))
        .count()
}

#[tokio::test(start_paused = true)]
async fn notfound_items_are_retried_once_after_another_inv() {
    let rig = rig(4, &[(1, 1)]);
    ping(&rig).await;
    advance(3 * SLOW.as_secs()).await;
    assert_eq!(loaded(&rig), 3, "the hidden one is still missing");
    ping(&rig).await;
    advance(SLOW.as_secs() + 1).await;
    assert!(rig.h.core().mempool.contains(&rig.boot[1]));
    assert_eq!(fetches_of(&rig, &rig.boot[1]), 2);
}

#[tokio::test(start_paused = true)]
async fn items_missing_after_the_retry_are_dropped_not_refetched() {
    let rig = rig(4, &[(2, u32::MAX)]);
    ping(&rig).await;
    advance(2 * SLOW.as_secs()).await;
    ping(&rig).await;
    advance(INV_WAIT_MS / 1000 + 3 * SLOW.as_secs()).await;
    assert!(!rig.h.core().mempool.contains(&rig.boot[2]));
    assert_eq!(loaded(&rig), 3);
    assert_eq!(fetches_of(&rig, &rig.boot[2]), 2);
}
