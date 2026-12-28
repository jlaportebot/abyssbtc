//! HTTP tests for `/api/pools` and `/api/pool/:slug` over the deterministic `DemoExplorer`.

use abyss_server::demo::{DemoExplorer, DEMO_TIP_HEIGHT};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

fn harness() -> Router {
    let demo = Arc::new(DemoExplorer::new());
    let cfg = ServerConfig::default();
    app(AppState::new(demo, &cfg), &cfg)
}

/// Status, `Cache-Control` and JSON body of a GET.
async fn get(app: &Router, uri: &str) -> (StatusCode, String, Value) {
    let request = Request::builder()
        .uri(uri)
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("infallible");
    let status = response.status();
    let cache = response
        .headers()
        .get("cache-control")
        .map_or("", |v| v.to_str().expect("ascii"))
        .to_owned();
    let body = response.into_body().collect().await.expect("body");
    let json = serde_json::from_slice(&body.to_bytes()).expect("json");
    (status, cache, json)
}

#[tokio::test]
async fn pools_default_to_1008_blocks_and_add_up() {
    let app = harness();
    let (status, cache, body) = get(&app, "/api/pools").await;
    assert_eq!((status, cache.as_str()), (StatusCode::OK, "no-cache"));
    assert_eq!(body["to"].as_u64(), Some(u64::from(DEMO_TIP_HEIGHT)));
    let pools = body["pools"].as_array().expect("pools");
    let blocks: u64 = pools.iter().map(|p| p["blocks"].as_u64().expect("n")).sum();
    assert_eq!(body["blocks"].as_u64(), Some(blocks));
    assert_eq!(blocks, 1_001, "the demo chain is shorter than the window");
    assert_eq!(pools[0]["slug"], "foundry-usa");
    assert_eq!(pools.last().expect("some")["slug"], "unknown");
}

#[tokio::test]
async fn pools_agree_with_the_block_series() {
    let app = harness();
    let (_, _, body) = get(&app, "/api/pools?blocks=16").await;
    let from = DEMO_TIP_HEIGHT - 15;
    let (_, _, series) = get(&app, &format!("/api/blocks/stats?from={from}")).await;
    let foundry = series["pools"]
        .as_array()
        .expect("names")
        .iter()
        .position(|n| n == "Foundry USA")
        .expect("listed") as u64;
    let mined = series["pool"]
        .as_array()
        .expect("indices")
        .iter()
        .filter(|i| i.as_u64() == Some(foundry))
        .count();
    assert_eq!(body["pools"][0]["blocks"].as_u64(), Some(mined as u64));
}

#[tokio::test]
async fn pool_detail_lists_rules_windows_and_blocks() {
    let app = harness();
    let (status, cache, body) = get(&app, "/api/pool/foundry-usa?limit=3").await;
    assert_eq!((status, cache.as_str()), (StatusCode::OK, "no-cache"));
    assert_eq!(body["name"], "Foundry USA");
    assert!(!body["addresses"].as_array().expect("addresses").is_empty());
    let windows: Vec<u64> = body["windows"]
        .as_array()
        .expect("windows")
        .iter()
        .map(|w| w["window"].as_u64().expect("n"))
        .collect();
    assert_eq!(windows, [144, 1_008, 4_032]);
    let blocks = body["blocks"].as_array().expect("blocks");
    assert_eq!(blocks.len(), 3);
    assert!(
        blocks[0]["match_rate"].as_f64().is_some(),
        "recent blocks are audited"
    );
    assert!(body["avg_match_rate"].as_f64().is_some());
    let (_, _, longer) = get(&app, "/api/pool/foundry-usa?limit=100").await;
    assert_eq!(longer["avg_match_rate"], body["avg_match_rate"]);
    assert_eq!(longer["audited_blocks"], body["audited_blocks"]);
    assert!(
        body["audited_blocks"].as_u64() > Some(3),
        "more than are listed"
    );
}

#[tokio::test]
async fn pool_errors_use_the_usual_shape() {
    let app = harness();
    for (uri, expected) in [
        ("/api/pool/no-such-pool", StatusCode::NOT_FOUND),
        ("/api/pool/bad%20slug", StatusCode::NOT_FOUND),
        ("/api/pool/foundry-usa?limit=0", StatusCode::BAD_REQUEST),
        ("/api/pool/foundry-usa?limit=101", StatusCode::BAD_REQUEST),
        ("/api/pools?blocks=0", StatusCode::BAD_REQUEST),
        ("/api/pools?blocks=4033", StatusCode::BAD_REQUEST),
        ("/api/pools?blocks=x", StatusCode::BAD_REQUEST),
    ] {
        let (status, _, body) = get(&app, uri).await;
        assert_eq!(status, expected, "{uri}");
        assert!(body["error"]["code"].is_string(), "{uri}: {body}");
    }
}
