//! HTTP tests for the verification data: `tx/:txid/proof`, `block/:id/header` and `.../raw`.

use abyss_server::demo::{demo_block_hash, demo_block_txid, demo_txid, DemoExplorer};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use axum::Router;
use bitcoin::hashes::{sha256d, Hash};
use bytes::Bytes;
use http_body_util::BodyExt;
use serde_json::Value;
use std::str::FromStr;
use std::sync::Arc;
use tower::ServiceExt;

/// Transactions of every demo block.
const BLOCK_TXS: u32 = 2500;

fn router() -> Router {
    let cfg = ServerConfig::default();
    let state = AppState::new(Arc::new(DemoExplorer::new()), &cfg);
    app(state, &cfg)
}

async fn send(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Response<Body> {
    let mut builder = Request::builder().uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.body(Body::empty()).expect("request");
    app.clone().oneshot(request).await.expect("infallible")
}

async fn body(response: Response<Body>) -> Bytes {
    response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
}

async fn json(app: &Router, uri: &str) -> Value {
    let response = send(app, uri, &[]).await;
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    serde_json::from_slice(&body(response).await).expect("json")
}

fn header_of<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .map_or("", |v| v.to_str().expect("ascii"))
}

/// Display-order hex to internal byte order.
fn internal(value: &Value) -> [u8; 32] {
    let text = value.as_str().expect("hex");
    bitcoin::Txid::from_str(text)
        .expect("32 bytes")
        .to_byte_array()
}

/// The merkle root a branch leads to.
fn root_from(txid: [u8; 32], mut pos: u64, branch: &[Value]) -> [u8; 32] {
    let mut node = txid;
    for sibling in branch {
        let sibling = internal(sibling);
        let pair = if pos % 2 == 0 {
            [node, sibling].concat()
        } else {
            [sibling, node].concat()
        };
        node = sha256d::Hash::hash(&pair).to_byte_array();
        pos /= 2;
    }
    node
}

#[tokio::test]
async fn the_proof_of_every_sampled_position_leads_to_the_block_merkle_root() {
    let app = router();
    let block = json(&app, "/api/block/900").await;
    for position in [0, 1, 1233, BLOCK_TXS - 2, BLOCK_TXS - 1] {
        let txid = demo_block_txid(900, position);
        let proof = json(&app, &format!("/api/tx/{txid}/proof")).await;
        assert_eq!(proof["height"], 900);
        assert_eq!(proof["block_hash"], demo_block_hash(900).to_string());
        assert_eq!(proof["pos"], position);
        assert_eq!(proof["merkle_root"], block["merkle_root"]);
        let branch = proof["merkle"].as_array().expect("branch");
        assert_eq!(branch.len(), 12, "2500 leaves");
        let root = root_from(txid.to_byte_array(), position.into(), branch);
        assert_eq!(root, internal(&block["merkle_root"]), "position {position}");
    }
}

#[tokio::test]
async fn there_is_no_proof_for_an_unconfirmed_or_unknown_transaction() {
    let app = router();
    for (class, status) in [(0xc0, StatusCode::NOT_FOUND), (0xf0, StatusCode::NOT_FOUND)] {
        let uri = format!("/api/tx/{}/proof", demo_txid(class, 1));
        assert_eq!(send(&app, &uri, &[]).await.status(), status, "{uri}");
    }
    let response = send(&app, "/api/tx/nope/proof", &[]).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_header_is_eighty_bytes_of_hex_matching_the_block() {
    let app = router();
    let block = json(&app, "/api/block/900").await;
    let response = send(&app, "/api/block/900/header", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_of(&response, "content-type"),
        "text/plain; charset=utf-8"
    );
    let hex = String::from_utf8(body(response).await.to_vec()).expect("utf8");
    let header: bitcoin::block::Header =
        bitcoin::consensus::encode::deserialize_hex(&hex).expect("80 bytes");
    assert_eq!(header.merkle_root.to_string(), block["merkle_root"]);
    assert_eq!(header.prev_blockhash.to_string(), block["prev_hash"]);
    assert_eq!(
        u64::from(header.time),
        block["time"].as_u64().expect("time")
    );
}

#[tokio::test]
async fn the_raw_block_is_a_download_of_the_header_and_its_transactions() {
    let app = router();
    let response = send(&app, "/api/block/900/raw", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_of(&response, "content-type"),
        "application/octet-stream"
    );
    assert_eq!(
        header_of(&response, "content-disposition"),
        r#"attachment; filename="block-900.bin""#
    );
    assert!(header_of(&response, "cache-control").contains("immutable"));
    let length: usize = header_of(&response, "content-length")
        .parse()
        .expect("length");
    let etag = header_of(&response, "etag").to_owned();
    let raw = body(response).await;
    assert_eq!(raw.len(), length);
    let block: bitcoin::Block = bitcoin::consensus::deserialize(&raw).expect("a block");
    assert_eq!(block.txdata.len(), BLOCK_TXS as usize);
    let again = send(&app, "/api/block/900/raw", &[("if-none-match", &etag)]).await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    assert!(body(again).await.is_empty());
}

#[tokio::test]
async fn a_block_near_the_tip_is_not_cached_forever() {
    let app = router();
    let response = send(&app, "/api/block/1000/raw", &[]).await;
    assert_eq!(header_of(&response, "cache-control"), "no-cache");
}

#[tokio::test]
async fn unread_downloads_are_limited_and_a_finished_one_frees_its_place() {
    let app = router();
    let mut held = Vec::new();
    for _ in 0..8 {
        let response = send(&app, "/api/block/900/raw", &[]).await;
        assert_eq!(response.status(), StatusCode::OK);
        held.push(response);
    }
    let refused = send(&app, "/api/block/900/raw", &[]).await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    held.pop();
    let after = send(&app, "/api/block/900/raw", &[]).await;
    assert_eq!(after.status(), StatusCode::OK);
}

#[tokio::test]
async fn unknown_blocks_are_not_found() {
    let app = router();
    for uri in ["/api/block/5000/header", "/api/block/5000/raw"] {
        assert_eq!(send(&app, uri, &[]).await.status(), StatusCode::NOT_FOUND);
    }
}
