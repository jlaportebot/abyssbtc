//! Point-in-time balances: `GET /api/address/{addr}/balance` and `POST /api/balances`.

use crate::cache::{Entry, Outcome};
use crate::error::ApiError;
use crate::routes::{check_address, parse_query};
use crate::state::{render_json, AppState};
use abyss_core::api::{BalanceAt, BalancePoint, BalancesAt, BalancesQuery, MAX_BALANCE_ADDRESSES};
use abyss_core::script::script_of;
use abyss_core::{Explorer, ExplorerError, Freshness};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::Json;
use futures_util::{StreamExt, TryStreamExt};
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::Instant as Deadline;

/// How long one `POST /api/balances` waits for address histories in all.
const BATCH_BUDGET: Duration = Duration::from_secs(6);
/// Addresses of one `POST /api/balances` looked up at a time.
const BALANCES_PARALLEL: usize = 4;

#[derive(Deserialize)]
struct PointQuery {
    height: Option<u32>,
    time: Option<u32>,
}

fn point_of(height: Option<u32>, time: Option<u32>) -> Result<BalancePoint, ApiError> {
    match (height, time) {
        (Some(_), Some(_)) => Err(ApiError::bad_request("give height or time, not both")),
        (Some(height), None) => Ok(BalancePoint::Height(height)),
        (None, Some(time)) => Ok(BalancePoint::Time(time)),
        (None, None) => Ok(BalancePoint::Tip),
    }
}

/// The balance after one block; see "Point-in-time balances" in `docs/API.md`.
pub(crate) async fn address_balance<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    Path(addr): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_address(&addr)?;
    let query: PointQuery = parse_query(&uri)?;
    let at = point_of(query.height, query.time)?;
    let point = match at {
        BalancePoint::Tip => "tip".to_owned(),
        BalancePoint::Height(height) => format!("h/{height}"),
        BalancePoint::Time(time) => format!("t/{time}"),
    };
    let key = format!("addr-bal/{addr}/{point}");
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.address_balance(&addr, at).await
    })
    .await
}

/// The point asked for, once the list of addresses is known to be acceptable.
pub(crate) fn check_batch(query: &BalancesQuery) -> Result<BalancePoint, ApiError> {
    let count = query.addresses.len();
    if count == 0 || count > MAX_BALANCE_ADDRESSES {
        return Err(ApiError::bad_request(format!(
            "give 1 to {MAX_BALANCE_ADDRESSES} addresses"
        )));
    }
    let mut seen = HashSet::new();
    for address in &query.addresses {
        check_address(address)?;
        // Two spellings of one script would be counted twice in the total.
        let script = script_of(address).map_err(|e| ApiError::bad_request(e.to_string()))?;
        if !seen.insert(script) {
            return Err(ApiError::bad_request(format!("repeated address {address}")));
        }
    }
    point_of(query.height, query.time)
}

async fn balance_of<E: Explorer>(
    explorer: Arc<E>,
    address: String,
    at: BalancePoint,
    deadline: Deadline,
) -> Result<BalanceAt, ExplorerError> {
    let wait = deadline.saturating_duration_since(Deadline::now());
    let fresh = explorer.address_balance_within(&address, at, wait).await?;
    Ok(fresh.value)
}

/// Every address's balance after the block the first one was answered at.
pub(crate) async fn balances_of<E: Explorer>(
    explorer: Arc<E>,
    addresses: Vec<String>,
    at: BalancePoint,
) -> Result<BalancesAt, ExplorerError> {
    let mut rest = addresses.into_iter();
    let Some(head) = rest.next() else {
        return Err(ExplorerError::BadRequest("no addresses".into()));
    };
    let deadline = Deadline::now() + BATCH_BUDGET;
    let first = balance_of(Arc::clone(&explorer), head, at, deadline).await?;
    let same = BalancePoint::Height(first.height);
    let others: Vec<BalanceAt> = futures_util::stream::iter(rest)
        .map(|address| balance_of(Arc::clone(&explorer), address, same, deadline))
        .buffered(BALANCES_PARALLEL)
        .try_collect()
        .await?;
    let (height, hash, time) = (first.height, first.hash, first.time);
    let items: Vec<BalanceAt> = std::iter::once(first).chain(others).collect();
    if items.iter().any(|i| i.hash != hash) {
        return Err(ExplorerError::Upstream(
            "the chain reorganized while the balances were read; ask again".into(),
        ));
    }
    Ok(BalancesAt {
        height,
        hash,
        time,
        total: items.iter().map(|i| i.balance).sum(),
        complete: items.iter().all(|i| i.scan.complete),
        items,
    })
}

/// Several addresses after one block. Never cached.
pub(crate) async fn balances<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    headers: HeaderMap,
    body: Result<Json<BalancesQuery>, JsonRejection>,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let Json(query) = body.map_err(|e| ApiError::bad_request(format!("invalid body: {e}")))?;
    let at = check_batch(&query)?;
    let all = balances_of(Arc::clone(&st.explorer), query.addresses, at).await?;
    let rendered = render_json(&all, Freshness::MaxAge(Duration::ZERO))?;
    let entry = Arc::new(Entry::new(rendered, 0));
    Ok(st.finish(&headers, started, entry, Outcome::Miss).await)
}
