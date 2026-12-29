//! Router tests for `GET /api/address/{addr}/flows` over the deterministic `DemoExplorer`.

use abyss_server::demo::DemoExplorer;
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

const ADDRESS: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";

fn router() -> Router {
    let cfg = ServerConfig::default();
    let state = AppState::new(Arc::new(DemoExplorer::new()), &cfg);
    app(state, &cfg)
}

async fn get(uri: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .uri(uri)
        .body(Body::empty())
        .expect("request");
    let response = router().oneshot(request).await.expect("infallible");
    let status = response.status();
    let body = response.into_body().collect().await.expect("body");
    let json = serde_json::from_slice(&body.to_bytes()).expect("json body");
    (status, json)
}

fn number(value: &Value) -> u64 {
    value.as_u64().expect("unsigned number")
}

fn listed(out: &Value, key: &str) -> u64 {
    let rows = out["counterparties"].as_array().expect("counterparties");
    rows.iter().map(|c| number(&c[key])).sum()
}

fn assert_sums(out: &Value) {
    assert_eq!(
        listed(out, "received_from")
            + number(&out["others"]["received_from"])
            + number(&out["coinbase"])
            + number(&out["unattributed"]["received"]),
        number(&out["received"])
    );
    assert_eq!(
        listed(out, "sent_to")
            + number(&out["others"]["sent_to"])
            + number(&out["unattributed"]["sent"]),
        number(&out["sent"])
    );
}

#[tokio::test]
async fn flows_answer_has_the_documented_shape_and_sums() {
    let (status, out) = get(&format!("/api/address/{ADDRESS}/flows")).await;
    assert_eq!(status, StatusCode::OK);
    assert_sums(&out);
    assert_eq!(out["address"], ADDRESS);
    assert_eq!((number(&out["txs"]), number(&out["resolved"])), (100, 100));
    assert_eq!(out["complete"], true);
    assert_eq!(out["counterparties"].as_array().expect("list").len(), 60);
    assert!(number(&out["others"]["count"]) > 0);
    for key in ["fees", "coinbase", "first_time", "last_time"] {
        assert!(number(&out[key]) > 0, "{key}");
    }
    assert!(number(&out["unattributed"]["received"]) + number(&out["unattributed"]["sent"]) > 0);
    let links = out["links"].as_array().expect("links");
    assert!(!links.is_empty() && number(&out["links_total"]) >= links.len() as u64);
    let first = &out["counterparties"][0];
    for key in [
        "address",
        "script_type",
        "received_from",
        "sent_to",
        "txs",
        "first_time",
        "last_time",
        "group",
        "change",
        "labels",
    ] {
        assert!(!first[key].is_null(), "{key}");
    }
}

#[tokio::test]
async fn flows_honour_txs_and_top() {
    let (status, out) = get(&format!("/api/address/{ADDRESS}/flows?txs=500&top=2")).await;
    assert_eq!(status, StatusCode::OK);
    assert_sums(&out);
    assert_eq!(number(&out["txs"]), 140);
    assert_eq!(out["counterparties"].as_array().expect("list").len(), 2);

    // txs=0 means all transactions (no upper cap)
    let (status, all) = get(&format!("/api/address/{ADDRESS}/flows?txs=0&top=5")).await;
    assert_eq!(status, StatusCode::OK);
    assert_sums(&all);
    assert_eq!(number(&all["txs"]), 140);
    assert_eq!(all["counterparties"].as_array().expect("list").len(), 5);
}

#[tokio::test]
async fn flows_reject_bad_parameters_and_addresses() {
    for query in ["top=0", "top=1001", "txs=x", "txs=-1"] {
        let (status, _) = get(&format!("/api/address/{ADDRESS}/flows?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    let (status, _) = get("/api/address/junk/flows").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
