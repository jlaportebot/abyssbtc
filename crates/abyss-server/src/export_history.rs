//! The NDJSON twins of the address and block transaction lists: one JSON row per line, spelled as
//! in the JSON answers, read page by page so that no list is held whole.

use crate::error::ApiError;
use crate::export_cells::ndjson_line;
use crate::export_stream::{check_version, respond, Download, Sink, Stop};
use crate::routes::{check_address, parse_block_id};
use crate::state::AppState;
use abyss_core::api::{AddressTxs, BlockTxs, TxSummary};
use abyss_core::{BlockId, Explorer, ExplorerError};
use axum::extract::{Path, State};
use axum::http::Version;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use std::sync::Arc;

const NDJSON: &str = "application/x-ndjson";
/// Rows asked from the engine at a time.
const PAGE: u32 = 100;

type Shared<E> = State<Arc<AppState<E>>>;

/// The NDJSON downloads.
pub(crate) fn routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/address/{addr}/txs.ndjson", get(address_txs::<E>))
        .route("/api/address/{addr}/utxos.ndjson", get(address_utxos::<E>))
        .route("/api/block/{id}/txs.ndjson", get(block_txs::<E>))
}

async fn write_rows<T: serde::Serialize>(sink: &mut Sink, rows: &[T]) -> Result<(), Stop> {
    for row in rows {
        sink.write(&ndjson_line(row)?).await?;
    }
    Ok(())
}

/// The block at `height` when a download started: pages read after a reorg below it would not
/// fit the ones before.
struct Anchor {
    height: u32,
    header: axum::body::Bytes,
}

impl Anchor {
    async fn take<E: Explorer>(explorer: &E) -> Result<Self, ExplorerError> {
        let height = explorer.tip().value.height;
        let block = explorer.block_header(BlockId::Height(height)).await?;
        Ok(Self {
            height,
            header: block.value.bytes,
        })
    }

    async fn check<E: Explorer>(&self, explorer: &E) -> Result<(), ExplorerError> {
        let block = explorer.block_header(BlockId::Height(self.height)).await?;
        if block.value.bytes == self.header {
            return Ok(());
        }
        Err(ExplorerError::Upstream(
            "the chain reorganized during the export".to_owned(),
        ))
    }
}

async fn history_page<E: Explorer>(
    explorer: &E,
    address: &str,
    before: Option<u32>,
) -> Result<AddressTxs, ExplorerError> {
    Ok(explorer.address_txs(address, before, PAGE).await?.value)
}

/// `first` and every older page, newest first.
async fn write_history<E: Explorer>(
    mut sink: Sink,
    explorer: Arc<E>,
    address: String,
    first: AddressTxs,
    anchor: Anchor,
) -> Result<Sink, Stop> {
    let complete = first.scan.complete;
    let mut page = first;
    loop {
        write_rows(&mut sink, &page.txs).await?;
        let Some(before) = page.next_before.filter(|_| !page.txs.is_empty()) else {
            return Ok(sink);
        };
        page = history_page(&*explorer, &address, Some(before)).await?;
        anchor.check(&*explorer).await?;
        if complete && !page.scan.complete {
            return Err(ExplorerError::Upstream(
                "the address history became incomplete during the export".to_owned(),
            )
            .into());
        }
    }
}

async fn address_txs<E: Explorer>(
    State(st): Shared<E>,
    Path(addr): Path<String>,
    version: Version,
) -> Result<Response, ApiError> {
    check_version(version)?;
    check_address(&addr)?;
    let permit = st.download_slot()?;
    let explorer = Arc::clone(&st.explorer);
    let anchor = Anchor::take(&*explorer).await?;
    let first = history_page(&*explorer, &addr, None).await?;
    let stem = format!("{addr}-txs-h{}", anchor.height);
    let download = Download::new(NDJSON, stem, "ndjson", first.scan.complete).of_history();
    respond(download, permit, move |sink| {
        write_history(sink, explorer, addr, first, anchor)
    })
}

/// `partial` while the history, and with it the set of unspent outputs, is not read completely.
async fn address_utxos<E: Explorer>(
    State(st): Shared<E>,
    Path(addr): Path<String>,
    version: Version,
) -> Result<Response, ApiError> {
    check_version(version)?;
    check_address(&addr)?;
    let permit = st.download_slot()?;
    // Read before the list: a scan that finishes in between only makes the list fuller.
    let complete = st.explorer.address(&addr).await?.value.scan.complete;
    let utxos = st.explorer.address_utxos(&addr).await?.value;
    let stem = format!("{addr}-utxos-h{}", st.explorer.tip().value.height);
    let download = Download::new(NDJSON, stem, "ndjson", complete).of_history();
    respond(download, permit, move |mut sink| async move {
        write_rows(&mut sink, &utxos).await?;
        Ok::<_, Stop>(sink)
    })
}

/// Every transaction but the coinbase has its fee once the block is resolved.
fn resolved(rows: &[TxSummary]) -> bool {
    rows.iter().all(|r| r.coinbase || r.fee.is_some())
}

fn changed() -> ExplorerError {
    ExplorerError::Upstream("the block's transaction list changed during the export".to_owned())
}

/// Every page of the block `id`, which must add up to its transaction count.
async fn write_block<E: Explorer>(
    mut sink: Sink,
    explorer: Arc<E>,
    id: BlockId,
    first: BlockTxs,
) -> Result<Sink, Stop> {
    let complete = resolved(&first.txs);
    let total = first.total as usize;
    let (mut page, mut number, mut written) = (first, 0, 0);
    loop {
        if complete && !resolved(&page.txs) {
            return Err(changed().into());
        }
        write_rows(&mut sink, &page.txs).await?;
        written += page.txs.len();
        if written >= total || page.txs.is_empty() {
            break;
        }
        number += 1;
        page = explorer.block_txs(id, number, PAGE).await?.value;
    }
    if written != total {
        return Err(changed().into());
    }
    Ok(sink)
}

/// `partial` while the block is not resolved (rows without fees).
async fn block_txs<E: Explorer>(
    State(st): Shared<E>,
    Path(id): Path<String>,
    version: Version,
) -> Result<Response, ApiError> {
    check_version(version)?;
    let (id, _) = parse_block_id(&id)?;
    let permit = st.download_slot()?;
    let explorer = Arc::clone(&st.explorer);
    let block = explorer.block_header(id).await?.value;
    // By hash from here on: a reorg cannot mix two blocks.
    let id = BlockId::Hash(block.hash);
    let first = explorer.block_txs(id, 0, PAGE).await?.value;
    let stem = format!("block-{}-txs", block.height);
    let download = Download::new(NDJSON, stem, "ndjson", resolved(&first.txs));
    respond(download, permit, move |sink| {
        write_block(sink, explorer, id, first)
    })
}
