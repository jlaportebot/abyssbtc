//! A lookup its caller gave up on (an exposure's deadline or cancellation) starts nothing more.

use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::{Explorer, OutPoint};
use bitcoin::hashes::Hash;
use std::sync::Arc;
use std::time::Duration;

/// Outputs of the looked-up transaction, each spent in its own block.
const SPENDERS: u32 = 20;

#[tokio::test(start_paused = true)]
async fn an_abandoned_outspend_lookup_starts_no_further_block_fetches() {
    let world = Arc::new(World::synthetic(1));
    let funding = OutPoint {
        txid: bitcoin::Txid::from_byte_array([9; 32]),
        vout: 0,
    };
    let paid = script(1);
    let outputs: Vec<_> = (0..SPENDERS).map(|_| (&paid, 500)).collect();
    let (height, _) = world.push_block(vec![pay(&[funding], &outputs)]);
    for vout in 0..SPENDERS {
        let spent = world.outpoint(height, 1, vout);
        world.push_block(vec![pay(&[spent], &[(&script(2), 400)])]);
    }
    let h = Harness::start(Arc::clone(&world), test_config());
    let txid = world.txid(height, 1);
    h.chain.tx(txid).await.expect("tx");
    let before = world.total_fetches();
    *world.block_delay.lock() = Duration::from_secs(60);

    let waited = tokio::time::timeout(Duration::from_secs(1), h.chain.tx_outspends(txid)).await;
    assert!(waited.is_err(), "the lookup outlasts its caller");
    let in_flight = world.total_fetches() - before;
    assert!(
        (1..=h.core().cfg.fetch_concurrency).contains(&in_flight),
        "{in_flight}"
    );

    tokio::time::sleep(Duration::from_secs(3_600)).await;
    assert_eq!(world.total_fetches() - before, in_flight);
}
