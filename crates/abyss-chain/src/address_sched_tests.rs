//! Who goes first when several address scans compete for slots and for the fetch rate. All in
//! paused time against a source with a fixed block latency.

use crate::address::{AddrJob, Phase, Subscription, Target};
use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::{OutPoint, ScriptHash, Txid};
use bitcoin::hashes::Hash;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Latency of one block fetch.
const FETCH: Duration = Duration::from_millis(100);
/// Blocks a second the scans may fetch (the default).
const RATE: u32 = 10;
const BURST: u32 = 32;
/// Funding heights of a giant address.
const GIANT_HEIGHTS: u32 = 200;
/// Outputs per block of the world: scripts `0..GIANTS` are giants.
const GIANTS: u8 = 10;
/// Scripts from here are paid once each.
const FIRST_SMALL: u8 = 100;
const SMALLS: u8 = 40;
/// A limit no passing scheduler gets near; a failing one reports it.
const GIVE_UP: Duration = Duration::from_secs(600);

fn fake(n: u32) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array(
            bitcoin::hashes::sha256d::Hash::hash(&n.to_le_bytes()).to_byte_array(),
        ),
        vout: 0,
    }
}

/// `GIANT_HEIGHTS` blocks paying every giant; the newest `SMALLS` of them also pay one small
/// address each.
fn world() -> Arc<World> {
    let world = World::synthetic(1);
    for n in 0..GIANT_HEIGHTS {
        let mut outs: Vec<_> = (0..GIANTS).map(script).collect();
        if let Some(small) = (GIANT_HEIGHTS - n)
            .checked_sub(1)
            .filter(|i| *i < u32::from(SMALLS))
        {
            outs.push(script(FIRST_SMALL + small as u8));
        }
        let outs: Vec<_> = outs.iter().map(|s| (s, 1_000)).collect();
        world.push_block(vec![pay(&[fake(n)], &outs)]);
    }
    world
}

struct Rig {
    world: Arc<World>,
    h: Harness,
}

fn rig() -> Rig {
    let world = world();
    *world.block_delay.lock() = FETCH;
    let mut cfg = test_config();
    cfg.address_scan_blocks_per_sec = RATE;
    cfg.address_scan_burst = BURST;
    let h = Harness::start(Arc::clone(&world), cfg);
    Rig { world, h }
}

impl Rig {
    /// Ask for the history of script `n` and keep watching it.
    fn open(&self, n: u8) -> (Arc<AddrJob>, Subscription) {
        let script = script(n);
        let target = Target {
            address: format!("script {n}"),
            sh: ScriptHash::of(script.as_bytes()),
            script,
        };
        let (job, subscription) = self.h.core().start_or_join(&target, true);
        (job, subscription.expect("watched"))
    }

    fn fetches(&self) -> usize {
        self.world.total_fetches()
    }
}

async fn done(job: &AddrJob) {
    let mut status = job.status.subscribe();
    let finished = status.wait_for(|s| !matches!(s.phase, Phase::Running));
    tokio::time::timeout(GIVE_UP, finished)
        .await
        .expect("scan ends")
        .expect("job alive");
}

async fn first_rows(job: &AddrJob) {
    let mut status = job.status.subscribe();
    let shown = status.wait_for(|s| s.run_heights > 0);
    tokio::time::timeout(GIVE_UP, shown)
        .await
        .expect("first rows")
        .expect("job alive");
}

/// Three watched giants, well past their first rows.
async fn three_giants(rig: &Rig) -> Vec<(Arc<AddrJob>, Subscription)> {
    let giants: Vec<_> = (0..3).map(|n| rig.open(n)).collect();
    tokio::time::sleep(Duration::from_secs(10)).await;
    giants
}

