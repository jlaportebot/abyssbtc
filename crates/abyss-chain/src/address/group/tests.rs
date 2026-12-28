//! One scan for many addresses stores what a scan of each address alone stores, and reads each
//! block once.

use crate::address::{parse_target, AddrJob, Phase, Subscription, Target};
use crate::engine_tests::eventually;
use crate::testing::{pay, script, test_config, Harness, World};
use crate::EngineConfig;
use abyss_core::explorer::Explorer;
use abyss_core::script::address_of;
use abyss_core::{BlockHash, OutPoint, Txid};
use abyss_store::{AddressRecord, AddressScan};
use bitcoin::hashes::Hash;
use bitcoin::Transaction;
use std::sync::Arc;
use std::time::Duration;

/// The wallet's scripts; the last one is never paid by the history below.
const MEMBERS: [u8; 5] = [1, 2, 3, 4, 5];
/// Members that cannot be settled by reading the funding heights alone: each has an output
/// whose spend only the index can place (or rule out).
const UNSETTLED: [u8; 3] = [1, 3, 4];
/// Heights of the history below that pay or spend a member.
const BUSY_HEIGHTS: usize = 6;
const BLOCK_DELAY: Duration = Duration::from_secs(1);
const GRACE: Duration = Duration::from_secs(2);

fn address(n: u8) -> String {
    address_of(script(n).as_bytes()).expect("address")
}

fn targets(members: &[u8]) -> Vec<Target> {
    members
        .iter()
        .map(|n| parse_target(&address(*n)).expect("target"))
        .collect()
}

/// An outpoint that no block of the world creates.
fn fake(n: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([n; 32]),
        vout: 0,
    }
}

fn out(tx: &Transaction, vout: u32) -> OutPoint {
    OutPoint {
        txid: tx.compute_txid(),
        vout,
    }
}

fn paying(coin: u8, outputs: &[(u8, u64)]) -> Transaction {
    spending(&[fake(coin)], outputs)
}

fn spending(inputs: &[OutPoint], outputs: &[(u8, u64)]) -> Transaction {
    let scripts: Vec<_> = outputs.iter().map(|(n, v)| (script(*n), *v)).collect();
    let outputs: Vec<_> = scripts.iter().map(|(s, v)| (s, *v)).collect();
    pay(inputs, &outputs)
}

/// Heights 5 to 12: two members paid by one transaction, change back into the wallet, a spend
/// in the block that funds, one in a block that pays no member, and one of two members.
fn wallet_history() -> Arc<World> {
    let world = World::synthetic(5);
    let a = paying(1, &[(1, 100), (2, 200)]);
    let b = paying(2, &[(3, 300)]);
    let c = spending(&[out(&a, 0)], &[(2, 40), (8, 50)]);
    let d = paying(3, &[(4, 400)]);
    let e = spending(&[out(&d, 0)], &[(4, 390)]);
    let f = spending(&[out(&b, 0)], &[(9, 290)]);
    let g = spending(&[out(&a, 1), out(&c, 0)], &[(1, 230)]);
    for block in [
        vec![a],
        vec![b],
        vec![],
        vec![c],
        vec![d, e],
        vec![],
        vec![f],
        vec![g],
    ] {
        world.push_block(block);
    }
    quiet(&world, 3);
    world
}

fn quiet(world: &World, blocks: u32) {
    for _ in 0..blocks {
        world.push_block(Vec::new());
    }
}

fn config() -> EngineConfig {
    let mut cfg = test_config();
    cfg.address_idle_grace_secs = GRACE.as_secs();
    cfg
}

type Joined = Vec<(Arc<AddrJob>, Subscription)>;

async fn ended(joined: &Joined) {
    for (job, _) in joined {
        let mut status = job.status.subscribe();
        let over = status.wait_for(|s| !matches!(s.phase, Phase::Running));
        over.await.expect("the job is alive");
    }
}

