//! HTTP tests for `GET /api/block/:id/audit` over the deterministic `DemoExplorer`.

use abyss_server::demo::{DemoExplorer, DEMO_TIP_HEIGHT};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::Method;
use axum::http::{Request, Response, StatusCode};
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

const KEYS: &[&str] = &[
    "height",
    "hash",
    "projected_at",
    "audited_at",
    "projected_txs",
    "projected_vsize",
    "projected_fees",
    "mined_txs",
    "matched_txs",
    "match_rate",
    "missing_count",
    "missing",
    "not_projected",
    "unseen",
];

struct Harness {
    app: Router,
}

fn harness() -> Harness {
    let demo = Arc::new(DemoExplorer::new());
    let state = Arc::new(AppState::new(Arc::clone(&demo), &ServerConfig::default()));
    let app = app(Arc::clone(&state), &ServerConfig::default());
    Harness { app }
}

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

async fn json_of(response: Response<Body>) -> Value {
    serde_json::from_slice(&bytes_of(response).await).expect("json body")
}

fn header_str<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .map_or("", |v| v.to_str().expect("ascii header"))
}

fn same_keys(actual: &[String], expected: &[&str]) -> bool {
    let mut a: Vec<&str> = actual.iter().map(|s| s.as_str()).collect();
    let mut b: Vec<&str> = expected.to_vec();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

fn is_sorted_descending(rates: &[f64]) -> bool {
    rates.windows(2).all(|w| w[0] >= w[1])
}

async fn assert_audit(app: &Router, height: u32, expect_some: bool) -> Option<Value> {
    let uri = format!("/api/block/{height}/audit");
    let res = get(app, &uri).await;
    assert_eq!(res.status(), StatusCode::OK, "{uri}");
    let etag = header_str(&res, "etag").to_owned();
    assert!(!etag.is_empty(), "{uri} has no ETag");
    let a: Value = json_of(res).await;
    if expect_some {
        assert!(a.is_object(), "{uri}: {a}");
        let obj = a.as_object().unwrap();
        assert!(
            same_keys(&obj.keys().cloned().collect::<Vec<_>>(), KEYS),
            "{uri}: unexpected keys {:?}",
            obj.keys()
        );
        assert_eq!(
            obj.get("height").and_then(|v| v.as_u64()),
            Some(height as u64),
            "{uri}: height mismatch"
        );
    } else {
        assert_eq!(a, Value::Null, "{uri}: {a}");
    }
    let second = send(app, Method::GET, &uri, &[("if-none-match", &etag)]).await;
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED, "{uri}: no 304");
    assert_eq!(header_str(&second, "etag"), etag);
    assert!(bytes_of(second).await.is_empty());
    a.as_object().map(|o| serde_json::to_value(o).unwrap())
}

#[tokio::test]
async fn audit_returns_the_14_documented_keys_for_recent_blocks() {
    let h = harness();
    for height in [DEMO_TIP_HEIGHT, DEMO_TIP_HEIGHT - 3, DEMO_TIP_HEIGHT - 8] {
        let uri = format!("/api/block/{height}/audit");
        let a = assert_audit(&h.app, height, true).await.expect("object");
        let obj = a.as_object().unwrap();
        let blk: Value = json_of(get(&h.app, &format!("/api/block/{height}")).await).await;
        let tx_count = blk.get("tx_count").and_then(|v| v.as_u64()).unwrap() as u32;
        assert_eq!(
            obj.get("hash").and_then(|v| v.as_str()),
            blk.get("hash").and_then(|v| v.as_str()),
            "{uri}: hash mismatch"
        );
        assert_eq!(
            obj.get("mined_txs").and_then(|v| v.as_u64()),
            Some(tx_count as u64 - 1),
            "{uri}: mined_txs mismatch"
        );
        let np: Vec<u32> = obj
            .get("not_projected")
            .and_then(|v| v.as_array())
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as u32)
            .collect();
        let un: Vec<u32> = obj
            .get("unseen")
            .and_then(|v| v.as_array())
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as u32)
            .collect();
        assert!(
            np.windows(2).all(|w| w[0] < w[1]),
            "{uri}: not_projected ascending"
        );
        assert!(
            un.windows(2).all(|w| w[0] < w[1]),
            "{uri}: unseen ascending"
        );
        assert!(
            un.iter().all(|p| np.contains(p)),
            "{uri}: unseen subset of not_projected"
        );
        assert!(
            np.iter().all(|p| (1..tx_count).contains(p)),
            "{uri}: positions inside the block, coinbase excluded"
        );
        assert_eq!(
            obj.get("matched_txs").and_then(|v| v.as_u64()),
            Some(obj.get("mined_txs").and_then(|v| v.as_u64()).unwrap() as u64 - np.len() as u64),
            "{uri}: matched = mined - not_projected"
        );
        let rate = obj.get("match_rate").and_then(|v| v.as_f64()).unwrap();
        assert!((0.0..=100.0).contains(&rate), "{uri}: match_rate range");
        let missing = obj.get("missing").and_then(|v| v.as_array()).unwrap();
        let missing_count = obj.get("missing_count").and_then(|v| v.as_u64()).unwrap() as usize;
        assert!(missing.len() <= missing_count, "{uri}: missing count");
        assert!(missing.len() <= 1000, "{uri}: missing cap");
        let rates: Vec<f64> = missing
            .iter()
            .map(|m| m.get("fee_rate").and_then(|v| v.as_f64()).unwrap())
            .collect();
        assert!(
            is_sorted_descending(&rates),
            "{uri}: missing by fee rate desc"
        );
        if height <= DEMO_TIP_HEIGHT - 6 {
            let res = get(&h.app, &uri).await;
            assert!(
                header_str(&res, "cache-control").contains("immutable"),
                "{uri}: deep block audit is immutable"
            );
        }
    }
}

