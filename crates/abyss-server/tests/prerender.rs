//! After a new block the home page's answers are rendered before anyone asks.

use abyss_server::demo::DemoExplorer;
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const PATHS: [&str; 3] = [
    "/api/blocks?limit=12",
    "/api/pools?blocks=1008",
    "/api/mempool/history?range=24h",
];
/// With the clock paused, a sleep ends only once every task and blocking job is idle, so the
/// pre-rendering is over when it returns, however loaded the machine is.
const RENDER_TIME: Duration = Duration::from_millis(100);

async fn cache_outcome(app: &Router, path: &str) -> String {
    let request = Request::get(path)
        .header(header::ACCEPT_ENCODING, "br")
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("answer");
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    let timing = response.headers().get("server-timing").expect("timing");
    timing.to_str().expect("ascii").to_owned()
}

#[tokio::test(start_paused = true)]
async fn home_answers_are_cached_before_the_first_request_after_a_block() {
    let demo = Arc::new(DemoExplorer::new());
    let cfg = ServerConfig::default();
    let state = AppState::new(Arc::clone(&demo), &cfg);
    let app = app(state, &cfg);
    demo.mine_block();
    tokio::time::sleep(RENDER_TIME).await;
    for path in PATHS {
        let timing = cache_outcome(&app, path).await;
        assert!(timing.contains("hit"), "{path}: {timing}");
    }
}

/// Blocks mined by the cost measurement.
const COST_BLOCKS: u32 = 50;
/// Long enough for one demo render on a loaded machine.
const SETTLE: Duration = Duration::from_millis(200);

/// CPU time of this process so far, from `/proc/self/stat` (in 10 ms ticks).
fn cpu_time() -> Duration {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("stat");
    let fields = stat.rsplit_once(") ").expect("comm").1;
    // `utime` and `stime`: fields 14 and 15, counted from `pid`; `fields` starts at field 3.
    let ticks: u64 = fields
        .split(' ')
        .skip(11)
        .take(2)
        .map(|f| f.parse::<u64>().expect("ticks"))
        .sum();
    Duration::from_millis(ticks * 10)
}

/// `cargo test -p abyss-server -j 2 --release --test prerender -- --ignored --nocapture`
#[tokio::test]
#[ignore = "timing: run by hand"]
async fn timing_cpu_cost_of_one_render() {
    let demo = Arc::new(DemoExplorer::new());
    let cfg = ServerConfig::default();
    let app = app(AppState::new(Arc::clone(&demo), &cfg), &cfg);
    tokio::time::sleep(SETTLE).await;
    let (cpu, calls) = (cpu_time(), demo.calls());
    for _ in 0..COST_BLOCKS {
        demo.mine_block();
        tokio::time::sleep(SETTLE).await;
    }
    let per_block = (cpu_time() - cpu) / COST_BLOCKS;
    println!(
        "render: {per_block:?} CPU per block, {} explorer calls per block",
        (demo.calls() - calls) / u64::from(COST_BLOCKS)
    );
    for path in measured_paths() {
        let request = Request::get(path).body(Body::empty()).expect("request");
        let response = app.clone().oneshot(request).await.expect("answer");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        println!("{path}: {} bytes", body.expect("body").len());
    }
}

/// The paths measured; a unit test keeps the server's list equal to the frontend's.
fn measured_paths() -> [&'static str; 8] {
    [
        "/api/tip",
        "/api/blocks?limit=12",
        "/api/mempool",
        "/api/fees",
        "/api/network",
        "/api/pools?blocks=1008",
        "/api/mempool/history?range=24h",
        "/api/mempool/blocks/0/txs.bin?only=rates",
    ]
}
