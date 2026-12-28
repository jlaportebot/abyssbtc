//! Keep-alive JSON-RPC client for Bitcoin Core.
//!
//! Core executes the calls of one connection sequentially (and JSON-RPC
//! batches too), so parallelism comes from several HTTP connections: the
//! client keeps a small pool and caps in-flight calls with a semaphore
//! (default 4, matching `rpcthreads=4`).

mod rest;
mod serde_helpers;
mod types;

pub use rest::{SpentDecodeError, SpentOutput, SpentOutputs};
pub use serde_helpers::{btc_to_sats, Script};
pub use types::{
    BlockV3, ChainInfo, HeaderInfo, MempoolEntry, MempoolFees, MempoolLimits, MempoolMap,
    RpcPrevout, RpcSpendingTx, RpcTx, RpcVin, RpcVout, TxOut,
};

use abyss_core::api::BlockStats;
use abyss_core::{BlockHash, Txid};
use base64::Engine;
use bytes::Bytes;
use http::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use http::{Request, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_helpers::HexBytes;
use std::error::Error as StdError;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, SemaphorePermit};
use types::RawBlockStats;

use crate::lane::{current_lane, Lane};

/// Default per-call timeout (`getblock <h> 3` takes about 2 s on the Pi 4).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Default cap on concurrent calls (Core runs `rpcthreads=4`).
pub const DEFAULT_MAX_CONCURRENT: usize = 4;
/// Connect timeout for new pool connections.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Core closes idle RPC connections after 30 s; retire ours earlier.
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
/// `verbosity` argument of `getrawtransaction` / `getblock`.
/// Larger answers are decoded off the async workers.
const INLINE_DECODE_MAX: usize = 64 * 1024;
const VERBOSITY_RAW: u8 = 0;
const TX_VERBOSITY_DECODED: u8 = 2;
const BLOCK_VERBOSITY_PREVOUTS: u8 = 3;
/// The `getblockstats` fields Abyss uses; asking for fewer is cheaper for Core.
const BLOCK_STATS_FIELDS: [&str; 9] = [
    "totalfee",
    "subsidy",
    "avgfeerate",
    "feerate_percentiles",
    "minfeerate",
    "maxfeerate",
    "total_out",
    "ins",
    "outs",
];

/// RPC failure, always carrying the method name.
#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    /// Connection-level failure (refused, reset, truncated response).
    #[error("rpc {method}: transport error: {detail}")]
    Transport {
        /// RPC method.
        method: &'static str,
        /// Rendered error chain.
        detail: String,
    },
    /// Non-2xx HTTP status without a JSON-RPC error body (e.g. 401).
    #[error("rpc {method}: http status {status}")]
    Http {
        /// RPC method.
        method: &'static str,
        /// HTTP status code.
        status: u16,
    },
    /// Core answered with a JSON-RPC error object.
    #[error("rpc {method}: error {code}: {message}")]
    Rpc {
        /// RPC method.
        method: &'static str,
        /// Core error code (e.g. -5 not found).
        code: i64,
        /// Core error message.
        message: String,
    },
    /// The response body did not match the expected shape.
    #[error("rpc {method}: failed to decode response: {source}")]
    Decode {
        /// RPC method.
        method: &'static str,
        /// Underlying JSON error.
        source: serde_json::Error,
    },
    /// A REST endpoint answered with a non-2xx status.
    #[error("{method}: http status {status}: {body}")]
    RestStatus {
        /// REST endpoint.
        method: &'static str,
        /// HTTP status code.
        status: u16,
        /// Start of the answer's text.
        body: String,
    },
    /// A REST answer did not match the expected encoding.
    #[error("{method}: failed to decode response: {source}")]
    Rest {
        /// REST endpoint.
        method: &'static str,
        /// What is wrong with the bytes.
        source: SpentDecodeError,
    },
    /// The call exceeded the configured timeout.
    #[error("rpc {method}: timed out after {timeout:?}")]
    Timeout {
        /// RPC method.
        method: &'static str,
        /// Configured timeout.
        timeout: Duration,
    },
}

