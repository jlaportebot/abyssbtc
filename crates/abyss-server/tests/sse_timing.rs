//! How long a chain event takes to reach `/api/events` clients over real sockets, with one client
//! that never reads. Not pass/fail: it prints numbers.
//!
//! `cargo test -p abyss-server -j 2 --release --test sse_timing -- --ignored --nocapture`

use abyss_core::api::MempoolStats;
use abyss_server::demo::DemoExplorer;
use abyss_server::{serve, AppState, ServerConfig};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const PORT: u16 = 8_861;
const CLIENTS: usize = 200;
const ROUNDS: usize = 50;

async fn connect(addr: SocketAddr) -> TcpStream {
    let mut tcp = TcpStream::connect(addr).await.expect("connect");
    let request = "GET /api/events HTTP/1.1\r\nHost: localhost\r\n\r\n";
    tcp.write_all(request.as_bytes()).await.expect("request");
    tcp
}

/// Report the arrival time of every `event:` line.
async fn read_events(tcp: TcpStream, seen: mpsc::UnboundedSender<Instant>) {
    let mut lines = BufReader::new(tcp).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.starts_with("event:") && seen.send(Instant::now()).is_err() {
            return;
        }
    }
}

async fn measure(what: &str, seen: &mut mpsc::UnboundedReceiver<Instant>, mut emit: impl FnMut()) {
    let mut delays = Vec::with_capacity(ROUNDS * CLIENTS);
    for _ in 0..ROUNDS {
        let sent = Instant::now();
        emit();
        for _ in 0..CLIENTS {
            let at = tokio::time::timeout(Duration::from_secs(5), seen.recv())
                .await
                .expect("event in time")
                .expect("readers alive");
            delays.push(at.duration_since(sent));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    delays.sort_unstable();
    let at = |q: f64| delays[((delays.len() - 1) as f64 * q) as usize].as_secs_f64() * 1_000.0;
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!(
        "{what} to {CLIENTS} clients: p50 {:.3} ms, p99 {:.3} ms, max {:.3} ms (load {})",
        at(0.5),
        at(0.99),
        at(1.0),
        load.split(' ').next().unwrap_or("?"),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "timing: run by hand"]
async fn sse_delivery_with_a_client_that_never_reads() {
    let cfg = ServerConfig::default();
    let demo = Arc::new(DemoExplorer::new());
    let state = AppState::new(Arc::clone(&demo), &cfg);
    let addr = SocketAddr::from(([127, 0, 0, 1], PORT));
    let listener = TcpListener::bind(addr).await.expect("bind");
    tokio::spawn(async move { serve(listener, state, &cfg, std::future::pending()).await });
    let _stuck = connect(addr).await;
    let (tx, mut seen) = mpsc::unbounded_channel();
    for _ in 0..CLIENTS {
        tokio::spawn(read_events(connect(addr).await, tx.clone()));
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    measure("block event", &mut seen, || {
        demo.mine_block();
    })
    .await;
    let stats = MempoolStats {
        count: 1,
        vsize: 2,
        total_fee: 3,
        min_fee_rate: 1.0,
    };
    measure("mempool event", &mut seen, || {
        demo.announce_mempool_stats(stats);
    })
    .await;
}