async fn scan_together(h: &Harness, members: &[u8]) -> Joined {
    let joined = h.core().start_or_join_all(&targets(members));
    ended(&joined).await;
    joined
}

fn record(h: &Harness, member: u8) -> Option<AddressRecord> {
    let sh = targets(&[member])[0].sh;
    h.store.address_all(&sh).expect("read")
}

/// What a fresh engine stores for `member` when its page is opened alone.
async fn alone(world: &Arc<World>, member: u8) -> Option<AddressRecord> {
    let h = Harness::start(Arc::clone(world), config());
    for _ in 0..100 {
        let info = h.chain.address(&address(member)).await.expect("address");
        if info.value.scan.complete {
            break;
        }
        tokio::time::sleep(BLOCK_DELAY).await;
    }
    record(&h, member)
}

async fn assert_as_alone(h: &Harness, world: &Arc<World>, members: &[u8]) {
    for &member in members {
        let single = alone(world, member).await;
        assert!(single.as_ref().is_some_and(|r| r.scan.complete));
        assert_eq!(record(h, member), single, "member {member}");
    }
}

fn hashes(world: &World) -> Vec<BlockHash> {
    (0..=world.tip().0).map(|h| world.hash_at(h)).collect()
}

fn fetches(world: &World) -> Vec<usize> {
    hashes(world).iter().map(|h| world.fetches_of(h)).collect()
}

#[tokio::test(start_paused = true)]
async fn the_group_stores_what_single_scans_store_and_reads_each_block_once() {
    let world = wallet_history();
    let h = Harness::start(Arc::clone(&world), config());
    let before = world.total_fetches();
    let joined = scan_together(&h, &MEMBERS).await;
    assert!(joined
        .iter()
        .all(|(j, _)| matches!(j.current().phase, Phase::Done)));
    assert_eq!(world.total_fetches() - before, BUSY_HEIGHTS);
    assert!(fetches(&world).iter().all(|n| *n <= 1));
    assert!(h.core().addr.jobs.lock().is_empty());
    assert_as_alone(&h, &world, &MEMBERS).await;
}

/// Scan, mine `blocks` more with a payment and a spend among them, and scan again.
async fn reopened_after(blocks: u32) {
    let world = wallet_history();
    let h = Harness::start(Arc::clone(&world), config());
    scan_together(&h, &MEMBERS).await;
    let spent = record(&h, 1).expect("record").outpoints;
    let unspent = spent.iter().find(|o| o.spent.is_none()).expect("unspent");
    world.push_block(vec![spending(&[unspent.outpoint], &[(5, 70)])]);
    quiet(&world, blocks - 1);
    h.chain.sync_now().await.expect("sync");
    let before = fetches(&world);
    scan_together(&h, &MEMBERS).await;
    let read: Vec<usize> = fetches(&world)
        .iter()
        .zip(before)
        .map(|(after, before)| after - before)
        .collect();
    assert!(read.iter().all(|n| *n <= 1), "{blocks} blocks: {read:?}");
    assert_as_alone(&h, &world, &MEMBERS).await;
}

#[tokio::test(start_paused = true)]
async fn reopening_after_one_block_reads_only_the_gap() {
    reopened_after(1).await;
}

#[tokio::test(start_paused = true)]
async fn reopening_at_the_edge_of_the_gap_scan_is_right() {
    reopened_after(24).await;
}

#[tokio::test(start_paused = true)]
async fn reopening_one_block_past_the_gap_scan_goes_through_the_index() {
    reopened_after(25).await;
}

#[tokio::test(start_paused = true)]
async fn a_reorg_in_the_middle_writes_nothing_and_the_next_request_is_right() {
    let world = wallet_history();
    let h = Harness::start(Arc::clone(&world), config());
    *world.block_delay.lock() = BLOCK_DELAY;
    let joined = h.core().start_or_join_all(&targets(&UNSETTLED));
    tokio::time::sleep(BLOCK_DELAY / 2).await;
    let mut branch = vec![vec![paying(7, &[(3, 33)])]];
    branch.resize(12, Vec::new());
    world.reorg(6, branch);
    h.chain.sync_now().await.expect("reorg");
    ended(&joined).await;
    assert!(joined
        .iter()
        .all(|(j, _)| matches!(j.current().phase, Phase::Failed(_))));
    assert!(UNSETTLED.iter().all(|m| record(&h, *m).is_none()));
    assert!(h.core().addr.jobs.lock().is_empty());

    scan_together(&h, &MEMBERS).await;
    assert_as_alone(&h, &world, &MEMBERS).await;
}

