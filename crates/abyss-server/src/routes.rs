//! HTTP routes of `docs/API.md`.

use crate::cache::{Entry, Outcome, Rendered};
use crate::days;
use crate::error::ApiError;
use crate::export::{
    address_txs_csv as write_address_txs_csv, block_txs_csv as write_block_txs_csv,
    most_restrictive, utxos_csv as write_utxos_csv, EXPORT_PAGE_SIZE, MAX_EXPORT_ROWS,
};
use crate::state::{render_json, with_labels, AppState};
use crate::{balances, flows, packs, sse, trace};
use abyss_core::api::{
    AddressTx, LabelCategory, LabelLookup, NetworkDay, NetworkEpoch, NetworkInfo, TxSummary,
    MAX_LABEL_LOOKUP,
};
use abyss_core::txpack::encode_txpack_with;
use abyss_core::{BlockId, Explorer, ExplorerError, Fresh, Freshness, Txid};
use abyss_labels::LabelQuery;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Default and maximum `limit` of `/api/blocks`.
pub const DEFAULT_BLOCKS_LIMIT: u32 = 10;
/// Maximum blocks per `/api/blocks` call.
pub const MAX_BLOCKS_LIMIT: u32 = 50;
/// Default `from` when omitted: `to - 1007` (about a week at 10-minute blocks).
pub const DEFAULT_BLOCKS_STATS_SPAN: u32 = 1007;
/// Maximum number of heights `/api/blocks/stats` may return.
pub const MAX_BLOCKS_STATS_HEIGHTS: u32 = 4032;
/// Default transactions per page of a block.
pub const DEFAULT_PER_PAGE: u32 = 25;
/// Maximum transactions per page of a block.
pub const MAX_PER_PAGE: u32 = 100;
/// Default rows per address history page.
pub const DEFAULT_ADDRESS_TXS: u32 = 25;
/// Maximum rows per address history page.
pub const MAX_ADDRESS_TXS: u32 = 100;
/// Default rows of `/api/mempool/recent`.
pub const DEFAULT_MEMPOOL_RECENT: u32 = 10;
/// Maximum rows of `/api/mempool/recent`.
pub const MAX_MEMPOOL_RECENT: u32 = 200;
/// Longest accepted address string.
const MAX_ADDRESS_LEN: usize = 128;
/// Longest accepted search query.
const MAX_SEARCH_LEN: usize = 256;
/// How long `/api/health` is cached.
const HEALTH_TTL: Duration = Duration::from_secs(1);

/// Route patterns, in the form `/api/stats` reports them. The last entry
/// labels everything that matched no route (static files, 404s).
pub const ROUTE_LABELS: &[&str] = &[
    "/api/tip",
    "/api/blocks",
    "/api/blocks/stats",
    "/api/labels/lookup",
    "/api/labels",
    "/api/labels/sources",
    "/api/pools",
    "/api/pool/{slug}",
    "/api/block/{id}",
    "/api/block/{id}/txs.bin",
    "/api/block/{id}/txs",
    "/api/block/{id}/audit",
    "/api/block/{id}/profile",
    "/api/blocks/profile",
    "/api/blocks/profile.csv",
    "/api/transfers",
    "/api/transfers.csv",
    "/api/block/{id}/txs.csv",
    "/api/tx/{txid}",
    "/api/tx/{txid}/outspends",
    "/api/tx/{txid}/hex",
    "/api/tx/{txid}/analysis",
    "/api/tx/{txid}/replacements",
    "/api/mempool/replacements",
    "/api/mempool/replacements.csv",
    "/api/address/{addr}",
    "/api/address/{addr}/txs",
    "/api/address/{addr}/utxos",
    "/api/address/{addr}/stream",
    "/api/address/{addr}/txs.csv",
    "/api/address/{addr}/utxos.csv",
    "/api/address/{addr}/flows",
    "/api/address/{addr}/balance",
    "/api/address/{addr}/exposure",
    "/api/tx/{txid}/proof",
    "/api/block/{id}/header",
    "/api/block/{id}/raw",
    "/api/blocks/stats.csv",
    "/api/network/epochs.csv",
    "/api/network/days.csv",
    "/api/pools.csv",
    "/api/labels.csv",
    "/api/balances.csv",
    "/api/address/{addr}/flows.csv",
    "/api/address/{addr}/txs.ndjson",
    "/api/address/{addr}/utxos.ndjson",
    "/api/block/{id}/txs.ndjson",
    "/api/openapi.json",
    "/api/mempool/history",
    "/api/mempool/history.csv",
    "/api/balances",
    "/api/wallet",
    "/api/wallet.csv",
    "/api/wallet/transactions.csv",
    "/api/mempool",
    "/api/mempool/recent",
    "/api/mempool/blocks/{n}/txs.bin",
    "/api/fees",
    "/api/network",
    "/api/network/epochs",
    "/api/network/days",
    "/api/search",
    "/api/trace",
    "/api/events",
    "/api/health",
    "/api/stats",
    "fallback",
];

