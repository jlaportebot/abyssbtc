//! Router tests over the deterministic `DemoExplorer`.

use abyss_core::api::{ErrorBody, ErrorCode, MempoolStats};
use abyss_core::explorer::BlockDigest;
use abyss_core::script::script_of;
use abyss_core::{ScriptHash, Txid};
use abyss_server::demo::{
    demo_txid, scripts_of, DemoExplorer, BASE_TIME, BLOCK_SPACING, DEMO_TIP_HEIGHT,
};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const GENESIS_ADDRESS: &str = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
const SAMPLE_ADDRESS: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";

struct Harness {
    demo: Arc<DemoExplorer>,
    state: Arc<AppState<DemoExplorer>>,
    app: Router,
}

fn harness_with(demo: DemoExplorer, edit: impl FnOnce(&mut ServerConfig)) -> Harness {
    let mut cfg = ServerConfig::default();
    edit(&mut cfg);
    let demo = Arc::new(demo);
    let state = AppState::new(Arc::clone(&demo), &cfg);
    let app = app(Arc::clone(&state), &cfg);
    Harness { demo, state, app }
}

fn harness() -> Harness {
    harness_with(DemoExplorer::new(), |_| {})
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

async fn json_of(response: Response<Body>) -> serde_json::Value {
    serde_json::from_slice(&bytes_of(response).await).expect("json body")
}

fn header_str<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .map_or("", |v| v.to_str().expect("ascii header"))
}

async fn settle() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

fn tx_uri(class: u8, salt: u8) -> String {
    format!("/api/tx/{}", demo_txid(class, salt))
}

#[tokio::test]
async fn every_endpoint_answers_with_the_documented_shape() {
    let h = harness();
    let tx = demo_txid(0x01, 1);
    let cases: Vec<(String, &str)> = vec![
        ("/api/tip".into(), "height"),
        ("/api/blocks".into(), ""),
        ("/api/block/900".into(), "merkle_root"),
        (
            format!("/api/block/{}", abyss_server::demo::demo_block_hash(900)),
            "tx_count",
        ),
        ("/api/block/900/txs".into(), "txs"),
        (format!("/api/tx/{tx}"), "outputs"),
        (format!("/api/tx/{tx}/outspends"), ""),
        (format!("/api/address/{GENESIS_ADDRESS}"), "scripthash"),
        (format!("/api/address/{GENESIS_ADDRESS}/txs"), "scan"),
        (format!("/api/address/{GENESIS_ADDRESS}/utxos"), ""),
        ("/api/mempool".into(), "fee_histogram"),
        ("/api/mempool/recent".into(), ""),
        ("/api/fees".into(), "half_hour"),
        ("/api/search?q=900".into(), "kind"),
        ("/api/health".into(), "electrs_db"),
    ];
    for (uri, key) in cases {
        let response = get(&h.app, &uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert_eq!(
            header_str(&response, "content-type"),
            "application/json",
            "{uri}"
        );
        assert!(
            response.headers().contains_key(header::ETAG),
            "{uri} lacks ETag"
        );
        assert_eq!(header_str(&response, "vary"), "Accept-Encoding");
        let json = json_of(response).await;
        assert!(
            key.is_empty() || json.get(key).is_some(),
            "{uri} lacks {key}: {json}"
        );
    }
}

#[tokio::test]
async fn blocks_descend_from_the_tip_and_honour_limit() {
    let h = harness();
    let json = json_of(get(&h.app, "/api/blocks?limit=3").await).await;
    let heights: Vec<u64> = json
        .as_array()
        .expect("array")
        .iter()
        .map(|b| b["height"].as_u64().expect("h"))
        .collect();
    assert_eq!(heights, vec![1000, 999, 998]);
    let from = json_of(get(&h.app, "/api/blocks?start=5&limit=10").await).await;
    assert_eq!(from.as_array().expect("array").len(), 6);
}

#[tokio::test]
async fn tx_hex_is_plain_text_of_the_raw_transaction() {
    let h = harness();
    let response = get(&h.app, &format!("{}/hex", tx_uri(0x01, 1))).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(header_str(&response, "content-type").starts_with("text/plain"));
    let text = String::from_utf8(bytes_of(response).await.to_vec()).expect("utf8");
    assert_eq!(text.len(), 64);
    assert!(text.bytes().all(|b| b.is_ascii_hexdigit()));
}

#[tokio::test]
async fn search_classifies_queries() {
    let h = harness();
    let tx = demo_txid(0x01, 2);
    let by_tx = json_of(get(&h.app, &format!("/api/search?q={tx}")).await).await;
    assert_eq!(by_tx["kind"], "tx");
    let by_addr = json_of(get(&h.app, &format!("/api/search?q={GENESIS_ADDRESS}")).await).await;
    assert_eq!(by_addr["kind"], "address");
    let nothing = json_of(get(&h.app, "/api/search?q=zzzz").await).await;
    assert_eq!(nothing["kind"], "none");
}

#[tokio::test]
async fn immutable_responses_carry_a_year_long_cache_control() {
    let h = harness();
    let old = get(&h.app, &tx_uri(0x01, 1)).await;
    assert_eq!(
        header_str(&old, "cache-control"),
        "public, max-age=31536000, immutable"
    );
    let recent = get(&h.app, &tx_uri(0x80, 1)).await;
    assert_eq!(header_str(&recent, "cache-control"), "no-cache");
    let mempool = get(&h.app, &tx_uri(0xc0, 1)).await;
    assert_eq!(header_str(&mempool, "cache-control"), "no-cache");
    let old_block = get(&h.app, "/api/block/10").await;
    assert_eq!(
        header_str(&old_block, "cache-control"),
        "public, max-age=31536000, immutable"
    );
    let tip_block = get(&h.app, "/api/block/1000").await;
    assert_eq!(header_str(&tip_block, "cache-control"), "no-cache");
}

#[tokio::test]
async fn matching_if_none_match_returns_304_without_a_body() {
    let h = harness();
    let uri = tx_uri(0x01, 3);
    let first = get(&h.app, &uri).await;
    let etag = header_str(&first, "etag").to_owned();
    let second = send(&h.app, Method::GET, &uri, &[("if-none-match", &etag)]).await;
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header_str(&second, "etag"), etag);
    assert!(bytes_of(second).await.is_empty());
    let stale = send(&h.app, Method::GET, &uri, &[("if-none-match", "\"other\"")]).await;
    assert_eq!(stale.status(), StatusCode::OK);
}

