//! Bounds on address scans: idle pause and resume, active-scan slots, the global fetch rate.

use crate::address::{BATCH_HEIGHTS, FIRST_BATCH_HEIGHTS};
use crate::testing::{pay, test_config, Harness, World};
use abyss_core::script::script_of;
use abyss_core::{Explorer, OutPoint, ScriptHash, Txid};
use bitcoin::hashes::Hash;
use bitcoin::{Address, Network, PubkeyHash, ScriptBuf};
use std::sync::Arc;
use std::time::Duration;

const GENESIS_ADDR: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
const IDLE_GRACE: Duration = Duration::from_secs(30);

fn fake(n: u16) -> OutPoint {
    let mut bytes = [0u8; 32];
    bytes[..2].copy_from_slice(&n.to_be_bytes());
    bytes[31] = 0xaa;
    OutPoint {
        txid: Txid::from_byte_array(bytes),
        vout: 0,
    }
}

fn busy_world(heights: u16) -> Arc<World> {
    let world = World::synthetic(5);
    let s = script_of(GENESIS_ADDR).expect("address");
    for n in 0..heights {
        world.push_block(vec![pay(&[fake(n)], &[(&s, 1_000)])]);
    }
    world
}

fn tiny_budget_config() -> crate::EngineConfig {
    let mut cfg = test_config();
    cfg.address_budget_ms = 1_000;
    cfg.address_idle_grace_secs = IDLE_GRACE.as_secs();
    cfg
}

fn stored_progress(h: &Harness) -> (u32, u32, bool) {
    let sh = ScriptHash::of(script_of(GENESIS_ADDR).expect("address").as_bytes());
    let scan = h.store.address_scan(&sh).expect("read").expect("record");
    (scan.scanned_heights, scan.total_heights, scan.complete)
}

#[tokio::test(start_paused = true)]
async fn unwatched_job_pauses_after_the_grace_and_resumes_from_persisted_progress() {
    let world = busy_world(400);
    let mut cfg = tiny_budget_config();
    cfg.heavy_scan_heights = 1_000;
    let h = Harness::start(world.clone(), cfg);
    let first = h.chain.address(GENESIS_ADDR).await.expect("partial").value;
    assert!(!first.scan.complete);

    tokio::time::sleep(IDLE_GRACE * 3).await;

    assert!(
        h.core().addr.jobs.lock().is_empty(),
        "paused job must leave the map"
    );
    let (scanned, total, complete) = stored_progress(&h);
    assert!(
        !complete && scanned > 0 && scanned < total,
        "{scanned}/{total}"
    );
    let fetched_at_pause = world.total_fetches();
    tokio::time::sleep(IDLE_GRACE * 3).await;
    assert_eq!(
        world.total_fetches(),
        fetched_at_pause,
        "a paused job fetches nothing"
    );

    let resumed = h.chain.address(GENESIS_ADDR).await.expect("resumed").value;
    assert!(
        resumed.scan.scanned_heights >= scanned,
        "resume starts from the stored progress"
    );
    for _ in 0..200 {
        let info = h.chain.address(GENESIS_ADDR).await.expect("poll").value;
        if info.scan.complete {
            assert_eq!(info.confirmed.funded_count, 400);
            assert!(
                world.total_fetches() < 400 + 40,
                "resume refetched {} blocks",
                world.total_fetches()
            );
            return;
        }
    }
    panic!("scan never completed after resuming");
}

#[tokio::test(start_paused = true)]
async fn a_watched_job_keeps_scanning_past_the_grace() {
    let world = busy_world(400);
    let mut cfg = tiny_budget_config();
    cfg.address_budget_ms = 5 * IDLE_GRACE.as_millis() as u64;
    cfg.heavy_scan_heights = 1_000;
    let h = Harness::start(world.clone(), cfg);
    let waiting = h.chain.address(GENESIS_ADDR).await.expect("partial").value;
    assert!(
        waiting.scan.scanned_heights > 100,
        "a waiting request keeps the job alive: {:?}",
        waiting.scan
    );
}

