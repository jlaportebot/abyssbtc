//! `/api/trace` over the deterministic `DemoExplorer`.

use abyss_core::api::{ErrorBody, ErrorCode, GraphFragment, TraceProgress};
use abyss_server::demo::{demo_txid, DemoExplorer};
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use std::collections::HashSet;
use std::time::Duration;
use tower::ServiceExt;

const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

fn router() -> Router {
    let cfg = ServerConfig::default();
    let state = AppState::new(std::sync::Arc::new(DemoExplorer::new()), &cfg);
    app(state, &cfg)
}

async fn get(app: &Router, uri: &str) -> Response<Body> {
    let request = Request::builder().uri(uri).body(Body::empty());
    app.clone()
        .oneshot(request.expect("request"))
        .await
        .expect("infallible")
}

fn trace_uri(extra: &str) -> String {
    format!("/api/trace?txid={}{extra}", demo_txid(0x01, 1))
}

async fn error_code(response: Response<Body>) -> ErrorCode {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    serde_json::from_slice::<ErrorBody>(&bytes)
        .expect("error body")
        .error
        .code
}

async fn read_events(response: Response<Body>) -> Vec<(String, String)> {
    let mut body = response.into_body();
    let mut text = String::new();
    loop {
        let frame = tokio::time::timeout(FRAME_TIMEOUT, body.frame())
            .await
            .expect("sse frame in time");
        let Some(Ok(frame)) = frame else { break };
        if let Ok(data) = frame.into_data() {
            text.push_str(&String::from_utf8_lossy(&data));
        }
    }
    text.split("\n\n").filter_map(parse_event).collect()
}

fn parse_event(block: &str) -> Option<(String, String)> {
    let name = block.lines().find_map(|l| l.strip_prefix("event:"))?;
    let data = block.lines().find_map(|l| l.strip_prefix("data:"))?;
    Some((name.trim().to_owned(), data.trim().to_owned()))
}

#[tokio::test]
async fn a_trace_streams_graph_and_progress_then_ends_with_done() {
    let app = router();
    let response = get(&app, &trace_uri("&dir=both&depth=2&max_nodes=100")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"].to_str().expect("ascii"),
        "text/event-stream"
    );
    let events = read_events(response).await;
    let (last, _) = events.last().expect("at least one event");
    assert_eq!(last, "done");
    assert!(events.iter().any(|(name, _)| name == "progress"));
    let mut ids = HashSet::new();
    let mut edges = Vec::new();
    for (name, data) in events.iter().filter(|(name, _)| name == "graph") {
        let fragment: GraphFragment = serde_json::from_str(data).unwrap_or_else(|e| {
            panic!("{name} payload is a GraphFragment: {e}: {data}");
        });
        ids.extend(fragment.nodes.iter().map(|n| n.id));
        edges.extend(fragment.edges);
    }
    assert!(!ids.is_empty(), "the trace drew nodes");
    assert!(edges
        .iter()
        .all(|e| ids.contains(&e.source) && ids.contains(&e.target)));
    let progress = events
        .iter()
        .rev()
        .find(|(name, _)| name == "progress")
        .expect("progress");
    assert!(serde_json::from_str::<TraceProgress>(&progress.1).is_ok());
}

#[tokio::test]
async fn invalid_parameters_are_a_400_with_the_json_error_body() {
    let app = router();
    let bad = [
        "/api/trace".to_owned(),
        "/api/trace?txid=zz".to_owned(),
        trace_uri("&dir=sideways"),
        trace_uri("&depth=abc"),
        trace_uri("&depth=-1"),
        trace_uri("&max_nodes=-1"),
    ];
    for uri in bad {
        let response = get(&app, &uri).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(error_code(response).await, ErrorCode::BadRequest, "{uri}");
    }
}

#[tokio::test]
async fn unlimited_and_large_depth_and_nodes_are_accepted() {
    let app = router();
    for extra in ["&depth=0&max_nodes=20", "&depth=12&max_nodes=10000"] {
        let response = get(&app, &trace_uri(extra)).await;
        assert_eq!(response.status(), StatusCode::OK, "{extra}");
        let events = read_events(response).await;
        assert_eq!(events.last().map(|(n, _)| n.as_str()), Some("done"));
    }
}

#[tokio::test]
async fn an_unknown_root_is_a_404_before_any_stream_starts() {
    let app = router();
    let uri = format!("/api/trace?txid={}", demo_txid(0xf0, 1));
    let response = get(&app, &uri).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(error_code(response).await, ErrorCode::NotFound);
}

#[tokio::test]
async fn the_third_concurrent_trace_is_refused_until_one_closes() {
    let app = router();
    let first = get(&app, &trace_uri("")).await;
    let second = get(&app, &trace_uri("")).await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::OK);
    let third = get(&app, &trace_uri("")).await;
    assert_eq!(third.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error_code(third).await, ErrorCode::TooBusy);
    drop(first);
    let again = get(&app, &trace_uri("")).await;
    assert_eq!(again.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_finished_trace_frees_its_slot() {
    let app = router();
    for _ in 0..3 {
        let response = get(&app, &trace_uri("&depth=1")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let events = read_events(response).await;
        assert_eq!(events.last().map(|(n, _)| n.as_str()), Some("done"));
    }
}

async fn progress_payloads(extra: &str) -> Vec<String> {
    let events = read_events(get(&router(), &trace_uri(extra)).await).await;
    events
        .into_iter()
        .filter(|(name, _)| name == "progress")
        .map(|(_, data)| data)
        .collect()
}

#[tokio::test]
async fn progress_says_truncated_only_when_the_node_limit_cut_the_trace() {
    let whole = progress_payloads("&dir=forward&depth=1&max_nodes=5000").await;
    assert!(!whole.is_empty());
    assert!(
        whole.iter().all(|data| !data.contains("truncated")),
        "{whole:?}"
    );
    let cut = progress_payloads("&dir=both&depth=4&max_nodes=2").await;
    let last = cut.last().expect("progress");
    assert!(last.contains("\"truncated\":true"), "{last}");
}
