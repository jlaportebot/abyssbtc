//! `POST /api/wallet` and its two downloads: the wallet view of an extended public key.
//!
//! The key is in the request body and nowhere else: not in a URL, a metrics label, a log line,
//! an error message or a cache. Error texts here are fixed, never built from the body.

use crate::cache::{Entry, Outcome};
use crate::error::ApiError;
use crate::export_cells::Row;
use crate::export_routes::table;
use crate::export_stream::{check_version, Download};
use crate::state::{render_json, AppState};
use abyss_core::api::{
    BalancePoint, ErrorCode, Wallet, WalletAddress, WalletTransaction, MAX_WALLET_TRANSACTIONS,
};
use abyss_core::wallet::gap::{DEFAULT_GAP, MAX_GAP};
use abyss_core::wallet::key::{Chain, WalletKey, WalletScript};
use abyss_core::wallet::query::WalletQuery;
use abyss_core::{Explorer, Freshness};
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, HeaderValue, Version};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::OwnedSemaphorePermit;

/// Wallet requests at work at once, server-wide.
pub(crate) const MAX_CONCURRENT_WALLETS: usize = 2;
/// Bytes of a request body: a key and four short fields.
const MAX_BODY_BYTES: usize = 1024;
/// Seconds a refused caller is asked to wait.
const RETRY_AFTER_S: &str = "2";
const CSV: &str = "text/csv; charset=utf-8";

type Shared<E> = State<Arc<AppState<E>>>;
type Body = Result<Json<Request>, JsonRejection>;

/// The request body. It has no `Debug`: it holds whatever the caller pasted.
#[derive(Deserialize)]
struct Request {
    key: String,
    script: Option<WalletScript>,
    gap: Option<u32>,
    height: Option<u32>,
    time: Option<u32>,
}

/// The three routes; every answer of theirs is marked `no-store`.
pub(crate) fn routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/wallet", post(wallet::<E>))
        .route("/api/wallet.csv", post(addresses_csv::<E>))
        .route("/api/wallet/transactions.csv", post(transactions_csv::<E>))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(map_response(no_store))
}

async fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The query of a body. The rejection is dropped: its text can quote the body.
fn query_of(body: Body) -> Result<WalletQuery, ApiError> {
    let Ok(Json(request)) = body else {
        return Err(ApiError::bad_request(
            "invalid body: send JSON with `key` and optionally `script`, `gap`, `height` or \
             `time`, at most 1 KB",
        ));
    };
    let refuse = |e: abyss_core::wallet::key::KeyError| ApiError::bad_request(e.to_string());
    let key = WalletKey::parse(&request.key).map_err(refuse)?;
    let script = key.stated_script(request.script).map_err(refuse)?;
    let gap = request.gap.unwrap_or(DEFAULT_GAP);
    if !(1..=MAX_GAP).contains(&gap) {
        return Err(ApiError::bad_request(format!(
            "gap must be between 1 and {MAX_GAP}"
        )));
    }
    let at = match (request.height, request.time) {
        (Some(_), Some(_)) => return Err(ApiError::bad_request("give height or time, not both")),
        (Some(height), None) => BalancePoint::Height(height),
        (None, Some(time)) => BalancePoint::Time(time),
        (None, None) => BalancePoint::Tip,
    };
    Ok(WalletQuery {
        key,
        script,
        gap,
        at,
    })
}

/// A refusal of the engine or of the limit, with the wait a busy server asks for.
fn refusal(error: ApiError) -> Response {
    let busy = error.status() == crate::error::status_of(ErrorCode::TooBusy);
    let mut response = error.into_response();
    if busy {
        let wait = HeaderValue::from_static(RETRY_AFTER_S);
        response.headers_mut().insert(header::RETRY_AFTER, wait);
    }
    response
}

/// Answer the body's wallet, if a place is free.
async fn answer<E: Explorer>(st: &AppState<E>, body: Body) -> Result<Wallet, ApiError> {
    let query = query_of(body)?;
    let _place = place(st)?;
    Ok(st.explorer.wallet(query).await?.value)
}

fn place<E>(st: &AppState<E>) -> Result<OwnedSemaphorePermit, ApiError> {
    Arc::clone(&st.wallet_slots)
        .try_acquire_owned()
        .map_err(|_| ApiError::too_busy("other wallets are being read; ask again"))
}

async fn wallet<E: Explorer>(State(st): Shared<E>, headers: HeaderMap, body: Body) -> Response {
    let started = Instant::now();
    let mut wallet = match answer(&st, body).await {
        Ok(wallet) => wallet,
        Err(error) => return refusal(error),
    };
    wallet.transactions.truncate(MAX_WALLET_TRANSACTIONS);
    match render_json(&wallet, Freshness::MaxAge(Duration::ZERO)) {
        Ok(rendered) => {
            let entry = Arc::new(Entry::new(rendered, 0));
            st.finish(&headers, started, entry, Outcome::Miss).await
        }
        Err(error) => refusal(error.into()),
    }
}

fn address_row(wallet: &Wallet, a: &WalletAddress) -> String {
    let chain = match a.chain {
        Chain::Receive => "receive",
        Chain::Change => "change",
    };
    Row::default()
        .value(chain)
        .value(a.index)
        .value(&a.address)
        .value(wallet.height)
        .value(wallet.hash)
        .time(Some(wallet.time.into()))
        .value(a.balance)
        .value(a.funded_sum)
        .value(a.spent_sum)
        .value(a.tx_count)
        .value(a.pending)
        .value(a.scan.complete)
        .end()
}

/// `partial` while a history is not read completely.
async fn addresses_csv<E: Explorer>(
    State(st): Shared<E>,
    version: Version,
    body: Body,
) -> Response {
    let file = async {
        check_version(version)?;
        let wallet = answer(&st, body).await?;
        let rows = wallet.addresses.iter();
        let rows: Vec<String> = rows.map(|a| address_row(&wallet, a)).collect();
        let stem = format!("wallet-h{}", wallet.height);
        table(
            &st,
            Download::new(CSV, stem, "csv", wallet.complete),
            "chain,index,address,height,block_hash,time,time_utc,balance_sats,funded_sats,\
             spent_sats,tx_count,pending,scan_complete",
            rows,
            String::clone,
        )
    };
    file.await.unwrap_or_else(refusal)
}

fn transaction_row(t: &WalletTransaction) -> String {
    Row::default()
        .value(t.txid)
        .value(t.height)
        .time(Some(t.time.into()))
        .value(t.funded)
        .value(t.spent)
        .value(t.net)
        .end()
}

/// Every transaction, not only those the JSON answer lists.
async fn transactions_csv<E: Explorer>(
    State(st): Shared<E>,
    version: Version,
    body: Body,
) -> Response {
    let file = async {
        check_version(version)?;
        let wallet = answer(&st, body).await?;
        let stem = format!("wallet-transactions-h{}", wallet.height);
        table(
            &st,
            Download::new(CSV, stem, "csv", wallet.complete),
            "txid,height,time,time_utc,funded_sats,spent_sats,net_sats",
            wallet.transactions,
            transaction_row,
        )
    };
    file.await.unwrap_or_else(refusal)
}