#[tokio::test]
async fn audit_of_a_deep_block_is_a_final_null() {
    let h = harness();
    let res = get(
        &h.app,
        &format!("/api/block/{}/audit", DEMO_TIP_HEIGHT - 200),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cc = header_str(&res, "cache-control").to_string();
    assert_eq!(json_of(res).await, Value::Null);
    assert!(
        cc.contains("immutable"),
        "a deep block's null audit is final"
    );
}

#[tokio::test]
async fn audit_of_an_unknown_block_is_404() {
    let h = harness();
    let res = get(
        &h.app,
        &format!("/api/block/{}/audit", DEMO_TIP_HEIGHT + 1000),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn audit_with_a_bad_block_id_is_400() {
    let h = harness();
    let res = get(&h.app, "/api/block/notablock/audit").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

/// The identities every audit satisfies (`docs/API.md`, "Block audit").
fn assert_identities(audit: &Value, height: u32) {
    let number = |key: &str| audit[key].as_u64().expect("number");
    let length = |key: &str| audit[key].as_array().expect("array").len() as u64;
    assert_eq!(
        number("projected_txs"),
        number("matched_txs") + number("missing_count"),
        "{height}: projected = matched + missing"
    );
    assert_eq!(
        number("mined_txs"),
        number("matched_txs") + length("not_projected"),
        "{height}: mined = matched + not projected"
    );
    let listed = number("missing_count").min(1_000);
    assert_eq!(length("missing"), listed, "{height}: missing rows");
}

#[tokio::test]
async fn demo_audit_figures_add_up_to_one_consistent_set() {
    let h = harness();
    let height = DEMO_TIP_HEIGHT;
    let uri = format!("/api/block/{height}/audit");
    let audit = json_of(get(&h.app, &uri).await).await;
    assert_identities(&audit, height);
    let response = get(&h.app, "/api/mempool/blocks/0/txs.bin").await;
    let pack = abyss_core::txpack::decode_txpack(&bytes_of(response).await).expect("pack");
    let missing: Vec<&str> = audit["missing"]
        .as_array()
        .expect("missing")
        .iter()
        .map(|m| m["txid"].as_str().expect("txid"))
        .collect();
    let all_listed = audit["missing_count"].as_u64() == Some(missing.len() as u64);
    assert!(all_listed, "the demo lists every missing transaction");
    let (mut total, mut matched) = (0u64, 0u64);
    for (txid, vsize) in pack.txids.iter().zip(&pack.vsizes) {
        total += u64::from(*vsize);
        if !missing.contains(&txid.to_string().as_str()) {
            matched += u64::from(*vsize);
        }
    }
    assert_eq!(audit["projected_vsize"].as_u64(), Some(total));
    let rate = audit["match_rate"].as_f64().expect("rate");
    let share = (matched as f64 / total as f64 * 10_000.0).round() / 100.0;
    assert_eq!(
        rate, share,
        "the matched share of the projected vsize, 2 decimals"
    );
}
