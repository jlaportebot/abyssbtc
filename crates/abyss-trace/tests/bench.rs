//! Throughput of a 5000-node forward trace against an instant in-memory source.

mod common;

use abyss_core::Txid;
use abyss_trace::{start_trace, Direction, TraceParams};
use common::{collect, out, Chain};
use std::sync::Arc;
use std::time::Instant;

const BRANCHING: usize = 3;
const TREE_LEVELS: usize = 9;

/// A full `BRANCHING`-ary tree of spends, `TREE_LEVELS` deep. Returns the root.
fn build_tree(chain: &mut Chain) -> Txid {
    let cb = chain.coinbase(&[out(1_000_000_000, "fund")]);
    let leaf_outs: Vec<_> = (0..BRANCHING)
        .map(|i| out(1_000, &format!("addr{i}")))
        .collect();
    let root = chain.spend(&[(cb, 0)], &leaf_outs);
    let mut level = vec![root];
    for _ in 1..TREE_LEVELS {
        let mut next = Vec::with_capacity(level.len() * BRANCHING);
        for parent in &level {
            for vout in 0..BRANCHING as u32 {
                next.push(chain.spend(&[(*parent, vout)], &leaf_outs));
            }
        }
        level = next;
    }
    root
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "bench: run with --release -- --ignored --nocapture"]
async fn bench_forward_trace_of_5000_nodes() {
    let mut chain = Chain::new();
    let root = build_tree(&mut chain);
    let source = Arc::new(chain.source());
    let mut best_ms = f64::MAX;
    let mut nodes = 0;
    for _ in 0..5 {
        let mut params = TraceParams::new(root);
        (params.direction, params.depth, params.max_nodes) = (Direction::Forward, 8, 5_000);
        params.concurrency = 64;
        let started = Instant::now();
        let rx = start_trace(Arc::clone(&source), params)
            .await
            .expect("starts");
        let trace = collect(rx).await;
        best_ms = best_ms.min(started.elapsed().as_secs_f64() * 1_000.0);
        nodes = trace.nodes.len();
        assert!(trace.done);
    }
    println!("bench: {nodes} nodes, {best_ms:.1} ms best of 5 (release, instant source)");
    assert_eq!(nodes, 5_000);
}
