//! Router tests for `POST /api/wallet` and its downloads over the `DemoExplorer`.

use abyss_server::demo::{DemoExplorer, DEMO_TIP_HEIGHT};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

/// The account key of the BIP84 test vector, the demo's wallet.
const ZPUB: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";
/// The private key of the same account (BIP84 test vector).
const ZPRV: &str = "zprvAdG4iTXWBoARxkkzNpNh8r6Qag3irQB8PzEMkAFeTRXxHpbF9z4QgEvBRmfvqWvGp42t42nvgGpNgYSJA9iefm1yYNZKEm7z6qUWCroSQnE";
const GIVEN: &str = "never enter it anywhere but in your wallet";
/// Characters of a submitted secret or key that may appear nowhere.
const PIECE: usize = 12;

fn router_of(explorer: DemoExplorer) -> Router {
    let cfg = ServerConfig::default();
    app(AppState::new(Arc::new(explorer), &cfg), &cfg)
}

fn router() -> Router {
    router_of(DemoExplorer::new())
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Answer {
    fn header(&self, name: header::HeaderName) -> &str {
        self.headers
            .get(name)
            .map_or("", |v| v.to_str().expect("ascii"))
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("json body")
    }
}

async fn send(router: &Router, method: Method, uri: &str, body: String) -> Answer {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("request");
    let response = router.clone().oneshot(request).await.expect("infallible");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    Answer {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

async fn post(router: &Router, uri: &str, body: &Value) -> Answer {
    send(router, Method::POST, uri, body.to_string()).await
}

#[tokio::test]
async fn the_demo_wallet_adds_up_and_is_never_cached() {
    let answer = post(&router(), "/api/wallet", &json!({ "key": ZPUB })).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    assert_eq!(answer.header(header::CACHE_CONTROL), "no-store");
    let wallet = answer.json();
    assert_eq!(wallet["script"], "p2wpkh");
    assert_eq!(wallet["script_from"], "key");
    assert_eq!(wallet["complete"], true);
    assert_eq!(wallet["height"], DEMO_TIP_HEIGHT);
    assert_eq!(wallet["totals"]["balance"], 2_139_000);
    assert_eq!(wallet["totals"]["used_addresses"], 4);
    let addresses = wallet["addresses"].as_array().expect("addresses");
    // The first receive address of the BIP84 test vector.
    assert_eq!(
        addresses[0]["address"],
        "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu"
    );
    assert_eq!(addresses[3]["chain"], "change");
    assert_eq!(wallet["chains"][0]["next_unused"], 3);
    assert_eq!(wallet["chains"][0]["scanned"], 23);
    assert_eq!(wallet["transactions"][1]["net"], 2_000_000);
    assert!(wallet.get("other_scripts").is_none());
}

#[tokio::test]
async fn an_unknown_key_is_an_empty_wallet_and_a_height_cuts_the_history() {
    let router = router();
    let body = json!({ "key": ZPUB, "height": 300 });
    let early = post(&router, "/api/wallet", &body).await.json();
    assert_eq!(early["totals"]["balance"], 99_000);
    assert_eq!(early["totals"]["tx_count"], 2);
    // The two addresses first paid later are not in it; the chains are those of now.
    assert_eq!(early["totals"]["used_addresses"], 2);
    assert_eq!(early["chains"][0]["next_unused"], 3);
    let body = json!({ "key": ZPUB, "height": 1001 });
    let above = post(&router, "/api/wallet", &body).await;
    assert_eq!(above.status, StatusCode::BAD_REQUEST);
    assert_eq!(above.header(header::CACHE_CONTROL), "no-store");
}

#[tokio::test]
async fn both_downloads_list_every_row() {
    let router = router();
    let body = json!({ "key": ZPUB });
    let addresses = post(&router, "/api/wallet.csv", &body).await;
    assert_eq!(addresses.status, StatusCode::OK, "{}", addresses.body);
    assert_eq!(addresses.header(header::CACHE_CONTROL), "no-store");
    let disposition = addresses.header(header::CONTENT_DISPOSITION);
    assert!(disposition.contains("wallet-h1000.csv"), "{disposition}");
    let mut lines = addresses.body.lines();
    assert_eq!(
        lines.next(),
        Some(
            "chain,index,address,height,block_hash,time,time_utc,balance_sats,funded_sats,\
             spent_sats,tx_count,pending,scan_complete"
        )
    );
    assert!(lines.next().expect("row").starts_with("receive,0,bc1qcr8"));
    assert_eq!(addresses.body.lines().count(), 5);

    let transactions = post(&router, "/api/wallet/transactions.csv", &body).await;
    assert_eq!(transactions.header(header::CACHE_CONTROL), "no-store");
    let mut lines = transactions.body.lines();
    assert_eq!(
        lines.next(),
        Some("txid,height,time,time_utc,funded_sats,spent_sats,net_sats")
    );
    assert_eq!(lines.count(), 4);
}

#[tokio::test]
async fn refusals_quote_nothing_and_are_never_cached() {
    let router = router();
    let phrase = "abandon ".repeat(11) + "about";
    let refused = [
        json!({ "key": ZPRV }),
        json!({ "key": phrase }),
        json!({ "key": ZPUB, "script": "p2tr" }),
        json!({ "key": ZPUB, "gap": 0 }),
        json!({ "key": ZPUB, "gap": 101 }),
        json!({ "key": ZPUB, "height": 1, "time": 1 }),
        // Serde would quote these values in its own message.
        json!({ "key": ZPUB, "script": ZPRV }),
        json!({ "key": ZPUB, "gap": ZPRV }),
        json!(ZPRV),
        json!({ "key": ZPRV.repeat(12) }),
    ];
    for uri in [
        "/api/wallet",
        "/api/wallet.csv",
        "/api/wallet/transactions.csv",
    ] {
        for body in &refused {
            let answer = post(&router, uri, body).await;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{uri} {body}");
            assert_eq!(answer.header(header::CACHE_CONTROL), "no-store");
            assert_eq!(answer.json()["error"]["code"], "bad_request");
            assert_holds_no_piece(&answer.body, ZPRV);
            assert_holds_no_piece(&answer.body, ZPUB);
        }
    }
    let secret = post(&router, "/api/wallet", &json!({ "key": ZPRV })).await;
    assert!(secret.body.contains(GIVEN), "{}", secret.body);
    let get = send(&router, Method::GET, "/api/wallet", String::new()).await;
    assert_eq!(get.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(get.header(header::CACHE_CONTROL), "no-store");
}

/// The first characters are the same for every key of a kind.
fn assert_holds_no_piece(text: &str, key: &str) {
    for piece in key.as_bytes()[4..].windows(PIECE) {
        let piece = std::str::from_utf8(piece).expect("ascii");
        assert!(!text.contains(piece), "a piece of the key is in: {text}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_third_wallet_at_once_is_told_to_come_back() {
    let router = router_of(DemoExplorer::with_options(Duration::from_secs(2), 16));
    let body = json!({ "key": ZPUB });
    let third = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        post(&router, "/api/wallet", &body).await
    };
    let (first, second, third) = tokio::join!(
        post(&router, "/api/wallet", &body),
        post(&router, "/api/wallet", &body),
        third
    );
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(second.status, StatusCode::OK);
    assert_eq!(third.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(third.header(header::RETRY_AFTER), "2");
    assert_eq!(third.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(third.json()["error"]["code"], "too_busy");
}

/// Everything written to the log, at every level.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn no_body_is_logged() {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only subscriber of these tests");
    tracing::trace!("capturing");
    let router = router();
    for key in [ZPUB, ZPRV] {
        for uri in [
            "/api/wallet",
            "/api/wallet.csv",
            "/api/wallet/transactions.csv",
        ] {
            post(&router, uri, &json!({ "key": key })).await;
        }
    }
    let lines = String::from_utf8_lossy(&log.0.lock().expect("log")).into_owned();
    assert!(lines.contains("capturing"));
    assert_holds_no_piece(&lines, ZPUB);
    assert_holds_no_piece(&lines, ZPRV);
}
