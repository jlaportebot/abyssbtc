//! Server-sent events: chain events with watch filters and address scans.

use crate::error::ApiError;
use crate::state::{with_labels, AppState};
use crate::watch::{resync, Watch};
use abyss_core::api::{AddressTx, ScanState};
use abyss_core::explorer::{AddressStreamEvent, AddressWatch};
use abyss_core::script::script_of;
use abyss_core::{ChainEvent, Explorer, ExplorerError, ScriptHash, Txid};
use abyss_labels::LabelStore;
use axum::extract::{Path, State};
use axum::http::Uri;
use axum::http::{HeaderName, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, Stream};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, watch, OwnedSemaphorePermit};
use tokio::task::{JoinError, JoinSet};

/// Idle interval between SSE keep-alive comments.
pub const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Most txids and most addresses one `/api/events` client may watch.
pub const MAX_WATCHED: usize = 50;
/// Longest accepted address string.
const MAX_ADDRESS_LEN: usize = 128;

#[derive(Deserialize, Default)]
struct EventsQuery {
    watch_tx: Option<String>,
    watch_addr: Option<String>,
}

/// What one client asked to be told about.
impl Watch {
    fn parse(query: &EventsQuery) -> Result<Self, ApiError> {
        let mut watch = Self::default();
        for item in split_list(query.watch_tx.as_deref())? {
            let txid = Txid::from_str(item)
                .map_err(|_| ApiError::bad_request(format!("watch_tx: not a txid: {item}")))?;
            watch.txids.insert(txid);
        }
        for item in split_list(query.watch_addr.as_deref())? {
            if item.len() > MAX_ADDRESS_LEN {
                return Err(ApiError::bad_request("watch_addr: address too long"));
            }
            let script =
                script_of(item).map_err(|e| ApiError::bad_request(format!("watch_addr: {e}")))?;
            watch.watch_address(ScriptHash::of(script.as_bytes()), item.to_owned());
        }
        Ok(watch)
    }
}

fn split_list(raw: Option<&str>) -> Result<Vec<&str>, ApiError> {
    let items: Vec<&str> = raw
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if items.len() > MAX_WATCHED {
        return Err(ApiError::bad_request(format!(
            "at most {MAX_WATCHED} watched items per list"
        )));
    }
    Ok(items)
}

pub(crate) fn json_event<T: Serialize>(name: &str, payload: &T) -> Option<Event> {
    match Event::default().event(name).json_data(payload) {
        Ok(event) => Some(event),
        Err(err) => {
            tracing::error!(event = name, error = %err, "failed to serialize SSE event");
            None
        }
    }
}

fn open_slot<E>(state: &AppState<E>) -> Result<OwnedSemaphorePermit, ApiError> {
    Arc::clone(&state.sse_slots)
        .try_acquire_owned()
        .map_err(|_| ApiError::too_busy("too many open event streams"))
}

pub(crate) fn respond<S>(stream: S) -> Response
where
    S: Stream<Item = Result<Event, Infallible>> + Send + 'static,
{
    let sse = Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(KEEP_ALIVE_INTERVAL)
            .text("keep-alive"),
    );
    (
        [(
            HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        )],
        sse,
    )
        .into_response()
}

/// The load of one watched address.
type Loaded = (ScriptHash, Result<AddressWatch, ExplorerError>);

struct EventsState<E> {
    app: Arc<AppState<E>>,
    loading: JoinSet<Loaded>,
    chain: broadcast::Receiver<ChainEvent>,
    watch: Watch,
    pending: VecDeque<Event>,
    shutdown: watch::Receiver<bool>,
    _permit: OwnedSemaphorePermit,
}

impl<E: Explorer> EventsState<E> {
    /// Load the outputs of `scripts` beside the stream, which goes on meanwhile.
    fn load(&mut self, scripts: Vec<ScriptHash>) {
        for script in scripts {
            let Some(address) = self.watch.scripts.get(&script).cloned() else {
                continue;
            };
            let app = Arc::clone(&self.app);
            self.loading
                .spawn(async move { (script, app.explorer.address_watch(&address).await) });
        }
    }

