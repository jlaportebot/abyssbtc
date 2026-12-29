//! `GET /api/trace`: stream a fund-flow trace as server-sent events.

use crate::error::ApiError;
use crate::lease::{lease, Lease};
use crate::sse::{json_event, respond};
use crate::state::AppState;
use abyss_chain::{in_lane, Lane};
use abyss_core::api::{Outspend, TxDetail};
use abyss_core::{Explorer, ExplorerError, Txid};
use abyss_trace::{start_trace, Direction, ExplorerSource, TraceEvent, TraceParams, TraceSource};
use axum::extract::{Query, State};
use axum::http::Uri;
use axum::response::sse::Event;
use axum::response::Response;
use futures_util::stream;
use serde::Deserialize;
use std::convert::Infallible;
use std::future::Future;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit};

/// Traces that may run at once, server-wide (they are the heaviest load on Core).
pub const MAX_CONCURRENT_TRACES: usize = 2;

/// A trace may stream this long in all, so that idle clients cannot keep every place.
const TRACE_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// Bound a trace to [`TRACE_LIFETIME`]: its events are passed on for that long, then the walk is
/// stopped. The lease holds `permit` for as long, or until the response is dropped. A response
/// that its client does not read is not polled, so it cannot time itself out.
fn bounded(
    events: mpsc::Receiver<TraceEvent>,
    permit: OwnedSemaphorePermit,
) -> (mpsc::Receiver<TraceEvent>, Lease) {
    let (passed, received) = mpsc::channel(1);
    tokio::spawn(tokio::time::timeout(
        TRACE_LIFETIME,
        pass_on(events, passed),
    ));
    (received, lease(permit, TRACE_LIFETIME))
}

async fn pass_on(mut events: mpsc::Receiver<TraceEvent>, passed: mpsc::Sender<TraceEvent>) {
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            () = passed.closed() => return,
        };
        let Some(event) = event else { return };
        if passed.send(event).await.is_err() {
            return;
        }
    }
}

#[derive(Deserialize)]
struct TraceQuery {
    txid: Option<String>,
    dir: Option<Direction>,
    depth: Option<u32>,
    max_nodes: Option<u32>,
    min_value: Option<u64>,
}

impl TraceQuery {
    fn into_params(self) -> Result<TraceParams, ApiError> {
        let text = self
            .txid
            .ok_or_else(|| ApiError::bad_request("txid is required"))?;
        let root = Txid::from_str(&text)
            .map_err(|_| ApiError::bad_request(format!("not a transaction id: {text}")))?;
        let mut params = TraceParams::new(root);
        params.direction = self.dir.unwrap_or(params.direction);
        params.depth = self.depth.unwrap_or(params.depth);
        params.max_nodes = self.max_nodes.unwrap_or(params.max_nodes);
        params.min_value = self.min_value.unwrap_or(params.min_value);
        if params.depth == 0 || params.max_nodes == 0 || params.depth > 8 || params.max_nodes > 5000
        {
            params.time_budget = Duration::from_secs(4 * 60);
        }
        params.validate()?;
        Ok(params)
    }
}

struct TraceStream {
    events: mpsc::Receiver<TraceEvent>,
    finished: bool,
    shutdown: watch::Receiver<bool>,
    _place: Lease,
}

fn render(event: &TraceEvent) -> Option<Event> {
    match event {
        TraceEvent::Graph(fragment) => json_event("graph", fragment),
        TraceEvent::Progress(progress) => json_event("progress", progress),
        TraceEvent::Done => json_event("done", &serde_json::json!({})),
    }
}

async fn next_trace_event(
    mut state: TraceStream,
) -> Option<(Result<Event, Infallible>, TraceStream)> {
    loop {
        if state.finished || *state.shutdown.borrow() {
            return None;
        }
        let received = tokio::select! {
            received = state.events.recv() => received,
            _ = state.shutdown.changed() => return None,
        };
        let event = received?;
        state.finished = matches!(event, TraceEvent::Done);
        if let Some(rendered) = render(&event) {
            return Some((Ok(rendered), state));
        }
    }
}

/// A trace source whose every query runs in the background RPC lane.
///
/// The walk runs on a task spawned by `start_trace`, where the lane of the
/// request that started it is not visible (task-locals do not cross a spawn),
/// so each query sets the lane itself.
struct BackgroundSource<S>(S);

impl<S: TraceSource> TraceSource for BackgroundSource<S> {
    fn tx(&self, txid: Txid) -> impl Future<Output = Result<Arc<TxDetail>, ExplorerError>> + Send {
        in_lane(Lane::Background, self.0.tx(txid))
    }

