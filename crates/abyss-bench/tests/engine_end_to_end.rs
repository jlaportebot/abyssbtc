//! End-to-end runs of the engine against a tiny local hyper server.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::Duration;

use abyss_bench::args::{Cli, Config};
use abyss_bench::engine;
use abyss_bench::summary::Summary;
use bytes::Bytes;
use clap::Parser;
use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

const RUN_GUARD: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
enum ServerMode {
    Respond(StatusCode),
    DropConnections,
}

async fn respond(
    status: StatusCode,
    _request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let body = Full::new(Bytes::from_static(b"hello from abyss-bench"));
    Ok(Response::builder()
        .status(status)
        .body(body)
        .expect("static response is valid"))
}

async fn spawn_server(mode: ServerMode) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback port");
    let addr = listener.local_addr().expect("listener has an address");
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(mode, stream));
        }
    });
    addr
}

async fn serve(mode: ServerMode, stream: tokio::net::TcpStream) {
    match mode {
        ServerMode::DropConnections => drop(stream),
        ServerMode::Respond(status) => {
            let service = service_fn(move |request| respond(status, request));
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        }
    }
}

async fn bench(url: &str, connections: &str) -> Summary {
    let cli = Cli::try_parse_from([
        "abyss-bench",
        "-c",
        connections,
        "-d",
        "1",
        "--warmup",
        "0",
        url,
    ])
    .expect("arguments parse");
    let config = Config::from_cli(cli).expect("config is valid");
    tokio::time::timeout(RUN_GUARD, engine::run(&config))
        .await
        .expect("benchmark finishes within the guard")
        .expect("engine run succeeds")
}

#[tokio::test]
async fn healthy_server_yields_only_200s_and_ordered_latency() {
    let addr = spawn_server(ServerMode::Respond(StatusCode::OK)).await;
    let summary = bench(&format!("http://{addr}/block/1"), "4").await;

    assert!(summary.total_requests > 0, "no requests completed");
    assert_eq!(
        summary.status_counts.keys().copied().collect::<Vec<_>>(),
        vec![200]
    );
    assert_eq!(
        summary.errors.timeouts + summary.errors.connect + summary.errors.transport,
        0
    );
    assert_eq!(summary.errors.status, 0);
    assert!(summary.bytes_total > 0);
    assert!(!summary.has_transport_errors());
    let latency = &summary.latency_ms;
    assert!(latency.p50 <= latency.p99 && latency.p99 <= latency.max);
}

#[tokio::test]
async fn server_errors_are_counted_as_status_errors_and_run_completes() {
    let addr = spawn_server(ServerMode::Respond(StatusCode::INTERNAL_SERVER_ERROR)).await;
    let summary = bench(&format!("http://{addr}/"), "2").await;

    assert!(summary.total_requests > 0);
    assert_eq!(
        summary.status_counts.get(&500).copied(),
        Some(summary.total_requests)
    );
    assert_eq!(summary.errors.status, summary.total_requests);
    assert!(
        !summary.has_transport_errors(),
        "a 500 is not a transport error"
    );
}

#[tokio::test]
async fn dropped_connections_are_counted_and_run_still_finishes() {
    let addr = spawn_server(ServerMode::DropConnections).await;
    let summary = bench(&format!("http://{addr}/"), "2").await;

    assert_eq!(summary.total_requests, 0);
    assert!(
        summary.errors.connect + summary.errors.transport > 0,
        "dropped connections must be counted"
    );
    assert!(summary.has_transport_errors());
}
