//! HTTP tests for the CSV export endpoints over the deterministic `DemoExplorer`.

use abyss_server::demo::{demo_block_hash, DemoExplorer};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use axum::Router;
use bytes::Bytes;
use flate2::read::GzDecoder;
use http_body_util::BodyExt;
use std::io::Read;
use std::sync::Arc;
use tower::ServiceExt;

const SAMPLE_ADDRESS: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";

fn harness() -> (Arc<DemoExplorer>, Arc<AppState<DemoExplorer>>, Router) {
    let cfg = ServerConfig::default();
    let demo = Arc::new(DemoExplorer::new());
    let state = AppState::new(Arc::clone(&demo), &cfg);
    let app = app(Arc::clone(&state), &cfg);
    (demo, state, app)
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

fn header_str<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .map_or("", |v| v.to_str().expect("ascii header"))
}

/// Parse a CRLF-terminated CSV body: header row first, no trailing blank line.
fn csv_rows(body: &Bytes) -> Vec<Vec<&str>> {
    let text = std::str::from_utf8(body).expect("utf8 body");
    assert!(text.contains("\r\n"), "CRLF line ends");
    assert!(!text.ends_with("\r\n\r\n"), "no trailing blank line");
    assert!(text.ends_with("\r\n"), "body ends with CRLF");
    text.split("\r\n")
        .filter(|line| !line.is_empty())
        .map(|line| line.split(',').collect())
        .collect()
}

fn expected_disposition(name: &str) -> String {
    format!(r#"attachment; filename="{name}""#)
}

#[tokio::test]
async fn address_tx_export_matches_the_json_endpoint() {
    let (_demo, _state, app) = harness();
    let response = get(&app, &format!("/api/address/{SAMPLE_ADDRESS}/txs.csv")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_str(&response, "content-type"),
        "text/csv; charset=utf-8"
    );
    assert_eq!(
        header_str(&response, "content-disposition"),
        expected_disposition(&format!("{SAMPLE_ADDRESS}-txs.csv"))
    );
    assert_eq!(header_str(&response, "x-abyss-scan-complete"), "true");
    assert!(!header_str(&response, "etag").is_empty());

    let body = bytes_of(response).await;
    let rows = csv_rows(&body);
    assert_eq!(
        rows[0].as_slice(),
        &["txid", "height", "time", "delta_sats"][..]
    );
    let json = serde_json::from_slice::<serde_json::Value>(
        &bytes_of(
            get(
                &app,
                &format!("/api/address/{SAMPLE_ADDRESS}/txs?limit=100"),
            )
            .await,
        )
        .await,
    )
    .expect("json body");
    let txs = json.get("txs").expect("txs").as_array().expect("array");
    assert!(rows.len() > txs.len());
    for (tx, row) in txs.iter().zip(rows[1..].iter()) {
        assert_eq!(
            row[0],
            tx.get("txid").and_then(|v| v.as_str()).expect("txid")
        );
        let delta = tx.get("delta").and_then(|v| v.as_i64()).expect("delta");
        assert_eq!(row[3], delta.to_string().as_str());
    }
}

#[tokio::test]
async fn address_utxo_export_matches_the_json_endpoint() {
    let (_demo, _state, app) = harness();
    let response = get(&app, &format!("/api/address/{SAMPLE_ADDRESS}/utxos.csv")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_str(&response, "content-disposition"),
        expected_disposition(&format!("{SAMPLE_ADDRESS}-utxos.csv"))
    );

    let body = bytes_of(response).await;
    let rows = csv_rows(&body);
    assert_eq!(
        rows[0].as_slice(),
        &["txid", "vout", "value_sats", "height"][..]
    );
    let json = serde_json::from_slice::<serde_json::Value>(
        &bytes_of(get(&app, &format!("/api/address/{SAMPLE_ADDRESS}/utxos")).await).await,
    )
    .expect("json body");
    let utxos = json.as_array().expect("array");
    assert_eq!(rows.len() - 1, utxos.len());
    for (utxo, row) in utxos.iter().zip(rows[1..].iter()) {
        assert_eq!(
            row[0],
            utxo.get("txid").and_then(|v| v.as_str()).expect("txid")
        );
        let vout = utxo.get("vout").and_then(|v| v.as_u64()).expect("vout");
        assert_eq!(row[1], vout.to_string().as_str());
        let value = utxo.get("value").and_then(|v| v.as_u64()).expect("value");
        assert_eq!(row[2], value.to_string().as_str());
    }
}

#[tokio::test]
async fn block_tx_export_covers_the_whole_block() {
    let (_demo, _state, app) = harness();
    let response = get(&app, "/api/block/990/txs.csv").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_str(&response, "content-disposition"),
        expected_disposition("block-990-txs.csv")
    );
    let body = bytes_of(response).await;
    let rows = csv_rows(&body);
    assert_eq!(
        rows[0].as_slice(),
        &[
            "index",
            "txid",
            "fee_sats",
            "vsize",
            "fee_rate",
            "value_out_sats",
            "n_in",
            "n_out",
            "coinbase",
        ][..]
    );
    let info = serde_json::from_slice::<serde_json::Value>(
        &bytes_of(get(&app, "/api/block/990").await).await,
    )
    .expect("json body");
    let total = info
        .get("tx_count")
        .and_then(|v| v.as_u64())
        .expect("tx_count") as usize;
    assert_eq!(rows.len() - 1, total);
    assert_eq!(
        rows.last().map(|row| row[0]),
        Some((total - 1).to_string().as_str())
    );

    let page = serde_json::from_slice::<serde_json::Value>(
        &bytes_of(get(&app, "/api/block/990/txs?page=0&per_page=100").await).await,
    )
    .expect("json body");
    let txs = page.get("txs").and_then(|v| v.as_array()).expect("txs");
    for (index, tx) in txs.iter().enumerate() {
        let row = &rows[1 + index];
        assert_eq!(row[0], index.to_string().as_str());
        assert_eq!(
            row[1],
            tx.get("txid").and_then(|v| v.as_str()).expect("txid")
        );
        assert_eq!(
            row[3],
            tx.get("vsize")
                .and_then(|v| v.as_u64())
                .expect("vsize")
                .to_string()
                .as_str()
        );
        assert_eq!(
            row[8],
            tx.get("coinbase")
                .and_then(|v| v.as_bool())
                .expect("coinbase")
                .to_string()
                .as_str()
        );
        match tx.get("fee").and_then(|v| v.as_u64()) {
            Some(fee) => assert_eq!(row[2], fee.to_string().as_str()),
            None => assert_eq!(row[2], ""),
        }
        if let Some(rate) = tx.get("fee_rate").and_then(|v| v.as_f64()) {
            assert_eq!(row[4], format!("{rate:.2}").as_str());
        }
    }
}

