//! HTTP tests for the streamed CSV and NDJSON exports over the deterministic `DemoExplorer`.

use abyss_server::demo::{demo_label_set, DemoExplorer, DEMO_LABELS};
use abyss_server::{app, serve, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, Version};
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const ADDRESS: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";
const OTHER: &str = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4";

fn router_of(demo: &Arc<DemoExplorer>, cfg: &ServerConfig) -> Router {
    let labels = vec![demo_label_set()];
    app(
        AppState::with_label_sets(Arc::clone(demo), cfg, labels),
        cfg,
    )
}

fn harness(demo: DemoExplorer) -> (Arc<DemoExplorer>, Router) {
    let demo = Arc::new(demo);
    let app = router_of(&demo, &ServerConfig::default());
    (demo, app)
}

fn router() -> Router {
    harness(DemoExplorer::new()).1
}

async fn request(app: &Router, request: Request<Body>) -> Response<Body> {
    app.clone().oneshot(request).await.expect("infallible")
}

async fn get(app: &Router, uri: &str) -> Response<Body> {
    let get = Request::builder().uri(uri).body(Body::empty());
    request(app, get.expect("request")).await
}

async fn post(app: &Router, uri: &str, body: &str) -> Response<Body> {
    let post = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()));
    request(app, post.expect("request")).await
}

async fn bytes_of(response: Response<Body>) -> Bytes {
    response
        .into_body()
        .collect()
        .await
        .expect("a whole body")
        .to_bytes()
}

async fn text_of(response: Response<Body>) -> String {
    String::from_utf8(bytes_of(response).await.to_vec()).expect("utf8")
}

async fn json(app: &Router, uri: &str) -> Value {
    serde_json::from_slice(&bytes_of(get(app, uri).await).await).expect("json")
}

fn header<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .map_or("", |v| v.to_str().expect("ascii"))
}

/// RFC 4180: records end with CRLF, quoted fields may hold separators and doubled quotes.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let (mut records, mut record, mut field) = (Vec::new(), Vec::new(), String::new());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => field.extend(chars.next()),
            '"' => quoted = !quoted,
            ',' if !quoted => record.push(std::mem::take(&mut field)),
            '\r' if !quoted => {
                assert_eq!(chars.next(), Some('\n'), "CRLF");
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
            }
            _ => field.push(c),
        }
    }
    assert!(field.is_empty() && record.is_empty(), "ends with CRLF");
    records
}

/// A CSV download: its rows as `column -> cell`, after checking the common headers.
struct Table {
    file: String,
    complete: String,
    columns: Vec<String>,
    rows: Vec<std::collections::HashMap<String, String>>,
}

async fn table_of(response: Response<Body>) -> Table {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), "text/csv; charset=utf-8");
    let disposition = header(&response, "content-disposition");
    let file = disposition
        .strip_prefix("attachment; filename=\"")
        .and_then(|d| d.strip_suffix('"'))
        .expect("attachment")
        .to_owned();
    let complete = header(&response, "x-abyss-complete").to_owned();
    let mut records = parse_csv(&text_of(response).await).into_iter();
    let columns = records.next().expect("a header row");
    let rows = records
        .map(|r| {
            assert_eq!(r.len(), columns.len(), "{r:?}");
            columns.iter().cloned().zip(r).collect()
        })
        .collect();
    Table {
        file,
        complete,
        columns,
        rows,
    }
}

async fn table(app: &Router, uri: &str) -> Table {
    table_of(get(app, uri).await).await
}

/// A cell equals the JSON value: omitted is an empty field, a string is itself.
fn same(cell: &str, value: &Value) {
    match value {
        Value::Null => assert_eq!(cell, ""),
        Value::String(text) => assert_eq!(cell, text),
        other => assert_eq!(cell, other.to_string()),
    }
}

#[tokio::test]
async fn block_statistics_match_the_series_column_for_column() {
    let app = router();
    let series = json(&app, "/api/blocks/stats?from=990&to=1000").await;
    let out = table(&app, "/api/blocks/stats.csv?from=990&to=1000").await;
    assert_eq!(out.file, "blocks-stats-990-1000-h1000.csv");
    assert_eq!((out.complete.as_str(), out.rows.len()), ("true", 11));
    assert_eq!(out.columns[..3], ["height", "time", "time_utc"]);
    for (i, row) in out.rows.iter().enumerate() {
        for key in [
            "height",
            "time",
            "tx_count",
            "size",
            "weight",
            "fee_rate_avg",
            "exact",
        ] {
            same(&row[key], &series[key][i]);
        }
        same(&row["fees_sats"], &series["fees"][i]);
        same(&row["subsidy_sats"], &series["subsidy"][i]);
        let pool = series["pool"][i].as_i64().expect("index");
        let name = usize::try_from(pool).map_or("", |p| series["pools"][p].as_str().expect("name"));
        assert_eq!(row["pool"], name);
    }
    assert!(out.rows[0]["time_utc"].ends_with('Z'));
}