type Shared<E> = State<Arc<AppState<E>>>;

/// Build the route table (without guard middleware).
pub fn router<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/tip", get(tip::<E>))
        .route("/api/blocks", get(blocks::<E>))
        .route("/api/blocks/stats", get(block_stats::<E>))
        .route("/api/block/{id}", get(block::<E>))
        .route("/api/block/{id}/txs.bin", get(block_txs_bin::<E>))
        .route("/api/block/{id}/txs", get(block_txs::<E>))
        .route("/api/block/{id}/audit", get(block_audit::<E>))
        .route("/api/block/{id}/txs.csv", get(block_txs_csv::<E>))
        .route("/api/tx/{txid}", get(tx::<E>))
        .route("/api/tx/{txid}/outspends", get(outspends::<E>))
        .route("/api/tx/{txid}/hex", get(tx_hex::<E>))
        .route("/api/tx/{txid}/analysis", get(tx_analysis::<E>))
        .route("/api/address/{addr}", get(address::<E>))
        .route("/api/address/{addr}/txs", get(address_txs::<E>))
        .route("/api/address/{addr}/utxos", get(address_utxos::<E>))
        .route("/api/address/{addr}/stream", get(sse::address_stream::<E>))
        .route("/api/address/{addr}/txs.csv", get(address_txs_csv::<E>))
        .route("/api/address/{addr}/utxos.csv", get(address_utxos_csv::<E>))
        .route("/api/mempool", get(mempool::<E>))
        .route("/api/mempool/recent", get(mempool_recent::<E>))
        .route(
            "/api/mempool/blocks/{n}/txs.bin",
            get(mempool_block_txs::<E>),
        )
        .route("/api/fees", get(fees::<E>))
        .route("/api/network", get(network::<E>))
        .route("/api/network/epochs", get(network_epochs::<E>))
        .route("/api/network/days", get(network_days::<E>))
        .route("/api/search", get(search::<E>))
        .route("/api/trace", get(trace::trace::<E>))
        .route("/api/events", get(sse::events::<E>))
        .route("/api/health", get(health::<E>))
        .merge(label_and_pool_routes())
        .merge(history_routes())
        .route("/api/stats", get(stats::<E>))
        .merge(institutional_routes::<E>())
        .fallback(fallback::<E>)
}

/// The routes of "Labels" and "Mining pools".
fn label_and_pool_routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/labels/lookup", post(label_lookup::<E>))
        .route("/api/labels", get(label_search::<E>))
        .route("/api/labels/sources", get(label_sources::<E>))
        .route("/api/pools", get(crate::pool_routes::pools::<E>))
        .route("/api/pool/{slug}", get(crate::pool_routes::pool::<E>))
}

/// The routes of "Mempool history".
fn history_routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    use crate::history_routes::{history, history_download};
    Router::new()
        .route("/api/mempool/history", get(history::<E>))
        .route("/api/mempool/history.csv", get(history_download::<E>))
}

/// Routes of the address's flows and point-in-time balances.
/// Address data, exposure, verification data, streamed exports and the API description.
fn institutional_routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    address_data_routes::<E>()
        .merge(crate::exposure::routes::<E>())
        .merge(crate::chain_data::routes::<E>())
        .merge(crate::export_routes::routes::<E>())
        .merge(crate::profile_routes::routes::<E>())
        .merge(crate::export_history::routes::<E>())
        .merge(crate::replacement_routes::routes::<E>())
        .merge(crate::wallet::routes::<E>())
        .merge(crate::openapi::routes())
}

