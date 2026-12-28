//! `GET /api/mempool/history` and its CSV twin (`docs/API.md` "Mempool history").

use crate::cache::Rendered;
use crate::error::ApiError;
use crate::export::history_csv;
use crate::routes::parse_query;
use crate::state::{render_json, AppState};
use abyss_core::api::HistoryRange;
use abyss_core::Explorer;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, Uri};
use axum::response::Response;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Instant;

#[derive(Deserialize)]
struct HistoryQuery {
    range: Option<String>,
}

fn range_of(uri: &Uri) -> Result<HistoryRange, ApiError> {
    let query: HistoryQuery = parse_query(uri)?;
    let Some(text) = query.range else {
        return Ok(HistoryRange::default());
    };
    HistoryRange::parse(&text)
        .ok_or_else(|| ApiError::bad_request("range must be 2h, 24h, 7d or 30d".to_owned()))
}

pub(crate) async fn history<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let range = range_of(&uri)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("mempool/history?range={}", range.as_str());
    let compute = async move {
        let fresh = explorer.mempool_history(range).await?;
        render_json(&*fresh.value, fresh.freshness)
    };
    st.serve_cached(&headers, started, key, compute).await
}

pub(crate) async fn history_download<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let range = range_of(&uri)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("mempool/history.csv?range={}", range.as_str());
    let compute = async move {
        let fresh = explorer.mempool_history(range).await?;
        let rendered = Rendered {
            body: history_csv(&fresh.value).into(),
            content_type: "text/csv; charset=utf-8",
            freshness: fresh.freshness,
        };
        let disposition = HeaderValue::from_str(&format!(
            r#"attachment; filename="mempool-{}.csv""#,
            range.as_str()
        ))
        .map_err(|e| abyss_core::ExplorerError::Upstream(format!("bad filename: {e}")))?;
        Ok((rendered, vec![(header::CONTENT_DISPOSITION, disposition)]))
    };
    st.serve_cached_with_headers(&headers, started, key, compute)
        .await
}
