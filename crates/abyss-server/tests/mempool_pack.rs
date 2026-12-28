//! Router tests for `GET /api/mempool/blocks/{n}/txs.bin` against `DemoExplorer`.

use abyss_core::txpack::decode_txpack;
use abyss_server::demo::DemoExplorer;
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

fn harness() -> Router {
    let cfg = ServerConfig::default();
    let explorer = Arc::new(DemoExplorer::new());
    let state = AppState::new(Arc::clone(&explorer), &cfg);
    app(Arc::clone(&state), &cfg)
}

async fn request(app: &Router, method: Method, uri: &str) -> http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::ACCEPT, "application/octet-stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("router request")
}

async fn request_with_header(
    app: &Router,
    method: Method,
    uri: &str,
    name: &str,
    value: &str,
) -> http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(name, value)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("router request")
}

async fn body_bytes(res: http::Response<Body>) -> Bytes {
    BodyExt::collect(res.into_body())
        .await
        .expect("response body")
        .to_bytes()
}

fn header(res: &http::Response<Body>, name: &str) -> String {
    res.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .expect("header {name} present")
        .to_owned()
}

async fn json_of(res: http::Response<Body>) -> Value {
    serde_json::from_slice(&body_bytes(res).await).expect("json body")
}

#[tokio::test]
async fn pack_matches_demo_block() {
    let app = harness();
    let info: Value = json_of(request(&app, Method::GET, "/api/mempool").await).await;
    let blocks = info
        .get("projected_blocks")
        .and_then(Value::as_array)
        .expect("projected_blocks array");
    assert!(blocks.len() >= 2, "demo must project at least two blocks");
    for (i, block) in blocks.iter().enumerate() {
        let n = block.get("n_tx").and_then(Value::as_u64).expect("n_tx") as usize;
        let res = request(
            &app,
            Method::GET,
            &format!("/api/mempool/blocks/{i}/txs.bin"),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK, "block {i}");
        assert_eq!(header(&res, "content-type"), "application/octet-stream");
        assert_eq!(header(&res, "cache-control"), "no-cache");
        assert!(res.headers().contains_key(header::ETAG), "block {i} etag");
        let bytes = body_bytes(res).await;
        assert_eq!(bytes.len(), 16 + 40 * n, "block {i} length");
        let pack = decode_txpack(&bytes).expect("block {i} decodes as ABTX v1");
        assert_eq!(pack.txids.len(), n, "block {i} tx count");
        assert!(pack.effective_rates, "block {i} effective_rates flag");
        let vsize_sum: u64 = pack.vsizes.iter().map(|v| u64::from(*v)).sum();
        assert_eq!(
            vsize_sum,
            block.get("vsize").and_then(Value::as_u64).expect("vsize"),
            "block {i} vsize sum"
        );
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        for rate in &pack.fee_rates {
            min = min.min(*rate);
            max = max.max(*rate);
        }
        let fmin = block
            .get("fee_range")
            .and_then(|r| r[0].as_f64())
            .expect("fee_range min") as f32;
        let fmax = block
            .get("fee_range")
            .and_then(|r| r[1].as_f64())
            .expect("fee_range max") as f32;
        assert!((min - fmin).abs() < 0.01, "block {i} min rate");
        assert!((max - fmax).abs() < 0.01, "block {i} max rate");
    }
}

#[tokio::test]
async fn pack_past_the_end_is_404() {
    let app = harness();
    let info: Value = json_of(request(&app, Method::GET, "/api/mempool").await).await;
    let n = info
        .get("projected_blocks")
        .and_then(Value::as_array)
        .expect("projected_blocks array")
        .len();
    let res = request(
        &app,
        Method::GET,
        &format!("/api/mempool/blocks/{n}/txs.bin"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let body: Value = json_of(res).await;
    assert_eq!(
        body.get("error").and_then(|e| e.get("code")),
        Some(&Value::from("not_found"))
    );
}

#[tokio::test]
async fn non_numeric_index_is_400() {
    let app = harness();
    let res = request(&app, Method::GET, "/api/mempool/blocks/x/txs.bin").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = json_of(res).await;
    assert_eq!(
        body.get("error").and_then(|e| e.get("code")),
        Some(&Value::from("bad_request"))
    );
}

#[tokio::test]
async fn pack_etag_returns_304() {
    let app = harness();
    let first = request(&app, Method::GET, "/api/mempool/blocks/0/txs.bin").await;
    assert_eq!(first.status(), StatusCode::OK);
    let etag = header(&first, "etag");
    assert!(!etag.is_empty());
    let second = request_with_header(
        &app,
        Method::GET,
        "/api/mempool/blocks/0/txs.bin",
        header::IF_NONE_MATCH.as_str(),
        &etag,
    )
    .await;
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    assert!(body_bytes(second).await.is_empty());
}

#[tokio::test]
async fn only_rates_leaves_the_txids_out() {
    let app = harness();
    let path = "/api/mempool/blocks/0/txs.bin";
    let full = body_bytes(request(&app, Method::GET, path).await).await;
    let res = request(&app, Method::GET, &format!("{path}?only=rates")).await;
    assert_eq!(res.status(), StatusCode::OK);
    let etag = header(&res, "etag");
    let slim = body_bytes(res).await;
    let n = u32::from_le_bytes(full[8..12].try_into().unwrap()) as usize;
    assert_eq!(slim.len(), 16 + 8 * n);
    assert_eq!(slim[12], full[12] | 8, "flag bit 3: txids omitted");
    assert_eq!(&slim[16..], &full[16..16 + 8 * n], "vsizes and rates");
    let decoded = decode_txpack(&slim).expect("slim pack");
    assert_eq!((decoded.vsizes.len(), decoded.txids.len()), (n, 0));
    let uri = format!("{path}?only=rates");
    let again = request_with_header(&app, Method::GET, &uri, "if-none-match", &etag).await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn only_takes_rates_alone_and_only_on_projected_blocks() {
    let app = harness();
    for uri in [
        "/api/mempool/blocks/0/txs.bin?only=txids",
        "/api/mempool/blocks/0/txs.bin?only=",
        "/api/mempool/blocks/0/txs.bin?only=rates&with=values",
        "/api/block/800000/txs.bin?only=rates",
    ] {
        let res = request(&app, Method::GET, uri).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{uri}");
    }
}
