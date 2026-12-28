//! Block profiles and large transfers (`/api/block/:id/profile`, `/api/blocks/profile`,
//! `/api/transfers`) with their CSV downloads.

use crate::cache::Rendered;
use crate::error::ApiError;
use crate::export_cells::Row;
use crate::export_stream::{check_version, Download};
use crate::routes::{bounded, parse_block_id, parse_query, stats_range};
use crate::state::AppState;
use abyss_core::profile::{BlockProfileSeries, AGE_BANDS, SCRIPT_TYPES};
use abyss_core::transfers::{
    Transfer, TransferScope, Transfers, DEFAULT_TRANSFER_LIMIT, DEFAULT_TRANSFER_VALUE,
    MAX_TRANSFER_LIMIT, MIN_TRANSFER_VALUE,
};
use abyss_core::{Explorer, ExplorerError, ScriptType};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Uri, Version};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Instant;

const CSV: &str = "text/csv; charset=utf-8";
/// Age band names in CSV column titles, youngest first.
const BAND_NAMES: [&str; AGE_BANDS] = [
    "lt1d", "1d_7d", "7d_30d", "30d_182d", "182d_1y", "1y_2y", "2y_5y", "ge5y",
];

type Shared<E> = State<Arc<AppState<E>>>;

/// The profile and transfer routes.
pub(crate) fn routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/block/{id}/profile", get(block_profile::<E>))
        .route("/api/blocks/profile", get(profile_series::<E>))
        .route("/api/blocks/profile.csv", get(profile_series_csv::<E>))
        .route("/api/transfers", get(transfers::<E>))
        .route("/api/transfers.csv", get(transfers_csv::<E>))
}

/// `GET /api/block/{id}/profile`: cached like the block itself.
async fn block_profile<E: Explorer>(
    State(st): Shared<E>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let (block_id, key) = parse_block_id(&id)?;
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, format!("{key}/profile"), async move {
        explorer.block_profile(block_id).await
    })
    .await
}

/// `GET /api/blocks/profile?from=&to=`: the range rules of `/api/blocks/stats`.
async fn profile_series<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let (from, to) = stats_range(&st, &uri)?;
    let key = format!("blocks/profile?from={from}&to={to}");
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.block_profile_series(from, to).await
    })
    .await
}

#[derive(Deserialize)]
struct TransfersQuery {
    min_value: Option<u64>,
    #[serde(default)]
    scope: TransferScope,
    limit: Option<u32>,
}

/// The checked `min_value`, `scope` and `limit` of a transfers request.
fn transfers_query(uri: &Uri) -> Result<(u64, TransferScope, u32), ApiError> {
    let query: TransfersQuery = parse_query(uri)?;
    let min_value = query.min_value.unwrap_or(DEFAULT_TRANSFER_VALUE);
    if min_value < MIN_TRANSFER_VALUE {
        return Err(ApiError::bad_request(format!(
            "min_value must be at least {MIN_TRANSFER_VALUE}"
        )));
    }
    let limit = bounded(
        query.limit,
        DEFAULT_TRANSFER_LIMIT,
        MAX_TRANSFER_LIMIT,
        "limit",
    )?;
    Ok((min_value, query.scope, limit))
}

/// `GET /api/transfers`.
async fn transfers<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let (min_value, scope, limit) = transfers_query(&uri)?;
    let key = format!("transfers?min_value={min_value}&scope={scope:?}&limit={limit}");
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.transfers(min_value, scope, limit).await
    })
    .await
}

fn transfer_row(t: &Transfer) -> String {
    Row::default()
        .value(t.txid)
        .value(t.value_out)
        .optional(t.to_self)
        .value(t.moved)
        .value(t.fee)
        .float(Some(t.fee_rate))
        .value(t.vsize)
        .optional(t.n_in)
        .optional(t.n_out)
        .time(Some(t.time.into()))
        .optional(t.height)
        .optional(t.block_hash)
        .end()
}

/// True when every block the request looks at has a profile.
fn whole(found: &Transfers) -> bool {
    let blocks = found.blocks_to - found.blocks_from + 1;
    found.scope == TransferScope::Mempool || found.blocks_known == blocks
}

type CsvHeaders = Vec<(HeaderName, HeaderValue)>;

