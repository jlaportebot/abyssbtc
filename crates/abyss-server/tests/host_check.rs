//! Requests are answered only for known host names, so that a page on another origin cannot reach
//! the explorer by pointing its own name at it (DNS rebinding).

use abyss_core::api::{ErrorBody, ErrorCode};
use abyss_server::demo::DemoExplorer;
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

fn router(allowed: &[&str]) -> Router {
    let cfg = ServerConfig {
        allowed_hosts: allowed.iter().map(|h| (*h).to_owned()).collect(),
        ..ServerConfig::default()
    };
    app(AppState::new(Arc::new(DemoExplorer::new()), &cfg), &cfg)
}

async fn status_for(app: &Router, hosts: &[&str]) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder().uri("/api/tip");
    for host in hosts {
        request = request.header(header::HOST, *host);
    }
    let request = request.body(Body::empty()).expect("request");
    let response = app.clone().oneshot(request).await.expect("infallible");
    let status = response.status();
    let body = response.into_body().collect().await.expect("body");
    (status, body.to_bytes().to_vec())
}

#[tokio::test]
async fn addresses_localhost_and_configured_names_are_answered() {
    let app = router(&["Abyss.lan"]);
    for host in [
        "192.0.2.10",
        "192.0.2.10:8477",
        "127.0.0.1:1",
        "[::1]:8477",
        "[fe80::1]",
        "localhost",
        "LocalHost:8477",
        "abyss.lan:8477",
        "abyss.lan.",
    ] {
        assert_eq!(status_for(&app, &[host]).await.0, StatusCode::OK, "{host}");
    }
    assert_eq!(
        status_for(&app, &[]).await.0,
        StatusCode::OK,
        "no Host: not a browser"
    );
}

#[tokio::test]
async fn any_other_name_is_misdirected() {
    let app = router(&["abyss.lan"]);
    let refused: [&[&str]; 7] = [
        &["evil.example"],
        &["evil.example:8477"],
        &["localhost.evil.example"],
        &["192.0.2.10.evil.example"],
        &["user@127.0.0.1"],
        &[""],
        &["127.0.0.1", "evil.example"],
    ];
    for hosts in refused {
        let (status, body) = status_for(&app, hosts).await;
        assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{hosts:?}");
        let error: ErrorBody = serde_json::from_slice(&body).expect("error body");
        assert_eq!(error.error.code, ErrorCode::BadRequest);
    }
}

#[tokio::test]
async fn the_name_in_an_absolute_request_target_is_checked_too() {
    let request = Request::builder()
        .uri("http://evil.example/api/tip")
        .header(header::HOST, "127.0.0.1")
        .body(Body::empty())
        .expect("request");
    let response = router(&[]).oneshot(request).await.expect("infallible");
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
}

/// How the deployment is really reached: by address over the LAN and the VPN, and as localhost
/// by `scripts/deploy.sh` and the health checks.
#[tokio::test]
async fn the_deployment_addresses_are_answered_without_configuration() {
    let app = router(&[]);
    for host in [
        "192.0.2.11:8477",
        "192.0.2.10:8477",
        "127.0.0.1:8477",
        "localhost:8477",
    ] {
        assert_eq!(status_for(&app, &[host]).await.0, StatusCode::OK, "{host}");
    }
}