#[tokio::test(start_paused = true)]
async fn an_unwanted_group_pauses_and_writes_nothing() {
    let world = wallet_history();
    let h = Harness::start(Arc::clone(&world), config());
    *world.block_delay.lock() = GRACE * 3;
    let joined = h.core().start_or_join_all(&targets(&UNSETTLED));
    let jobs: Vec<_> = joined.into_iter().map(|(job, _)| job).collect();
    eventually("every job paused", || {
        let paused = jobs
            .iter()
            .all(|j| matches!(j.current().phase, Phase::Paused));
        async move { paused }
    })
    .await;
    assert!(h.core().addr.jobs.lock().is_empty());
    assert!(UNSETTLED.iter().all(|m| record(&h, *m).is_none()));

    *world.block_delay.lock() = Duration::ZERO;
    scan_together(&h, &MEMBERS).await;
    assert_as_alone(&h, &world, &MEMBERS).await;
}

#[tokio::test(start_paused = true)]
async fn one_watched_member_keeps_the_group_going() {
    let world = wallet_history();
    let h = Harness::start(Arc::clone(&world), config());
    *world.block_delay.lock() = GRACE * 3;
    let mut joined = h.core().start_or_join_all(&targets(&UNSETTLED));
    let (watched, subscription) = joined.remove(0);
    let others: Vec<_> = joined.into_iter().map(|(job, _)| job).collect();
    ended(&vec![(watched, subscription)]).await;
    eventually("the unwatched members", || {
        let done = others
            .iter()
            .all(|j| matches!(j.current().phase, Phase::Done));
        async move { done }
    })
    .await;
    assert_as_alone(&h, &world, &UNSETTLED).await;
}

#[tokio::test(start_paused = true)]
async fn a_running_job_is_joined_and_a_page_opened_meanwhile_joins_the_group() {
    let world = wallet_history();
    let h = Harness::start(Arc::clone(&world), config());
    *world.block_delay.lock() = BLOCK_DELAY;
    let running = h.core().start_or_join_all(&targets(&[1]));
    let joined = h.core().start_or_join_all(&targets(&MEMBERS));
    assert!(
        Arc::ptr_eq(&running[0].0, &joined[0].0),
        "not scanned twice"
    );
    let page = h.chain.address(&address(3)).await.expect("page");
    assert!(page.value.confirmed.funded_count <= 1);
    ended(&joined).await;
    assert_eq!(
        world
            .funding_lookups
            .load(std::sync::atomic::Ordering::SeqCst),
        MEMBERS.len(),
        "one index read per address"
    );
    assert_as_alone(&h, &world, &MEMBERS).await;
}

#[tokio::test(start_paused = true)]
async fn a_member_with_an_unfinished_record_is_scanned_alone() {
    let world = wallet_history();
    let h = Harness::start(Arc::clone(&world), config());
    let unfinished = AddressScan {
        as_of_height: world.tip().0,
        complete: false,
        scanned_heights: 0,
        total_heights: 2,
    };
    let sh = targets(&[1])[0].sh;
    h.store
        .address_append(&sh, unfinished, &[], &[])
        .expect("write");
    scan_together(&h, &MEMBERS).await;
    assert_as_alone(&h, &world, &MEMBERS).await;
}

