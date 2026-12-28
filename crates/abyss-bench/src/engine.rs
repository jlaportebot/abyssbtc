//! Closed-loop load engine: one keep-alive HTTP/1.1 connection per worker.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use bytes::Bytes;
use http::header::HOST;
use http::{HeaderName, HeaderValue, Request};
use http_body_util::{BodyExt, Empty};
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::args::{Config, RunLimit};
use crate::stats::{FailureKind, WorkerStats};
use crate::summary::Summary;
use crate::targets::{Rotation, Target};

const CONNECT_RETRY_BACKOFF: Duration = Duration::from_millis(50);

type Sender = SendRequest<Empty<Bytes>>;

/// Shared, read-mostly run state handed to every worker.
struct RunPlan {
    targets: Vec<Target>,
    headers: Vec<(HeaderName, HeaderValue)>,
    timeout: Duration,
    warmup_end: Instant,
    hard_end: Option<Instant>,
    request_limit: Option<u64>,
    claimed: AtomicU64,
}

impl RunPlan {
    /// Claims one measured-request slot; always succeeds in duration mode.
    fn claim_ticket(&self) -> bool {
        match self.request_limit {
            None => true,
            Some(limit) => self.claimed.fetch_add(1, Ordering::Relaxed) < limit,
        }
    }
}

/// Decides whether a worker should send another request now.
/// Returns `None` to stop, otherwise whether the request is inside the measured window.
fn next_request_mode(plan: &RunPlan) -> Option<bool> {
    let now = Instant::now();
    if plan.hard_end.is_some_and(|end| now >= end) {
        return None;
    }
    let measuring = now >= plan.warmup_end;
    if measuring && !plan.claim_ticket() {
        return None;
    }
    Some(measuring)
}

/// Runs the configured load and returns the merged summary.
pub async fn run(config: &Config) -> Result<Summary> {
    let warmup_end = Instant::now() + config.warmup;
    let (hard_end, request_limit) = match config.limit {
        RunLimit::Duration(length) => (Some(warmup_end + length), None),
        RunLimit::Requests(total) => (None, Some(total)),
    };
    let plan = Arc::new(RunPlan {
        targets: config.targets.clone(),
        headers: config.headers.clone(),
        timeout: config.timeout,
        warmup_end,
        hard_end,
        request_limit,
        claimed: AtomicU64::new(0),
    });

    let mut workers = JoinSet::new();
    for worker_id in 0..config.connections {
        workers.spawn(run_worker(worker_id, Arc::clone(&plan)));
    }
    let mut total = WorkerStats::new()?;
    while let Some(joined) = workers.join_next().await {
        let stats = joined.context("benchmark worker panicked")??;
        total.merge(&stats)?;
    }

    let finished = Instant::now();
    let measured_end = plan.hard_end.map_or(finished, |end| end.min(finished));
    let elapsed = measured_end.saturating_duration_since(plan.warmup_end);
    Ok(Summary::from_stats(&total, config.connections, elapsed))
}

async fn run_worker(worker_id: usize, plan: Arc<RunPlan>) -> Result<WorkerStats> {
    let mut stats = WorkerStats::new()?;
    let mut rotation = Rotation::new(plan.targets.len(), worker_id);
    let mut connection = Connection::default();
    while let Some(measuring) = next_request_mode(&plan) {
        let target = &plan.targets[rotation.next_index()];
        connection
            .exchange_once(target, &plan, &mut stats, measuring)
            .await?;
    }
    Ok(stats)
}

/// Result of one send on a worker's connection.
enum Attempt {
    Responded {
        status: u16,
        body_bytes: u64,
        latency: Duration,
    },
    ConnectFailed(FailureKind),
    RequestFailed(FailureKind),
    /// A reused connection died before any response; the server closed it between requests.
    Stale,
}

/// One worker's keep-alive connection, reopened when it dies.
#[derive(Default)]
struct Connection {
    sender: Option<Sender>,
    has_connected: bool,
}

impl Connection {
    /// Sends one request and records its outcome when `measuring`.
    /// A stale reused connection is retried once on a fresh one without counting an error.
    async fn exchange_once(
        &mut self,
        target: &Target,
        plan: &RunPlan,
        stats: &mut WorkerStats,
        measuring: bool,
    ) -> Result<()> {
        let mut attempt = self.attempt(target, plan, stats, measuring).await?;
        if matches!(attempt, Attempt::Stale) {
            attempt = self.attempt(target, plan, stats, measuring).await?;
        }
        if matches!(attempt, Attempt::ConnectFailed(_)) {
            sleep(CONNECT_RETRY_BACKOFF).await;
        }
        if measuring {
            record_attempt(stats, attempt);
        }
        Ok(())
    }