#[tokio::test]
async fn gzip_and_brotli_decompress_to_the_identity_body() {
    let h = harness();
    let uri = tx_uri(0x01, 4);
    let plain = bytes_of(get(&h.app, &uri).await).await;
    assert!(
        plain.len() >= 1024,
        "demo tx should exceed the compression threshold, got {}",
        plain.len()
    );

    let gz = send(&h.app, Method::GET, &uri, &[("accept-encoding", "gzip")]).await;
    assert_eq!(header_str(&gz, "content-encoding"), "gzip");
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&bytes_of(gz).await[..])
        .read_to_end(&mut out)
        .expect("gunzip");
    assert_eq!(out, plain);

    let br = send(
        &h.app,
        Method::GET,
        &uri,
        &[("accept-encoding", "gzip, br")],
    )
    .await;
    assert_eq!(header_str(&br, "content-encoding"), "br");
    let compressed = bytes_of(br).await;
    assert!(compressed.len() < plain.len());
    let mut out = Vec::new();
    brotli::Decompressor::new(&compressed[..], 4096)
        .read_to_end(&mut out)
        .expect("unbrotli");
    assert_eq!(out, plain);
}

#[tokio::test]
async fn small_bodies_are_never_compressed() {
    let h = harness();
    let response = send(
        &h.app,
        Method::GET,
        "/api/fees",
        &[("accept-encoding", "br, gzip")],
    )
    .await;
    assert!(!response.headers().contains_key("content-encoding"));
}

#[tokio::test]
async fn fifty_concurrent_cold_requests_cause_one_explorer_call() {
    let h = harness_with(
        DemoExplorer::with_options(Duration::from_millis(50), 16),
        |_| {},
    );
    let uri = tx_uri(0x01, 5);
    let requests: Vec<_> = (0..50).map(|_| get(&h.app, &uri)).collect();
    let responses = futures_util::future::join_all(requests).await;
    assert!(responses.iter().all(|r| r.status() == StatusCode::OK));
    assert_eq!(h.demo.calls(), 1);
    let timings: Vec<String> = responses
        .iter()
        .map(|r| header_str(r, "server-timing").to_owned())
        .collect();
    assert_eq!(
        timings
            .iter()
            .filter(|t| t.contains("desc=\"miss\""))
            .count(),
        1
    );
    assert_eq!(
        timings
            .iter()
            .filter(|t| t.contains("desc=\"coalesced\""))
            .count(),
        49
    );
    let again = get(&h.app, &uri).await;
    assert!(header_str(&again, "server-timing").contains("desc=\"hit\""));
    assert_eq!(h.demo.calls(), 1);
}

