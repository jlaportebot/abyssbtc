//! The served OpenAPI document describes what the server really answers: live demo responses are
//! checked against its schemas.

use abyss_server::demo::{demo_label_set, DemoExplorer, DEMO_LABELS};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

/// The account key of the BIP84 test vector: the demo's wallet.
const WALLET_KEY: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";
const ADDRESS: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";
/// How often a `202` answer is asked again.
const ATTEMPTS: u32 = 500;
/// Query parameters that take any text; every other one refuses [`NONSENSE`].
const FREE_TEXT: [&str; 2] = ["q", "source"];
const NONSENSE: &str = "zz";

fn router() -> Router {
    let cfg = ServerConfig::default();
    let demo = Arc::new(DemoExplorer::new());
    app(
        AppState::with_label_sets(demo, &cfg, vec![demo_label_set()]),
        &cfg,
    )
}

async fn ask(app: &Router, method: Method, uri: &str, body: &str) -> (StatusCode, Value) {
    for _ in 0..ATTEMPTS {
        let request = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .expect("request");
        let response = app.clone().oneshot(request).await.expect("infallible");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("body");
        if status != StatusCode::ACCEPTED {
            let value = serde_json::from_slice(&bytes.to_bytes()).expect("json");
            return (status, value);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{uri} stayed pending");
}

fn kind_matches(kind: &str, value: &Value) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_u64() || value.is_i64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        other => panic!("unknown type {other}"),
    }
}

/// The subset of JSON Schema the document uses.
fn check(doc: &Value, schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let pointer = name.trim_start_matches('#');
        let target = doc.pointer(pointer).unwrap_or_else(|| panic!("{name}"));
        return check(doc, target, value, at);
    }
    if let Some(choices) = schema["oneOf"].as_array() {
        // The only choice in the document is "null or a type".
        assert_eq!(choices[0]["type"], "null", "{at}");
        if !value.is_null() {
            check(doc, &choices[1], value, at);
        }
        return;
    }
    match &schema["type"] {
        Value::String(kind) => assert!(kind_matches(kind, value), "{at}: {value} is no {kind}"),
        Value::Array(kinds) => {
            let fits = kinds
                .iter()
                .any(|k| kind_matches(k.as_str().expect("type"), value));
            assert!(fits, "{at}: {value}");
        }
        _ => {}
    }
    if let Some(allowed) = schema["enum"].as_array() {
        assert!(allowed.contains(value), "{at}: {value}");
    }
    if let Some(items) = value.as_array() {
        for item in items {
            check(doc, &schema["items"], item, &format!("{at}[]"));
        }
    }
    if let Some(object) = value.as_object() {
        check_object(doc, schema, object, at);
    }
}

fn check_object(doc: &Value, schema: &Value, object: &serde_json::Map<String, Value>, at: &str) {
    for name in schema["required"].as_array().into_iter().flatten() {
        let name = name.as_str().expect("name");
        assert!(object.contains_key(name), "{at}: {name} is missing");
    }
    for (key, value) in object {
        let property = match schema["properties"].get(key) {
            Some(property) => property,
            None => {
                let extra = &schema["additionalProperties"];
                assert!(extra.is_object(), "{at}: {key} is not documented");
                extra
            }
        };
        check(doc, property, value, &format!("{at}.{key}"));
    }
}