fn address_data_routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/address/{addr}/flows", get(flows::address_flows::<E>))
        .route(
            "/api/address/{addr}/balance",
            get(balances::address_balance::<E>),
        )
        .route("/api/balances", post(balances::balances::<E>))
}

pub(crate) fn parse_query<T: DeserializeOwned>(uri: &Uri) -> Result<T, ApiError> {
    Query::<T>::try_from_uri(uri)
        .map(|q| q.0)
        .map_err(|e| ApiError::bad_request(format!("invalid query string: {e}")))
}

pub(crate) fn bounded(
    value: Option<u32>,
    default: u32,
    max: u32,
    name: &str,
) -> Result<u32, ApiError> {
    let value = value.unwrap_or(default);
    if value == 0 || value > max {
        return Err(ApiError::bad_request(format!(
            "{name} must be between 1 and {max}"
        )));
    }
    Ok(value)
}

pub(crate) fn parse_txid(text: &str) -> Result<Txid, ApiError> {
    Txid::from_str(text).map_err(|_| ApiError::bad_request(format!("not a transaction id: {text}")))
}

pub(crate) fn parse_block_id(text: &str) -> Result<(BlockId, String), ApiError> {
    let id = BlockId::from_str(text)?;
    let key = match id {
        BlockId::Height(height) => format!("block/h{height}"),
        BlockId::Hash(hash) => format!("block/{hash}"),
    };
    Ok((id, key))
}

pub(crate) fn check_address(address: &str) -> Result<(), ApiError> {
    if address.is_empty() || address.len() > MAX_ADDRESS_LEN {
        return Err(ApiError::bad_request("address has an invalid length"));
    }
    Ok(())
}

fn opt(value: Option<u32>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

async fn tip<E: Explorer>(State(st): Shared<E>, headers: HeaderMap) -> Result<Response, ApiError> {
    let started = Instant::now();
    let fresh = st.explorer.tip();
    let (entry, outcome) = st.tip.get_or_render(
        &fresh.value,
        |a, b| a == b,
        |v| render_json(v, fresh.freshness),
    )?;
    Ok(st.finish(&headers, started, entry, outcome).await)
}

#[derive(Deserialize)]
struct BlocksQuery {
    start: Option<u32>,
    limit: Option<u32>,
}

async fn blocks<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let query: BlocksQuery = parse_query(&uri)?;
    let limit = bounded(query.limit, DEFAULT_BLOCKS_LIMIT, MAX_BLOCKS_LIMIT, "limit")?;
    let key = format!("blocks?start={}&limit={limit}", opt(query.start));
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.blocks(query.start, limit).await
    })
    .await
}

/// The heights a statistics query asks for.
pub(crate) fn stats_range<E: Explorer>(
    st: &AppState<E>,
    uri: &Uri,
) -> Result<(u32, u32), ApiError> {
    let query: BlockStatsQuery = parse_query(uri)?;
    let tip = st.explorer.tip().value.height;
    let to = query.to.unwrap_or(tip);
    let from = query
        .from
        .unwrap_or(to.saturating_sub(DEFAULT_BLOCKS_STATS_SPAN));
    if from > to || to - from >= MAX_BLOCKS_STATS_HEIGHTS {
        return Err(ApiError::bad_request(format!(
            "invalid blocks/stats range: from={from}, to={to}"
        )));
    }
    Ok((from, to))
}

/// `GET /api/blocks/stats?from={from}&to={to}`: per-block statistics series.
async fn block_stats<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let (from, to) = stats_range(&st, &uri)?;
    let key = format!("blocks/stats?from={from}&to={to}");
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.block_stats_series(from, to).await
    })
    .await
}

/// `from`/`to` query of `/api/blocks/stats`.
#[derive(Deserialize)]
struct BlockStatsQuery {
    from: Option<u32>,
    to: Option<u32>,
}

pub(crate) async fn block<E: Explorer>(
    State(st): Shared<E>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let (block_id, key) = parse_block_id(&id)?;
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.block(block_id).await
    })
    .await
}

