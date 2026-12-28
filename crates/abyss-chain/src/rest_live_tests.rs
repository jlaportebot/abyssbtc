//! Live: for real blocks of the node, REST beside the raw block says what `getblock 3` says.
//! Read-only. `scripts/ps4-test.sh abyss-chain rest_live --nocapture` runs it with
//! `ABYSS_RPC_URL`, `ABYSS_RPC_USER` and `ABYSS_RPC_PASS`; the node needs `rest=1`.

use crate::real::CoreSources;
use crate::sources::{ResolvedTx, StatsSource};
use crate::spent::resolved_from_spent;
use abyss_core::BlockHash;
use abyss_net::rpc::RpcConfig;
use abyss_net::{connect, P2pConfig, RpcClient};
use std::time::Instant;

/// The first spend, the SegWit and Taproot activations, and the block measured for the brief.
const HEIGHTS: [u32; 4] = [170, 481_824, 709_632, 970_010];
/// Nothing listens here: the test needs no P2P peer.
const NO_PEER: &str = "127.0.0.1:1";

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

/// What both ways must agree on: REST does not tell the heights of the spent outputs.
fn without_heights(mut resolved: Vec<ResolvedTx>) -> Vec<ResolvedTx> {
    resolved
        .iter_mut()
        .for_each(|tx| tx.prevout_heights = Vec::new());
    resolved
}

async fn compare(rpc: &RpcClient, sources: &CoreSources, height: u32) {
    let hash: BlockHash = rpc.getblockhash(height).await.expect("hash");
    let started = Instant::now();
    let (spent, raw) = tokio::join!(sources.block_spent(&hash), rpc.getblock_raw(&hash));
    let spent = spent.expect("rest").expect("the node has rest=1");
    let by_rest = resolved_from_spent(&raw.expect("raw"), height, spent).expect("fits");
    let rest_time = started.elapsed();
    let by_v3 = sources.block_resolved(&hash).await.expect("v3");
    let v3_time = started.elapsed() - rest_time;
    eprintln!(
        "block {height}: {} txs, rest and raw {rest_time:?}, getblock 3 {v3_time:?}",
        by_rest.len()
    );
    assert_eq!(by_rest.len(), by_v3.len(), "block {height}");
    for (rest, v3) in by_rest.iter().zip(without_heights(by_v3)) {
        assert_eq!(rest, &v3, "block {height}");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: Core RPC with rest=1"]
async fn rest_live_agrees_with_getblock_3() {
    let config = RpcConfig::new(
        env("ABYSS_RPC_URL"),
        env("ABYSS_RPC_USER"),
        env("ABYSS_RPC_PASS"),
    );
    let rpc = RpcClient::new(config).expect("rpc");
    let (p2p, _events) = connect(NO_PEER.parse().expect("address"), P2pConfig::default());
    let sources = CoreSources::new(rpc.clone(), p2p);
    for height in HEIGHTS {
        compare(&rpc, &sources, height).await;
    }
}