#[tokio::test(start_paused = true)]
async fn a_member_with_too_many_heights_is_handed_over() {
    let world = wallet_history();
    for n in 0..501u32 {
        let mut coin = [0xaa; 32];
        coin[..4].copy_from_slice(&n.to_le_bytes());
        let from = OutPoint {
            txid: Txid::from_byte_array(coin),
            vout: 0,
        };
        world.push_block(vec![spending(&[from], &[(5, 1)])]);
    }
    let h = Harness::start(Arc::clone(&world), config());
    scan_together(&h, &MEMBERS).await;
    assert_eq!(
        world
            .funding_lookups
            .load(std::sync::atomic::Ordering::SeqCst),
        MEMBERS.len() + 1,
        "the large one reads its heights again, alone"
    );
    assert_eq!(record(&h, 5).expect("record").scan.total_heights, 501);
    assert_as_alone(&h, &world, &MEMBERS).await;
}

#[tokio::test(start_paused = true)]
async fn a_contended_group_survives_a_poll_gap_and_pauses_after_eight_seconds() {
    let world = World::synthetic(5);
    for n in 0..80u32 {
        let mut coin = [0xbb; 32];
        coin[..4].copy_from_slice(&n.to_le_bytes());
        let from = OutPoint {
            txid: Txid::from_byte_array(coin),
            vout: 0,
        };
        world.push_block(vec![spending(&[from], &[(1, 100), (2, 200)])]);
    }
    let mut cfg = test_config();
    cfg.address_idle_grace_secs = 30;
    let h = Harness::start(Arc::clone(&world), cfg);
    let _rival = h.core().addr.bulk.join();
    *world.block_delay.lock() = BLOCK_DELAY;

    let joined = h.core().start_or_join_all(&targets(&[1, 2]));
    // Reach the bulk lane (`visited >= 32` after 4 batches of 8 blocks = 4 s; batch 5 is in bulk).
    tokio::time::sleep(Duration::from_secs(4) + Duration::from_millis(200)).await;
    let jobs: Vec<_> = joined.into_iter().map(|(job, _)| job).collect();
    assert!(jobs
        .iter()
        .all(|j| matches!(j.current().phase, Phase::Running)));

    // Dropping subscribers for 2 s (simulated client poll gap) must not pause the group!
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(jobs
        .iter()
        .all(|j| matches!(j.current().phase, Phase::Running)));
    let rejoined = h.core().start_or_join_all(&targets(&[1, 2]));
    assert!(Arc::ptr_eq(&rejoined[0].0, &jobs[0]));
    drop(rejoined);

    // Dropping subscribers for > 8 s pauses the group well before the 30 s idle grace.
    *world.block_delay.lock() = Duration::from_secs(3);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(jobs
        .iter()
        .all(|j| matches!(j.current().phase, Phase::Paused)));
}

/// How long saving a thousand members takes:
/// `cargo test -p abyss-chain -j 2 -- --ignored --nocapture a_thousand_members`.
#[tokio::test]
#[ignore = "timing: writes a thousand records"]
async fn a_thousand_members_settle() {
    let world = World::synthetic(5);
    let scripts: Vec<_> = (0..1_000u32)
        .map(|n| {
            let mut bytes = vec![0x00, 0x14];
            bytes.extend_from_slice(&[0xcc; 16]);
            bytes.extend_from_slice(&n.to_le_bytes());
            bitcoin::ScriptBuf::from_bytes(bytes)
        })
        .collect();
    let outputs: Vec<_> = scripts.iter().map(|s| (s, 1_000)).collect();
    world.push_block(vec![pay(&[fake(1)], &outputs)]);
    let wallet: Vec<Target> = scripts
        .iter()
        .map(|s| parse_target(&address_of(s.as_bytes()).expect("address")).expect("target"))
        .collect();
    let h = Harness::start(Arc::clone(&world), config());
    let started = std::time::Instant::now();
    let joined = h.core().start_or_join_all(&wallet);
    ended(&joined).await;
    println!("1000 members scanned and saved in {:?}", started.elapsed());
    assert!(h
        .store
        .address_all(&wallet[999].sh)
        .expect("read")
        .is_some());
}
