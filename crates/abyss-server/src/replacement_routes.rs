//! `GET /api/tx/:txid/replacements`, `GET /api/mempool/replacements` and its CSV twin
//! (`docs/API.md` "Replacements").

use crate::cache::Rendered;
use crate::error::ApiError;
use crate::export::replacements_csv;
use crate::routes::{bounded, parse_query, parse_txid};
use crate::state::AppState;
use abyss_core::Explorer;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Uri};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Instant;

/// Default rows of `/api/mempool/replacements`.
const DEFAULT_REPLACEMENTS: u32 = 25;
/// Maximum rows of `/api/mempool/replacements`.
const MAX_REPLACEMENTS: u32 = 100;

type Shared<E> = State<Arc<AppState<E>>>;

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<u32>,
}

/// The routes of "Replacements".
pub(crate) fn routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/tx/{txid}/replacements", get(tx_replacements::<E>))
        .route("/api/mempool/replacements", get(list::<E>))
        .route("/api/mempool/replacements.csv", get(download::<E>))
}

fn limit_of(uri: &Uri) -> Result<u32, ApiError> {
    let query: LimitQuery = parse_query(uri)?;
    bounded(query.limit, DEFAULT_REPLACEMENTS, MAX_REPLACEMENTS, "limit")
}

async fn tx_replacements<E: Explorer>(
    State(st): Shared<E>,
    Path(txid): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let txid = parse_txid(&txid)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("tx/{txid}/replacements");
    st.serve_json(&headers, started, key, async move {
        explorer.tx_replacements(txid).await
    })
    .await
}

async fn list<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let limit = limit_of(&uri)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("mempool/replacements?limit={limit}");
    st.serve_json(&headers, started, key, async move {
        explorer.replacements(limit).await
    })
    .await
}

async fn download<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let limit = limit_of(&uri)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("mempool/replacements.csv?limit={limit}");
    let compute = async move {
        let fresh = explorer.replacements(limit).await?;
        let rendered = Rendered {
            body: replacements_csv(&fresh.value.replacements).into(),
            content_type: "text/csv; charset=utf-8",
            freshness: fresh.freshness,
        };
        let disposition = HeaderValue::from_static(r#"attachment; filename="replacements.csv""#);
        Ok((rendered, vec![(header::CONTENT_DISPOSITION, disposition)]))
    };
    st.serve_cached_with_headers(&headers, started, key, compute)
        .await
}
