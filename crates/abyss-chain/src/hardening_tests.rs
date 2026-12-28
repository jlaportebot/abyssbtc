//! Cache invalidation on connect, reorg correctness and logged-not-swallowed failures.

use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::{BlockId, Explorer, OutPoint, Txid};
use bitcoin::hashes::Hash;

fn fake(n: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    }
}

#[tokio::test]
async fn connecting_a_block_keeps_unrelated_cache_entries_and_refreshes_confirmed_ones() {
    let world = World::synthetic(10);
    let (o1, o2, o3) = (script(1), script(2), script(3));
    let (old_height, old_hash) = world.push_block(vec![pay(&[fake(1)], &[(&o1, 1_000)])]);
    let unrelated = world.txid(old_height, 1);
    let pending = pay(&[fake(2)], &[(&o2, 2_000)]);
    let pending_id = world.add_mempool(pending.clone(), 100);
    let h = Harness::start(world.clone(), test_config());
    h.chain.tx(unrelated).await.expect("unrelated tx");
    let before = h.chain.tx(pending_id).await.expect("pending tx").value;
    assert!(!before.status.confirmed);
    h.chain
        .block(BlockId::Height(old_height))
        .await
        .expect("summary");

    world.remove_mempool(&pending_id);
    let (new_height, new_hash) = world.push_block(vec![pending, pay(&[fake(3)], &[(&o3, 5)])]);
    h.chain.sync_now().await.expect("sync");

    let core = h.core();
    assert!(
        core.tx_cache.contains_key(&unrelated),
        "unrelated tx evicted"
    );
    assert!(
        core.block_info.contains_key(&old_hash),
        "old summary evicted"
    );
    assert!(
        !core.tx_cache.contains_key(&pending_id),
        "confirmed tx still cached as pending"
    );
    let after = h.chain.tx(pending_id).await.expect("confirmed tx").value;
    assert!(after.status.confirmed);
    assert_eq!(after.status.height, Some(new_height));
    let served = h
        .chain
        .block(BlockId::Height(old_height))
        .await
        .expect("old summary")
        .value;
    assert_eq!(
        served.next_hash,
        Some(new_hash),
        "next_hash is filled at serve time"
    );
}

#[tokio::test]
async fn connecting_a_block_drops_only_the_views_of_scripts_it_funds() {
    use crate::address::{AddrView, CachedView};
    use abyss_core::ScriptHash;
    let world = World::synthetic(10);
    let (touched, untouched) = (script(1), script(2));
    let h = Harness::start(world.clone(), test_config());
    let tip = h.core().headers.tip().hash;
    for s in [&touched, &untouched] {
        h.core().addr.views.insert(
            ScriptHash::of(s.as_bytes()),
            CachedView {
                tip,
                view: std::sync::Arc::new(AddrView::default()),
            },
        );
    }
    world.push_block(vec![pay(&[fake(1)], &[(&touched, 1_000)])]);
    h.chain.sync_now().await.expect("sync");
    let views = &h.core().addr.views;
    assert!(!views.contains_key(&ScriptHash::of(touched.as_bytes())));
    assert!(views.contains_key(&ScriptHash::of(untouched.as_bytes())));
}

// ------------------------------------------------------------------ reorg correctness

use abyss_core::ExplorerError;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// A world with a 2-block branch (heights 20, 21) the tests then replace from height 19.
fn world_with_branch() -> (std::sync::Arc<World>, Txid) {
    let world = World::synthetic(20);
    world.push_block(Vec::new());
    world.push_block(vec![pay(&[fake(8)], &[(&script(1), 10)])]);
    let doomed = world.txid(21, 1);
    (world, doomed)
}