#[tokio::test]
async fn a_range_reaching_past_the_tip_is_named_partial() {
    let app = router();
    let out = table(&app, "/api/blocks/stats.csv?from=999&to=1003").await;
    assert_eq!(out.complete, "false");
    assert_eq!(out.file, "blocks-stats-999-1003-h1000-partial.csv");
    assert_eq!(out.rows.len(), 2);
}

#[tokio::test]
async fn epochs_and_days_match_their_json() {
    let app = router();
    for (name, keys) in [
        ("epochs", ["epoch", "start_time", "difficulty", "change"]),
        ("days", ["day", "blocks", "first_height", "hashrate"]),
    ] {
        let listed = json(&app, &format!("/api/network/{name}")).await;
        let out = table(&app, &format!("/api/network/{name}.csv")).await;
        assert_eq!(out.file, format!("network-{name}-h1000.csv"));
        let listed = listed.as_array().expect("list");
        assert_eq!(out.rows.len(), listed.len());
        for (row, value) in out.rows.iter().zip(listed) {
            for key in keys {
                same(&row[key], &value[key]);
            }
        }
    }
}

#[tokio::test]
async fn pool_shares_match_the_window() {
    let app = router();
    let window = json(&app, "/api/pools?blocks=144").await;
    let out = table(&app, "/api/pools.csv?blocks=144").await;
    assert_eq!(out.file, "pools-857-1000-h1000.csv");
    let pools = window["pools"].as_array().expect("pools");
    assert_eq!(out.rows.len(), pools.len());
    for (row, pool) in out.rows.iter().zip(pools) {
        for key in ["name", "blocks", "share", "avg_fee_rate", "last_height"] {
            same(&row[key], &pool[key]);
        }
        same(&row["fees_sats"], &pool["fees"]);
        same(&row["window_blocks"], &window["blocks"]);
    }
}

#[tokio::test]
async fn labels_are_exported_in_the_search_order_one_line_per_label() {
    let app = router();
    let page = json(&app, "/api/labels?per_page=100&source=demo").await;
    let out = table(&app, "/api/labels.csv?source=demo").await;
    assert_eq!(out.file, "labels-all-filtered-h1000.csv");
    let items = page["items"].as_array().expect("items");
    let expected: Vec<(&Value, &Value)> = items
        .iter()
        .flat_map(|i| {
            let labels = i["labels"].as_array().expect("labels");
            labels.iter().map(|l| (&i["address"], l))
        })
        .collect();
    assert_eq!(out.rows.len(), expected.len());
    for (row, (address, label)) in out.rows.iter().zip(expected) {
        same(&row["address"], address);
        for key in ["name", "category", "source"] {
            same(&row[key], &label[key]);
        }
    }
    let everything = table(&app, "/api/labels.csv").await;
    let total = json(&app, "/api/labels").await["total"].as_u64();
    let addresses: std::collections::HashSet<&str> = everything
        .rows
        .iter()
        .map(|r| r["address"].as_str())
        .collect();
    assert_eq!(Some(addresses.len() as u64), total);
}

#[tokio::test]
async fn a_label_name_that_would_run_as_a_formula_is_defused_and_quoted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = format!(
        "address,name,category\n{},\"=HYPERLINK(\"\"http://x\"\",1)\",scam\n",
        DEMO_LABELS[0].0
    );
    std::fs::write(dir.path().join("evil.csv"), file).expect("write");
    let cfg = ServerConfig {
        labels_dir: Some(dir.path().to_owned()),
        ..ServerConfig::default()
    };
    let app = router_of(&Arc::new(DemoExplorer::new()), &cfg);
    let out = table(&app, "/api/labels.csv?source=evil").await;
    // The address carries the demo's label too: a match exports all of its labels, as in JSON.
    let evil = out
        .rows
        .iter()
        .find(|r| r["source"] == "evil")
        .expect("row");
    assert_eq!(evil["name"], "'=HYPERLINK(\"http://x\",1)");
}