#[tokio::test]
async fn block_export_by_hash_uses_the_height_in_its_filename() {
    let (_demo, _state, app) = harness();
    let hash = demo_block_hash(990);
    let by_hash = get(&app, &format!("/api/block/{hash}/txs.csv")).await;
    assert_eq!(by_hash.status(), StatusCode::OK);
    assert_eq!(
        header_str(&by_hash, "content-disposition"),
        expected_disposition("block-990-txs.csv")
    );
    let by_height = get(&app, "/api/block/990/txs.csv").await;
    assert_eq!(by_height.status(), StatusCode::OK);
    assert_eq!(bytes_of(by_hash).await, bytes_of(by_height).await);
}

#[tokio::test]
async fn export_answers_304_to_a_matching_etag() {
    let (_demo, _state, app) = harness();
    let first = get(&app, "/api/block/990/txs.csv").await;
    assert_eq!(first.status(), StatusCode::OK);
    let etag = header_str(&first, "etag").to_owned();
    assert!(!etag.is_empty());
    let second = send(
        &app,
        Method::GET,
        "/api/block/990/txs.csv",
        &[("if-none-match", etag.as_str())],
    )
    .await;
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(bytes_of(second).await.len(), 0);
}

#[tokio::test]
async fn export_is_gzip_compressed() {
    let (_demo, _state, app) = harness();
    let identity = bytes_of(get(&app, "/api/block/990/txs.csv").await).await;
    assert!(identity.len() > 1024, "large enough to compress");
    let compressed = send(
        &app,
        Method::GET,
        "/api/block/990/txs.csv",
        &[("accept-encoding", "gzip")],
    )
    .await;
    assert_eq!(compressed.status(), StatusCode::OK);
    assert_eq!(header_str(&compressed, "content-encoding"), "gzip");
    let compressed_body = bytes_of(compressed).await;
    let mut decoder = GzDecoder::new(&*compressed_body);
    let mut decompressed = Vec::new();
    decoder.read_to_end(&mut decompressed).expect("decompress");
    assert_eq!(Bytes::from(decompressed), identity);
}

#[tokio::test]
async fn invalid_address_is_a_400() {
    let (_demo, _state, app) = harness();
    let response = get(&app, "/api/address/notanaddress/txs.csv").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unknown_block_is_a_404() {
    let (_demo, _state, app) = harness();
    let response = get(&app, "/api/block/99999999/txs.csv").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