#[tokio::test(start_paused = true)]
async fn failed_store_rollback_is_retried_within_the_reorg() {
    let (world, doomed) = world_with_branch();
    let h = Harness::start(world.clone(), test_config());
    h.chain.sync_now().await.expect("sync");
    h.chain.tx(doomed).await.expect("tx before the reorg");
    h.core().faults.rollback.store(2, Ordering::SeqCst);
    world.reorg(19, vec![Vec::new(), Vec::new()]);
    h.chain
        .sync_now()
        .await
        .expect("two failures are within the retry budget");
    assert_eq!(
        h.store.tip().expect("tip").map(|t| t.hash),
        Some(world.tip().1)
    );
    assert!(matches!(
        h.chain.tx(doomed).await,
        Err(ExplorerError::NotFound(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn persistent_rollback_failure_is_reported_and_retried_by_the_next_sync() {
    let (world, doomed) = world_with_branch();
    let h = Harness::start(world.clone(), test_config());
    h.chain.sync_now().await.expect("sync");
    h.chain.tx(doomed).await.expect("tx before the reorg");
    let old_tip = h.store.tip().expect("tip").map(|t| t.hash);
    h.core().faults.rollback.store(3, Ordering::SeqCst);
    world.reorg(19, vec![Vec::new(), Vec::new()]);

    let failed = h.chain.sync_now().await;
    assert!(failed.is_err(), "a failed rollback must not report success");
    assert_eq!(
        h.store.tip().expect("tip").map(|t| t.hash),
        old_tip,
        "store untouched"
    );

    h.chain.sync_now().await.expect("the retry succeeds");
    assert_eq!(
        h.store.tip().expect("tip").map(|t| t.hash),
        Some(world.tip().1)
    );
    assert_eq!(h.core().headers.tip().hash, world.tip().1);
    assert!(matches!(
        h.chain.tx(doomed).await,
        Err(ExplorerError::NotFound(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_reorg_reconciles_the_mempool_without_waiting_for_the_interval() {
    let (world, _) = world_with_branch();
    let mut cfg = test_config();
    cfg.mempool_enabled = true;
    cfg.mempool_reconcile_secs = 86_400;
    let h = Harness::start(world.clone(), cfg);
    h.chain.sync_now().await.expect("sync");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let back = world.add_mempool(pay(&[fake(40)], &[(&script(4), 900)]), 200);
    assert!(
        !h.core().mempool.contains(&back),
        "nothing announced it yet"
    );

    world.reorg(19, vec![Vec::new(), Vec::new()]);
    h.chain.sync_now().await.expect("sync after reorg");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        h.core().mempool.contains(&back),
        "reconcile pulled the pool tx back"
    );
}

#[tokio::test(start_paused = true)]
async fn a_block_that_left_the_chain_while_resolving_is_not_persisted() {
    let world = World::synthetic(10);
    let h = Harness::start(world.clone(), test_config());
    let core = std::sync::Arc::clone(h.core());
    let doomed = world.hash_at(9);
    let gate = core.chain_write_gate.lock().await;
    let resolving = tokio::spawn({
        let core = std::sync::Arc::clone(&core);
        async move { core.resolve_block(9, doomed).await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!resolving.is_finished(), "resolve waits for the write gate");
    core.headers.disconnect_to(8);
    drop(gate);
    let result = resolving.await.expect("join");
    assert!(result.is_err(), "stale bundle must be refused");
    assert!(
        h.store.get_tx(&world.txid(9, 0)).expect("read").is_none(),
        "the stale bundle's transactions must not be stored"
    );
}

// ------------------------------------------------------------------ errors are not swallowed

#[tokio::test(start_paused = true)]
async fn failed_header_write_is_retried_on_the_next_sync() {
    let world = World::synthetic(10);
    let h = Harness::start(world.clone(), test_config());
    h.core().faults.persist.store(1, Ordering::SeqCst);
    let (_, hash) = world.push_block(Vec::new());
    h.chain.sync_now().await.expect("connect still succeeds");
    assert_ne!(
        h.store.tip().expect("tip").map(|t| t.hash),
        Some(hash),
        "write failed"
    );

    h.chain.sync_now().await.expect("retry");
    assert_eq!(h.store.tip().expect("tip").map(|t| t.hash), Some(hash));
    assert!(h
        .store
        .header(abyss_core::Height(10))
        .expect("read")
        .is_some());
}

#[tokio::test(start_paused = true)]
async fn unparseable_block_is_an_error_not_an_absent_tx() {
    let world = World::synthetic(10);
    let txid = world.txid(3, 0);
    let h = Harness::start(world.clone(), test_config());
    world.truncate_bodies.store(true, Ordering::SeqCst);
    let err = h.chain.tx(txid).await.expect_err("body is damaged");
    assert!(matches!(err, ExplorerError::Upstream(_)), "{err:?}");
}

/// Backoff sleeps only between rollback attempts: three failures wait 0.5 s + 1 s, not 3 s.
#[tokio::test(start_paused = true)]
async fn rollback_backs_off_only_between_attempts() {
    let (world, doomed) = world_with_branch();
    let h = Harness::start(world.clone(), test_config());
    h.chain.sync_now().await.expect("sync");
    h.chain.tx(doomed).await.expect("tx before the reorg");
    h.core().faults.rollback.store(3, Ordering::SeqCst);
    world.reorg(19, vec![Vec::new(), Vec::new()]);
    let started = tokio::time::Instant::now();
    assert!(h.chain.sync_now().await.is_err());
    assert_eq!(started.elapsed(), Duration::from_millis(1_500));
}