impl RpcError {
    /// True for a "not found" style Core error (code -5, e.g. unknown txid or block).
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Rpc { code: -5, .. })
    }

    /// True when the node does not serve REST to us: 403 (address not in `rpcallowip`), or a
    /// 404 that is not about one block (`rest=0`: no handler is registered, the answer is
    /// empty).
    #[must_use]
    pub fn is_rest_refusal(&self) -> bool {
        match self {
            Self::RestStatus { status, body, .. } => rest::is_refusal(*status, body),
            _ => false,
        }
    }
}

/// Connection settings. `Debug` never prints the password.
#[derive(Clone)]
pub struct RpcConfig {
    /// Base URL, e.g. `http://127.0.0.1:8332`.
    pub url: String,
    /// RPC user.
    pub user: String,
    /// RPC password.
    pub password: String,
    /// Per-attempt timeout.
    pub timeout: Duration,
    /// Maximum concurrent calls (and pooled connections).
    pub max_concurrent: usize,
    /// Shared semaphore slots reserved for interactive calls; background calls
    /// may use at most `max_concurrent - reserved_interactive` slots at once.
    pub reserved_interactive: usize,
}

impl RpcConfig {
    /// Config with default timeout and concurrency.
    #[must_use]
    pub fn new(
        url: impl Into<String>,
        user: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            url: url.into(),
            user: user.into(),
            password: password.into(),
            timeout: DEFAULT_TIMEOUT,
            max_concurrent: DEFAULT_MAX_CONCURRENT,
            reserved_interactive: 1,
        }
    }
}

impl fmt::Debug for RpcConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RpcConfig")
            .field("url", &self.url)
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .field("timeout", &self.timeout)
            .field("max_concurrent", &self.max_concurrent)
            .field("reserved_interactive", &self.reserved_interactive)
            .finish()
    }
}

/// Setup failure for [`RpcClient::new`].
#[derive(Debug, thiserror::Error)]
pub enum RpcConfigError {
    /// The URL is not a valid `http://host:port` URI.
    #[error("invalid rpc url {url:?}: {source}")]
    InvalidUrl {
        /// Offending URL.
        url: String,
        /// Parse error.
        source: http::uri::InvalidUri,
    },
    /// Only plain `http` is supported (Core speaks no TLS).
    #[error("rpc url {url:?} must use the http scheme")]
    UnsupportedScheme {
        /// Offending URL.
        url: String,
    },
    /// `max_concurrent` was zero.
    #[error("max_concurrent must be at least 1")]
    ZeroConcurrency,
    /// `reserved_interactive` is `>= max_concurrent`, which would leave no
    /// shared slot for background work.
    #[error("reserved_interactive {reserved} must be < max_concurrent {max}")]
    ReservedTooLarge {
        /// Reserved interactive slots.
        reserved: usize,
        /// Total concurrent slots.
        max: usize,
    },
}

type HttpClient = Client<HttpConnector, Full<Bytes>>;

struct Inner {
    http: HttpClient,
    uri: Uri,
    auth: HeaderValue,
    timeout: Duration,
    permits: Semaphore,
    background: Semaphore,
}

/// Cheaply clonable JSON-RPC client.
#[derive(Clone)]
pub struct RpcClient {
    inner: Arc<Inner>,
}

#[derive(Serialize)]
struct RequestEnvelope<'a, P> {
    jsonrpc: &'static str,
    id: &'static str,
    method: &'a str,
    params: P,
}

#[derive(Deserialize)]
struct ResponseEnvelope<T> {
    result: T,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: Option<ErrorBody>,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: i64,
    message: String,
}

fn error_chain(err: &(dyn StdError + 'static)) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(inner) = source {
        text.push_str(": ");
        text.push_str(&inner.to_string());
        source = inner.source();
    }
    text
}

