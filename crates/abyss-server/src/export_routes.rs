//! The downloads that are built from one answer: statistics, network, pools, labels, balances and
//! flows as CSV.

use crate::balances::{balances_of, check_batch};
use crate::error::ApiError;
use crate::export_cells::Row;
use crate::export_stream::{check_version, respond, Download, Sink, Stop};
use crate::routes::{self, parse_query};
use crate::state::{with_flow_labels, AppState};
use abyss_core::api::{
    AddressFlows, BalancesAt, BalancesQuery, BlockStatsSeries, Label, NetworkDay, NetworkEpoch,
    PoolsWindow, DEFAULT_FLOW_TOP, DEFAULT_FLOW_TXS, MAX_FLOW_TOP,
};
use abyss_core::Explorer;
use abyss_labels::{LabelIndex, LabelQuery};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{Uri, Version};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::Arc;

const CSV: &str = "text/csv; charset=utf-8";
const SECONDS_PER_DAY: u64 = 86_400;
/// Labelled addresses read from the index at a time.
const LABEL_BATCH: usize = 500;

type Shared<E> = State<Arc<AppState<E>>>;

/// The CSV downloads.
pub(crate) fn routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/blocks/stats.csv", get(block_stats::<E>))
        .route("/api/network/epochs.csv", get(epochs::<E>))
        .route("/api/network/days.csv", get(days::<E>))
        .route("/api/pools.csv", get(pools::<E>))
        .route("/api/labels.csv", get(labels::<E>))
        .route("/api/balances.csv", post(balances::<E>))
        .route("/api/address/{addr}/flows.csv", get(flows::<E>))
}

/// Stream a header line and then one line per item.
pub(crate) fn table<E, T>(
    st: &AppState<E>,
    download: Download,
    header: impl std::fmt::Display + Send + 'static,
    items: Vec<T>,
    line: impl Fn(&T) -> String + Send + 'static,
) -> Result<Response, ApiError>
where
    E: Explorer,
    T: Send + 'static,
{
    let permit = st.download_slot()?;
    respond(download, permit, move |mut sink: Sink| async move {
        sink.write(format!("{header}\r\n").as_bytes()).await?;
        for item in items {
            sink.write(line(&item).as_bytes()).await?;
        }
        Ok::<_, Stop>(sink)
    })
}

fn stats_row(series: &BlockStatsSeries, i: usize) -> String {
    let pool = usize::try_from(series.pool[i])
        .ok()
        .and_then(|p| series.pools.get(p));
    Row::default()
        .value(series.height[i])
        .time(Some(series.time[i].into()))
        .value(series.tx_count[i])
        .value(series.size[i])
        .value(series.weight[i])
        .value(series.fees[i])
        .value(series.subsidy[i])
        .float(Some(series.fee_rate_avg[i]))
        .float(Some(series.fee_rate_p10[i]))
        .float(Some(series.fee_rate_p50[i]))
        .float(Some(series.fee_rate_p90[i]))
        .value(series.exact[i])
        .text(pool.map_or("", String::as_str))
        .end()
}

/// `partial` when blocks of the range have no statistics.
async fn block_stats<E: Explorer>(
    State(st): Shared<E>,
    version: Version,
    uri: Uri,
) -> Result<Response, ApiError> {
    check_version(version)?;
    let (from, to) = routes::stats_range(&st, &uri)?;
    let series = st.explorer.block_stats_series(from, to).await?.value;
    let complete = series.height.len() == (to - from + 1) as usize;
    let tip = st.explorer.tip().value.height;
    let stem = format!("blocks-stats-{from}-{to}-h{tip}");
    let rows: Vec<usize> = (0..series.height.len()).collect();
    table(
        &st,
        Download::new(CSV, stem, "csv", complete),
        "height,time,time_utc,tx_count,size,weight,fees_sats,subsidy_sats,fee_rate_avg,\
         fee_rate_p10,fee_rate_p50,fee_rate_p90,exact,pool",
        rows,
        move |&i| stats_row(&series, i),
    )
}

fn epoch_row(e: &NetworkEpoch) -> String {
    Row::default()
        .value(e.epoch)
        .value(e.start_height)
        .value(e.end_height)
        .time(Some(e.start_time.into()))
        .time(Some(e.end_time.into()))
        .float(Some(e.difficulty))
        .float(e.avg_block_time)
        .float(e.hashrate)
        .float(e.change)
        .end()
}

async fn epochs<E: Explorer>(State(st): Shared<E>, version: Version) -> Result<Response, ApiError> {
    check_version(version)?;
    let epochs = st.explorer.network_epochs().await?.value;
    let stem = format!("network-epochs-h{}", st.explorer.tip().value.height);
    table(
        &st,
        Download::new(CSV, stem, "csv", true),
        "epoch,start_height,end_height,start_time,start_time_utc,end_time,end_time_utc,\
         difficulty,avg_block_time,hashrate,change",
        epochs.to_vec(),
        epoch_row,
    )
}