#[derive(Deserialize)]
struct PageQuery {
    page: Option<u32>,
    per_page: Option<u32>,
}

async fn block_txs<E: Explorer>(
    State(st): Shared<E>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let query: PageQuery = parse_query(&uri)?;
    let per_page = bounded(query.per_page, DEFAULT_PER_PAGE, MAX_PER_PAGE, "per_page")?;
    let page = query.page.unwrap_or(0);
    let (block_id, key) = parse_block_id(&id)?;
    let key = format!("{key}/txs?page={page}&per_page={per_page}");
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.block_txs(block_id, page, per_page).await
    })
    .await
}

/// `GET /api/block/{id}/txs.bin`: the block's transactions as an `ABTX` v1
/// payload, served through the response cache like the mempool pack.
async fn block_txs_bin<E: Explorer>(
    State(st): Shared<E>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let sections = packs::sections_of(&uri)?;
    let (block_id, key) = parse_block_id(&id)?;
    let key = format!("{key}/txs.bin{}", packs::key_suffix(sections));
    let explorer = Arc::clone(&st.explorer);
    let compute = async move {
        let fresh = if sections.links {
            explorer.block_tx_pack_linked(block_id).await?
        } else {
            explorer.block_tx_pack(block_id).await?
        };
        Ok(Rendered {
            body: encode_txpack_with(&fresh.value, sections).into(),
            content_type: "application/octet-stream",
            freshness: fresh.freshness,
        })
    };
    st.serve_cached(&headers, started, key, compute).await
}

/// `GET /api/block/{id}/audit`: the stored mined-vs-projected comparison.
async fn block_audit<E: Explorer>(
    State(st): Shared<E>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let (block_id, key) = parse_block_id(&id)?;
    let key = format!("{key}/audit");
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.block_audit(block_id).await
    })
    .await
}

async fn tx<E: Explorer>(
    State(st): Shared<E>,
    Path(txid): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let id = parse_txid(&txid)?;
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, format!("tx/{id}"), async move {
        explorer.tx(id).await
    })
    .await
}

async fn outspends<E: Explorer>(
    State(st): Shared<E>,
    Path(txid): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let id = parse_txid(&txid)?;
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(
        &headers,
        started,
        format!("tx/{id}/outspends"),
        async move { explorer.tx_outspends(id).await },
    )
    .await
}

async fn tx_hex<E: Explorer>(
    State(st): Shared<E>,
    Path(txid): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let id = parse_txid(&txid)?;
    let explorer = Arc::clone(&st.explorer);
    let compute = async move {
        let fresh = explorer.tx_raw(id).await?;
        Ok(Rendered {
            body: hex::encode(&*fresh.value).into_bytes().into(),
            content_type: "text/plain; charset=utf-8",
            freshness: fresh.freshness,
        })
    };
    st.serve_cached(&headers, started, format!("tx/{id}/hex"), compute)
        .await
}

async fn tx_analysis<E: Explorer>(
    State(st): Shared<E>,
    Path(txid): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let id = parse_txid(&txid)?;
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, format!("tx/{id}/analysis"), async move {
        let fresh = explorer.tx(id).await?;
        let reference_height = fresh
            .value
            .status
            .height
            .unwrap_or_else(|| explorer.tip().value.height + 1);
        let analysis = abyss_trace::analysis::analyze(&fresh.value, reference_height);
        Ok(Fresh::new(analysis, fresh.freshness))
    })
    .await
}

async fn address<E: Explorer>(
    State(st): Shared<E>,
    Path(addr): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_address(&addr)?;
    let explorer = Arc::clone(&st.explorer);
    let labels = Arc::clone(&st.labels);
    // The generation is part of the key, so a label reload shows at once. It is read before the
    // index: an entry can only ever hold labels at least as new as its key says.
    let key = format!("addr/{addr}@{}", labels.generation());
    st.serve_json(&headers, started, key, async move {
        let mut fresh = explorer.address(&addr).await?;
        fresh.value = with_labels(&labels, fresh.value);
        Ok(fresh)
    })
    .await
}

