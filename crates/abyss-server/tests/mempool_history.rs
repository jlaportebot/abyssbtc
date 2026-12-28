//! HTTP tests of `/api/mempool/history` and its CSV twin over the deterministic `DemoExplorer`.

use abyss_server::demo::DemoExplorer;
use abyss_server::{app, AppState, ServerConfig};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

fn router() -> Router {
    let cfg = ServerConfig::default();
    app(AppState::new(Arc::new(DemoExplorer::new()), &cfg), &cfg)
}

/// Status, `Cache-Control`, ETag and body.
async fn get(app: &Router, uri: &str) -> (StatusCode, String, String, String) {
    let request = Request::builder().uri(uri).body(Body::empty());
    let response = app
        .clone()
        .oneshot(request.expect("request"))
        .await
        .expect("infallible");
    let status = response.status();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .map_or(String::new(), |v| v.to_str().expect("ascii").to_owned())
    };
    let (cache, etag) = (header("cache-control"), header("etag"));
    let body = response.into_body().collect().await.expect("body");
    let text = String::from_utf8(body.to_bytes().to_vec()).expect("utf-8");
    (status, cache, etag, text)
}

fn json(body: &str) -> Value {
    serde_json::from_str(body).expect("json")
}

#[tokio::test]
async fn the_default_range_is_a_day_of_minutes_with_one_gap() {
    let app = router();
    let (status, cache, etag, body) = get(&app, "/api/mempool/history").await;
    assert_eq!((status, cache.as_str()), (StatusCode::OK, "no-cache"));
    assert!(!etag.is_empty());
    let history = json(&body);
    assert_eq!(
        (&history["range"], &history["step"]),
        (&"24h".into(), &60.into())
    );
    assert_eq!(history["bands"].as_array().map(Vec::len), Some(14));
    let points = history["points"].as_array().expect("points");
    assert!(points.len() > 1_300, "{}", points.len());
    let mut gaps = 0;
    for pair in points.windows(2) {
        let delta = pair[1][0].as_u64().expect("time") - pair[0][0].as_u64().expect("time");
        gaps += u32::from(delta > 180);
        assert!(delta > 0 && delta % 60 == 0);
    }
    assert_eq!(gaps, 1);
    for point in points {
        let bands = point[8].as_array().expect("bands");
        assert_eq!(bands.len(), 15);
        let sum: u64 = bands.iter().filter_map(Value::as_u64).sum();
        assert_eq!(point[2], sum);
    }
}

#[tokio::test]
async fn every_range_has_its_step_and_unknown_ones_are_rejected() {
    let app = router();
    for (range, step) in [("2h", 10), ("24h", 60), ("7d", 600), ("30d", 3_600)] {
        let (status, _, _, body) = get(&app, &format!("/api/mempool/history?range={range}")).await;
        assert_eq!(status, StatusCode::OK, "{range}");
        assert_eq!(json(&body)["step"], step, "{range}");
    }
    for bad in ["1y", "", "24H"] {
        for path in ["history", "history.csv"] {
            let (status, ..) = get(&app, &format!("/api/mempool/{path}?range={bad}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {bad:?}");
        }
    }
}

#[tokio::test]
async fn the_csv_columns_equal_the_json() {
    let app = router();
    let (_, _, _, body) = get(&app, "/api/mempool/history?range=7d").await;
    let (status, cache, _, csv) = get(&app, "/api/mempool/history.csv?range=7d").await;
    assert_eq!((status, cache.as_str()), (StatusCode::OK, "no-cache"));
    let mut lines = csv.lines();
    assert_eq!(
        lines.next(),
        Some("time,count,vsize,total_fee,min_fee_rate,fastest,half_hour,hour,vsize_0,vsize_0.1,vsize_0.2,vsize_0.5,vsize_1,vsize_2,vsize_3,vsize_5,vsize_8,vsize_12,vsize_20,vsize_35,vsize_60,vsize_100,vsize_200")
    );
    let history = json(&body);
    let points = history["points"].as_array().expect("points");
    let rows: Vec<Vec<f64>> = lines
        .map(|l| l.split(',').map(|c| c.parse().expect("number")).collect())
        .collect();
    assert_eq!(rows.len(), points.len());
    for (row, point) in rows.iter().zip(points) {
        let point = point.as_array().expect("array");
        let flat: Vec<f64> = point[..8]
            .iter()
            .chain(point[8].as_array().expect("bands"))
            .filter_map(Value::as_f64)
            .collect();
        assert_eq!(row, &flat);
    }
}
