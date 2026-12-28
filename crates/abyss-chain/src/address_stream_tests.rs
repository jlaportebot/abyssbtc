//! `summary` events during a scan: each counts the rows sent before it.

use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::explorer::{AddressStreamEvent, Explorer};
use abyss_core::script::address_of;
use abyss_core::{OutPoint, ScriptHash, Txid};
use bitcoin::hashes::Hash;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// The script paid.
const PAID: u8 = 7;
/// Payments of one stretch of blocks that have rows.
const PAYMENTS: u32 = 8;
/// Index heights without an output between two stretches: several batches with nothing new.
const QUIET: u32 = 40;
const BLOCK_DELAY: Duration = Duration::from_secs(1);
/// The least time between two summaries of a running scan.
const APART: Duration = Duration::from_secs(2);

fn address() -> String {
    address_of(script(PAID).as_bytes()).expect("address")
}

fn coin(n: u32) -> OutPoint {
    let mut txid = [0x33; 32];
    txid[..4].copy_from_slice(&n.to_le_bytes());
    OutPoint {
        txid: Txid::from_byte_array(txid),
        vout: 0,
    }
}

/// Blocks in the order of `stretches`: `true` pays the address, `false` only makes the index
/// name the height.
fn world_of(stretches: &[(bool, u32)]) -> Arc<World> {
    let world = World::synthetic(3);
    let sh = ScriptHash::of(script(PAID).as_bytes());
    let mut n = 0;
    for &(paying, blocks) in stretches {
        for _ in 0..blocks {
            n += 1;
            let paid = pay(&[coin(n)], &[(&script(PAID), 1_000)]);
            let txs = if paying { vec![paid] } else { Vec::new() };
            let (height, _) = world.push_block(txs);
            if !paying {
                world.add_false_funding(sh, height);
            }
        }
    }
    world
}

/// What a stream said, seen from its consumer.
#[derive(Default)]
struct Seen {
    /// Per summary: when it came, its `tx_count` and the confirmed rows sent before it.
    summaries: Vec<(Instant, u32, usize)>,
    /// The last events, oldest first.
    tail: Vec<&'static str>,
}

async fn follow(world: Arc<World>) -> Seen {
    let h = Harness::start(Arc::clone(&world), test_config());
    *world.block_delay.lock() = BLOCK_DELAY;
    let mut rx = h.chain.address_stream(&address()).expect("stream");
    let (mut seen, mut rows) = (Seen::default(), HashSet::new());
    while let Some(event) = rx.recv().await {
        seen.tail.push(match event {
            AddressStreamEvent::Progress(_) => "progress",
            AddressStreamEvent::Txs(txs) => {
                rows.extend(txs.iter().filter(|t| t.height.is_some()).map(|t| t.txid));
                "txs"
            }
            AddressStreamEvent::Summary(info) => {
                let count = info.confirmed.tx_count;
                seen.summaries.push((Instant::now(), count, rows.len()));
                "summary"
            }
            AddressStreamEvent::Done => "done",
        });
    }
    seen
}

#[tokio::test(start_paused = true)]
async fn every_stretch_of_rows_is_followed_by_a_summary_that_counts_them() {
    let seen = follow(world_of(&[
        (true, PAYMENTS),
        (false, QUIET),
        (true, PAYMENTS),
        (false, QUIET),
        (true, PAYMENTS),
    ]))
    .await;
    for &(_, counted, sent) in &seen.summaries {
        assert_eq!(counted as usize, sent);
    }
    // Newest first: a pair follows each stretch, long before the next one is read.
    let counts: Vec<u32> = seen.summaries.iter().map(|s| s.1).collect();
    for stretch in 1..=3 {
        assert!(counts.contains(&(stretch * PAYMENTS)), "{counts:?}");
    }
    let during = &seen.summaries[..seen.summaries.len() - 1];
    for pair in during.windows(2) {
        assert!(pair[1].0 - pair[0].0 >= APART, "{counts:?}");
    }
    assert!(seen.tail.ends_with(&["summary", "done"]));
}

#[tokio::test(start_paused = true)]
async fn a_scan_that_finds_nothing_gives_one_summary_at_its_end() {
    let seen = follow(world_of(&[(false, QUIET)])).await;
    assert_eq!(seen.summaries.len(), 1);
    assert!(seen.tail.ends_with(&["summary", "done"]));
}