#[derive(Deserialize)]
struct AddressTxsQuery {
    before: Option<u32>,
    limit: Option<u32>,
}

async fn address_txs<E: Explorer>(
    State(st): Shared<E>,
    Path(addr): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_address(&addr)?;
    let query: AddressTxsQuery = parse_query(&uri)?;
    let limit = bounded(query.limit, DEFAULT_ADDRESS_TXS, MAX_ADDRESS_TXS, "limit")?;
    let key = format!("addr/{addr}/txs?before={}&limit={limit}", opt(query.before));
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(&headers, started, key, async move {
        explorer.address_txs(&addr, query.before, limit).await
    })
    .await
}

async fn address_utxos<E: Explorer>(
    State(st): Shared<E>,
    Path(addr): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_address(&addr)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("addr/{addr}/utxos");
    st.serve_json(&headers, started, key, async move {
        explorer.address_utxos(&addr).await
    })
    .await
}

/// Collected address-history export: every row plus the last page's scan
/// completeness and the most restrictive freshness across pages.
struct AddressTxExport {
    rows: Vec<AddressTx>,
    scan_complete: bool,
    freshness: Freshness,
}

async fn collect_address_txs<E: Explorer>(
    explorer: &E,
    addr: &str,
) -> Result<AddressTxExport, ExplorerError> {
    let mut rows = Vec::new();
    let mut before: Option<u32> = None;
    let mut scan_complete = true;
    let mut freshness = Freshness::Immutable;
    let mut cut_off = false;
    loop {
        if rows.len() >= MAX_EXPORT_ROWS {
            // Only reached while an older page remains.
            cut_off = true;
            break;
        }
        let fresh = explorer.address_txs(addr, before, EXPORT_PAGE_SIZE).await?;
        freshness = most_restrictive(freshness, fresh.freshness);
        scan_complete = fresh.value.scan.complete;
        let page = fresh.value.txs;
        let has_more = !page.is_empty();
        rows.extend(page);
        match fresh.value.next_before {
            Some(b) if has_more => before = Some(b),
            _ => break,
        }
    }
    cut_off |= rows.len() > MAX_EXPORT_ROWS;
    rows.truncate(MAX_EXPORT_ROWS);
    Ok(AddressTxExport {
        rows,
        scan_complete: scan_complete && !cut_off,
        freshness,
    })
}

