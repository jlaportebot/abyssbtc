//! Router tests for `GET /api/block/{id}/txs.bin` against `DemoExplorer`.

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

/// Collect every `txs` row of a demo block, paging through the JSON endpoint.
async fn demo_txs(app: &Router, height: u32) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut page = 0;
    loop {
        let json: Value = json_of(
            request(
                app,
                Method::GET,
                &format!("/api/block/{height}/txs?page={page}&per_page=100"),
            )
            .await,
        )
        .await;
        let page_rows = json
            .get("txs")
            .and_then(Value::as_array)
            .expect("txs array");
        if page_rows.is_empty() {
            break;
        }
        rows.extend(page_rows.iter().cloned());
        page += 1;
        assert!(page < 100, "runaway pagination");
    }
    rows
}

#[tokio::test]
async fn pack_matches_demo_txs() {
    let app = harness();
    let blocks: Value = json_of(request(&app, Method::GET, "/api/blocks?limit=10").await).await;
    let block = &blocks
        .as_array()
        .expect("blocks array")
        .get(6)
        .expect("demo has at least 7 blocks");
    let height = block["height"].as_u64().expect("height") as u32;
    assert!(height + 6 <= block_tip(&app).await, "deep block");
    let tx_count = block["tx_count"].as_u64().expect("tx_count") as usize;

    let res = request(&app, Method::GET, &format!("/api/block/{height}/txs.bin")).await;
    assert_eq!(res.status(), StatusCode::OK, "height {height}");
    assert_eq!(header(&res, "content-type"), "application/octet-stream");
    assert_eq!(
        header(&res, "cache-control"),
        "public, max-age=31536000, immutable",
        "deep block is immutable"
    );
    assert!(res.headers().contains_key(header::ETAG), "etag present");
    let bytes = body_bytes(res).await;
    assert_eq!(bytes.len(), 16 + 40 * tx_count, "ABTX v1 length");
    let pack = decode_txpack(&bytes).expect("decodes as ABTX v1");
    assert_eq!(pack.txids.len(), tx_count, "tx count");
    assert!(!pack.effective_rates, "flags 0");

    let rows = demo_txs(&app, height).await;
    assert_eq!(rows.len(), tx_count, "JSON row count");
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(
            pack.txids[i].to_string(),
            row["txid"].as_str().expect("txid hex"),
            "txid {i}"
        );
        assert_eq!(
            pack.vsizes[i],
            row["vsize"].as_u64().expect("vsize") as u32,
            "vsize {i}"
        );
        let fee: Option<u64> = row["fee"].as_u64();
        let want = fee.map_or(0.0, |f| f as f32 / pack.vsizes[i] as f32);
        assert!(
            (pack.fee_rates[i] - want).abs() < 0.001,
            "rate {i}: {} vs {want}",
            pack.fee_rates[i]
        );
    }
    assert_eq!(pack.fee_rates[0], 0.0, "coinbase row rates zero");
}

/// A height the explorer does not know is `404 not_found`.
#[tokio::test]
async fn pack_unknown_height_is_404() {
    let app = harness();
    let res = request(&app, Method::GET, "/api/block/999999/txs.bin").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let body = json_of(res).await;
    assert_eq!(
        body.get("error").and_then(|e| e.get("code")),
        Some(&Value::from("not_found"))
    );
}

/// An id that is neither a height nor a block hash is `400 bad_request`.
#[tokio::test]
async fn pack_bad_id_is_400() {
    let app = harness();
    let res = request(&app, Method::GET, "/api/block/zzz/txs.bin").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body = json_of(res).await;
    assert_eq!(
        body.get("error").and_then(|e| e.get("code")),
        Some(&Value::from("bad_request"))
    );
}

/// `ETag` + `If-None-Match` returns `304` with an empty body.
#[tokio::test]
async fn pack_etag_returns_304() {
    let app = harness();
    let blocks: Value = json_of(request(&app, Method::GET, "/api/blocks?limit=1").await).await;
    let height = blocks
        .as_array()
        .expect("blocks array")
        .first()
        .expect("tip block")["height"]
        .as_u64()
        .expect("height") as u32;
    let first = request(&app, Method::GET, &format!("/api/block/{height}/txs.bin")).await;
    assert_eq!(first.status(), StatusCode::OK);
    let etag = header(&first, "etag");
    assert!(!etag.is_empty());
    let second = request_with_header(
        &app,
        Method::GET,
        &format!("/api/block/{height}/txs.bin"),
        header::IF_NONE_MATCH.as_str(),
        &etag,
    )
    .await;
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    assert!(body_bytes(second).await.is_empty());
}

/// The tip block is served with a short lifetime, not as immutable.
#[tokio::test]
async fn pack_tip_block_is_not_immutable() {
    let app = harness();
    let blocks: Value = json_of(request(&app, Method::GET, "/api/blocks?limit=1").await).await;
    let height = blocks
        .as_array()
        .expect("blocks array")
        .first()
        .expect("tip block")["height"]
        .as_u64()
        .expect("height") as u32;
    let res = request(&app, Method::GET, &format!("/api/block/{height}/txs.bin")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_ne!(
        header(&res, "cache-control"),
        "public, max-age=31536000, immutable"
    );
}

/// Height of the demo chain tip.
async fn block_tip(app: &Router) -> u32 {
    let blocks: Value = json_of(request(app, Method::GET, "/api/blocks?limit=1").await).await;
    blocks
        .as_array()
        .expect("blocks array")
        .first()
        .expect("tip block")["height"]
        .as_u64()
        .expect("height") as u32
}

/// Status and body of a `txs.bin` request.
async fn payload(app: &Router, uri: &str) -> (StatusCode, Bytes) {
    let request = Request::builder()
        .uri(uri)
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("infallible");
    let status = response.status();
    let body = response.into_body().collect().await.expect("body");
    (status, body.to_bytes())
}

#[tokio::test]
async fn optional_sections_are_sent_only_when_asked_for() {
    let cfg = ServerConfig::default();
    let state = AppState::new(Arc::new(DemoExplorer::new()), &cfg);
    let app = app(state, &cfg);
    for base in ["/api/block/500/txs.bin", "/api/mempool/blocks/0/txs.bin"] {
        let (_, plain) = payload(&app, base).await;
        let n = decode_txpack(&plain).expect("plain").txids.len();
        assert_eq!(plain.len(), 16 + 40 * n, "{base}");
        let (status, full) = payload(&app, &format!("{base}?with=values,links")).await;
        assert_eq!(status, StatusCode::OK);
        let full = decode_txpack(&full).expect("full");
        assert_eq!(full.values.len(), n);
        assert!(!full.spends.is_empty());
        let (_, values) = payload(&app, &format!("{base}?with=values")).await;
        assert_eq!(values.len(), 16 + 48 * n);
        // Cached apart: the plain list is still the plain one.
        assert_eq!(payload(&app, base).await.1, plain);
        for bad in ["?with=fees", "?with=values,", "?with="] {
            let (status, _) = payload(&app, &format!("{base}{bad}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{base}{bad}");
        }
    }
}