impl RpcClient {
    /// Build a client; no connection is opened until the first call.
    ///
    /// # Errors
    /// Returns [`RpcConfigError`] for a malformed URL or zero concurrency.
    pub fn new(config: RpcConfig) -> Result<Self, RpcConfigError> {
        Self::validate_config(&config)?;
        let uri: Uri = config
            .url
            .parse()
            .map_err(|source| RpcConfigError::InvalidUrl {
                url: config.url.clone(),
                source,
            })?;
        if uri.scheme_str() != Some("http") {
            return Err(RpcConfigError::UnsupportedScheme { url: config.url });
        }
        let http = Self::build_http(&config);
        let auth = Self::build_auth(&config);
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                uri,
                auth,
                timeout: config.timeout,
                permits: Semaphore::new(config.max_concurrent),
                background: Semaphore::new(config.max_concurrent - config.reserved_interactive),
            }),
        })
    }

    fn validate_config(config: &RpcConfig) -> Result<(), RpcConfigError> {
        if config.max_concurrent == 0 {
            return Err(RpcConfigError::ZeroConcurrency);
        }
        if config.reserved_interactive >= config.max_concurrent {
            return Err(RpcConfigError::ReservedTooLarge {
                reserved: config.reserved_interactive,
                max: config.max_concurrent,
            });
        }
        Ok(())
    }

    fn build_http(config: &RpcConfig) -> HttpClient {
        let mut connector = HttpConnector::new();
        connector.set_nodelay(true);
        connector.set_connect_timeout(Some(CONNECT_TIMEOUT));
        Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .pool_idle_timeout(POOL_IDLE_TIMEOUT)
            .pool_max_idle_per_host(config.max_concurrent)
            .build(connector)
    }

    fn build_auth(config: &RpcConfig) -> HeaderValue {
        let token = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", config.user, config.password));
        let mut auth = HeaderValue::from_str(&format!("Basic {token}"))
            .expect("base64 output is always a valid header value");
        auth.set_sensitive(true);
        auth
    }

    /// Issue one read-only call and decode `result` as `T`.
    ///
    /// Retries once, on a fresh connection, if the first attempt fails at the
    /// connection level (typically a keep-alive socket Core already closed).
    ///
    /// The call runs in the lane of the current task ([`current_lane`]); a
    /// [`Lane::Background`] call additionally holds a background-only permit,
    /// acquired before the shared one, so at least `reserved_interactive`
    /// shared slots stay free for interactive calls. Both permits are held for
    /// the whole call, including the retry.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn call<P, T>(&self, method: &'static str, params: P) -> Result<T, RpcError>
    where
        P: Serialize,
        T: DeserializeOwned + Send + 'static,
    {
        let body = encode_request(method, &params)?;
        let lane = current_lane();
        let (_background, _permit) = self.acquire_permits(lane, method).await?;
        match self.attempt(method, &body).await {
            Err(RpcError::Transport { detail, .. }) => {
                tracing::debug!(method, %detail, "retrying rpc call after transport error");
                self.attempt(method, &body).await
            }
            other => other,
        }
    }

    /// Acquire the semaphore permits for one call in `lane`.
    ///
    /// A [`Lane::Background`] call holds a background-only permit (acquired
    /// first) plus the shared permit, so at least `reserved_interactive`
    /// shared slots stay free for interactive calls. An interactive call
    /// takes only the shared permit. Both permits are held for the whole
    /// call, including the retry.
    async fn acquire_permits(
        &self,
        lane: Lane,
        method: &'static str,
    ) -> Result<(Option<SemaphorePermit<'_>>, SemaphorePermit<'_>), RpcError> {
        let transport = |_| RpcError::Transport {
            method,
            detail: "client shut down".into(),
        };
        let background = if lane == Lane::Background {
            Some(self.inner.background.acquire().await.map_err(transport)?)
        } else {
            None
        };
        let permit = self.inner.permits.acquire().await.map_err(transport)?;
        Ok((background, permit))
    }

    async fn attempt<T: DeserializeOwned + Send + 'static>(
        &self,
        method: &'static str,
        body: &Bytes,
    ) -> Result<T, RpcError> {
        let timeout = self.inner.timeout;
        let exchange = self.exchange(method, body);
        let (status, payload) = tokio::time::timeout(timeout, exchange)
            .await
            .map_err(|_| RpcError::Timeout { method, timeout })??;
        decode(method, status, payload).await
    }

    async fn exchange(
        &self,
        method: &'static str,
        body: &Bytes,
    ) -> Result<(StatusCode, Bytes), RpcError> {
        let request = Request::post(self.inner.uri.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, self.inner.auth.clone())
            .body(Full::new(body.clone()))
            .map_err(|e| RpcError::Transport {
                method,
                detail: e.to_string(),
            })?;
        self.send(method, request).await
    }

    /// Send one request over the pool and read the whole answer.
    async fn send(
        &self,
        method: &'static str,
        request: Request<Full<Bytes>>,
    ) -> Result<(StatusCode, Bytes), RpcError> {
        let transport = |e: &(dyn StdError + 'static)| RpcError::Transport {
            method,
            detail: error_chain(e),
        };
        let response = self
            .inner
            .http
            .request(request)
            .await
            .map_err(|e| transport(&e))?;
        let status = response.status();
        let payload = response
            .into_body()
            .collect()
            .await
            .map_err(|e| transport(&e))?
            .to_bytes();
        Ok((status, payload))
    }
}

