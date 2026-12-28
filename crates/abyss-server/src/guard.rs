//! Request guard: concurrency limit with load shedding, timeout, metrics.

use crate::error::ApiError;
use crate::metrics::Metrics;
use axum::extract::{MatchedPath, Request, State};
use axum::http::header;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// State of the guard middleware.
pub struct Guard {
    limiter: Semaphore,
    timeout: Duration,
    metrics: Arc<Metrics>,
}

impl Guard {
    /// A guard allowing `max_concurrent` requests, each at most `timeout`.
    #[must_use]
    pub fn new(max_concurrent: usize, timeout: Duration, metrics: Arc<Metrics>) -> Arc<Self> {
        Arc::new(Self {
            limiter: Semaphore::new(max_concurrent),
            timeout,
            metrics,
        })
    }
}

fn body_bytes(response: &Response) -> u64 {
    response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Middleware: shed when over the limit, enforce the timeout, record latency.
///
/// SSE responses return their headers immediately, so the permit and timeout
/// cover only the time to first byte, never the stream lifetime.
pub async fn guard(State(guard): State<Arc<Guard>>, request: Request, next: Next) -> Response {
    let started = Instant::now();
    let pattern = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str);
    let route = guard.metrics.route_index(pattern);
    let response = match guard.limiter.try_acquire() {
        Err(_) => {
            guard.metrics.count_shed();
            ApiError::too_busy("server is at its concurrency limit").into_response()
        }
        Ok(_permit) => match tokio::time::timeout(guard.timeout, next.run(request)).await {
            Ok(response) => response,
            Err(_) => {
                guard.metrics.count_timeout();
                ApiError::timeout("request exceeded the server timeout").into_response()
            }
        },
    };
    guard
        .metrics
        .record(route, started.elapsed(), body_bytes(&response));
    response
}