    async fn attempt(
        &mut self,
        target: &Target,
        plan: &RunPlan,
        stats: &mut WorkerStats,
        measuring: bool,
    ) -> Result<Attempt> {
        let request = build_request(target, &plan.headers)?;
        let (mut sender, reused) = match self.acquire(target, plan.timeout, stats, measuring).await
        {
            Ok(acquired) => acquired,
            Err(kind) => return Ok(Attempt::ConnectFailed(kind)),
        };
        let started = Instant::now();
        Ok(
            match timeout(plan.timeout, exchange(&mut sender, request)).await {
                Ok(Ok((status, body_bytes))) => {
                    self.sender = Some(sender);
                    Attempt::Responded {
                        status,
                        body_bytes,
                        latency: started.elapsed(),
                    }
                }
                Ok(Err(_)) if reused => Attempt::Stale,
                Ok(Err(_)) => Attempt::RequestFailed(FailureKind::Transport),
                // The connection state is unknown after a timeout, so it is dropped and reopened.
                Err(_) => Attempt::RequestFailed(FailureKind::Timeout),
            },
        )
    }

    /// Returns a live connection and whether it was reused, or opens a new one.
    async fn acquire(
        &mut self,
        target: &Target,
        limit: Duration,
        stats: &mut WorkerStats,
        measuring: bool,
    ) -> Result<(Sender, bool), FailureKind> {
        if let Some(sender) = self.sender.take().filter(|sender| !sender.is_closed()) {
            return Ok((sender, true));
        }
        let sender = open_connection(target, limit).await?;
        if self.has_connected && measuring {
            stats.record_reconnect();
        }
        self.has_connected = true;
        Ok((sender, false))
    }
}

fn record_attempt(stats: &mut WorkerStats, attempt: Attempt) {
    match attempt {
        Attempt::Responded {
            status,
            body_bytes,
            latency,
        } => stats.record_response(status, body_bytes, latency),
        Attempt::ConnectFailed(kind) | Attempt::RequestFailed(kind) => stats.record_failure(kind),
        Attempt::Stale => stats.record_failure(FailureKind::Transport),
    }
}

async fn open_connection(target: &Target, limit: Duration) -> Result<Sender, FailureKind> {
    match timeout(limit, connect(&target.addr)).await {
        Err(_) => Err(FailureKind::Timeout),
        Ok(Err(_)) => Err(FailureKind::Connect),
        Ok(Ok(sender)) => Ok(sender),
    }
}

async fn connect(addr: &str) -> Result<Sender> {
    let stream = TcpStream::connect(addr)
        .await
        .with_context(|| format!("failed to connect to {addr}"))?;
    stream
        .set_nodelay(true)
        .with_context(|| format!("failed to set TCP_NODELAY on {addr}"))?;
    let (sender, connection) = http1::handshake(TokioIo::new(stream))
        .await
        .with_context(|| format!("HTTP/1.1 handshake with {addr} failed"))?;
    // Connection errors surface to the request side as send/body errors, which are counted there.
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(sender)
}

fn build_request(
    target: &Target,
    headers: &[(HeaderName, HeaderValue)],
) -> Result<Request<Empty<Bytes>>> {
    let mut builder = Request::get(target.path.as_str()).header(HOST, target.host_header.as_str());
    for (name, value) in headers {
        builder = builder.header(name.clone(), value.clone());
    }
    builder
        .body(Empty::new())
        .context("failed to build benchmark request")
}

/// Sends one request and drains its body; returns status and body length.
async fn exchange(
    sender: &mut Sender,
    request: Request<Empty<Bytes>>,
) -> Result<(u16, u64), hyper::Error> {
    sender.ready().await?;
    let response = sender.send_request(request).await?;
    let status = response.status().as_u16();
    let mut body = response.into_body();
    let mut body_bytes = 0u64;
    while let Some(frame) = body.frame().await {
        if let Some(data) = frame?.data_ref() {
            body_bytes += data.len() as u64;
        }
    }
    Ok((status, body_bytes))
}
