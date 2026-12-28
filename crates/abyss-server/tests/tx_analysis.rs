//! Router tests for `GET /api/tx/{txid}/analysis` over the deterministic `DemoExplorer`.

use abyss_server::demo::{demo_txid, DemoExplorer};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

async fn send(app: &Router, method: Method, uri: &str, headers: &[(&str, &str)]) -> Response<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    app.clone()
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("infallible")
}

async fn get(app: &Router, uri: &str) -> Response<Body> {
    send(app, Method::GET, uri, &[]).await
}

async fn bytes_of(response: Response<Body>) -> Bytes {
    response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
}

async fn json_of(response: Response<Body>) -> serde_json::Value {
    serde_json::from_slice(&bytes_of(response).await).expect("json body")
}

fn header_str<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .map_or("", |v| v.to_str().expect("ascii header"))
}

fn harness() -> (Arc<DemoExplorer>, Router) {
    let cfg = ServerConfig::default();
    let demo = Arc::new(DemoExplorer::new());
    let state = Arc::new(AppState::new(Arc::clone(&demo), &cfg));
    let app = app(Arc::clone(&state), &cfg);
    (demo, app)
}

#[tokio::test]
async fn analysis_returns_json_shape_for_demo_tx() {
    let (_demo, app) = harness();
    let tx = demo_txid(0x01, 1);
    let response = get(&app, &format!("/api/tx/{tx}/analysis")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_str(&response, "content-type"), "application/json");
    assert!(response.headers().contains_key(header::ETAG));
    assert_eq!(header_str(&response, "vary"), "Accept-Encoding");
    let json = json_of(response).await;
    for key in [
        "kind",
        "signals",
        "locktime_kind",
        "witness_discount_vbytes",
        "taproot_keypath_inputs",
        "input_types",
        "output_types",
    ] {
        assert!(json.get(key).is_some(), "analysis lacks {key}: {json}");
    }
}

#[tokio::test]
async fn analysis_coinbase_kind_for_block_first_tx() {
    let (_demo, app) = harness();
    let block_txs = json_of(get(&app, "/api/block/900/txs").await).await;
    let first_txid = block_txs["txs"][0]["txid"].as_str().expect("txid");
    assert!(block_txs["txs"][0]["coinbase"].as_bool().unwrap_or(false));
    let response = get(&app, &format!("/api/tx/{first_txid}/analysis")).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "analysis for {first_txid}"
    );
    let json = json_of(response).await;
    assert_eq!(json["kind"], "coinbase", "unexpected kind: {json}");
    assert!(json["change"].is_null());
    assert!(json["coinjoin"].is_null());
}

#[tokio::test]
async fn analysis_404_for_unknown_txid() {
    let (_demo, app) = harness();
    let response = get(&app, &format!("/api/tx/{}/analysis", demo_txid(0xf0, 0))).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn analysis_etag_and_304() {
    let (_demo, app) = harness();
    let tx = demo_txid(0x01, 1);
    let first = get(&app, &format!("/api/tx/{tx}/analysis")).await;
    assert_eq!(first.status(), StatusCode::OK);
    let etag = header_str(&first, "etag");
    assert!(!etag.is_empty());
    let second = send(
        &app,
        Method::GET,
        &format!("/api/tx/{tx}/analysis"),
        &[("if-none-match", etag)],
    )
    .await;
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
}
