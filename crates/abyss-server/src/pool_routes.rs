//! `GET /api/pools` and `GET /api/pool/:slug` (`docs/API.md` "Mining pools").

use crate::error::ApiError;
use crate::routes::{bounded, parse_query};
use crate::state::AppState;
use abyss_chain::pool_stats::MAX_POOL_WINDOW;
use abyss_core::Explorer;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Instant;

/// Blocks of `/api/pools` when `blocks` is omitted.
const DEFAULT_POOL_BLOCKS: u32 = 1_008;
/// Blocks `/api/pool/:slug` lists when `limit` is omitted, and at most.
const DEFAULT_POOL_LIMIT: u32 = 25;
const MAX_POOL_LIMIT: u32 = 100;
/// Longer than any slug of the pool table.
const MAX_SLUG_LEN: usize = 64;

#[derive(Deserialize)]
struct PoolsQuery {
    blocks: Option<u32>,
}

#[derive(Deserialize)]
struct PoolQuery {
    limit: Option<u32>,
}

/// The `blocks` of a pool shares query.
pub(crate) fn window_of(uri: &Uri) -> Result<u32, ApiError> {
    let query: PoolsQuery = parse_query(uri)?;
    bounded(query.blocks, DEFAULT_POOL_BLOCKS, MAX_POOL_WINDOW, "blocks")
}

pub(crate) async fn pools<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let blocks = window_of(&uri)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("pools?blocks={blocks}");
    st.serve_json(&headers, started, key, async move {
        explorer.pools(blocks).await
    })
    .await
}

pub(crate) async fn pool<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    Path(slug): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let query: PoolQuery = parse_query(&uri)?;
    let limit = bounded(query.limit, DEFAULT_POOL_LIMIT, MAX_POOL_LIMIT, "limit")?;
    let well_formed = slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if slug.len() > MAX_SLUG_LEN || !well_formed {
        return Err(ApiError::not_found("no such pool".to_owned()));
    }
    let explorer = Arc::clone(&st.explorer);
    let key = format!("pool/{slug}?limit={limit}");
    st.serve_json(&headers, started, key, async move {
        explorer.pool(slug, limit).await
    })
    .await
}