#[tokio::test(start_paused = true)]
async fn a_one_block_address_does_not_wait_for_three_giants() {
    let rig = rig();
    let _giants = three_giants(&rig).await;
    let asked = Instant::now();
    let (small, _watch) = rig.open(FIRST_SMALL);
    done(&small).await;
    let took = asked.elapsed();
    println!("one-block address behind three giants: {took:?}");
    assert!(took <= FETCH + Duration::from_millis(50), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn a_fourth_giant_shows_its_first_rows_at_once() {
    let rig = rig();
    let _giants = three_giants(&rig).await;
    let asked = Instant::now();
    let (fourth, _watch) = rig.open(3);
    first_rows(&fourth).await;
    let took = asked.elapsed();
    println!("first rows of a fourth giant: {took:?}");
    assert!(took <= FETCH * 2 + Duration::from_millis(50), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn small_addresses_opened_among_giants_are_not_delayed_by_them() {
    const OPENED_GIANTS: u8 = 10;
    const OPENED_SMALLS: u8 = 30;
    let rig = rig();
    let asked = Instant::now();
    let _giants: Vec<_> = (0..OPENED_GIANTS).map(|n| rig.open(n)).collect();
    let smalls: Vec<_> = (0..OPENED_SMALLS)
        .map(|n| rig.open(FIRST_SMALL + n))
        .collect();
    for (job, _) in &smalls {
        done(job).await;
    }
    let took = asked.elapsed();
    println!("30 small addresses among 10 giants: all done after {took:?}");
    let their_own = Duration::from_secs(1) * u32::from(OPENED_SMALLS) / RATE;
    assert!(took <= their_own + FETCH, "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn all_scans_together_stay_within_the_configured_rate() {
    const WINDOW: Duration = Duration::from_secs(60);
    let rig = rig();
    let _giants: Vec<_> = (0..GIANTS).map(|n| rig.open(n)).collect();
    let _smalls: Vec<_> = (0..SMALLS).map(|n| rig.open(FIRST_SMALL + n)).collect();
    tokio::time::sleep(WINDOW).await;
    let allowed = (BURST + RATE * WINDOW.as_secs() as u32) as usize;
    let made = rig.fetches();
    assert!(made <= allowed, "{made} fetches, {allowed} allowed");
    assert!(made >= allowed / 2, "only {made} fetches");
}

#[tokio::test(start_paused = true)]
async fn watched_giants_advance_side_by_side() {
    let rig = rig();
    let giants: Vec<_> = (0..5).map(|n| rig.open(n)).collect();
    tokio::time::sleep(Duration::from_secs(40)).await;
    let scanned: Vec<u32> = giants
        .iter()
        .map(|(j, _)| j.current().run_heights)
        .collect();
    println!("heights scanned by five giants after 40 s: {scanned:?}");
    let (least, most) = (scanned.iter().min(), scanned.iter().max());
    let (least, most) = (*least.expect("five"), *most.expect("five"));
    assert!(least >= 32 && most - least <= 32, "{scanned:?}");
}

#[tokio::test(start_paused = true)]
async fn an_unwatched_giant_gives_way_within_one_batch() {
    let rig = rig();
    let giants = three_giants(&rig).await;
    let mut giants = giants.into_iter();
    let (left, watch) = giants.next().expect("first");
    let _rest: Vec<_> = giants.collect();
    drop(watch);
    let gone = Instant::now();
    done(&left).await;
    println!("unwatched giant paused after {:?}", gone.elapsed());
    assert!(matches!(left.current().phase, Phase::Paused));
    // One batch of each of the three, at the shared rate.
    assert!(
        gone.elapsed() <= Duration::from_secs(5),
        "{:?}",
        gone.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_background_refresh_is_applied_although_giants_are_running() {
    let rig = rig();
    let (small, watch) = rig.open(FIRST_SMALL);
    done(&small).await;
    drop(watch);
    let _giants = three_giants(&rig).await;
    let (tip, _) = rig.world.push_block(vec![pay(
        &[fake(GIANT_HEIGHTS)],
        &[(&script(FIRST_SMALL), 7)],
    )]);
    rig.h.chain.sync_now().await.expect("sync");
    tokio::time::sleep(Duration::from_secs(10)).await;
    let sh = ScriptHash::of(script(FIRST_SMALL).as_bytes());
    let stored = rig
        .h
        .store
        .address_scan(&sh)
        .expect("read")
        .expect("record");
    assert_eq!(stored.as_of_height, tip);
}