fn encode_request<P: Serialize>(method: &'static str, params: &P) -> Result<Bytes, RpcError> {
    let envelope = RequestEnvelope {
        jsonrpc: "1.0",
        id: "abyss",
        method,
        params,
    };
    serde_json::to_vec(&envelope)
        .map(Bytes::from)
        .map_err(|source| RpcError::Decode { method, source })
}

/// [`decode_response`], off the async workers when the answer is large: a resolved block is 14 MB
/// of JSON, and every connection served by that worker would wait for it.
async fn decode<T: DeserializeOwned + Send + 'static>(
    method: &'static str,
    status: StatusCode,
    payload: Bytes,
) -> Result<T, RpcError> {
    if payload.len() <= INLINE_DECODE_MAX {
        return decode_response(method, status, &payload);
    }
    tokio::task::spawn_blocking(move || decode_response(method, status, &payload))
        .await
        .map_err(|e| RpcError::Transport {
            method,
            detail: format!("decoding the answer: {e}"),
        })?
}

fn decode_response<T: DeserializeOwned>(
    method: &'static str,
    status: StatusCode,
    payload: &[u8],
) -> Result<T, RpcError> {
    if status.is_success() {
        match serde_json::from_slice::<ResponseEnvelope<T>>(payload) {
            Ok(envelope) => return Ok(envelope.result),
            Err(source) => {
                return Err(error_from_body(method, status, payload)
                    .unwrap_or(RpcError::Decode { method, source }))
            }
        }
    }
    Err(
        error_from_body(method, status, payload).unwrap_or(RpcError::Http {
            method,
            status: status.as_u16(),
        }),
    )
}

fn error_from_body(method: &'static str, _status: StatusCode, payload: &[u8]) -> Option<RpcError> {
    let envelope = serde_json::from_slice::<ErrorEnvelope>(payload).ok()?;
    let body = envelope.error?;
    Some(RpcError::Rpc {
        method,
        code: body.code,
        message: body.message,
    })
}

/// Parameters of `getrawtransaction`: the blockhash is omitted when `None`.
fn tx_params(txid: &Txid, verbosity: u8, block: Option<&BlockHash>) -> serde_json::Value {
    match block {
        Some(hash) => serde_json::json!([txid, verbosity, hash]),
        None => serde_json::json!([txid, verbosity]),
    }
}

