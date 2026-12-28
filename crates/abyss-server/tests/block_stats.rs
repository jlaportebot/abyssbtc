//! HTTP tests for `GET /api/blocks/stats` over the deterministic `DemoExplorer`.

use abyss_server::demo::DemoExplorer;
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use std::sync::Arc;
use std::time::Instant;
use tower::ServiceExt;

const TIP: u32 = 1000;

fn harness() -> Router {
    let demo = Arc::new(DemoExplorer::new());
    let state = AppState::new(demo, &ServerConfig::default());
    app(state, &ServerConfig::default())
}

async fn send(app: &Router, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(uri)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("infallible")
}

async fn bytes_of(response: axum::http::Response<Body>) -> Bytes {
    response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
}

async fn json_of(response: axum::http::Response<Body>) -> serde_json::Value {
    serde_json::from_slice(&bytes_of(response).await).expect("json body")
}

#[tokio::test]
async fn series_covers_every_demo_block_with_expected_shape() {
    let app = harness();
    let began = Instant::now();
    let body = bytes_of(send(&app, "/api/blocks/stats?from=0&to=4031").await).await;
    let elapsed = began.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(100),
        "{elapsed:?}"
    );
    let value: serde_json::Value = serde_json::from_slice(&body).expect("json body");
    let heights = value["height"].as_array().expect("height array");
    assert_eq!(
        heights.len(),
        TIP as usize + 1,
        "every demo block 0..={TIP}"
    );
    assert_eq!(value["time"].as_array().unwrap().len(), heights.len());
    assert_eq!(value["tx_count"].as_array().unwrap().len(), heights.len());
    assert_eq!(value["size"].as_array().unwrap().len(), heights.len());
    assert_eq!(value["weight"].as_array().unwrap().len(), heights.len());
    assert_eq!(value["fees"].as_array().unwrap().len(), heights.len());
    assert_eq!(value["subsidy"].as_array().unwrap().len(), heights.len());
    assert_eq!(
        value["fee_rate_avg"].as_array().unwrap().len(),
        heights.len()
    );
    assert_eq!(
        value["fee_rate_p10"].as_array().unwrap().len(),
        heights.len()
    );
    assert_eq!(
        value["fee_rate_p50"].as_array().unwrap().len(),
        heights.len()
    );
    assert_eq!(
        value["fee_rate_p90"].as_array().unwrap().len(),
        heights.len()
    );
    assert_eq!(value["exact"].as_array().unwrap().len(), heights.len());
    assert_eq!(value["pool"].as_array().unwrap().len(), heights.len());
    // The demo rotates through real pools, in first-seen order; unidentified blocks index -1.
    assert_eq!(
        value["pools"].as_array().unwrap(),
        &["Foundry USA", "AntPool", "ViaBTC", "F2Pool"].map(|p| serde_json::json!(p))
    );
    for (i, h) in heights.iter().enumerate() {
        assert_eq!(h.as_u64().expect("height number"), i as u64);
    }
}

#[tokio::test]
async fn omitted_range_defaults_to_tip_minus_1007() {
    let app = harness();
    let value = json_of(send(&app, "/api/blocks/stats").await).await;
    let heights = value["height"].as_array().expect("height array");
    let from = TIP.saturating_sub(1007);
    assert_eq!(heights.len(), (TIP as usize - from as usize) + 1);
    assert_eq!(heights.first().unwrap().as_u64(), Some(from as u64));
    assert_eq!(heights.last().unwrap().as_u64(), Some(TIP as u64));
}

#[tokio::test]
async fn series_matches_per_block_summary() {
    let app = harness();
    let series = json_of(send(&app, "/api/blocks/stats?from=100&to=100").await).await;
    let row = series.as_object().expect("object");
    let block = json_of(send(&app, "/api/block/100").await).await;
    let b = block.as_object().expect("object");
    // Series fields are vectors; take the single row at index 0.
    assert_eq!(
        row["height"].as_array().expect("height array")[0],
        b["height"]
    );
    assert_eq!(
        row["fee_rate_avg"].as_array().expect("fee_rate_avg array")[0],
        b["stats"]["fee_rate_avg"]
    );
    assert_eq!(
        row["fees"].as_array().expect("fees array")[0],
        b["stats"]["fees"]
    );
    assert_eq!(
        row["subsidy"].as_array().expect("subsidy array")[0],
        b["stats"]["subsidy"]
    );
    // `exact = false` is omitted from the block JSON, so a missing key
    // means false.
    assert_eq!(
        row["exact"].as_array().expect("exact array")[0],
        b["stats"]
            .get("exact")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    );
    // `pool` indexes `pools`; look the row's pool name up in `pools`.
    let index = row["pool"].as_array().expect("pool array")[0]
        .as_i64()
        .expect("pool index") as usize;
    assert_eq!(series["pools"][index], b["pool"]);
}

#[tokio::test]
async fn bad_ranges_are_400() {
    let app = harness();
    for uri in [
        "/api/blocks/stats?from=10&to=5",
        "/api/blocks/stats?from=0&to=4032",
        // The widest range: its length does not fit in a u32.
        "/api/blocks/stats?from=0&to=4294967295",
        "/api/blocks/stats.csv?from=0&to=4294967295",
        "/api/blocks/stats?from=x&to=1",
        "/api/blocks/stats?from=1&to=y",
    ] {
        let response = send(&app, uri).await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{uri} must be 400"
        );
        let body: serde_json::Value = json_of(response).await;
        assert_eq!(body["error"]["code"], "bad_request", "{uri}");
    }
}

#[tokio::test]
async fn cache_control_is_no_cache() {
    let app = harness();
    let response = send(&app, "/api/blocks/stats?from=0&to=5").await;
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-cache"
    );
}

#[tokio::test]
async fn stats_report_how_many_blocks_of_the_window_are_exact() {
    let app = harness();
    let series = json_of(send(&app, "/api/blocks/stats?from=0&to=4031").await).await;
    let flags = series["exact"].as_array().expect("exact array");
    let exact = flags.iter().filter(|flag| *flag == true).count();
    let stats = json_of(send(&app, "/api/stats").await).await;
    assert_eq!(
        stats["block_stats"],
        serde_json::json!({ "from": 0, "to": TIP, "known": TIP + 1, "exact": exact })
    );
}
