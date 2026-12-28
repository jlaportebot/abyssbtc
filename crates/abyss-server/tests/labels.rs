//! HTTP tests for the label routes and `AddressInfo.labels` over the deterministic `DemoExplorer`.

use abyss_server::demo::{demo_label_set, DemoExplorer, DEMO_LABELS};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tower::ServiceExt;

const TREASURY: &str = "bc1p5cyxnuxmeuwuvkwfem96lqzszd02n6xdcjrs20cac6yqjjwudpxqkedrcr";
const POOL_ADDRESS: &str = "1PzVut5X6Nx7Mv4JHHKPtVM9Jr9LJ4Rbry";
const PLAIN: &str = "bc1qtfd95kj6tfd95kj6tfd95kj6tfd95kj6gdkyuz";

struct Harness {
    app: Router,
    state: Arc<AppState<DemoExplorer>>,
}

fn harness_with(cfg: &ServerConfig) -> Harness {
    let demo = Arc::new(DemoExplorer::new());
    let state = AppState::with_label_sets(demo, cfg, vec![demo_label_set()]);
    Harness {
        app: app(Arc::clone(&state), cfg),
        state,
    }
}

fn harness() -> Harness {
    harness_with(&ServerConfig::default())
}

/// Status, `Cache-Control` and JSON body of a request.
async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String, Value) {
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

async fn get(app: &Router, uri: &str) -> (StatusCode, String, Value) {
    let request = Request::builder().uri(uri).body(Body::empty());
    send(app, request.expect("request")).await
}

async fn lookup(app: &Router, body: String) -> (StatusCode, String, Value) {
    let request = Request::post("/api/labels/lookup")
        .header("content-type", "application/json")
        .body(Body::from(body));
    send(app, request.expect("request")).await
}

#[tokio::test]
async fn lookup_returns_only_the_labelled_addresses() {
    let h = harness();
    let asked = json!({"addresses": [POOL_ADDRESS, DEMO_LABELS[0].0, "junk", PLAIN]});
    let (status, cache, body) = lookup(&h.app, asked.to_string()).await;
    assert_eq!((status, cache.as_str()), (StatusCode::OK, "no-cache"));
    let found = body.as_object().expect("map");
    assert_eq!(found.len(), 2, "{body}");
    assert_eq!(found[POOL_ADDRESS][0]["source"], "mining-pools");
    assert_eq!(found[POOL_ADDRESS][0]["category"], "mining_pool");
    assert_eq!(found[DEMO_LABELS[0].0][0]["source"], "demo");
}

#[tokio::test]
async fn lookup_rejects_bad_and_oversized_bodies() {
    let h = harness();
    let over = json!({ "addresses": vec![PLAIN; 1_001] }).to_string();
    let huge = " ".repeat(3 * 1024 * 1024);
    for body in ["{not json".to_owned(), "[]".to_owned(), over, huge] {
        let (status, _, error) = lookup(&h.app, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"]["code"], "bad_request");
    }
    let most = json!({ "addresses": vec![PLAIN; 1_000] }).to_string();
    assert_eq!(lookup(&h.app, most).await.0, StatusCode::OK);
}

#[tokio::test]
async fn search_filters_and_pages() {
    let h = harness();
    let (status, cache, page) = get(&h.app, "/api/labels?category=sanctioned").await;
    assert_eq!((status, cache.as_str()), (StatusCode::OK, "no-cache"));
    assert_eq!(
        (page["total"].as_u64(), page["per_page"].as_u64()),
        (Some(1), Some(50))
    );
    let (_, _, first) = get(&h.app, "/api/labels?source=demo&per_page=4").await;
    let (_, _, second) = get(&h.app, "/api/labels?source=demo&per_page=4&page=1").await;
    assert_eq!(first["total"].as_u64(), Some(6));
    assert_eq!(first["items"].as_array().expect("items").len(), 4);
    assert_eq!(second["items"].as_array().expect("items").len(), 2);
    let (_, _, pool) = get(&h.app, "/api/labels?q=antpool").await;
    assert!(pool["total"].as_u64() > Some(0));
}

#[tokio::test]
async fn search_rejects_bad_parameters() {
    let h = harness();
    let long = format!("/api/labels?q={}", "a".repeat(257));
    for uri in [
        "/api/labels?category=nope",
        "/api/labels?per_page=0",
        "/api/labels?per_page=101",
        "/api/labels?page=-1",
        "/api/labels?page=100001",
        &long,
    ] {
        let (status, _, error) = get(&h.app, uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(error["error"]["code"], "bad_request", "{uri}");
    }
}

#[tokio::test]
async fn sources_list_the_built_in_sets_first() {
    let h = harness();
    let (status, cache, sources) = get(&h.app, "/api/labels/sources").await;
    assert_eq!((status, cache.as_str()), (StatusCode::OK, "no-cache"));
    let names: Vec<&str> = sources
        .as_array()
        .expect("list")
        .iter()
        .map(|s| s["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["mining-pools", "demo"]);
    assert_eq!(
        (
            sources[0]["addresses"].as_u64(),
            sources[0]["skipped"].as_u64()
        ),
        (Some(213), Some(7))
    );
    assert_eq!(sources[1]["addresses"].as_u64(), Some(6));
    assert_eq!(sources[1]["categories"].as_object().expect("map").len(), 6);
}

#[tokio::test]
async fn every_demo_label_shows_on_its_address() {
    let h = harness();
    for (address, name, _) in DEMO_LABELS {
        let (status, _, info) = get(&h.app, &format!("/api/address/{address}")).await;
        assert_eq!(status, StatusCode::OK, "{address}");
        assert_eq!(info["labels"][0]["name"], name, "{address}");
    }
    let (_, _, info) = get(&h.app, &format!("/api/address/{PLAIN}")).await;
    assert!(info.get("labels").is_none(), "{info}");
}

#[tokio::test]
async fn a_reloaded_label_file_shows_at_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("notes.csv");
    let row = |name: &str| format!("address,name,category\n{TREASURY},{name},personal\n");
    std::fs::write(&file, row("Treasury")).expect("write");
    let cfg = ServerConfig {
        labels_dir: Some(dir.path().to_owned()),
        ..ServerConfig::default()
    };
    let h = harness_with(&cfg);
    let uri = format!("/api/address/{TREASURY}");
    let (_, _, before) = get(&h.app, &uri).await;
    assert_eq!(before["labels"][0]["name"], "Treasury");
    std::fs::write(&file, row("Treasury Renamed")).expect("write");
    assert!(h.state.labels().reload_if_changed());
    let (_, _, after) = get(&h.app, &uri).await;
    assert_eq!(after["labels"][0]["name"], "Treasury Renamed");
    let (_, _, page) = get(&h.app, "/api/labels?source=notes").await;
    assert_eq!(page["items"][0]["labels"][0]["name"], "Treasury Renamed");
}

/// Labels by counterparty address in the flows of `address`.
async fn flow_labels(app: &Router, address: &str) -> BTreeMap<String, Value> {
    let (status, _, flows) = get(app, &format!("/api/address/{address}/flows")).await;
    assert_eq!(status, StatusCode::OK, "{flows}");
    let rows = flows["counterparties"].as_array().expect("counterparties");
    let label_of = |c: &Value| {
        (
            c["address"].as_str().unwrap_or("").to_owned(),
            c["labels"].clone(),
        )
    };
    rows.iter().map(label_of).collect()
}

#[tokio::test]
async fn flow_counterparties_carry_their_labels() {
    let labels = flow_labels(&harness().app, PLAIN).await;
    let (sanctioned, name, _) = DEMO_LABELS[0];
    assert_eq!(labels[sanctioned][0]["name"], name);
    assert_eq!(labels[sanctioned][0]["category"], "sanctioned");
    let unlabelled = labels.values().filter(|l| **l == json!([])).count();
    assert!(unlabelled > 0, "only labelled counterparties carry labels");
}

#[tokio::test]
async fn a_reloaded_label_file_shows_in_the_flows_at_once() {
    let dir = tempfile::tempdir().expect("dir");
    let h = harness_with(&ServerConfig {
        labels_dir: Some(dir.path().to_owned()),
        ..ServerConfig::default()
    });
    let before = flow_labels(&h.app, PLAIN).await;
    let unlabelled = |(_, l): &(&String, &Value)| **l == json!([]);
    let (address, _) = before.iter().find(unlabelled).expect("one without labels");
    let row = format!("address,name,category\n{address},Cold wallet,personal\n");
    std::fs::write(dir.path().join("notes.csv"), row).expect("write");
    assert!(h.state.labels().reload_if_changed());
    let after = flow_labels(&h.app, PLAIN).await;
    assert_eq!(after[address][0]["name"], "Cold wallet");
}

/// The server's own reload task picks a change up without being asked.
#[tokio::test(start_paused = true)]
async fn the_reload_task_picks_up_a_changed_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = ServerConfig {
        labels_dir: Some(dir.path().to_owned()),
        ..ServerConfig::default()
    };
    let h = harness_with(&cfg);
    let row = format!("address,name,category\n{TREASURY},Late,personal\n");
    std::fs::write(dir.path().join("late.csv"), row).expect("write");
    for _ in 0..600 {
        if h.state.labels().generation() > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert_eq!(
        h.state.labels().index().labels_for_address(TREASURY).len(),
        1
    );
}

/// The `data` of every `summary` event of an address stream. `once_open` runs after the first
/// frame is read, while the stream is still open.
async fn stream_summaries(app: &Router, address: &str, once_open: impl FnOnce()) -> Vec<Value> {
    let uri = format!("/api/address/{address}/stream");
    let request = Request::builder().uri(uri).body(Body::empty());
    let response = app
        .clone()
        .oneshot(request.expect("request"))
        .await
        .expect("infallible");
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let first = body.frame().await.expect("a first event").expect("frame");
    once_open();
    let rest = body.collect().await.expect("body").to_bytes();
    let mut text = first.into_data().expect("data").to_vec();
    text.extend_from_slice(&rest);
    String::from_utf8(text)
        .expect("utf-8")
        .split("\n\n")
        .filter_map(|event| event.strip_prefix("event: summary\ndata: "))
        .map(|data| serde_json::from_str(data).expect("json"))
        .collect()
}

#[tokio::test]
async fn every_stream_summary_carries_the_labels_of_the_json_route() {
    let h = harness();
    for (address, _, _) in &DEMO_LABELS[..2] {
        for spelled in [(*address).to_owned(), address.to_uppercase()] {
            let (_, _, json) = get(&h.app, &format!("/api/address/{spelled}")).await;
            assert!(json["labels"].is_array(), "{spelled}: {json}");
            let summaries = stream_summaries(&h.app, &spelled, || {}).await;
            assert!(!summaries.is_empty(), "{spelled}");
            for summary in summaries {
                assert_eq!(summary["labels"], json["labels"], "{spelled}");
            }
        }
    }
}

#[tokio::test]
async fn an_open_stream_shows_reloaded_labels() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("notes.csv");
    let row = |name: &str| format!("address,name,category\n{TREASURY},{name},personal\n");
    std::fs::write(&file, row("Treasury")).expect("write");
    let cfg = ServerConfig {
        labels_dir: Some(dir.path().to_owned()),
        ..ServerConfig::default()
    };
    let h = harness_with(&cfg);
    let summaries = stream_summaries(&h.app, TREASURY, || {
        std::fs::write(&file, row("Treasury Renamed")).expect("write");
        assert!(h.state.labels().reload_if_changed());
    })
    .await;
    assert!(!summaries.is_empty());
    for summary in summaries {
        assert_eq!(summary["labels"][0]["name"], "Treasury Renamed");
    }
}
