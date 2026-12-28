//! `GET /api/address/{addr}/flows`: the data behind the address bubble map.

use crate::error::ApiError;
use crate::routes::{bounded, check_address, parse_query};
use crate::state::{with_flow_labels, AppState};
use abyss_core::api::{DEFAULT_FLOW_TOP, DEFAULT_FLOW_TXS, MAX_FLOW_TOP, MAX_FLOW_TXS};
use abyss_core::Explorer;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Instant;

#[derive(Deserialize)]
struct FlowsQuery {
    txs: Option<u32>,
    top: Option<u32>,
}

/// Who the address received from and paid to; see "Address flows" in `docs/API.md`.
pub(crate) async fn address_flows<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    Path(addr): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_address(&addr)?;
    let query: FlowsQuery = parse_query(&uri)?;
    let txs = bounded(query.txs, DEFAULT_FLOW_TXS, MAX_FLOW_TXS, "txs")?;
    let top = bounded(query.top, DEFAULT_FLOW_TOP, MAX_FLOW_TOP, "top")?;
    let explorer = Arc::clone(&st.explorer);
    let labels = Arc::clone(&st.labels);
    // As for the address itself: a label reload changes the key, so it shows at once.
    let generation = labels.generation();
    let key = format!("addr/{addr}/flows@{generation}?txs={txs}&top={top}");
    st.serve_json(&headers, started, key, async move {
        let mut fresh = explorer.address_flows(&addr, txs, top).await?;
        fresh.value = with_flow_labels(&labels, fresh.value);
        Ok(fresh)
    })
    .await
}
