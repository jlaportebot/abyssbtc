//! HTTP tests for `GET /api/address/{addr}/exposure` over the deterministic `DemoExplorer`.

use abyss_server::demo::{demo_label_set, DemoExplorer, DEMO_LABELS};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const ADDRESS: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";
const OTHER: &str = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4";

fn harness(delay: Duration) -> (Arc<DemoExplorer>, Router) {
    let cfg = ServerConfig::default();
    let demo = Arc::new(DemoExplorer::with_options(delay, 64));
    let labels = vec![demo_label_set()];
    let state = AppState::with_label_sets(Arc::clone(&demo), &cfg, labels);
    (demo, app(state, &cfg))
}

struct Answer {
    status: StatusCode,
    retry_after: Option<String>,
    cache_control: String,
    json: Value,
}

async fn get(app: &Router, uri: &str) -> Answer {
    let request = Request::builder()
        .uri(uri)
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("infallible");
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .map(|v| v.to_str().expect("ascii").to_owned())
    };
    let (retry_after, cache_control) = (header("retry-after"), header("cache-control"));
    let status = response.status();
    let body = response.into_body().collect().await.expect("body");
    Answer {
        status,
        retry_after,
        cache_control: cache_control.unwrap_or_default(),
        json: serde_json::from_slice(&body.to_bytes()).expect("json"),
    }
}

fn uri(address: &str, query: &str) -> String {
    format!("/api/address/{address}/exposure{query}")
}

