//! Every answer carries the browser protections.

use abyss_server::demo::DemoExplorer;
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Request, Response};
use axum::Router;
use std::sync::Arc;
use tower::ServiceExt;

/// One inline script, the import map and an external script, as the built page has.
const PAGE: &str = "<!doctype html><head><script>var a=1;</script>\n\
<script type=\"importmap\">{\"imports\":{}}</script>\n\
<script type=\"module\" src=\"/main.js\"></script></head>";
/// `sha256` of the two inline scripts of [`PAGE`], computed with Python's `hashlib`.
const PAGE_HASHES: [&str; 2] = [
    "'sha256-gaaMFNHZyRta8zB2VHkWLMP4tMxJ+d8v3dTW7nw2r6M='",
    "'sha256-URrTy+Il/Nz0lHojVUx275hWqAWhkSF0VsHbUM4/6Hw='",
];

fn router(page: &str) -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("index.html"), page).expect("write");
    let cfg = ServerConfig {
        static_dir: Some(dir.path().to_owned()),
        ..ServerConfig::default()
    };
    let state = AppState::new(Arc::new(DemoExplorer::new()), &cfg);
    (app(state, &cfg), dir)
}

async fn get(app: &Router, uri: &str, host: &str) -> Response<Body> {
    let request = Request::builder()
        .uri(uri)
        .header(header::HOST, host)
        .body(Body::empty());
    app.clone()
        .oneshot(request.expect("request"))
        .await
        .expect("infallible")
}

fn value<'a>(response: &'a Response<Body>, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .map_or("", |v| v.to_str().expect("ascii"))
}

#[tokio::test]
async fn pages_data_errors_and_streams_all_carry_the_headers() {
    let (app, _dir) = router(PAGE);
    for (uri, host) in [
        ("/", "127.0.0.1"),
        ("/api/tip", "127.0.0.1"),
        ("/api/nothing", "127.0.0.1"),
        ("/api/events", "127.0.0.1"),
        ("/api/tip", "evil.example"),
    ] {
        let response = get(&app, uri, host).await;
        assert_eq!(
            value(&response, "x-content-type-options"),
            "nosniff",
            "{uri}"
        );
        assert_eq!(value(&response, "x-frame-options"), "DENY", "{uri}");
        assert_eq!(value(&response, "referrer-policy"), "no-referrer", "{uri}");
        let policy = value(&response, "content-security-policy");
        assert!(policy.starts_with("default-src 'self';"), "{uri}: {policy}");
    }
}

#[tokio::test]
async fn the_policy_allows_the_inline_scripts_of_the_page_and_no_other_inline_code() {
    let (app, _dir) = router(PAGE);
    let response = get(&app, "/", "127.0.0.1").await;
    let policy = value(&response, "content-security-policy");
    let scripts = policy
        .split("; ")
        .find(|d| d.starts_with("script-src "))
        .expect("script-src");
    assert_eq!(
        scripts,
        format!(
            "script-src 'self' 'wasm-unsafe-eval' {} {}",
            PAGE_HASHES[0], PAGE_HASHES[1]
        )
    );
    for directive in [
        "worker-src 'self'",
        "object-src 'none'",
        "frame-ancestors 'none'",
    ] {
        assert!(policy.split("; ").any(|d| d == directive), "{directive}");
    }
}
