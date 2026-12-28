//! HTTP tests for block profiles and large transfers over the deterministic `DemoExplorer`.

use abyss_server::demo::DemoExplorer;
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

const TIP: u32 = 1000;
const BANDS: usize = 8;
const SCRIPT_TYPES: usize = 10;
/// Columns of the series CSV before those of the script types and bands.
const LEADING_COLUMNS: usize = 8;

fn harness() -> Router {
    let cfg = ServerConfig::default();
    app(AppState::new(Arc::new(DemoExplorer::new()), &cfg), &cfg)
}

async fn send(app: &Router, uri: &str) -> (StatusCode, String, String) {
    let request = Request::builder().uri(uri).body(Body::empty());
    let response = app.clone().oneshot(request.expect("request")).await;
    let response = response.expect("infallible");
    let status = response.status();
    let complete = response
        .headers()
        .get("x-abyss-complete")
        .map_or_else(String::new, |v| v.to_str().expect("ascii").to_owned());
    assert!(response.headers().contains_key(header::CONTENT_TYPE));
    let body = response.into_body().collect().await.expect("body");
    let text = String::from_utf8(body.to_bytes().to_vec()).expect("utf-8");
    (status, complete, text)
}

async fn json(app: &Router, uri: &str) -> Value {
    let (status, _, body) = send(app, uri).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    serde_json::from_str(&body).expect("json")
}

fn sum(rows: &Value, field: &str) -> u64 {
    let rows = rows.as_array().expect("array");
    rows.iter()
        .map(|r| r[field].as_u64().expect("number"))
        .sum()
}

#[tokio::test]
async fn a_demo_profile_agrees_with_the_demo_block() {
    let app = harness();
    let profile = json(&app, "/api/block/900/profile").await;
    let stats = json(&app, "/api/block/900").await["stats"].clone();
    let n = |key: &str| stats[key].as_u64().expect("number");
    let coinbase = n("subsidy") + n("fees");
    assert_eq!(sum(&profile["outputs"], "value"), n("total_out") + coinbase);
    assert_eq!(sum(&profile["inputs"], "count"), n("inputs"));
    assert_eq!(sum(&profile["age_bands"], "count"), n("inputs"));
    assert_eq!(
        sum(&profile["age_bands"], "value"),
        sum(&profile["inputs"], "value")
    );
    assert_eq!(profile["age_bands"].as_array().map(Vec::len), Some(BANDS));
}

#[tokio::test]
async fn the_series_has_one_array_per_type_and_one_number_per_height() {
    let app = harness();
    let series = json(&app, "/api/blocks/profile?from=10&to=12").await;
    assert_eq!(series["height"], serde_json::json!([10, 11, 12]));
    let types = series["script_types"].as_array().expect("types").len();
    for key in [
        "outputs_count",
        "outputs_value",
        "inputs_count",
        "inputs_value",
    ] {
        let columns = series[key].as_array().expect("columns");
        assert_eq!(columns.len(), types, "{key}");
        assert!(columns
            .iter()
            .all(|c| c.as_array().map(Vec::len) == Some(3)));
    }
    assert_eq!(series["age_count"].as_array().map(Vec::len), Some(BANDS));
}

#[tokio::test]
async fn the_series_csv_has_every_type_and_band_and_says_when_it_is_whole() {
    let app = harness();
    let (status, complete, csv) = send(&app, "/api/blocks/profile.csv?from=999&to=1003").await;
    assert_eq!(
        (status, complete.as_str()),
        (StatusCode::OK, "false"),
        "{csv}"
    );
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 3);
    let columns = LEADING_COLUMNS + SCRIPT_TYPES * 4 + BANDS * 2;
    assert!(lines.iter().all(|l| l.split(',').count() == columns));
    assert!(lines[0].contains(",outputs_count_op_return,"));
}