fn address_of(n: u8) -> (String, ScriptBuf) {
    let script = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([n; 20]));
    let address = Address::from_script(&script, Network::Bitcoin).expect("address");
    (address.to_string(), script)
}

/// Heights of each of the four addresses: more than a scan reads without taking a slot.
const LONG_SCAN_HEIGHTS: u16 = 40;

fn four_address_world() -> (Arc<World>, Vec<String>) {
    let world = World::synthetic(5);
    let mut addresses = Vec::new();
    for n in 1..=4u8 {
        let (address, script) = address_of(n);
        for k in 0..LONG_SCAN_HEIGHTS {
            world.push_block(vec![pay(
                &[fake(u16::from(n) * 100 + k)],
                &[(&script, 500)],
            )]);
        }
        addresses.push(address);
    }
    (world, addresses)
}

#[tokio::test(start_paused = true)]
async fn fourth_concurrent_job_waits_until_a_slot_frees() {
    /// The newest heights every scan reads before it needs a slot.
    const OPENING: usize = 8;
    const SLOTS: usize = 3;
    let (world, addresses) = four_address_world();
    *world.block_delay.lock() = Duration::from_secs(5);
    let mut cfg = tiny_budget_config();
    cfg.heavy_scan_heights = 1_000;
    cfg.fetch_concurrency = 64;
    let h = Harness::start(world.clone(), cfg);
    let watched: Vec<_> = addresses
        .iter()
        .map(|address| {
            let target = crate::address::parse_target(address).expect("address");
            h.core().start_or_join(&target, true)
        })
        .collect();
    // Past the openings, inside the first bulk batches.
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert_eq!(
        world.total_fetches(),
        watched.len() * OPENING + SLOTS * OPENING,
        "only three batches may run at once"
    );

    tokio::time::sleep(Duration::from_secs(300)).await;
    for address in &addresses {
        let info = h.chain.address(address).await.expect("done").value;
        assert!(info.scan.complete, "{address}: {:?}", info.scan);
    }
}

#[tokio::test(start_paused = true)]
async fn queued_job_without_interest_leaves_the_queue() {
    let (world, addresses) = four_address_world();
    let mut cfg = tiny_budget_config();
    cfg.address_budget_ms = 100;
    let h = Harness::start(world, cfg);
    let slots = Arc::clone(&h.core().addr.slots);
    let _all = slots.try_acquire_many_owned(3).expect("every slot");
    for address in &addresses {
        h.chain.address(address).await.expect("partial");
    }
    tokio::time::sleep(IDLE_GRACE * 2).await;
    assert!(
        h.core().addr.jobs.lock().is_empty(),
        "nobody waits, so no job stays queued for a slot"
    );
}

#[tokio::test(start_paused = true)]
async fn scan_fetches_are_capped_by_the_global_rate() {
    let world = busy_world(200);
    let mut cfg = tiny_budget_config();
    cfg.address_scan_blocks_per_sec = 20;
    cfg.address_scan_burst = 1;
    cfg.heavy_scan_heights = 1_000;
    cfg.address_budget_ms = 3_000;
    let h = Harness::start(world.clone(), cfg);
    h.chain.address(GENESIS_ADDR).await.expect("partial");
    let fetched = world.total_fetches();
    assert!(
        (40..=65).contains(&fetched),
        "3 s at 20 blocks/s should fetch about 60 blocks, got {fetched}"
    );
}

#[tokio::test(start_paused = true)]
async fn refresh_of_an_unwatched_incomplete_record_applies_the_new_block_and_walks_no_old_heights()
{
    let world = busy_world(400);
    let h = Harness::start(world.clone(), tiny_budget_config());
    h.chain.address(GENESIS_ADDR).await.expect("partial");
    tokio::time::sleep(IDLE_GRACE * 3).await;
    let (scanned, total, complete) = stored_progress(&h);
    assert!(!complete && scanned < total, "{scanned}/{total}");
    let fetched_before = world.total_fetches();

    let s = script_of(GENESIS_ADDR).expect("address");
    world.push_block(vec![pay(&[fake(9_000)], &[(&s, 777)])]);
    h.chain.sync_now().await.expect("sync");
    tokio::time::sleep(IDLE_GRACE).await;

    let sh = ScriptHash::of(s.as_bytes());
    let stored = h.store.address_all(&sh).expect("read").expect("record");
    assert_eq!(stored.entries.last().map(|e| e.funded), Some(777));
    assert!(
        h.core().addr.jobs.lock().is_empty(),
        "the refresh job paused"
    );
    let fetched = world.total_fetches() - fetched_before;
    assert!(
        fetched <= 2,
        "only the new block may be fetched, got {fetched}"
    );
}