async fn address_txs_csv<E: Explorer>(
    State(st): Shared<E>,
    Path(addr): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_address(&addr)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("addr/{addr}/txs.csv");
    let compute = async move {
        let export = collect_address_txs(&*explorer, &addr).await?;
        let body = write_address_txs_csv(&export.rows);
        let disposition =
            HeaderValue::from_str(&format!(r#"attachment; filename="{addr}-txs.csv""#))
                .expect("addresses render as valid attachment filenames");
        Ok((
            Rendered {
                body: body.into(),
                content_type: "text/csv; charset=utf-8",
                freshness: export.freshness,
            },
            vec![
                (header::CONTENT_DISPOSITION, disposition),
                scan_complete_header(export.scan_complete),
            ],
        ))
    };
    st.serve_cached_with_headers(&headers, started, key, compute)
        .await
}

async fn address_utxos_csv<E: Explorer>(
    State(st): Shared<E>,
    Path(addr): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    check_address(&addr)?;
    let explorer = Arc::clone(&st.explorer);
    let key = format!("addr/{addr}/utxos.csv");
    let compute = async move {
        let complete = explorer.address(&addr).await?.value.scan.complete;
        let fresh = explorer.address_utxos(&addr).await?;
        let body = write_utxos_csv(&fresh.value);
        let disposition =
            HeaderValue::from_str(&format!(r#"attachment; filename="{addr}-utxos.csv""#))
                .expect("addresses render as valid attachment filenames");
        Ok((
            Rendered {
                body: body.into(),
                content_type: "text/csv; charset=utf-8",
                freshness: fresh.freshness,
            },
            vec![
                (header::CONTENT_DISPOSITION, disposition),
                scan_complete_header(complete),
            ],
        ))
    };
    st.serve_cached_with_headers(&headers, started, key, compute)
        .await
}

fn scan_complete_header(complete: bool) -> (HeaderName, HeaderValue) {
    let value = HeaderValue::from_static(if complete { "true" } else { "false" });
    (crate::export_stream::SCAN_COMPLETE, value)
}

/// Collected block transaction export: every row in block order, plus the
/// block height (used in the download filename even when addressed by hash)
/// and the most restrictive freshness across pages.
struct BlockTxExport {
    rows: Vec<TxSummary>,
    height: u32,
    freshness: Freshness,
}

async fn collect_block_txs<E: Explorer>(
    explorer: &E,
    block_id: BlockId,
) -> Result<BlockTxExport, ExplorerError> {
    let height = match block_id {
        BlockId::Height(h) => h,
        BlockId::Hash(_) => explorer.block(block_id).await?.value.height,
    };
    let mut rows = Vec::new();
    let mut page = 0u32;
    let mut first = 0u32;
    let mut total = u32::MAX;
    let mut freshness = Freshness::Immutable;
    while first < total {
        let fresh = explorer.block_txs(block_id, page, EXPORT_PAGE_SIZE).await?;
        let block_txs = fresh.value;
        total = block_txs.total;
        freshness = most_restrictive(freshness, fresh.freshness);
        let has_more = !block_txs.txs.is_empty();
        rows.extend(block_txs.txs);
        if !has_more || first.saturating_add(EXPORT_PAGE_SIZE) >= total {
            break;
        }
        first = first.saturating_add(EXPORT_PAGE_SIZE);
        page += 1;
    }
    Ok(BlockTxExport {
        rows,
        height,
        freshness,
    })
}

async fn block_txs_csv<E: Explorer>(
    State(st): Shared<E>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let (block_id, key) = parse_block_id(&id)?;
    let key = format!("{key}/txs.csv");
    let explorer = Arc::clone(&st.explorer);
    let compute = async move {
        let export = collect_block_txs(&*explorer, block_id).await?;
        let body = write_block_txs_csv(&export.rows, 0);
        let disposition = HeaderValue::from_str(&format!(
            r#"attachment; filename="block-{}-txs.csv""#,
            export.height
        ))
        .expect("block heights render as valid attachment filenames");
        Ok((
            Rendered {
                body: body.into(),
                content_type: "text/csv; charset=utf-8",
                freshness: export.freshness,
            },
            vec![(header::CONTENT_DISPOSITION, disposition)],
        ))
    };
    st.serve_cached_with_headers(&headers, started, key, compute)
        .await
}

async fn mempool<E: Explorer>(
    State(st): Shared<E>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let fresh = st.explorer.mempool();
    let same = |a: &Arc<_>, b: &Arc<_>| Arc::ptr_eq(a, b) || a == b;
    let (entry, outcome) = st
        .mempool
        .get_or_render(&fresh.value, same, |v| render_json(&**v, fresh.freshness))?;
    Ok(st.finish(&headers, started, entry, outcome).await)
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<u32>,
}

async fn mempool_recent<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let query: LimitQuery = parse_query(&uri)?;
    let limit = bounded(
        query.limit,
        DEFAULT_MEMPOOL_RECENT,
        MAX_MEMPOOL_RECENT,
        "limit",
    )?;
    let fresh = st.explorer.mempool_recent(limit);
    let slot = &st.recent[limit as usize];
    let (entry, outcome) = slot.get_or_render(
        &fresh.value,
        |a, b| a == b,
        |v| render_json(v, fresh.freshness),
    )?;
    Ok(st.finish(&headers, started, entry, outcome).await)
}

async fn mempool_block_txs<E: Explorer>(
    State(st): Shared<E>,
    Path(index): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let shape = packs::shape_of(&uri)?;
    let index: u32 = index
        .parse()
        .map_err(|_| ExplorerError::BadRequest(format!("invalid block index: {index}")))?;
    let suffix = shape.key_suffix();
    let key = format!("mempool/blocks/{index}/txs.bin{suffix}");
    let explorer = Arc::clone(&st.explorer);
    let compute = async move {
        let fresh = explorer.mempool_block_txs(index);
        match fresh.value {
            Some(pack) => Ok(Rendered {
                body: shape.encode(&pack).into(),
                content_type: "application/octet-stream",
                freshness: fresh.freshness,
            }),
            None => Err(ExplorerError::NotFound(format!(
                "projected block {index} does not exist"
            ))),
        }
    };
    st.serve_cached(&headers, started, key, compute).await
}

async fn fees<E: Explorer>(State(st): Shared<E>, headers: HeaderMap) -> Result<Response, ApiError> {
    let started = Instant::now();
    let fresh = st.explorer.fees();
    let (entry, outcome) = st.fees.get_or_render(
        &fresh.value,
        |a, b| a == b,
        |v| render_json(v, fresh.freshness),
    )?;
    Ok(st.finish(&headers, started, entry, outcome).await)
}

async fn network<E: Explorer>(
    State(st): Shared<E>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let fresh = st.explorer.network().await?;
    let same = |a: &Arc<NetworkInfo>, b: &Arc<NetworkInfo>| Arc::ptr_eq(a, b) || a == b;
    let (entry, outcome) = st
        .network
        .get_or_render(&fresh.value, same, |v| render_json(&**v, fresh.freshness))?;
    Ok(st.finish(&headers, started, entry, outcome).await)
}

async fn network_epochs<E: Explorer>(
    State(st): Shared<E>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let fresh = st.explorer.network_epochs().await?;
    let same = |a: &Arc<Vec<NetworkEpoch>>, b: &Arc<Vec<NetworkEpoch>>| Arc::ptr_eq(a, b) || a == b;
    let (entry, outcome) = st
        .network_epochs
        .get_or_render(&fresh.value, same, |v| render_json(&**v, fresh.freshness))?;
    Ok(st.finish(&headers, started, entry, outcome).await)
}

async fn network_days<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    if uri.query().is_some() {
        return days::ranged(st, &uri, &headers, started).await;
    }
    let fresh = st.explorer.network_days().await?;
    let same = |a: &Arc<Vec<NetworkDay>>, b: &Arc<Vec<NetworkDay>>| Arc::ptr_eq(a, b) || a == b;
    let (entry, outcome) = st
        .network_days
        .get_or_render(&fresh.value, same, |v| render_json(&**v, fresh.freshness))?;
    Ok(st.finish(&headers, started, entry, outcome).await)
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

async fn search<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let query: SearchQuery = parse_query(&uri)?;
    let text = query.q.map(|q| q.trim().to_owned()).unwrap_or_default();
    if text.is_empty() || text.len() > MAX_SEARCH_LEN {
        return Err(ApiError::bad_request(format!(
            "q must be 1 to {MAX_SEARCH_LEN} characters"
        )));
    }
    let explorer = Arc::clone(&st.explorer);
    let key = format!("search/{text}");
    st.serve_json(&headers, started, key, async move {
        explorer.search(&text).await
    })
    .await
}

async fn health<E: Explorer>(
    State(st): Shared<E>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let explorer = Arc::clone(&st.explorer);
    let compute =
        async move { render_json(&explorer.health().await, Freshness::MaxAge(HEALTH_TTL)) };
    st.serve_cached(&headers, started, "health".to_owned(), compute)
        .await
}

async fn stats<E: Explorer>(
    State(st): Shared<E>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let memory = crate::memory::collect(&st).await;
    let mut snapshot = st.metrics.snapshot(
        st.cache.entry_count(),
        st.cache.weighted_bytes(),
        st.explorer.phase_stats(),
    );
    snapshot.memory = memory;
    snapshot.mempool = st.explorer.mempool_coverage();
    snapshot.resolve_source = st.explorer.resolve_source();
    snapshot.backfill = st.explorer.backfill_stats();
    snapshot.block_stats = st.explorer.block_stats_coverage();
    snapshot.block_profiles = st.explorer.block_profile_coverage();
    let rendered = render_json(&snapshot, Freshness::MaxAge(Duration::ZERO))?;
    let entry = Arc::new(Entry::new(rendered, 0));
    Ok(entry.respond(&headers, Outcome::Miss, started).await)
}

async fn fallback<E: Explorer>(
    State(st): Shared<E>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let path = uri.path();
    if path == "/api" || path.starts_with("/api/") {
        return Err(ApiError::not_found(format!("unknown endpoint: {path}")));
    }
    if method != Method::GET && method != Method::HEAD {
        return Err(ApiError::method_not_allowed());
    }
    let Some(entry) = st.statics.lookup(path) else {
        return Err(ApiError::not_found(format!("not found: {path}")));
    };
    Ok(Arc::clone(entry)
        .respond(&headers, Outcome::Hit, started)
        .await)
}

// Labels (`docs/API.md` "Labels").

/// Largest accepted `page` of `/api/labels`.
const MAX_LABEL_PAGE: u32 = 100_000;
/// Default and maximum `per_page` of `/api/labels`.
const DEFAULT_LABELS_PER_PAGE: u32 = 50;
const MAX_LABELS_PER_PAGE: u32 = 100;
/// How long a rendered label page or source list is reused; reloads change its cache key.
const LABELS_MAX_AGE: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
pub(crate) struct LabelsQuery {
    q: Option<String>,
    category: Option<String>,
    source: Option<String>,
    page: Option<u32>,
    per_page: Option<u32>,
}

/// The validated form of a `/api/labels` query string.
pub(crate) fn label_query(query: LabelsQuery) -> Result<LabelQuery, ApiError> {
    let q = query.q.filter(|q| !q.is_empty());
    if q.as_ref().is_some_and(|q| q.len() > MAX_SEARCH_LEN) {
        return Err(ApiError::bad_request(format!(
            "q must be at most {MAX_SEARCH_LEN} characters"
        )));
    }
    let category = query
        .category
        .map(|text| {
            LabelCategory::parse(&text)
                .ok_or_else(|| ApiError::bad_request("unknown category".to_owned()))
        })
        .transpose()?;
    let page = query.page.unwrap_or(0);
    if page > MAX_LABEL_PAGE {
        return Err(ApiError::bad_request(format!(
            "page must be at most {MAX_LABEL_PAGE}"
        )));
    }
    let per_page = bounded(
        query.per_page,
        DEFAULT_LABELS_PER_PAGE,
        MAX_LABELS_PER_PAGE,
        "per_page",
    )?;
    Ok(LabelQuery {
        q,
        category,
        source: query.source,
        page,
        per_page,
    })
}

async fn label_search<E: Explorer>(
    State(st): Shared<E>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let query = label_query(parse_query(&uri)?)?;
    let key = format!("labels@{}/{query:?}", st.labels.generation());
    let labels = Arc::clone(&st.labels);
    let compute = async move {
        // A search walks every labelled address: off the async workers.
        let page = tokio::task::spawn_blocking(move || labels.index().search(&query))
            .await
            .map_err(|e| ExplorerError::Upstream(format!("label search failed: {e}")))?;
        render_json(&page, Freshness::MaxAge(LABELS_MAX_AGE))
    };
    st.serve_cached(&headers, started, key, compute).await
}

async fn label_sources<E: Explorer>(
    State(st): Shared<E>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let key = format!("labels/sources@{}", st.labels.generation());
    let labels = Arc::clone(&st.labels);
    let compute =
        async move { render_json(&labels.index().sources(), Freshness::MaxAge(LABELS_MAX_AGE)) };
    st.serve_cached(&headers, started, key, compute).await
}

/// `POST /api/labels/lookup`: answered each time, never put in the response cache.
async fn label_lookup<E: Explorer>(
    State(st): Shared<E>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let body = body.map_err(|e| ApiError::bad_request(format!("unreadable body: {e}")))?;
    let asked: LabelLookup = serde_json::from_slice(&body)
        .map_err(|e| ApiError::bad_request(format!("invalid lookup body: {e}")))?;
    if asked.addresses.len() > MAX_LABEL_LOOKUP {
        return Err(ApiError::bad_request(format!(
            "at most {MAX_LABEL_LOOKUP} addresses"
        )));
    }
    let found = st.labels.index().lookup(&asked.addresses);
    let rendered = render_json(&found, Freshness::MaxAge(Duration::ZERO))?;
    let entry = Arc::new(Entry::new(rendered, 0));
    Ok(entry.respond(&headers, Outcome::Miss, started).await)
}