#[tokio::test]
async fn bad_ranges_and_blocks_are_refused_like_the_statistics() {
    let app = harness();
    for (uri, want) in [
        ("/api/blocks/profile?from=10&to=5", StatusCode::BAD_REQUEST),
        (
            "/api/blocks/profile?from=0&to=4032",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/blocks/profile.csv?from=2&to=1",
            StatusCode::BAD_REQUEST,
        ),
        ("/api/block/99999/profile", StatusCode::NOT_FOUND),
        ("/api/block/zz/profile", StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(send(&app, uri).await.0, want, "{uri}");
    }
}

#[tokio::test]
async fn transfers_default_to_fifty_rows_of_a_hundred_bitcoin() {
    let app = harness();
    let found = json(&app, "/api/transfers").await;
    assert_eq!(found["min_value"], 10_000_000_000u64);
    assert_eq!(found["scope"], "all");
    assert_eq!(found["blocks_to"], TIP);
    assert_eq!(found["blocks_from"], TIP - 143);
    let rows = found["transfers"].as_array().expect("rows");
    assert_eq!(rows.len(), 50);
    assert!(rows[0].get("height").is_none() && rows[0].get("to_self").is_none());
    assert_eq!(rows[1]["height"], TIP);
}

#[tokio::test]
async fn transfers_take_scope_and_limit_and_refuse_bad_values() {
    let app = harness();
    let blocks = json(
        &app,
        "/api/transfers?scope=blocks&limit=2&min_value=100000000",
    )
    .await;
    let rows = blocks["transfers"].as_array().expect("rows");
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r["height"] == TIP));
    for uri in [
        "/api/transfers?min_value=99999999",
        "/api/transfers?limit=0",
        "/api/transfers?limit=201",
        "/api/transfers?scope=chain",
        "/api/transfers.csv?limit=201",
    ] {
        assert_eq!(send(&app, uri).await.0, StatusCode::BAD_REQUEST, "{uri}");
    }
}

#[tokio::test]
async fn transfers_accept_the_edges_of_limit_and_min_value() {
    let app = harness();
    for (uri, rows) in [
        ("/api/transfers?limit=1", 1),
        ("/api/transfers?limit=200", 200),
        ("/api/transfers?min_value=100000000&limit=3", 3),
        ("/api/transfers?min_value=18446744073709551615", 0),
    ] {
        let found = json(&app, uri).await;
        let got = found["transfers"].as_array().map(Vec::len);
        assert_eq!(got, Some(rows), "{uri}");
    }
}

#[tokio::test]
async fn transfers_csv_leaves_unknown_values_empty() {
    let app = harness();
    let (status, complete, csv) = send(&app, "/api/transfers.csv?limit=2").await;
    assert_eq!(
        (status, complete.as_str()),
        (StatusCode::OK, "true"),
        "{csv}"
    );
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].starts_with("txid,value_out_sats,to_self_sats,moved_sats,"));
    assert!(lines[1].ends_with(",,"), "{}", lines[1]);
}

#[tokio::test]
async fn stats_count_the_profiled_window() {
    let app = harness();
    let stats = json(&app, "/api/stats").await;
    assert_eq!(stats["resolve_source"], "rest");
    assert_eq!(
        stats["block_profiles"],
        serde_json::json!({ "from": 0, "to": TIP, "known": TIP + 1 })
    );
}

#[tokio::test]
async fn profile_and_transfers_csv_are_cached_and_gzip_compressed() {
    use std::io::Read as _;
    let app = harness();
    for uri in [
        "/api/blocks/profile.csv?from=990&to=1000",
        "/api/transfers.csv?limit=25",
    ] {
        let (_, _, plain) = send(&app, uri).await;
        assert!(plain.len() >= 1024, "{uri}: len={}", plain.len());
        let req = Request::builder()
            .uri(uri)
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(Body::empty())
            .expect("request");
        let resp = app.clone().oneshot(req).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip"),
            "{uri}"
        );
        assert!(
            resp.headers().contains_key(header::CONTENT_DISPOSITION),
            "{uri}"
        );
        assert!(resp.headers().contains_key("x-abyss-complete"), "{uri}");
        let timing = resp
            .headers()
            .get("server-timing")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(timing.contains("desc=\"hit\""), "{uri}: {timing}");
        let compressed = resp.into_body().collect().await.expect("body").to_bytes();
        let mut decoded = String::new();
        flate2::read::GzDecoder::new(&compressed[..])
            .read_to_string(&mut decoded)
            .expect("gunzip");
        assert_eq!(decoded, plain, "{uri}");
    }
}