fn day_row(d: &NetworkDay) -> String {
    Row::default()
        .value(d.day)
        .time(Some(u64::from(d.day) * SECONDS_PER_DAY))
        .value(d.blocks)
        .value(d.first_height)
        .float(Some(d.difficulty))
        .float(Some(d.hashrate))
        .end()
}

async fn days<E: Explorer>(State(st): Shared<E>, version: Version) -> Result<Response, ApiError> {
    check_version(version)?;
    let days = st.explorer.network_days().await?.value;
    let stem = format!("network-days-h{}", st.explorer.tip().value.height);
    table(
        &st,
        Download::new(CSV, stem, "csv", true),
        "day,time,time_utc,blocks,first_height,difficulty,hashrate",
        days.to_vec(),
        day_row,
    )
}

fn pool_rows(window: PoolsWindow) -> Vec<String> {
    let (from, to, counted) = (window.from, window.to, window.blocks);
    let row = |p: abyss_core::api::PoolShare| {
        Row::default()
            .text(&p.name)
            .text(&p.slug)
            .value(p.blocks)
            .float(Some(p.share))
            .value(p.empty_blocks)
            .value(p.fees)
            .float(Some(p.avg_fee_rate))
            .value(p.last_height)
            .value(from)
            .value(to)
            .value(counted)
            .end()
    };
    window.pools.into_iter().map(row).collect()
}

/// `partial` when blocks of the window are not counted.
async fn pools<E: Explorer>(
    State(st): Shared<E>,
    version: Version,
    uri: Uri,
) -> Result<Response, ApiError> {
    check_version(version)?;
    let blocks = crate::pool_routes::window_of(&uri)?;
    let window = st.explorer.pools(blocks).await?.value;
    let complete = window.blocks > window.to - window.from;
    let stem = format!(
        "pools-{}-{}-h{}",
        window.from,
        window.to,
        st.explorer.tip().value.height
    );
    table(
        &st,
        Download::new(CSV, stem, "csv", complete),
        "name,slug,blocks,share,empty_blocks,fees_sats,avg_fee_rate,last_height,window_from,\
         window_to,window_blocks",
        pool_rows(window),
        String::clone,
    )
}

fn label_lines(address: &str, labels: &[Label]) -> String {
    labels
        .iter()
        .map(|label| {
            Row::default()
                .value(address)
                .text(&label.name)
                .value(label.category.as_str())
                .text(&label.source)
                .end()
        })
        .collect()
}

/// Every match, read from one index in batches off the async workers.
async fn write_labels(
    mut sink: Sink,
    index: Arc<LabelIndex>,
    query: Arc<LabelQuery>,
) -> Result<Sink, Stop> {
    sink.write(b"address,name,category,source\r\n").await?;
    let mut from = Some(0);
    while let Some(at) = from {
        let (index, query) = (Arc::clone(&index), Arc::clone(&query));
        let batch =
            tokio::task::spawn_blocking(move || index.matches_from(&query, at, LABEL_BATCH));
        let (items, next) = batch.await.map_err(|e| {
            abyss_core::ExplorerError::Upstream(format!("label export failed: {e}"))
        })?;
        for item in items {
            let lines = label_lines(&item.address, &item.labels);
            sink.write(lines.as_bytes()).await?;
        }
        from = next;
    }
    Ok(sink)
}

async fn labels<E: Explorer>(
    State(st): Shared<E>,
    version: Version,
    uri: Uri,
) -> Result<Response, ApiError> {
    check_version(version)?;
    let query = Arc::new(routes::label_query(parse_query(&uri)?)?);
    let permit = st.download_slot()?;
    let index = st.labels.index();
    let category = query.category.map_or("all", |c| c.as_str());
    let filtered = if query.q.is_some() || query.source.is_some() {
        "-filtered"
    } else {
        ""
    };
    let tip = st.explorer.tip().value.height;
    let stem = format!("labels-{category}{filtered}-h{tip}");
    respond(Download::new(CSV, stem, "csv", true), permit, move |sink| {
        write_labels(sink, index, query)
    })
}

fn balance_rows(all: &BalancesAt) -> Vec<String> {
    all.items
        .iter()
        .map(|b| {
            Row::default()
                .value(&b.address)
                .value(b.height)
                .value(b.hash)
                .time(Some(b.time.into()))
                .value(b.balance)
                .value(b.funded_sum)
                .value(b.spent_sum)
                .value(b.tx_count)
                .value(b.scan.complete)
                .end()
        })
        .collect()
}