/// Heavy scan permits all taken: a busy address still publishes its total and its newest rows.
#[tokio::test(start_paused = true)]
async fn busy_address_shows_total_and_newest_rows_while_waiting_for_the_heavy_permit() {
    let world = busy_world(400);
    let mut cfg = tiny_budget_config();
    cfg.heavy_scan_heights = 10;
    cfg.max_heavy_address_jobs = 1;
    let h = Harness::start(world.clone(), cfg);
    let _held = h
        .core()
        .addr
        .heavy
        .clone()
        .acquire_owned()
        .await
        .expect("permit");
    let info = h.chain.address(GENESIS_ADDR).await.expect("partial").value;
    assert_eq!(
        info.scan.total_heights, 400,
        "total is published before the permit"
    );
    // Without a permit a scan reads its first batch, and may read one more before it asks: the
    // answer can be built after either.
    let published = FIRST_BATCH_HEIGHTS as u32..=(FIRST_BATCH_HEIGHTS + BATCH_HEIGHTS) as u32;
    assert!(
        published.contains(&info.scan.scanned_heights),
        "{:?}",
        info.scan
    );
    assert_eq!(
        info.confirmed.funded_count, info.scan.scanned_heights,
        "one payment a height, the newest first"
    );
    tokio::time::sleep(Duration::from_secs(60)).await;
    // Asking again would start a new job with an opening of its own, so look at this one's.
    let script = abyss_core::script::script_of(GENESIS_ADDR).expect("address");
    let sh = ScriptHash::of(script.as_bytes());
    let running = h
        .core()
        .addr
        .jobs
        .lock()
        .get(&sh)
        .map(|job| job.view().scan);
    let later = running.unwrap_or_else(|| {
        let stored = h.store.address_scan(&sh).expect("scan");
        stored.expect("a record")
    });
    assert!(
        published.contains(&later.scanned_heights),
        "nothing beyond the opening while the permit is held: {later:?}"
    );
    let timings = h
        .chain
        .last_address_scan_timings()
        .expect("timings recorded");
    assert_eq!(timings.funding_heights, 400);
}

/// A heavy scan answers once its first rows exist instead of waiting out the whole budget.
#[tokio::test(start_paused = true)]
async fn heavy_address_answers_with_its_first_rows_before_the_budget() {
    let world = busy_world(400);
    let mut cfg = tiny_budget_config();
    cfg.address_budget_ms = 10_000;
    let h = Harness::start(world, cfg);
    let started = tokio::time::Instant::now();
    let view = h.chain.address(GENESIS_ADDR).await.expect("partial").value;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "answered after {:?}",
        started.elapsed()
    );
    assert!(view.scan.scanned_heights > 0, "{:?}", view.scan);
    assert!(!view.scan.complete);
    let history = h
        .chain
        .address_txs(GENESIS_ADDR, None, 50)
        .await
        .expect("history")
        .value;
    assert!(!history.txs.is_empty(), "first rows must be published");
}

/// A light scan still waits for its whole plan, so its answer is complete.
#[tokio::test(start_paused = true)]
async fn light_address_waits_until_its_scan_completes() {
    let world = busy_world(20);
    let mut cfg = tiny_budget_config();
    cfg.address_budget_ms = 10_000;
    let h = Harness::start(world, cfg);
    let view = h.chain.address(GENESIS_ADDR).await.expect("answer").value;
    assert!(view.scan.complete, "{:?}", view.scan);
}
