//! An address read before a reorg shows what the chain holds after it.

use crate::engine_tests::eventually;
use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::explorer::Explorer;
use abyss_core::script::address_of;
use abyss_core::{OutPoint, Txid};
use bitcoin::hashes::Hash;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// The height both branches share; `World::synthetic(20)` ends here.
const FORK: u32 = 19;
const OLD_VALUE: u64 = 10;
const NEW_VALUE: u64 = 20;

fn address() -> String {
    address_of(script(1).as_bytes()).expect("address")
}

/// An outpoint that no block of the world creates.
fn fake(n: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    }
}

/// `depth` blocks above the fork, the first paying `value` to the address if given.
fn branch(depth: u32, coin: u8, value: Option<u64>) -> Vec<Vec<bitcoin::Transaction>> {
    let mut blocks = vec![Vec::new(); depth as usize];
    if let Some(value) = value {
        blocks[0].push(pay(&[fake(coin)], &[(&script(1), value)]));
    }
    blocks
}

/// Read the address on a branch `depth` deep, replace it by a longer one, and read again:
/// `(balance, history rows, scan complete)` before and after.
async fn across_a_reorg(depth: u32, old: bool, new: bool) -> [(i64, u32, bool); 2] {
    let world = World::synthetic(20);
    let h = Harness::start(Arc::clone(&world), test_config());
    for block in branch(depth, 8, old.then_some(OLD_VALUE)) {
        world.push_block(block);
    }
    h.chain.sync_now().await.expect("sync");
    let before = read(&h).await;
    world.reorg(FORK, branch(depth + 1, 9, new.then_some(NEW_VALUE)));
    h.chain.sync_now().await.expect("reorg");
    [before, read(&h).await]
}

async fn read(h: &Harness) -> (i64, u32, bool) {
    let info = h.chain.address(&address()).await.expect("address").value;
    let confirmed = info.confirmed;
    (confirmed.balance, confirmed.tx_count, info.scan.complete)
}

const NONE: (i64, u32, bool) = (0, 0, true);
const OLD: (i64, u32, bool) = (10, 1, true);
const NEW: (i64, u32, bool) = (20, 1, true);

#[tokio::test]
async fn an_address_first_paid_in_the_new_branch_is_found() {
    for depth in [1, 2, 6] {
        assert_eq!(
            across_a_reorg(depth, false, true).await,
            [NONE, NEW],
            "depth {depth}"
        );
    }
}

#[tokio::test]
async fn an_address_paid_only_in_the_old_branch_is_empty_again() {
    for depth in [1, 2, 6] {
        assert_eq!(
            across_a_reorg(depth, true, false).await,
            [OLD, NONE],
            "depth {depth}"
        );
    }
}

#[tokio::test]
async fn an_address_paid_in_both_branches_shows_the_new_payment() {
    for depth in [1, 2, 6] {
        assert_eq!(
            across_a_reorg(depth, true, true).await,
            [OLD, NEW],
            "depth {depth}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_record_is_not_served_while_the_store_rollback_is_outstanding() {
    let world = World::synthetic(20);
    let h = Harness::start(Arc::clone(&world), test_config());
    for block in branch(2, 8, Some(OLD_VALUE)) {
        world.push_block(block);
    }
    h.chain.sync_now().await.expect("sync");
    assert_eq!(read(&h).await, OLD);
    h.core().faults.rollback.store(3, Ordering::SeqCst);
    world.reorg(FORK, branch(1, 9, None));
    assert!(h.chain.sync_now().await.is_err(), "the rollback failed");
    assert!(h.chain.address(&address()).await.is_err());
    h.chain.sync_now().await.expect("retried");
    assert_eq!(read(&h).await, NONE);
}

/// An engine whose two-deep branch paid the address, the record stored and no view cached.
async fn stored_on_the_old_branch() -> (Harness, Arc<World>) {
    let world = World::synthetic(20);
    let h = Harness::start(Arc::clone(&world), test_config());
    for block in branch(2, 8, Some(OLD_VALUE)) {
        world.push_block(block);
    }
    h.chain.sync_now().await.expect("sync");
    assert_eq!(read(&h).await, OLD);
    h.core().addr.views.invalidate_all();
    (h, world)
}

fn reorg_away(h: &Harness, world: &World) -> tokio::task::JoinHandle<()> {
    world.reorg(FORK, branch(3, 9, None));
    let chain = Arc::clone(&h.chain);
    tokio::spawn(async move { chain.sync_now().await.expect("reorg") })
}

#[tokio::test]
async fn an_address_opens_while_someone_else_holds_the_chain_gate() {
    let (h, _world) = stored_on_the_old_branch().await;
    let _gate = h.core().chain_write_gate.lock().await;
    let opened = tokio::time::timeout(Duration::from_secs(10), read(&h)).await;
    assert_eq!(opened.expect("no wait for the gate"), OLD);
}

#[tokio::test]
async fn an_address_opened_while_the_store_rollback_is_held_up_is_refused() {
    let (h, world) = stored_on_the_old_branch().await;
    let epoch = h.core().epoch();
    let held = h.core().faults.hold_rollback.lock().await;
    let reorg = reorg_away(&h, &world);
    eventually("the epoch moves", || async { h.core().epoch() != epoch }).await;
    assert!(h.chain.address(&address()).await.is_err());
    drop(held);
    reorg.await.expect("sync");
    assert_eq!(read(&h).await, NONE);
}

#[tokio::test]
async fn a_record_read_before_a_reorg_is_not_accepted_after_it() {
    let (h, world) = stored_on_the_old_branch().await;
    let faults = &h.core().faults;
    let reads = faults.reads_held.load(Ordering::SeqCst);
    let held_read = faults.hold_record_read.lock().await;
    let held_rollback = faults.hold_rollback.lock().await;
    let chain = Arc::clone(&h.chain);
    let open = tokio::spawn(async move { chain.address(&address()).await });
    eventually("the record is read", || async {
        faults.reads_held.load(Ordering::SeqCst) > reads
    })
    .await;
    let epoch = h.core().epoch();
    let reorg = reorg_away(&h, &world);
    eventually("the epoch moves", || async { h.core().epoch() != epoch }).await;
    drop(held_read);
    assert!(
        open.await.expect("open").is_err(),
        "the old rows were served"
    );
    drop(held_rollback);
    reorg.await.expect("sync");
    assert_eq!(read(&h).await, NONE);
}