/// `partial` while a history is not read completely.
async fn balances<E: Explorer>(
    State(st): Shared<E>,
    version: Version,
    body: Result<Json<BalancesQuery>, JsonRejection>,
) -> Result<Response, ApiError> {
    check_version(version)?;
    let Json(query) = body.map_err(|e| ApiError::bad_request(format!("invalid body: {e}")))?;
    let at = check_batch(&query)?;
    let all = balances_of(Arc::clone(&st.explorer), query.addresses, at).await?;
    let stem = format!("balances-h{}", all.height);
    table(
        &st,
        Download::new(CSV, stem, "csv", all.complete),
        "address,height,block_hash,time,time_utc,balance_sats,funded_sats,spent_sats,tx_count,\
         scan_complete",
        balance_rows(&all),
        String::clone,
    )
}

/// One row of the flows table; the sums of its amount columns are those of the JSON answer.
#[derive(Default)]
struct FlowRow<'a> {
    kind: &'static str,
    address: &'a str,
    script_type: String,
    received_from: u64,
    sent_to: u64,
    fee: u64,
    count: Option<u32>,
    first_time: Option<u32>,
    last_time: Option<u32>,
    group: Option<u32>,
    change: Option<bool>,
    labels: String,
}

impl FlowRow<'_> {
    fn line(self) -> String {
        Row::default()
            .value(self.kind)
            .value(self.address)
            .value(self.script_type)
            .value(self.received_from)
            .value(self.sent_to)
            .value(self.fee)
            .optional(self.count)
            .time(self.first_time.map(u64::from))
            .time(self.last_time.map(u64::from))
            .optional(self.group)
            .optional(self.change)
            .text(&self.labels)
            .end()
    }
}

/// The wire spelling of a unit enum.
fn spelled(value: impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn named(labels: &[Label]) -> String {
    let one = |l: &Label| format!("{} ({}, {})", l.name, l.category.as_str(), l.source);
    labels.iter().map(one).collect::<Vec<_>>().join("; ")
}

fn counterparty_rows(flows: &AddressFlows) -> impl Iterator<Item = String> + '_ {
    flows.counterparties.iter().map(|c| {
        FlowRow {
            kind: "counterparty",
            address: &c.address,
            script_type: spelled(c.script_type),
            received_from: c.received_from,
            sent_to: c.sent_to,
            count: Some(c.txs),
            first_time: c.first_time,
            last_time: c.last_time,
            group: Some(c.group),
            change: Some(c.change),
            labels: named(&c.labels),
            ..FlowRow::default()
        }
        .line()
    })
}

/// What is not attributed to a listed counterparty.
fn rest_rows(flows: &AddressFlows) -> [FlowRow<'static>; 4] {
    let row = |kind, received_from, sent_to| FlowRow {
        kind,
        received_from,
        sent_to,
        ..FlowRow::default()
    };
    let others = &flows.others;
    let unattributed = &flows.unattributed;
    [
        FlowRow {
            count: Some(others.count),
            ..row("others", others.received_from, others.sent_to)
        },
        row("coinbase", flows.coinbase, 0),
        row("unattributed", unattributed.received, unattributed.sent),
        FlowRow {
            fee: flows.fees,
            ..row("fees", 0, 0)
        },
    ]
}

#[derive(Deserialize)]
struct FlowsQuery {
    txs: Option<u32>,
    top: Option<u32>,
}

/// `partial` while transactions are still being analysed: ask again for more.
async fn flows<E: Explorer>(
    State(st): Shared<E>,
    Path(addr): Path<String>,
    version: Version,
    uri: Uri,
) -> Result<Response, ApiError> {
    check_version(version)?;
    routes::check_address(&addr)?;
    let query: FlowsQuery = parse_query(&uri)?;
    let txs = query.txs.unwrap_or(DEFAULT_FLOW_TXS);
    let top = routes::bounded(query.top, DEFAULT_FLOW_TOP, MAX_FLOW_TOP, "top")?;
    let fresh = st.explorer.address_flows(&addr, txs, top).await?;
    let flows = with_flow_labels(&st.labels, fresh.value);
    let mut rows: Vec<String> = counterparty_rows(&flows).collect();
    rows.extend(rest_rows(&flows).map(FlowRow::line));
    let scope = if txs == 0 {
        "all".to_owned()
    } else {
        format!("newest{txs}")
    };
    let stem = format!("{addr}-flows-{scope}-top{top}-h{}", flows.scan.as_of_height);
    table(
        &st,
        Download::new(CSV, stem, "csv", flows.complete),
        "kind,address,script_type,received_from_sats,sent_to_sats,fee_sats,count,first_time,\
         first_time_utc,last_time,last_time_utc,group,change,labels",
        rows,
        String::clone,
    )
}