/// Build a cacheable CSV response body and its download headers (`Content-Disposition`,
/// `X-Abyss-Complete`).
fn render_csv(
    download: Download,
    freshness: abyss_core::Freshness,
    header: &str,
    rows: impl IntoIterator<Item = String>,
) -> Result<(Rendered, CsvHeaders), ExplorerError> {
    let mut out = String::from(header);
    out.push_str("\r\n");
    for row in rows {
        out.push_str(&row);
    }
    let disposition = format!(r#"attachment; filename="{}""#, download.file_name);
    let disposition = HeaderValue::from_str(&disposition)
        .map_err(|e| ExplorerError::Upstream(format!("bad filename: {e}")))?;
    let (complete_name, complete_ok) = download.complete;
    let complete = HeaderValue::from_static(if complete_ok { "true" } else { "false" });
    let rendered = Rendered {
        body: out.into_bytes().into(),
        content_type: download.content_type,
        freshness,
    };
    let extra = vec![
        (header::CONTENT_DISPOSITION, disposition),
        (complete_name, complete),
    ];
    Ok((rendered, extra))
}

/// `partial` when blocks of the range have no profile.
async fn transfers_csv<E: Explorer>(
    State(st): Shared<E>,
    version: Version,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_version(version)?;
    let (min_value, scope, limit) = transfers_query(&uri)?;
    let key = format!("transfers.csv?min_value={min_value}&scope={scope:?}&limit={limit}");
    let explorer = Arc::clone(&st.explorer);
    let compute = async move {
        let fresh = explorer.transfers(min_value, scope, limit).await?;
        let found = fresh.value;
        let download = Download::new(
            CSV,
            format!("transfers-{min_value}-h{}", found.blocks_to),
            "csv",
            whole(&found),
        );
        let cols = "txid,value_out_sats,to_self_sats,moved_sats,fee_sats,fee_rate,vsize,\
                    n_in,n_out,time,time_utc,height,block_hash";
        render_csv(
            download,
            fresh.freshness,
            cols,
            found.transfers.iter().map(transfer_row),
        )
    };
    st.serve_cached_with_headers(&headers, started, key, compute)
        .await
}

/// The snake_case name the JSON answers give a script type.
fn type_name(kind: ScriptType) -> String {
    let quoted = serde_json::to_string(&kind).unwrap_or_default();
    quoted.trim_matches('"').to_owned()
}

/// Every script type has its columns, whether or not the range holds it: a stable schema.
fn series_header() -> String {
    let mut header = String::from(
        "height,time,time_utc,tx_count,coin_days_destroyed,op_return_bytes,segwit_txs,rbf_txs",
    );
    for name in SCRIPT_TYPES.map(type_name) {
        for column in [
            "outputs_count",
            "outputs_value",
            "inputs_count",
            "inputs_value",
        ] {
            header.push_str(&format!(",{column}_{name}"));
        }
    }
    for name in BAND_NAMES {
        header.push_str(&format!(",age_count_{name},age_value_{name}"));
    }
    header
}

fn type_cells(mut row: Row, series: &BlockProfileSeries, i: usize) -> Row {
    for kind in SCRIPT_TYPES {
        let column = series.script_types.iter().position(|t| *t == kind);
        let count = |of: &[Vec<u32>]| column.map_or(0, |c| of[c][i]);
        let value = |of: &[Vec<u64>]| column.map_or(0, |c| of[c][i]);
        row = row
            .value(count(&series.outputs_count))
            .value(value(&series.outputs_value))
            .value(count(&series.inputs_count))
            .value(value(&series.inputs_value));
    }
    row
}

fn series_row(series: &BlockProfileSeries, i: usize) -> String {
    let row = Row::default()
        .value(series.height[i])
        .time(Some(series.time[i].into()))
        .value(series.tx_count[i])
        .float(Some(series.coin_days_destroyed[i]))
        .value(series.op_return_bytes[i])
        .value(series.segwit_txs[i])
        .value(series.rbf_txs[i]);
    let mut row = type_cells(row, series, i);
    for (count, value) in series.age_count.iter().zip(&series.age_value) {
        row = row.value(count[i]).value(value[i]);
    }
    row.end()
}

/// `partial` when blocks of the range have no profile.
async fn profile_series_csv<E: Explorer>(
    State(st): Shared<E>,
    version: Version,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_version(version)?;
    let (from, to) = stats_range(&st, &uri)?;
    let key = format!("blocks/profile.csv?from={from}&to={to}");
    let explorer = Arc::clone(&st.explorer);
    let compute = async move {
        let fresh = explorer.block_profile_series(from, to).await?;
        let series = fresh.value;
        let complete = series.height.len() == (to - from + 1) as usize;
        let tip = explorer.tip().value.height;
        let download = Download::new(
            CSV,
            format!("blocks-profile-{from}-{to}-h{tip}"),
            "csv",
            complete,
        );
        let rows = (0..series.height.len()).map(|i| series_row(&series, i));
        render_csv(download, fresh.freshness, &series_header(), rows)
    };
    st.serve_cached_with_headers(&headers, started, key, compute)
        .await
}