    fn outspends(
        &self,
        txid: Txid,
    ) -> impl Future<Output = Result<Arc<[Outspend]>, ExplorerError>> + Send {
        in_lane(Lane::Background, self.0.outspends(txid))
    }
}

/// `GET /api/trace`. Dropping the response (client disconnect) drops the
/// receiver, which stops the walk.
pub(crate) async fn trace<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    uri: Uri,
) -> Result<Response, ApiError> {
    let query = Query::<TraceQuery>::try_from_uri(&uri)
        .map(|q| q.0)
        .map_err(|e| ApiError::bad_request(format!("invalid query string: {e}")))?;
    let params = query.into_params()?;
    let permit = Arc::clone(&st.trace_slots)
        .try_acquire_owned()
        .map_err(|_| ApiError::too_busy("too many traces are running"))?;
    let source = Arc::new(BackgroundSource(ExplorerSource::new(Arc::clone(
        &st.explorer,
    ))));
    let events = start_trace(source, params).await?;
    let (events, place) = bounded(events, permit);
    let state = TraceStream {
        events,
        finished: false,
        shutdown: st.shutdown_signal(),
        _place: place,
    };
    Ok(respond(stream::unfold(state, next_trace_event)))
}

#[cfg(test)]
mod lane_tests {
    use super::*;
    use abyss_chain::current_lane;
    use std::sync::Mutex;

    /// Records the lane each query runs in; always answers `NotFound`.
    #[derive(Default)]
    struct LaneProbe(Mutex<Vec<Lane>>);

    impl LaneProbe {
        async fn record(&self) -> ExplorerError {
            self.0.lock().expect("probe lock").push(current_lane());
            ExplorerError::NotFound("probe".into())
        }

        fn lanes(&self) -> Vec<Lane> {
            self.0.lock().expect("probe lock").clone()
        }
    }

    impl TraceSource for LaneProbe {
        fn tx(&self, _: Txid) -> impl Future<Output = Result<Arc<TxDetail>, ExplorerError>> + Send {
            let record = self.record();
            async move { Err(record.await) }
        }

        fn outspends(
            &self,
            _: Txid,
        ) -> impl Future<Output = Result<Arc<[Outspend]>, ExplorerError>> + Send {
            let record = self.record();
            async move { Err(record.await) }
        }
    }

    async fn query_from_spawned_task<S: TraceSource>(source: Arc<S>) {
        let txid = Txid::from_str(&"11".repeat(32)).expect("valid txid");
        tokio::spawn(async move {
            assert!(source.tx(txid).await.is_err());
            assert!(source.outspends(txid).await.is_err());
        })
        .await
        .expect("spawned task joins");
    }

    #[tokio::test]
    async fn bare_source_queries_from_a_spawned_task_are_interactive() {
        let probe = Arc::new(LaneProbe::default());
        query_from_spawned_task(Arc::clone(&probe)).await;
        assert_eq!(probe.lanes(), vec![Lane::Interactive, Lane::Interactive]);
    }

    #[tokio::test]
    async fn background_source_queries_run_in_the_background_lane_from_any_task() {
        let source = Arc::new(BackgroundSource(LaneProbe::default()));
        query_from_spawned_task(Arc::clone(&source)).await;
        assert_eq!(source.0.lanes(), vec![Lane::Background, Lane::Background]);
    }
}

#[cfg(test)]
mod lifetime_tests {
    use super::*;
    use tokio::sync::Semaphore;

    #[tokio::test(start_paused = true)]
    async fn a_trace_nobody_reads_stops_and_gives_its_place_back() {
        let slots = Arc::new(Semaphore::new(1));
        let permit = Arc::clone(&slots).try_acquire_owned().expect("free");
        let (walk, events) = mpsc::channel(1);
        let (mut unread, _place) = bounded(events, permit);
        let limit = Duration::from_secs(1);
        for _ in 0..2 {
            let sent = tokio::time::timeout(limit, walk.send(TraceEvent::Done)).await;
            sent.expect("taken from the walk").expect("sent");
        }
        tokio::time::sleep(TRACE_LIFETIME / 2).await;
        assert_eq!(slots.available_permits(), 0, "still within its lifetime");
        tokio::time::sleep(TRACE_LIFETIME).await;
        assert_eq!(slots.available_permits(), 1);
        assert!(walk.is_closed(), "the walk is told to stop");
        assert!(unread.recv().await.is_some(), "what had arrived is kept");
        assert!(unread.recv().await.is_none(), "and then the stream ends");
    }
}