#[tokio::test]
async fn balances_match_the_json_and_say_when_they_are_partial() {
    let app = router();
    let body = format!(r#"{{"addresses":["{ADDRESS}","{OTHER}"],"height":900}}"#);
    let all: Value =
        serde_json::from_slice(&bytes_of(post(&app, "/api/balances", &body).await).await)
            .expect("json");
    let out = table_of(post(&app, "/api/balances.csv", &body).await).await;
    assert_eq!(out.file, "balances-h900.csv");
    for (row, item) in out.rows.iter().zip(all["items"].as_array().expect("items")) {
        for key in ["address", "height", "time", "tx_count"] {
            same(&row[key], &item[key]);
        }
        same(&row["block_hash"], &item["hash"]);
        same(&row["balance_sats"], &item["balance"]);
        same(&row["funded_sats"], &item["funded_sum"]);
        same(&row["spent_sats"], &item["spent_sum"]);
        same(&row["scan_complete"], &item["scan"]["complete"]);
    }
    assert_eq!(out.rows.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn unfinished_balances_are_named_partial() {
    let demo = DemoExplorer::new().slow_balance_scans(Duration::from_secs(3_600));
    let (_demo, app) = harness(demo);
    let body = format!(r#"{{"addresses":["{ADDRESS}"]}}"#);
    let out = table_of(post(&app, "/api/balances.csv", &body).await).await;
    assert_eq!(out.file, "balances-h1000-partial.csv");
    assert_eq!(out.complete, "false");
    assert_eq!(out.rows[0]["scan_complete"], "false");
}

#[tokio::test]
async fn flow_columns_add_up_to_the_json_totals() {
    let app = router();
    let flows = json(&app, &format!("/api/address/{ADDRESS}/flows?txs=100&top=5")).await;
    let out = table(
        &app,
        &format!("/api/address/{ADDRESS}/flows.csv?txs=100&top=5"),
    )
    .await;
    assert_eq!(
        out.file,
        format!("{ADDRESS}-flows-newest100-top5-h1000.csv")
    );
    let sum = |key: &str| -> u64 {
        out.rows
            .iter()
            .map(|r| r[key].parse::<u64>().expect("sats"))
            .sum()
    };
    assert_eq!(Some(sum("received_from_sats")), flows["received"].as_u64());
    assert_eq!(Some(sum("sent_to_sats")), flows["sent"].as_u64());
    assert_eq!(Some(sum("fee_sats")), flows["fees"].as_u64());
    let listed = flows["counterparties"].as_array().expect("list");
    assert_eq!(out.rows.len(), listed.len() + 4);
    for (row, party) in out.rows.iter().zip(listed) {
        same(&row["address"], &party["address"]);
        same(&row["received_from_sats"], &party["received_from"]);
        same(&row["group"], &party["group"]);
    }
}

async fn ndjson(app: &Router, uri: &str, complete_header: &str) -> (String, Vec<Value>) {
    let response = get(app, uri).await;
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    assert_eq!(header(&response, "content-type"), "application/x-ndjson");
    assert_eq!(header(&response, complete_header), "true", "{uri}");
    let file = header(&response, "content-disposition").to_owned();
    let text = text_of(response).await;
    assert!(text.ends_with('\n'));
    let rows = text.lines().map(|l| serde_json::from_str(l).expect("json"));
    (file, rows.collect())
}

#[tokio::test]
async fn address_history_lines_equal_every_json_page_down_to_the_first_block() {
    let app = router();
    let mut expected = Vec::new();
    let mut before = String::new();
    loop {
        let uri = format!("/api/address/{ADDRESS}/txs?limit=100{before}");
        let page = json(&app, &uri).await;
        expected.extend(page["txs"].as_array().expect("txs").clone());
        let Some(next) = page["next_before"].as_u64() else {
            break;
        };
        before = format!("&before={next}");
    }
    let uri = format!("/api/address/{ADDRESS}/txs.ndjson");
    let (file, rows) = ndjson(&app, &uri, "x-abyss-scan-complete").await;
    assert!(file.contains(&format!("{ADDRESS}-txs-h1000.ndjson")));
    assert!(rows.len() > 1000, "several pages");
    assert_eq!(rows, expected);
}

#[tokio::test]
async fn utxo_and_block_lines_equal_the_json_rows() {
    let app = router();
    let uri = format!("/api/address/{ADDRESS}/utxos.ndjson");
    let (_, rows) = ndjson(&app, &uri, "x-abyss-scan-complete").await;
    let listed = json(&app, &format!("/api/address/{ADDRESS}/utxos")).await;
    assert_eq!(Value::Array(rows), listed);
    let (file, rows) = ndjson(&app, "/api/block/900/txs.ndjson", "x-abyss-complete").await;
    assert!(file.contains("block-900-txs.ndjson"));
    assert_eq!(rows.len(), 2500);
    let page = json(&app, "/api/block/900/txs?page=24&per_page=100").await;
    assert_eq!(rows[2400..], page["txs"].as_array().expect("txs")[..]);
}

#[tokio::test]
async fn the_utxo_csv_says_whether_the_history_is_complete() {
    let app = router();
    let response = get(&app, &format!("/api/address/{ADDRESS}/utxos.csv")).await;
    assert_eq!(header(&response, "x-abyss-scan-complete"), "true");
}

#[tokio::test]
async fn an_export_that_fails_half_way_is_an_error_not_a_short_file() {
    let (_demo, app) = harness(DemoExplorer::new().failing_block_pages(3));
    let response = get(&app, "/api/block/900/txs.ndjson").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.into_body().collect().await.is_err());
}

#[tokio::test]
async fn an_export_that_fails_at_once_answers_the_error() {
    let (_demo, app) = harness(DemoExplorer::new().failing_block_pages(0));
    let response = get(&app, "/api/block/900/txs.ndjson").await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
}

/// The same over a socket: the chunked body never gets its terminating chunk.
#[tokio::test]
async fn the_connection_of_a_failed_export_is_cut_off() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8871")
        .await
        .expect("port 8871");
    let cfg = ServerConfig::default();
    let demo = Arc::new(DemoExplorer::new().failing_block_pages(3));
    let state = AppState::new(demo, &cfg);
    let server =
        tokio::spawn(async move { serve(listener, state, &cfg, std::future::pending()).await });
    let mut socket = tokio::net::TcpStream::connect("127.0.0.1:8871")
        .await
        .expect("connect");
    let ask =
        b"GET /api/block/900/txs.ndjson HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n";
    socket.write_all(ask).await.expect("send");
    let mut answer = Vec::new();
    // The server may reset the connection; what arrived until then is what matters.
    let _ = socket.read_to_end(&mut answer).await;
    server.abort();
    let answer = String::from_utf8_lossy(&answer);
    assert!(answer.starts_with("HTTP/1.1 200"));
    assert!(answer.contains("transfer-encoding: chunked"));
    assert!(!answer.ends_with("\r\n0\r\n\r\n"), "ended cleanly");
}

#[tokio::test]
async fn streamed_exports_need_http_1_1() {
    let old = Request::builder()
        .uri("/api/block/900/txs.ndjson")
        .version(Version::HTTP_10)
        .body(Body::empty())
        .expect("request");
    let response = request(&router(), old).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test(start_paused = true)]
async fn an_unread_export_reads_little_and_a_dropped_one_nothing_more() {
    let (demo, app) = harness(DemoExplorer::new());
    let response = get(&app, "/api/block/900/txs.ndjson").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let unread = demo.calls();
    assert!(unread < 12, "25 pages in all, asked {unread} times");
    let mut body = response.into_body();
    body.frame().await.expect("a chunk").expect("data");
    drop(body);
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(demo.calls() <= unread + 3);
}

#[tokio::test(start_paused = true)]
async fn a_reader_that_stalls_for_a_minute_loses_the_download() {
    let (demo, app) = harness(DemoExplorer::new());
    let response = get(&app, "/api/block/900/txs.ndjson").await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    let asked = demo.calls();
    assert!(response.into_body().collect().await.is_err());
    assert_eq!(demo.calls(), asked);
}

#[tokio::test]
async fn only_so_many_downloads_run_at_once() {
    let app = router();
    let mut held = Vec::new();
    for _ in 0..8 {
        let response = get(&app, "/api/block/900/txs.ndjson").await;
        assert_eq!(response.status(), StatusCode::OK);
        held.push(response);
    }
    let refused = get(&app, "/api/network/days.csv").await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn invalid_requests_are_refused_before_anything_streams() {
    let app = router();
    for uri in [
        "/api/blocks/stats.csv?from=2&to=1",
        "/api/pools.csv?blocks=0",
        "/api/labels.csv?category=nope",
        "/api/address/nope/flows.csv",
        "/api/address/nope/txs.ndjson",
        "/api/block/nope/txs.ndjson",
    ] {
        let response = get(&app, uri).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
    }
}