/// Poll until the analysis is done.
async fn finished(app: &Router, uri: &str) -> Answer {
    for _ in 0..500 {
        let answer = get(app, uri).await;
        if answer.status != StatusCode::ACCEPTED {
            return answer;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the analysis never finished");
}

fn number(value: &Value) -> u64 {
    value.as_u64().expect("unsigned number")
}

/// Categories plus every `other` part equal the total, up to one sat per part.
fn assert_accounted(side: &Value) {
    let categories = side["categories"].as_array().expect("categories");
    let labelled: u64 = categories
        .iter()
        .map(|c| number(&c["direct"]) + number(&c["indirect"]))
        .sum();
    let other = side["other"].as_object().expect("other");
    let rest: u64 = other.values().map(number).sum();
    let parts = (categories.len() * 2 + other.len()) as u64;
    assert!(
        number(&side["total"]).abs_diff(labelled + rest) <= parts,
        "{side}"
    );
}

/// What the address's newest `n` confirmed history rows say it received and spent.
async fn history_sums(app: &Router, address: &str, n: usize) -> (u64, u64) {
    let page = get(app, &format!("/api/address/{address}/txs?limit={n}")).await;
    let rows = page.json["txs"].as_array().expect("txs");
    let deltas: Vec<i64> = rows
        .iter()
        .take(n)
        .map(|r| r["delta"].as_i64().expect("delta"))
        .collect();
    let sum = |sign: i64| deltas.iter().map(|d| (d * sign).max(0) as u64).sum();
    (sum(1), sum(-1))
}

#[tokio::test]
async fn answers_pending_first_and_then_the_documented_shape() {
    let (_demo, app) = harness(Duration::ZERO);
    let first = get(&app, &uri(ADDRESS, "")).await;
    assert_eq!(first.status, StatusCode::ACCEPTED);
    assert_eq!(first.json["error"]["code"], "pending");
    assert!(first.retry_after.is_some());
    let done = finished(&app, &uri(ADDRESS, "")).await;
    assert_eq!(done.status, StatusCode::OK);
    assert_eq!(done.cache_control, "no-cache");
    let out = done.json;
    assert_eq!(out["address"], ADDRESS);
    assert_eq!((number(&out["depth"]), number(&out["txs"])), (3, 25));
    assert_eq!(out["complete"], true);
    assert_accounted(&out["incoming"]);
    assert_accounted(&out["outgoing"]);
    assert!(!out["incoming"]["entities"]
        .as_array()
        .expect("list")
        .is_empty());
    assert!(!out["outgoing"]["entities"]
        .as_array()
        .expect("list")
        .is_empty());
    assert_eq!(out["incoming"]["all_txs"], false);
}

#[tokio::test]
async fn totals_equal_what_the_address_history_says() {
    let (_demo, app) = harness(Duration::ZERO);
    for address in [ADDRESS, OTHER] {
        let out = finished(&app, &uri(address, "?txs=20")).await.json;
        let (received, spent) = history_sums(&app, address, 20).await;
        assert_eq!(number(&out["incoming"]["total"]), received, "{address}");
        assert_eq!(number(&out["outgoing"]["total"]), spent, "{address}");
        assert!(received > 0 && spent > 0);
        assert_eq!(number(&out["incoming"]["other"]["errors"]), 0);
        assert_eq!(number(&out["outgoing"]["other"]["errors"]), 0);
    }
}

#[tokio::test]
async fn one_direction_omits_the_other() {
    let (_demo, app) = harness(Duration::ZERO);
    let out = finished(&app, &uri(ADDRESS, "?dir=incoming&depth=1&txs=5"))
        .await
        .json;
    assert!(out.get("outgoing").is_none());
    assert_eq!(number(&out["depth"]), 1);
    assert_accounted(&out["incoming"]);
}

#[tokio::test]
async fn an_upper_case_bech32_address_gets_the_same_numbers() {
    let (_demo, app) = harness(Duration::ZERO);
    let lower = finished(&app, &uri(ADDRESS, "")).await.json;
    let upper = finished(&app, &uri(&ADDRESS.to_ascii_uppercase(), ""))
        .await
        .json;
    assert_eq!(upper["address"], ADDRESS);
    assert_eq!(upper["incoming"], lower["incoming"]);
    assert_eq!(upper["outgoing"], lower["outgoing"]);
}

#[tokio::test]
async fn rejects_invalid_addresses_and_parameters() {
    let (demo, app) = harness(Duration::ZERO);
    let bad = [
        uri("notanaddress", ""),
        uri(ADDRESS, "?depth=0"),
        uri(ADDRESS, "?depth=5"),
        uri(ADDRESS, "?txs=0"),
        uri(ADDRESS, "?txs=51"),
        uri(ADDRESS, "?dir=sideways"),
    ];
    for request in bad {
        let answer = get(&app, &request).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{request}");
    }
    assert_eq!(demo.calls(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_finished_answer_is_kept_until_the_next_block() {
    let (demo, app) = harness(Duration::ZERO);
    let first = finished(&app, &uri(ADDRESS, "")).await.json;
    let calls = demo.calls();
    let again = get(&app, &uri(ADDRESS, "")).await;
    assert_eq!((again.status, &again.json), (StatusCode::OK, &first));
    assert_eq!(demo.calls(), calls, "answered without asking the engine");
    let height = demo.mine_block();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let just_finished = get(&app, &uri(ADDRESS, "")).await;
    assert_eq!(
        (just_finished.status, &just_finished.json),
        (StatusCode::OK, &first),
        "an answer this young outlives a block"
    );
    tokio::time::sleep(Duration::from_secs(30)).await;
    let after = get(&app, &uri(ADDRESS, "")).await;
    assert_eq!(after.status, StatusCode::ACCEPTED);
    let recomputed = finished(&app, &uri(ADDRESS, "")).await.json;
    assert_eq!(number(&recomputed["height"]), u64::from(height));
}

#[tokio::test(start_paused = true)]
async fn an_answer_from_before_a_reorg_is_not_served() {
    let (demo, app) = harness(Duration::ZERO);
    finished(&app, &uri(ADDRESS, "")).await;
    demo.announce_reorg(900);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let after = get(&app, &uri(ADDRESS, "")).await;
    assert_eq!(after.status, StatusCode::ACCEPTED);
}

#[tokio::test(start_paused = true)]
async fn an_analysis_nobody_asks_for_stops_asking_the_engine() {
    let (demo, app) = harness(Duration::from_secs(2));
    let first = get(&app, &uri(ADDRESS, "?depth=4&txs=50")).await;
    assert_eq!(first.status, StatusCode::ACCEPTED);
    tokio::time::sleep(Duration::from_secs(120)).await;
    let after_grace = demo.calls();
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(demo.calls(), after_grace);
    let again = get(&app, &uri(ADDRESS, "?depth=4&txs=50")).await;
    assert_eq!(again.status, StatusCode::ACCEPTED, "it had been cancelled");
}

#[tokio::test]
async fn without_labels_the_walk_ends_in_mined_coins_and_no_lookup_fails() {
    let cfg = ServerConfig::default();
    let state = AppState::new(Arc::new(DemoExplorer::new()), &cfg);
    let app = app(state, &cfg);
    let out = finished(&app, &uri(ADDRESS, "?depth=4")).await.json;
    assert!(number(&out["incoming"]["other"]["coinbase"]) > 0);
    assert_eq!(number(&out["incoming"]["other"]["errors"]), 0);
    assert_eq!(number(&out["incoming"]["other"]["self"]), 0);
    assert_eq!(number(&out["outgoing"]["other"]["errors"]), 0);
}

#[tokio::test]
async fn a_labelled_addresss_own_label_is_not_among_its_entities() {
    let (_demo, app) = harness(Duration::ZERO);
    let (address, name, _) = DEMO_LABELS[1];
    let done = finished(&app, &uri(address, "")).await;
    assert_eq!(done.status, StatusCode::OK);
    for side in ["incoming", "outgoing"] {
        let entities = done.json[side]["entities"].as_array().expect("list");
        assert!(!entities.is_empty(), "{side}");
        for entity in entities {
            assert_ne!(entity["label"]["name"], name, "{side}");
            assert_ne!(entity["address"], address, "{side}");
        }
    }
}