    fn loaded(&mut self, done: Result<Loaded, JoinError>) {
        match done {
            Ok((script, Ok(known))) => self.watch.learn(script, known),
            Ok((_, Err(err))) => tracing::debug!(error = %err, "watched address not loaded yet"),
            Err(err) => tracing::error!(error = %err, "watched address load failed"),
        }
    }

    fn receive(&mut self, event: &ChainEvent) {
        let reload = self.watch.expand(event, &mut self.pending);
        self.load(reload);
    }
}

async fn next_chain_event<E: Explorer>(
    mut state: EventsState<E>,
) -> Option<(Result<Event, Infallible>, EventsState<E>)> {
    loop {
        if let Some(event) = state.pending.pop_front() {
            return Some((Ok(event), state));
        }
        if *state.shutdown.borrow() {
            return None;
        }
        let received = tokio::select! {
            biased;
            _ = state.shutdown.changed() => return None,
            Some(done) = state.loading.join_next() => {
                state.loaded(done);
                continue;
            }
            received = state.chain.recv() => received,
        };
        match received {
            Ok(event) => state.receive(&event),
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "SSE client lagged; sending resync");
                state.pending.extend(resync("lagged", missed));
                state.load(state.watch.scripts.keys().copied().collect());
            }
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

pub(crate) async fn events<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    uri: Uri,
) -> Result<Response, ApiError> {
    let query = axum::extract::Query::<EventsQuery>::try_from_uri(&uri)
        .map(|q| q.0)
        .map_err(|e| ApiError::bad_request(format!("invalid query string: {e}")))?;
    let mut watch = Watch::parse(&query)?;
    let permit = open_slot(&st)?;
    watch.share(&st.watched);
    let mut state = EventsState {
        app: Arc::clone(&st),
        loading: JoinSet::new(),
        chain: st.explorer.subscribe(),
        watch,
        pending: VecDeque::new(),
        shutdown: st.shutdown_signal(),
        _permit: permit,
    };
    state.load(state.watch.unloaded());
    Ok(respond(stream::unfold(state, next_chain_event)))
}

struct ScanStream {
    events: mpsc::Receiver<AddressStreamEvent>,
    labels: Arc<LabelStore>,
    finished: bool,
    shutdown: watch::Receiver<bool>,
    _permit: OwnedSemaphorePermit,
}

#[derive(Serialize)]
struct TxsPayload {
    txs: Vec<AddressTx>,
}

fn scan_event(event: &AddressStreamEvent, labels: &LabelStore) -> Option<Event> {
    match event {
        AddressStreamEvent::Progress(state) => json_event::<ScanState>("progress", state),
        AddressStreamEvent::Txs(txs) => json_event("txs", &TxsPayload { txs: txs.clone() }),
        AddressStreamEvent::Summary(info) => {
            json_event("summary", &with_labels(labels, info.clone()))
        }
        AddressStreamEvent::Done => json_event("done", &serde_json::json!({})),
    }
}

async fn next_scan_event(mut state: ScanStream) -> Option<(Result<Event, Infallible>, ScanStream)> {
    loop {
        if state.finished || *state.shutdown.borrow() {
            return None;
        }
        let received = tokio::select! {
            received = state.events.recv() => received,
            _ = state.shutdown.changed() => return None,
        };
        let event = received?;
        state.finished = matches!(event, AddressStreamEvent::Done);
        if let Some(rendered) = scan_event(&event, &state.labels) {
            return Some((Ok(rendered), state));
        }
    }
}

/// `GET /api/address/:addr/stream`.
pub(crate) async fn address_stream<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    Path(address): Path<String>,
) -> Result<Response, ApiError> {
    if address.is_empty() || address.len() > MAX_ADDRESS_LEN {
        return Err(ApiError::bad_request("address has an invalid length"));
    }
    let permit = open_slot(&st)?;
    let events = st.explorer.address_stream(&address)?;
    let state = ScanStream {
        events,
        labels: Arc::clone(st.labels()),
        finished: false,
        shutdown: st.shutdown_signal(),
        _permit: permit,
    };
    Ok(respond(stream::unfold(state, next_scan_event)))
}
