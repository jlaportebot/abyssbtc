//! Router tests for point-in-time balances over the deterministic `DemoExplorer`.

use abyss_server::demo::{DemoExplorer, BASE_TIME, BLOCK_SPACING, DEMO_TIP_HEIGHT};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const A: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";
const B: &str = "1PzVut5X6Nx7Mv4JHHKPtVM9Jr9LJ4Rbry";
const C: &str = "3C9sAKXrBVpJVe3b738yik4LPHpPmceBgd";

fn router() -> Router {
    let cfg = ServerConfig::default();
    let state = AppState::new(Arc::new(DemoExplorer::new()), &cfg);
    app(state, &cfg)
}

/// Status, `Cache-Control` and JSON body.
async fn call(method: Method, uri: &str, body: Body) -> (StatusCode, String, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .expect("request");
    let response = router().oneshot(request).await.expect("infallible");
    let status = response.status();
    let cache = response
        .headers()
        .get(header::CACHE_CONTROL)
        .map_or("", |v| v.to_str().expect("ascii"))
        .to_owned();
    let bytes = response.into_body().collect().await.expect("body");
    let json = serde_json::from_slice(&bytes.to_bytes()).expect("json body");
    (status, cache, json)
}

async fn balance(query: &str) -> (StatusCode, String, Value) {
    let uri = format!("/api/address/{A}/balance{query}");
    call(Method::GET, &uri, Body::empty()).await
}

async fn balances(body: &Value) -> (StatusCode, String, Value) {
    call(Method::POST, "/api/balances", Body::from(body.to_string())).await
}

fn number(value: &Value) -> u64 {
    value.as_u64().expect("unsigned number")
}

#[tokio::test]
async fn balance_at_the_tip_a_height_and_a_time() {
    let (status, cache, tip) = balance("").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cache, "no-cache");
    assert_eq!(number(&tip["height"]), u64::from(DEMO_TIP_HEIGHT));
    let (status, cache, half) = balance("?height=500").await;
    assert_eq!(status, StatusCode::OK);
    assert!(cache.contains("immutable"), "{cache}");
    assert_eq!(
        number(&half["balance"]),
        number(&half["funded_sum"]) - number(&half["spent_sum"])
    );
    assert!(number(&half["tx_count"]) <= number(&tip["tx_count"]));
    let time = BASE_TIME + 500 * BLOCK_SPACING + 1;
    let (_, _, by_time) = balance(&format!("?time={time}")).await;
    assert_eq!(by_time, half);
}

#[tokio::test]
async fn balance_rejects_points_outside_the_chain() {
    let bad = [
        "?height=1001",
        "?time=1000",
        "?height=1&time=1800000000",
        "?height=x",
    ];
    for query in bad {
        assert_eq!(balance(query).await.0, StatusCode::BAD_REQUEST, "{query}");
    }
}

#[tokio::test]
async fn batch_answers_in_request_order_after_one_block() {
    let (status, cache, out) = balances(&json!({"addresses": [A, B, C], "height": 900})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cache, "no-cache");
    assert_eq!(number(&out["height"]), 900);
    let items = out["items"].as_array().expect("items");
    let order: Vec<&str> = items.iter().filter_map(|i| i["address"].as_str()).collect();
    assert_eq!(order, [A, B, C]);
    assert!(items.iter().all(|i| number(&i["height"]) == 900));
    let sum: u64 = items.iter().map(|i| number(&i["balance"])).sum();
    assert_eq!(number(&out["total"]), sum);
    assert_eq!(out["complete"], true);
}

#[tokio::test]
async fn batch_rejects_bad_requests_whole() {
    let many: Vec<String> = (0..101).map(|_| A.to_owned()).collect();
    let upper = A.to_uppercase();
    let bad = [
        json!({"addresses": []}),
        json!({"addresses": many}),
        json!({"addresses": [A, A]}),
        json!({"addresses": [A, upper]}),
        json!({"addresses": [A, "junk"]}),
        json!({"addresses": [A], "height": 5, "time": 1_800_000_000}),
        json!({"addresses": [A], "height": 1001}),
        json!({"nothing": true}),
    ];
    for body in bad {
        let (status, _, out) = balances(&body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(out["error"]["code"], "bad_request");
    }
}

/// A router whose demo address histories take `scan` to be read.
fn slow_router(scan: Duration) -> Router {
    let cfg = ServerConfig::default();
    let demo = DemoExplorer::new().slow_balance_scans(scan);
    let state = AppState::new(Arc::new(demo), &cfg);
    app(state, &cfg)
}

async fn send(router: &Router, method: Method, uri: &str, body: Body) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .expect("request");
    let response = router.clone().oneshot(request).await.expect("infallible");
    let status = response.status();
    let bytes = response.into_body().collect().await.expect("body");
    let json = serde_json::from_slice(&bytes.to_bytes()).expect("json body");
    (status, json)
}

#[tokio::test(start_paused = true)]
async fn a_partial_balance_is_not_served_again_once_the_scan_has_finished() {
    let router = slow_router(Duration::from_secs(10));
    let uri = format!("/api/address/{A}/balance");
    let (_, partial) = send(&router, Method::GET, &uri, Body::empty()).await;
    assert_eq!(partial["scan"]["complete"], false);
    tokio::time::advance(Duration::from_secs(10)).await;
    let (_, done) = send(&router, Method::GET, &uri, Body::empty()).await;
    assert_eq!(done["scan"]["complete"], true);
    assert!(number(&done["balance"]) > 0);
}

/// `n` distinct valid addresses.
fn addresses(n: u8) -> Vec<String> {
    (0..n)
        .map(|i| {
            let mut script = vec![0x00, 0x14];
            script.extend_from_slice(&[i; 20]);
            abyss_core::script::address_of(&script).expect("address")
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_batch_of_cold_addresses_answers_in_time_and_polling_finishes_it() {
    let router = slow_router(Duration::from_secs(20));
    let asked = addresses(100);
    let body = json!({ "addresses": asked }).to_string();
    let started = tokio::time::Instant::now();
    let (status, out) = send(
        &router,
        Method::POST,
        "/api/balances",
        Body::from(body.clone()),
    )
    .await;
    assert!(
        started.elapsed() <= Duration::from_secs(7),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(status, StatusCode::OK);
    let items = out["items"].as_array().expect("items");
    let listed: Vec<&str> = items.iter().filter_map(|i| i["address"].as_str()).collect();
    assert_eq!(listed, asked);
    assert_eq!(out["complete"], false);
    tokio::time::advance(Duration::from_secs(20)).await;
    let (_, done) = send(&router, Method::POST, "/api/balances", Body::from(body)).await;
    assert_eq!(done["complete"], true);
    assert!(number(&done["total"]) > 0);
}