#[tokio::test]
async fn query_variants_that_normalize_alike_share_one_entry() {
    let h = harness();
    get(&h.app, "/api/blocks?limit=10").await;
    get(&h.app, "/api/blocks?limit=10&cachebust=123").await;
    get(&h.app, "/api/blocks").await;
    assert_eq!(h.demo.calls(), 1);
}

#[tokio::test]
async fn a_new_block_invalidates_until_next_block_entries_only() {
    let h = harness();
    let recent = tx_uri(0x80, 1);
    let old = tx_uri(0x01, 6);
    get(&h.app, &recent).await;
    get(&h.app, &old).await;
    get(&h.app, &recent).await;
    get(&h.app, &old).await;
    assert_eq!(h.demo.tx_calls(), 2);

    h.demo.mine_block();
    settle().await;
    get(&h.app, &recent).await;
    get(&h.app, &old).await;
    assert_eq!(
        h.demo.tx_calls(),
        3,
        "only the UntilNextBlock entry should be recomputed"
    );
}

#[tokio::test]
async fn a_reorg_clears_the_whole_cache() {
    let h = harness();
    let old = tx_uri(0x01, 7);
    get(&h.app, &old).await;
    h.demo.announce_reorg(990);
    settle().await;
    get(&h.app, &old).await;
    assert_eq!(h.demo.tx_calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn max_age_entries_expire_with_time() {
    let h = harness();
    let uri = tx_uri(0xc0, 9);
    get(&h.app, &uri).await;
    tokio::time::advance(Duration::from_secs(4)).await;
    get(&h.app, &uri).await;
    assert_eq!(h.demo.calls(), 1, "still fresh after 4 s");
    tokio::time::advance(Duration::from_secs(2)).await;
    get(&h.app, &uri).await;
    assert_eq!(h.demo.calls(), 2, "expired after 6 s");
}

#[tokio::test]
async fn tip_snapshot_is_reused_until_the_tip_changes() {
    let h = harness();
    let first = get(&h.app, "/api/tip").await;
    let etag = header_str(&first, "etag").to_owned();
    assert!(header_str(&first, "server-timing").contains("desc=\"miss\""));
    let second = get(&h.app, "/api/tip").await;
    assert!(header_str(&second, "server-timing").contains("desc=\"hit\""));
    assert_eq!(header_str(&second, "etag"), etag);
    h.demo.mine_block();
    let third = get(&h.app, "/api/tip").await;
    assert_ne!(header_str(&third, "etag"), etag);
    assert_eq!(json_of(third).await["height"], 1001);
}

#[tokio::test]
async fn mempool_snapshot_changes_with_the_explorer_state() {
    let h = harness();
    let first = get(&h.app, "/api/mempool").await;
    let second = get(&h.app, "/api/mempool").await;
    assert_eq!(header_str(&first, "etag"), header_str(&second, "etag"));
    assert!(header_str(&second, "server-timing").contains("desc=\"hit\""));
    h.demo.set_mempool_count(1);
    let third = get(&h.app, "/api/mempool").await;
    assert_ne!(header_str(&first, "etag"), header_str(&third, "etag"));
    let recent = get(&h.app, "/api/mempool/recent?limit=5").await;
    assert_eq!(json_of(recent).await.as_array().expect("array").len(), 5);
    let most = get(&h.app, "/api/mempool/recent?limit=200").await;
    assert_eq!(most.status(), StatusCode::OK);
}

#[tokio::test]
async fn explorer_errors_map_to_status_and_error_body() {
    let h = harness();
    let cases = [
        (0xf0, StatusCode::NOT_FOUND, ErrorCode::NotFound),
        (0xf1, StatusCode::BAD_GATEWAY, ErrorCode::Upstream),
        (0xf2, StatusCode::GATEWAY_TIMEOUT, ErrorCode::Timeout),
        (0xf3, StatusCode::SERVICE_UNAVAILABLE, ErrorCode::TooBusy),
        (0xf4, StatusCode::BAD_REQUEST, ErrorCode::BadRequest),
    ];
    for (class, status, code) in cases {
        let response = get(&h.app, &tx_uri(class, 0)).await;
        assert_eq!(response.status(), status);
        let body: ErrorBody =
            serde_json::from_slice(&bytes_of(response).await).expect("error body");
        assert_eq!(body.error.code, code);
    }
}

#[tokio::test]
async fn errors_are_not_cached() {
    let h = harness();
    get(&h.app, &tx_uri(0xf0, 0)).await;
    get(&h.app, &tx_uri(0xf0, 0)).await;
    assert_eq!(h.demo.calls(), 2);
}

#[tokio::test]
async fn invalid_input_is_a_400_bad_request() {
    let h = harness();
    let bad = [
        "/api/tx/nothex",
        "/api/block/xyz",
        "/api/blocks?limit=0",
        "/api/blocks?limit=51",
        "/api/blocks?limit=abc",
        "/api/blocks?start=-1",
        "/api/block/900/txs?per_page=101",
        "/api/block/900/txs?per_page=0",
        "/api/mempool/recent?limit=201",
        "/api/search",
        "/api/search?q=",
        "/api/events?watch_tx=nothex",
        "/api/events?watch_addr=notanaddress",
    ];
    for uri in bad {
        let response = get(&h.app, uri).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        let body: ErrorBody =
            serde_json::from_slice(&bytes_of(response).await).expect("error body");
        assert_eq!(body.error.code, ErrorCode::BadRequest, "{uri}");
    }
    let long_address = format!("/api/address/{}", "a".repeat(200));
    assert_eq!(
        get(&h.app, &long_address).await.status(),
        StatusCode::BAD_REQUEST
    );
    let ok = get(&h.app, "/api/blocks?limit=50").await;
    assert_eq!(ok.status(), StatusCode::OK);
    let ok = get(&h.app, "/api/block/900/txs?per_page=100&page=2").await;
    assert_eq!(ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn missing_block_is_not_found() {
    let h = harness();
    assert_eq!(
        get(&h.app, "/api/block/999999").await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn unknown_api_paths_are_json_404() {
    let h = harness();
    let unknown = get(&h.app, "/api/nope").await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    assert_eq!(header_str(&unknown, "content-type"), "application/json");
}

#[tokio::test]
async fn head_requests_return_headers_and_no_body() {
    let h = harness();
    let response = send(&h.app, Method::HEAD, &tx_uri(0x01, 8), &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().contains_key(header::ETAG));
    assert!(bytes_of(response).await.is_empty());
}

fn write_frontend(dir: &Path) {
    std::fs::create_dir_all(dir.join("assets")).expect("mkdir");
    std::fs::write(
        dir.join("index.html"),
        format!("<!doctype html><title>abyss</title>{}", "x".repeat(2000)),
    )
    .expect("index");
    std::fs::write(
        dir.join("assets/app-1a2b3c4d.js"),
        "console.log(1);".repeat(200),
    )
    .expect("js");
    std::fs::write(
        dir.join("favicon.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .expect("svg");
}

fn frontend_harness(dir: &Path) -> Harness {
    harness_with(DemoExplorer::new(), |cfg| {
        cfg.static_dir = Some(dir.to_owned())
    })
}

#[tokio::test]
async fn static_assets_are_immutable_and_index_is_not() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_frontend(dir.path());
    let h = frontend_harness(dir.path());

    let js = get(&h.app, "/assets/app-1a2b3c4d.js").await;
    assert_eq!(js.status(), StatusCode::OK);
    assert_eq!(
        header_str(&js, "cache-control"),
        "public, max-age=31536000, immutable"
    );
    assert!(header_str(&js, "content-type").starts_with("text/javascript"));

    let index = get(&h.app, "/").await;
    assert_eq!(header_str(&index, "cache-control"), "no-cache");
    assert!(header_str(&index, "content-type").starts_with("text/html"));

    let icon = get(&h.app, "/favicon.svg").await;
    assert_eq!(header_str(&icon, "cache-control"), "no-cache");
}

#[tokio::test]
async fn static_files_are_precompressed_and_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_frontend(dir.path());
    let h = frontend_harness(dir.path());
    let original = std::fs::read(dir.path().join("assets/app-1a2b3c4d.js")).expect("read");
    let br = send(
        &h.app,
        Method::GET,
        "/assets/app-1a2b3c4d.js",
        &[("accept-encoding", "br")],
    )
    .await;
    assert_eq!(header_str(&br, "content-encoding"), "br");
    let mut out = Vec::new();
    brotli::Decompressor::new(&bytes_of(br).await[..], 4096)
        .read_to_end(&mut out)
        .expect("unbrotli");
    assert_eq!(out, original);
    let gz = send(
        &h.app,
        Method::GET,
        "/assets/app-1a2b3c4d.js",
        &[("accept-encoding", "gzip")],
    )
    .await;
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&bytes_of(gz).await[..])
        .read_to_end(&mut out)
        .expect("gunzip");
    assert_eq!(out, original);
}

#[tokio::test]
async fn spa_routes_fall_back_to_index_but_files_and_api_do_not() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_frontend(dir.path());
    let h = frontend_harness(dir.path());
    let index = bytes_of(get(&h.app, "/").await).await;
    for path in [
        "/block/900",
        "/tx/abc",
        "/address/xyz",
        "/mempool",
        "/search?q=1",
    ] {
        let response = get(&h.app, path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(bytes_of(response).await, index, "{path}");
    }
    assert_eq!(
        get(&h.app, "/missing.js").await.status(),
        StatusCode::NOT_FOUND
    );
    let api = get(&h.app, "/api/unknown").await;
    assert_eq!(api.status(), StatusCode::NOT_FOUND);
    assert_eq!(header_str(&api, "content-type"), "application/json");
    let etag = header_str(&get(&h.app, "/").await, "etag").to_owned();
    let revalidated = send(&h.app, Method::GET, "/", &[("if-none-match", &etag)]).await;
    assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn assets_paths_never_fall_back_to_index() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_frontend(dir.path());
    let h = frontend_harness(dir.path());
    assert_eq!(
        get(&h.app, "/assets/app.js/").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&h.app, "/assets/missing").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&h.app, "/assets/app-1a2b3c4d.js").await.status(),
        StatusCode::OK
    );
    let route = get(&h.app, "/block/977374").await;
    assert_eq!(route.status(), StatusCode::OK);
    assert!(header_str(&route, "content-type").starts_with("text/html"));
}

#[tokio::test]
async fn missing_static_dir_runs_api_only() {
    let h = harness_with(DemoExplorer::new(), |cfg| {
        cfg.static_dir = Some("/nonexistent/abyss-dist".into())
    });
    assert_eq!(get(&h.app, "/").await.status(), StatusCode::NOT_FOUND);
    assert_eq!(get(&h.app, "/api/tip").await.status(), StatusCode::OK);
}

async fn next_events(body: &mut Body, want: usize) -> Vec<(String, String)> {
    let mut text = String::new();
    let mut events = Vec::new();
    while events.len() < want {
        let frame = tokio::time::timeout(Duration::from_secs(3), body.frame())
            .await
            .expect("sse frame in time");
        let Some(Ok(frame)) = frame else { break };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        text.push_str(&String::from_utf8_lossy(&data));
        while let Some(end) = text.find("\n\n") {
            let block: String = text.drain(..end + 2).collect();
            if let Some(event) = parse_event(&block) {
                events.push(event);
            }
        }
    }
    events
}

fn parse_event(block: &str) -> Option<(String, String)> {
    let name = block
        .lines()
        .find_map(|l| l.strip_prefix("event:"))?
        .trim()
        .to_owned();
    let data = block
        .lines()
        .find_map(|l| l.strip_prefix("data:"))
        .unwrap_or("")
        .trim()
        .to_owned();
    Some((name, data))
}

#[tokio::test]
async fn events_report_blocks_and_only_watched_txs_and_addresses() {
    let h = harness();
    let watched = demo_txid(0x01, 10);
    let other = demo_txid(0x01, 11);
    let uri = format!("/api/events?watch_tx={watched}&watch_addr={GENESIS_ADDRESS}");
    let response = get(&h.app, &uri).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(header_str(&response, "content-type").starts_with("text/event-stream"));
    let mut body = response.into_body();

    let digest = BlockDigest {
        txids: HashSet::from([watched, other]),
        scripts: scripts_of(&[GENESIS_ADDRESS, SAMPLE_ADDRESS]).expect("addresses"),
        spent: HashSet::new(),
    };
    let height = h.demo.mine_block_with(digest);
    let events = next_events(&mut body, 3).await;
    let names: Vec<&str> = events.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["block", "tx_confirmed", "address"]);
    let confirmed: serde_json::Value = serde_json::from_str(&events[1].1).expect("json");
    assert_eq!(confirmed["txid"], watched.to_string());
    assert_eq!(confirmed["height"], height);
    let address: serde_json::Value = serde_json::from_str(&events[2].1).expect("json");
    assert_eq!(address["address"], GENESIS_ADDRESS);

    h.demo.announce_mempool_stats(MempoolStats {
        count: 1,
        vsize: 2,
        total_fee: 3,
        min_fee_rate: 1.0,
    });
    let genesis = ScriptHash::of(script_of(GENESIS_ADDRESS).expect("addr").as_bytes());
    let sample = ScriptHash::of(script_of(SAMPLE_ADDRESS).expect("addr").as_bytes());
    h.demo.announce_mempool_tx(other, vec![sample]);
    h.demo.announce_mempool_tx(watched, vec![sample, genesis]);
    let events = next_events(&mut body, 2).await;
    assert_eq!(events[0].0, "mempool");
    assert_eq!(events[1].0, "address");
    let activity: serde_json::Value = serde_json::from_str(&events[1].1).expect("json");
    assert_eq!(activity["txid"], watched.to_string());
}

#[tokio::test]
async fn events_report_a_watched_address_paying_without_change() {
    let h = harness();
    let uri = format!("/api/events?watch_addr={GENESIS_ADDRESS}");
    let mut body = get(&h.app, &uri).await.into_body();
    let spender = demo_txid(0x02, 1);
    let held = abyss_core::OutPoint {
        txid: demo_txid(0x01, 0),
        vout: 0,
    };
    // The address loads beside the stream. A runtime with one thread has run every ready task,
    // the load among them, before it lets a timer fire.
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.demo
        .announce_mempool_spend(spender, Vec::new(), vec![held]);
    h.demo.announce_mempool_gone(vec![spender]);
    let events = next_events(&mut body, 2).await;
    for (name, data) in &events {
        assert_eq!(name, "address");
        let told: serde_json::Value = serde_json::from_str(data).expect("json");
        assert_eq!(told["txid"], spender.to_string());
    }
    assert!(events[1].1.contains("\"removed\":true"), "{events:?}");
}

#[tokio::test]
async fn events_without_watches_still_stream_blocks_and_mempool() {
    let h = harness();
    let mut body = get(&h.app, "/api/events").await.into_body();
    h.demo.mine_block_with(BlockDigest {
        txids: HashSet::from([demo_txid(1, 1)]),
        scripts: HashSet::new(),
        spent: HashSet::new(),
    });
    let events = next_events(&mut body, 1).await;
    assert_eq!(events[0].0, "block");
}

#[tokio::test]
async fn watching_more_than_fifty_items_is_rejected() {
    let h = harness();
    let many: Vec<String> = (0..51u8).map(|i| demo_txid(1, i).to_string()).collect();
    let response = get(&h.app, &format!("/api/events?watch_tx={}", many.join(","))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let fifty = &many[..50];
    let response = get(&h.app, &format!("/api/events?watch_tx={}", fifty.join(","))).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_lagged_subscriber_gets_one_resync_and_keeps_streaming() {
    let h = harness_with(DemoExplorer::with_options(Duration::ZERO, 4), |_| {});
    let mut body = get(&h.app, "/api/events").await.into_body();
    for _ in 0..20 {
        h.demo.mine_block();
    }
    let events = next_events(&mut body, 1).await;
    assert_eq!(events[0].0, "resync");
    let payload: serde_json::Value = serde_json::from_str(&events[0].1).expect("json");
    assert_eq!(payload["reason"], "lagged");
    let drained = next_events(&mut body, 4).await;
    assert!(drained.iter().all(|(n, _)| n == "block"));
    h.demo.mine_block();
    let next = next_events(&mut body, 1).await;
    assert_eq!(next[0].0, "block");
}

#[tokio::test]
async fn address_stream_relays_scan_events_in_order() {
    let h = harness();
    let response = get(&h.app, &format!("/api/address/{GENESIS_ADDRESS}/stream")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let events = next_events(&mut body, 4).await;
    let names: Vec<&str> = events.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["progress", "txs", "summary", "done"]);
    assert!(
        serde_json::from_str::<serde_json::Value>(&events[1].1).expect("json")["txs"].is_array()
    );
    let end = tokio::time::timeout(Duration::from_secs(3), body.frame())
        .await
        .expect("stream ends after done");
    assert!(end.is_none(), "stream should close after done");
}

#[tokio::test]
async fn address_stream_rejects_invalid_addresses() {
    let h = harness();
    assert_eq!(
        get(&h.app, "/api/address/notanaddress/stream")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn sse_clients_beyond_the_cap_get_too_busy() {
    let h = harness_with(DemoExplorer::new(), |cfg| cfg.max_sse_clients = 1);
    let first = get(&h.app, "/api/events").await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(
        get(&h.app, "/api/events").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    drop(first);
    assert_eq!(get(&h.app, "/api/events").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn requests_over_the_concurrency_limit_are_shed_with_503() {
    let h = harness_with(
        DemoExplorer::with_options(Duration::from_millis(300), 16),
        |cfg| cfg.max_concurrent_requests = 1,
    );
    let slow_app = h.app.clone();
    let slow = tokio::spawn(async move { get(&slow_app, &tx_uri(0x01, 20)).await.status() });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let shed = get(&h.app, &tx_uri(0x01, 21)).await;
    assert_eq!(shed.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: ErrorBody = serde_json::from_slice(&bytes_of(shed).await).expect("error body");
    assert_eq!(body.error.code, ErrorCode::TooBusy);
    assert_eq!(slow.await.expect("join"), StatusCode::OK);
}

#[tokio::test(start_paused = true)]
async fn slow_requests_time_out_with_504() {
    let h = harness_with(
        DemoExplorer::with_options(Duration::from_secs(60), 16),
        |cfg| cfg.request_timeout_ms = 1000,
    );
    let response = get(&h.app, &tx_uri(0x01, 30)).await;
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    let body: ErrorBody = serde_json::from_slice(&bytes_of(response).await).expect("error body");
    assert_eq!(body.error.code, ErrorCode::Timeout);
}

#[tokio::test]
async fn stats_report_routes_latency_and_cache_counters() {
    let h = harness();
    for _ in 0..3 {
        get(&h.app, "/api/fees").await;
    }
    get(&h.app, &tx_uri(0x01, 40)).await;
    get(&h.app, &tx_uri(0x01, 40)).await;
    get(&h.app, "/index-missing").await;
    let stats = json_of(get(&h.app, "/api/stats").await).await;
    let fees = &stats["routes"]["/api/fees"];
    assert_eq!(fees["count"], 3);
    for key in ["p50_us", "p90_us", "p99_us", "max_us", "bytes_out"] {
        assert!(fees[key].as_u64().is_some(), "missing {key}");
    }
    assert!(fees["bytes_out"].as_u64().expect("bytes") > 0);
    assert_eq!(stats["routes"]["/api/tx/{txid}"]["count"], 2);
    assert_eq!(stats["routes"]["fallback"]["count"], 1);
    assert_eq!(stats["cache"]["misses"], 2);
    assert_eq!(stats["cache"]["hits"], 3);
    assert!(h.state.cache().entry_count() <= 1);
}

#[test]
fn txid_helper_builds_distinct_ids() {
    let a: Txid = demo_txid(1, 1);
    assert_ne!(a, demo_txid(1, 2));
}

#[tokio::test]
async fn the_cache_stays_within_its_byte_budget() {
    const BUDGET: u64 = 16 * 1024;
    let h = harness_with(DemoExplorer::new(), |cfg| cfg.cache_bytes = BUDGET);
    for salt in 0..40u8 {
        assert_eq!(
            get(&h.app, &tx_uri(0x01, salt)).await.status(),
            StatusCode::OK
        );
    }
    h.state.cache().run_pending_tasks();
    assert!(
        h.state.cache().weighted_bytes() <= BUDGET,
        "weighted {}",
        h.state.cache().weighted_bytes()
    );
    assert!(h.state.cache().entry_count() < 40);
}

#[tokio::test]
async fn network_routes_answer_with_cached_json() {
    let h = harness();
    for uri in ["/api/network", "/api/network/epochs", "/api/network/days"] {
        let response = get(&h.app, uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert_eq!(header_str(&response, "content-type"), "application/json");
        assert_eq!(header_str(&response, "cache-control"), "no-cache");
        let etag = header_str(&response, "etag");
        assert!(!etag.is_empty(), "{uri} returned no etag");
        // A second request reuses the snapshot (cache hit, no re-render).
        let second = get(&h.app, uri).await;
        assert_eq!(header_str(&second, "etag"), etag);
        assert!(header_str(&second, "server-timing").contains(r#"desc="hit""#));
    }
}

#[tokio::test]
async fn network_has_shape_and_tip_height() {
    let h = harness();
    let info = json_of(get(&h.app, "/api/network").await).await;
    assert_eq!(info["height"], DEMO_TIP_HEIGHT);
    assert!(info["difficulty"].as_f64().expect("difficulty") > 0.0);
    assert!(info["hashrate"]["day"].as_f64().expect("hashrate.day") > 0.0);
    assert!(info["block_time"]["day"].as_f64().expect("block_time.day") > 0.0);
    assert_eq!(info["supply"]["max"].as_u64(), Some(2_099_999_997_690_000));
    assert_eq!(
        info["supply"]["issued"].as_u64(),
        Some((DEMO_TIP_HEIGHT as u64 + 1) * 5_000_000_000)
    );
    let halving = &info["halving"];
    assert_eq!(halving["height"].as_u64(), Some(210_000));
    assert_eq!(halving["subsidy"].as_u64(), Some(5_000_000_000));
    assert_eq!(halving["next_subsidy"].as_u64(), Some(2_500_000_000));
    let epoch = &info["epoch"];
    assert_eq!(epoch["index"], 0);
    assert_eq!(epoch["start_height"], 0);
    assert_eq!(epoch["retarget_height"], 2_016);
    assert_eq!(epoch["blocks_mined"], DEMO_TIP_HEIGHT + 1);
    assert_eq!(epoch["blocks_left"], 2_016 - DEMO_TIP_HEIGHT);
    assert!(epoch["avg_block_time"].as_f64().expect("avg") > 0.0);
    assert_eq!(epoch["previous_change"], serde_json::Value::Null);
}

#[tokio::test]
async fn network_epochs_are_ascending_from_genesis() {
    let h = harness();
    let epochs = json_of(get(&h.app, "/api/network/epochs").await).await;
    let array = epochs.as_array().expect("array");
    assert!(!array.is_empty());
    assert_eq!(array[0]["epoch"], 0);
    assert_eq!(array[0]["start_height"], 0);
    assert_eq!(array.len(), DEMO_TIP_HEIGHT as usize / 2016 + 1);
    let mut prev = u64::MAX;
    for row in array {
        let epoch = row["epoch"].as_u64().expect("epoch");
        assert!(epoch < prev, "epochs are not ascending");
        prev = epoch;
        assert!(row["difficulty"].as_f64().expect("difficulty") > 0.0);
    }
}

#[tokio::test]
async fn network_days_are_complete_days_oldest_first() {
    let h = harness();
    let days = json_of(get(&h.app, "/api/network/days").await).await;
    let array = days.as_array().expect("array");
    assert!(!array.is_empty());
    // The tip's own day is never complete.
    let tip_time = BASE_TIME + DEMO_TIP_HEIGHT * BLOCK_SPACING + (DEMO_TIP_HEIGHT * 7919) % 120;
    let tip_day = u64::from(tip_time) / 86_400;
    let mut prev = 0;
    for row in array {
        let day = row["day"].as_u64().expect("day");
        assert!(prev < day, "days are not ascending");
        assert_ne!(day, tip_day, "the tip's own day must be skipped");
        prev = day;
        assert!(row["blocks"].as_u64().expect("blocks") >= 1);
        assert!(row["difficulty"].as_f64().expect("difficulty") > 0.0);
        assert!(row["hashrate"].as_f64().expect("hashrate") > 0.0);
    }
}

#[tokio::test]
async fn network_routes_revalidate_with_etag() {
    let h = harness();
    let first = get(&h.app, "/api/network").await;
    let etag = header_str(&first, "etag").to_owned();
    let second = send(
        &h.app,
        Method::GET,
        "/api/network",
        &[("if-none-match", &etag)],
    )
    .await;
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header_str(&second, "etag"), etag);
    assert!(bytes_of(second).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn idle_event_streams_receive_keep_alive_comments() {
    let h = harness();
    let mut body = get(&h.app, "/api/events").await.into_body();
    tokio::time::advance(Duration::from_secs(16)).await;
    let frame = body
        .frame()
        .await
        .expect("frame")
        .expect("ok")
        .into_data()
        .expect("data");
    assert!(
        String::from_utf8_lossy(&frame).starts_with(':'),
        "got {frame:?}"
    );
}

#[tokio::test]
async fn stats_includes_engine_phase_histograms() {
    let h = harness();
    let stats = json_of(get(&h.app, "/api/stats").await).await;
    let phases = stats["phases"]
        .as_object()
        .expect("`phases` is present and is an object");
    for (name, summary) in phases {
        let summary = summary.as_object().expect("phase summary is an object");
        assert!(summary.contains_key("count"), "{name} has count");
        assert!(summary.contains_key("p50_us"), "{name} has p50_us");
        assert!(summary.contains_key("p90_us"), "{name} has p90_us");
        assert!(summary.contains_key("p99_us"), "{name} has p99_us");
        assert!(summary.contains_key("max_us"), "{name} has max_us");
        assert!(summary.contains_key("total_ms"), "{name} has total_ms");
    }
}
