//! A connection that never finishes a request head is closed; requests and streams are not.

use abyss_server::demo::DemoExplorer;
use abyss_server::{serve_with_head_timeout, AppState, ServerConfig, HEADER_READ_TIMEOUT};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SHORT: Duration = Duration::from_millis(300);
const PATIENCE: Duration = Duration::from_secs(10);

async fn start() -> SocketAddr {
    let cfg = ServerConfig::default();
    let state = AppState::new(Arc::new(DemoExplorer::new()), &cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move {
        let forever = std::future::pending();
        serve_with_head_timeout(listener, state, &cfg, SHORT, forever).await
    });
    address
}

/// Connect, send `head`, and wait for the server to close the connection.
async fn closed_after(head: &str) {
    let mut stream = TcpStream::connect(start().await).await.expect("connect");
    stream.write_all(head.as_bytes()).await.expect("send");
    let mut answer = Vec::new();
    let closed = tokio::time::timeout(PATIENCE, stream.read_to_end(&mut answer)).await;
    assert!(closed.is_ok(), "still open after {head:?}");
}

/// Read until the answer holds `needle`.
async fn read_until(stream: &mut TcpStream, needle: &str) {
    let mut text = String::new();
    let mut chunk = [0u8; 4096];
    while !text.contains(needle) {
        let n = tokio::time::timeout(PATIENCE, stream.read(&mut chunk))
            .await
            .expect("answer in time")
            .expect("read");
        assert!(n > 0, "closed before {needle:?}: {text}");
        text.push_str(&String::from_utf8_lossy(&chunk[..n]));
    }
}

#[test]
fn the_server_gives_a_request_head_a_minute() {
    assert_eq!(HEADER_READ_TIMEOUT, Duration::from_secs(60));
}

#[tokio::test]
async fn a_silent_connection_and_an_unfinished_head_are_closed() {
    closed_after("").await;
    closed_after("GET /api/tip HTTP/1.1\r\nHost: 127.0.0.1\r\n").await;
}

#[tokio::test]
async fn a_kept_alive_connection_answers_the_next_request() {
    let mut stream = TcpStream::connect(start().await).await.expect("connect");
    for _ in 0..2 {
        let request = b"GET /api/tip HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        stream.write_all(request).await.expect("send");
        read_until(&mut stream, "\"height\"").await;
        tokio::time::sleep(SHORT / 4).await;
    }
}

#[tokio::test]
async fn an_event_stream_outlives_the_head_timeout() {
    let mut stream = TcpStream::connect(start().await).await.expect("connect");
    let request = b"GET /api/events HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    stream.write_all(request).await.expect("send");
    read_until(&mut stream, "text/event-stream").await;
    let mut chunk = [0u8; 4096];
    let until = tokio::time::Instant::now() + SHORT * 4;
    // Events may arrive; the end of the stream must not.
    while let Ok(read) = tokio::time::timeout_at(until, stream.read(&mut chunk)).await {
        assert!(read.expect("read") > 0, "the stream was closed");
    }
}