impl RpcClient {
    /// `getblockchaininfo`.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getblockchaininfo(&self) -> Result<ChainInfo, RpcError> {
        self.call("getblockchaininfo", ()).await
    }

    /// `getbestblockhash`.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getbestblockhash(&self) -> Result<BlockHash, RpcError> {
        self.call("getbestblockhash", ()).await
    }

    /// `getblockcount`.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getblockcount(&self) -> Result<u32, RpcError> {
        self.call("getblockcount", ()).await
    }

    /// `getblockhash <height>`.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getblockhash(&self, height: u32) -> Result<BlockHash, RpcError> {
        self.call("getblockhash", (height,)).await
    }

    /// `getblockheader <hash> true`.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getblockheader(&self, hash: &BlockHash) -> Result<HeaderInfo, RpcError> {
        self.call("getblockheader", (hash, true)).await
    }

    /// `getblock <hash> 0`: the serialized block, hex decoded.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getblock_raw(&self, hash: &BlockHash) -> Result<Vec<u8>, RpcError> {
        let hex: HexBytes = self.call("getblock", (hash, VERBOSITY_RAW)).await?;
        Ok(hex.0)
    }

    /// `getblock <hash> 3`: every transaction with prevouts and fee.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getblock_v3(&self, hash: &BlockHash) -> Result<BlockV3, RpcError> {
        self.call("getblock", (hash, BLOCK_VERBOSITY_PREVOUTS))
            .await
    }

    /// `getrawtransaction <txid> false [blockhash]`: raw bytes.
    ///
    /// Without `block` the tx must be in the mempool (no txindex).
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getrawtransaction_raw(
        &self,
        txid: &Txid,
        block: Option<&BlockHash>,
    ) -> Result<Vec<u8>, RpcError> {
        let hex: HexBytes = self
            .call("getrawtransaction", tx_params(txid, VERBOSITY_RAW, block))
            .await?;
        Ok(hex.0)
    }

    /// `getrawtransaction <txid> 2 [blockhash]`: decoded with prevouts and fee.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getrawtransaction_v2(
        &self,
        txid: &Txid,
        block: Option<&BlockHash>,
    ) -> Result<RpcTx, RpcError> {
        self.call(
            "getrawtransaction",
            tx_params(txid, TX_VERBOSITY_DECODED, block),
        )
        .await
    }

    /// `getrawtransaction <txid> 2`, reduced to the serialized transaction and its inputs.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getrawtransaction_spends(
        &self,
        txid: &Txid,
        block: Option<&BlockHash>,
    ) -> Result<RpcSpendingTx, RpcError> {
        self.call(
            "getrawtransaction",
            tx_params(txid, TX_VERBOSITY_DECODED, block),
        )
        .await
    }

    /// `getblockstats <hash>` restricted to the fields in [`BlockStats`].
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getblockstats(&self, hash: &BlockHash) -> Result<BlockStats, RpcError> {
        let raw: RawBlockStats = self
            .call("getblockstats", (hash, BLOCK_STATS_FIELDS))
            .await?;
        Ok(raw.into())
    }

    /// `getmempoolentry`.
    ///
    /// # Errors
    /// See [`RpcError`]; code -5 means the tx is not in the mempool.
    pub async fn getmempoolentry(&self, txid: &Txid) -> Result<MempoolEntry, RpcError> {
        self.call("getmempoolentry", (txid,)).await
    }

    /// `getmempoolinfo`, the fee floors only.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getmempoolinfo(&self) -> Result<MempoolLimits, RpcError> {
        self.call("getmempoolinfo", ()).await
    }

    /// `getrawmempool true`.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getrawmempool_verbose(&self) -> Result<MempoolMap, RpcError> {
        self.call("getrawmempool", (true,)).await
    }

    /// `getrawmempool false`.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn getrawmempool_txids(&self) -> Result<Vec<Txid>, RpcError> {
        self.call("getrawmempool", (false,)).await
    }

    /// `gettxout <txid> <vout>`; `None` when the output is spent or unknown.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn gettxout(&self, txid: &Txid, vout: u32) -> Result<Option<TxOut>, RpcError> {
        self.call("gettxout", (txid, vout)).await
    }

    /// `gettxout <txid> <vout> false`: the confirmed output even when a mempool transaction
    /// spends it; `None` when it is spent in a block or unknown.
    ///
    /// # Errors
    /// See [`RpcError`].
    pub async fn gettxout_confirmed(
        &self,
        txid: &Txid,
        vout: u32,
    ) -> Result<Option<TxOut>, RpcError> {
        self.call("gettxout", (txid, vout, false)).await
    }
}

#[cfg(test)]
mod tests;