async fn document(app: &Router) -> Value {
    let (status, doc) = ask(app, Method::GET, "/api/openapi.json", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(doc["openapi"], "3.1.0");
    doc
}

async fn check_route(app: &Router, doc: &Value, method: Method, path: &str, uri: &str, body: &str) {
    let name = method.as_str().to_lowercase();
    let (status, value) = ask(app, method, uri, body).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {value}");
    let schema = &doc["paths"][path][&name]["responses"]["200"]["content"]["application/json"];
    assert!(schema.is_object(), "{path} has no JSON schema");
    check(doc, &schema["schema"], &value, path);
}

#[tokio::test]
async fn demo_answers_fit_their_schemas() {
    let app = router();
    let doc = document(&app).await;
    let blocks = ask(&app, Method::GET, "/api/block/900/txs", "").await.1;
    let txid = blocks["txs"][1]["txid"].as_str().expect("txid").to_owned();
    let pool = ask(&app, Method::GET, "/api/pools", "").await.1;
    let slug = pool["pools"][0]["slug"].as_str().expect("slug").to_owned();
    let gets = [
        ("/api/tip", "/api/tip".to_owned()),
        ("/api/blocks", "/api/blocks".to_owned()),
        ("/api/blocks/stats", "/api/blocks/stats".to_owned()),
        ("/api/block/{id}", "/api/block/900".to_owned()),
        ("/api/block/{id}/txs", "/api/block/900/txs".to_owned()),
        (
            "/api/block/{id}/profile",
            "/api/block/900/profile".to_owned(),
        ),
        ("/api/blocks/profile", "/api/blocks/profile".to_owned()),
        ("/api/transfers", "/api/transfers".to_owned()),
        ("/api/block/{id}/audit", "/api/block/900/audit".to_owned()),
        ("/api/block/{id}/audit", "/api/block/1000/audit".to_owned()),
        ("/api/tx/{txid}", format!("/api/tx/{txid}")),
        (
            "/api/tx/{txid}/outspends",
            format!("/api/tx/{txid}/outspends"),
        ),
        (
            "/api/tx/{txid}/analysis",
            format!("/api/tx/{txid}/analysis"),
        ),
        ("/api/tx/{txid}/proof", format!("/api/tx/{txid}/proof")),
        ("/api/address/{addr}", format!("/api/address/{ADDRESS}")),
        (
            "/api/address/{addr}/txs",
            format!("/api/address/{ADDRESS}/txs"),
        ),
        (
            "/api/address/{addr}/utxos",
            format!("/api/address/{ADDRESS}/utxos"),
        ),
        (
            "/api/address/{addr}/flows",
            format!("/api/address/{ADDRESS}/flows"),
        ),
        (
            "/api/address/{addr}/balance",
            format!("/api/address/{ADDRESS}/balance"),
        ),
        (
            "/api/address/{addr}/exposure",
            format!("/api/address/{ADDRESS}/exposure"),
        ),
        ("/api/mempool", "/api/mempool".to_owned()),
        ("/api/mempool/recent", "/api/mempool/recent".to_owned()),
        ("/api/mempool/history", "/api/mempool/history".to_owned()),
        ("/api/fees", "/api/fees".to_owned()),
        ("/api/network", "/api/network".to_owned()),
        ("/api/network/epochs", "/api/network/epochs".to_owned()),
        ("/api/network/days", "/api/network/days".to_owned()),
        ("/api/pools", "/api/pools".to_owned()),
        ("/api/pool/{slug}", format!("/api/pool/{slug}")),
        ("/api/labels", "/api/labels".to_owned()),
        ("/api/labels/sources", "/api/labels/sources".to_owned()),
        ("/api/search", "/api/search?q=900".to_owned()),
        ("/api/health", "/api/health".to_owned()),
        ("/api/stats", "/api/stats".to_owned()),
    ];
    for (path, uri) in gets {
        check_route(&app, &doc, Method::GET, path, &uri, "").await;
    }
    let lookup = format!(r#"{{"addresses":["{}"]}}"#, DEMO_LABELS[0].0);
    let balances = format!(r#"{{"addresses":["{ADDRESS}"]}}"#);
    let wallet = format!(r#"{{"key":"{WALLET_KEY}"}}"#);
    let posts = [
        ("/api/labels/lookup", lookup),
        ("/api/balances", balances),
        ("/api/wallet", wallet),
    ];
    for (path, body) in posts {
        check_route(&app, &doc, Method::POST, path, path, &body).await;
    }
}

#[tokio::test]
async fn errors_fit_their_schema() {
    let app = router();
    let doc = document(&app).await;
    let (status, value) = ask(&app, Method::GET, "/api/tx/zz", "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let schema = serde_json::json!({ "$ref": "#/components/schemas/ErrorBody" });
    check(&doc, &schema, &value, "error");
}

/// The path with its parameters filled in from the demo chain.
async fn sample_of(app: &Router, path: &str) -> String {
    let blocks = ask(app, Method::GET, "/api/block/900/txs", "").await.1;
    let txid = blocks["txs"][1]["txid"].as_str().expect("txid");
    let pools = ask(app, Method::GET, "/api/pools", "").await.1;
    let slug = pools["pools"][0]["slug"].as_str().expect("slug");
    path.replace("{id}", "900")
        .replace("{txid}", txid)
        .replace("{addr}", ADDRESS)
        .replace("{slug}", slug)
        .replace("{n}", "0")
}

async fn status_of(app: &Router, uri: &str) -> StatusCode {
    let request = Request::builder().uri(uri).body(Body::empty());
    let response = app.clone().oneshot(request.expect("request")).await;
    response.expect("infallible").status()
}

/// The path's URI with the required query parameters the document names, ready for one more.
async fn base_of(app: &Router, path: &str, parameters: &[Value]) -> String {
    let mut uri = sample_of(app, path).await;
    uri.push('?');
    let required = parameters
        .iter()
        .filter(|p| p["in"] == "query" && p["required"] == true);
    for parameter in required {
        let value = match parameter["name"].as_str().expect("name") {
            "txid" => sample_of(app, "{txid}").await,
            _ => "900".to_owned(),
        };
        let name = parameter["name"].as_str().expect("name");
        uri.push_str(&format!("{name}={value}&"));
    }
    uri
}

/// The query parameters of `path` the route does not read, or why it cannot be asked at all.
async fn unread(app: &Router, path: &str, parameters: &[Value]) -> Vec<String> {
    let base = base_of(app, path, parameters).await;
    if !status_of(app, &base).await.is_success() {
        return vec![format!(
            "{base} is refused with only the required parameters"
        )];
    }
    let mut found = Vec::new();
    for parameter in parameters.iter().filter(|p| p["in"] == "query") {
        let name = parameter["name"].as_str().expect("name");
        let uri = format!("{base}{name}={NONSENSE}");
        let takes_text = FREE_TEXT.contains(&name);
        if !takes_text && status_of(app, &uri).await != StatusCode::BAD_REQUEST {
            found.push(uri);
        }
    }
    found
}

/// An unknown parameter is ignored, so a misnamed one in the document would answer `200`.
#[tokio::test]
async fn every_documented_query_parameter_is_read_by_its_route() {
    let app = router();
    let doc = document(&app).await;
    let mut ignored = Vec::new();
    for (path, operations) in doc["paths"].as_object().expect("paths") {
        let Some(parameters) = operations["get"]["parameters"].as_array() else {
            continue;
        };
        if parameters.iter().any(|p| p["in"] == "query") {
            ignored.extend(unread(&app, path, parameters).await);
        }
    }
    assert!(ignored.is_empty(), "{ignored:#?}");
}

#[tokio::test]
async fn the_trace_is_documented_as_the_event_stream_it_is() {
    let app = router();
    let doc = document(&app).await;
    let content = &doc["paths"]["/api/trace"]["get"]["responses"]["200"]["content"];
    assert!(content["text/event-stream"].is_object(), "{content}");
}
