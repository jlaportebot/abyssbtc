//! HTTP tests of the package view and the replacement routes over the deterministic
//! `DemoExplorer`.

use abyss_server::demo::{
    demo_cpfp_child, demo_cpfp_parent, demo_replaced, demo_replacement, demo_txid, DemoExplorer,
};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

fn harness() -> (Arc<DemoExplorer>, Router) {
    let cfg = ServerConfig::default();
    let demo = Arc::new(DemoExplorer::new());
    let state = AppState::new(Arc::clone(&demo), &cfg);
    (demo, app(state, &cfg))
}

async fn send(app: &Router, uri: &str) -> Response<Body> {
    let request = Request::builder().uri(uri).body(Body::empty());
    app.clone()
        .oneshot(request.expect("request"))
        .await
        .expect("infallible")
}

/// Status, `Cache-Control` and body.
async fn get(app: &Router, uri: &str) -> (StatusCode, String, String) {
    let response = send(app, uri).await;
    let status = response.status();
    let cache = response.headers().get("cache-control");
    let cache = cache.map_or("", |v| v.to_str().expect("ascii")).to_owned();
    let body = response.into_body().collect().await.expect("body");
    let text = String::from_utf8(body.to_bytes().to_vec()).expect("utf8");
    (status, cache, text)
}

async fn json(app: &Router, uri: &str) -> Value {
    let (status, _, body) = get(app, uri).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    serde_json::from_str(&body).expect("json")
}

#[tokio::test]
async fn an_unconfirmed_transaction_carries_its_package_and_is_not_kept() {
    let (_, app) = harness();
    let uri = format!("/api/tx/{}", demo_cpfp_parent());
    let (status, cache, body) = get(&app, &uri).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!cache.contains("immutable"), "{cache}");
    let tx: Value = serde_json::from_str(&body).expect("json");
    let place = &tx["mempool"];
    assert_eq!(place["block"], 0);
    assert_eq!(place["descendants"]["count"], 1);
    assert_eq!(place["package_total"], 1);
    assert_eq!(place["package"][0]["txid"], demo_cpfp_child().to_string());
    assert_eq!(place["package"][0]["relation"], "descendant");
    let child = json(&app, &format!("/api/tx/{}", demo_cpfp_child())).await;
    assert_eq!(child["mempool"]["ancestors"]["count"], 1);
}

#[tokio::test]
async fn a_confirmed_transaction_has_no_mempool_part() {
    let (_, app) = harness();
    let tx = json(&app, &format!("/api/tx/{}", demo_txid(1, 1))).await;
    assert!(tx.get("mempool").is_none(), "{tx}");
}

#[tokio::test]
async fn the_history_of_a_bumped_payment_lists_both_versions() {
    let (_, app) = harness();
    let uri = format!("/api/tx/{}/replacements", demo_replaced());
    let history = json(&app, &uri).await;
    assert_eq!(history["replaced_by"], demo_replacement().to_string());
    assert_eq!(history["current"], demo_replacement().to_string());
    assert_eq!(history["versions"][0]["state"], "pool");
    assert_eq!(history["versions"][1]["state"], "replaced");
    assert!(history["versions"][0].get("replaced_by").is_none());
    let unknown = demo_txid(1, 9);
    let none = json(&app, &format!("/api/tx/{unknown}/replacements")).await;
    assert_eq!(none["versions"], serde_json::json!([]));
    assert_eq!(none["current"], unknown.to_string());
    let (status, ..) = get(&app, "/api/tx/nonsense/replacements").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_newest_replacements_are_listed_and_downloaded() {
    let (_, app) = harness();
    let list = json(&app, "/api/mempool/replacements").await;
    assert_eq!(list["replacements"][0]["old"]["fee"], 1_410);
    assert!(list["since"].is_u64());
    let (status, _, csv) = get(&app, "/api/mempool/replacements.csv?limit=1").await;
    assert_eq!(status, StatusCode::OK);
    let lines: Vec<&str> = csv.split_terminator("\r\n").collect();
    assert_eq!(lines.len(), 2, "{csv}");
    assert_eq!(lines[0].split(',').count(), lines[1].split(',').count());
    assert!(lines[1].ends_with(",pool"), "{csv}");
    for limit in ["0", "101", "x"] {
        for path in ["/api/mempool/replacements", "/api/mempool/replacements.csv"] {
            let (status, ..) = get(&app, &format!("{path}?limit={limit}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {limit}");
        }
    }
}

#[tokio::test]
async fn a_watcher_hears_that_its_transaction_was_replaced() {
    let (demo, app) = harness();
    let uri = format!("/api/events?watch_tx={}", demo_replaced());
    let mut body = send(&app, &uri).await.into_body();
    demo.announce_replaced(demo_replaced(), demo_replacement());
    let frame = tokio::time::timeout(Duration::from_secs(3), body.frame())
        .await
        .expect("sse frame in time")
        .expect("open")
        .expect("frame");
    let text = String::from_utf8(frame.into_data().expect("data").to_vec()).expect("utf8");
    assert!(text.contains("event: tx_replaced"), "{text}");
    assert!(text.contains(&demo_replacement().to_string()), "{text}");
}
