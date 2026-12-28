//! The node's binary REST interface (`-rest=1`): the outputs a block's transactions spent.
//!
//! The answer of `/rest/spenttxouts/<hash>.bin` is written by Bitcoin Core's `src/rest.cpp`
//! (v32, `rest_spent_txouts`):
//!
//! ```text
//! static void SerializeBlockUndo(DataStream& stream, const CBlockUndo& block_undo)
//! {
//!     WriteCompactSize(stream, block_undo.vtxundo.size() + 1);
//!     WriteCompactSize(stream, 0); // block_undo.vtxundo doesn't contain coinbase tx
//!     for (const CTxUndo& tx_undo : block_undo.vtxundo) {
//!         WriteCompactSize(stream, tx_undo.vprevout.size());
//!         for (const Coin& coin : tx_undo.vprevout) {
//!             coin.out.Serialize(stream);
//!         }
//!     }
//! }
//! ```
//!
//! The same function answers 404 about one block, `<hash> not found` or
//! `<hash> undo not available`; a node with `rest=0` has no handler and answers 404 with an
//! empty text.
//!
//! `CTxOut::Serialize` writes `nValue` (8 bytes, little endian, signed) and `scriptPubKey` (a
//! compact size and that many bytes), uncompressed. The height of a spent output is not in it.

use super::{RpcClient, RpcError, INLINE_DECODE_MAX};
use crate::lane::current_lane;
use abyss_core::BlockHash;
use bytes::Bytes;
use http::{Request, Uri};
use http_body_util::Full;

/// Most of a failed answer's text that an error keeps.
const ERROR_BODY_MAX: usize = 200;
const FORBIDDEN: u16 = 403;
const NOT_FOUND: u16 = 404;
/// Length of a block hash in hex.
const HASH_HEX_LEN: usize = 64;
/// What Core's `rest_spent_txouts` says after the hash in its 404 about one block.
const BLOCK_ERRORS: [&str; 2] = ["not found", "undo not available"];

/// The name errors of this call carry.
pub(super) const SPENT_METHOD: &str = "rest/spenttxouts";

/// One output spent by a transaction input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpentOutput {
    /// Value in sats.
    pub value: u64,
    /// The locking script.
    pub script_pubkey: Vec<u8>,
}

/// What each transaction of a block spent, in block order, each in input order. The coinbase's
/// list is empty.
pub type SpentOutputs = Vec<Vec<SpentOutput>>;

/// Why a `spenttxouts` answer is not one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpentDecodeError {
    /// The answer ends inside a field.
    #[error("the answer is truncated")]
    Truncated,
    /// A compact size uses more bytes than its value requires.
    #[error("compact size {0} is not canonical")]
    NonCanonical(u64),
    /// A count says more entries than the rest of the answer can hold.
    #[error("count {0} is larger than the rest of the answer")]
    CountTooLarge(u64),
    /// Bytes are left after the last transaction.
    #[error("{0} trailing bytes")]
    TrailingBytes(usize),
    /// A value is negative or above the money supply.
    #[error("value {0} is out of range")]
    Value(i64),
}

/// Fewest bytes of a transaction's list (its count) and of one output (value, script length).
const MIN_TX_LEN: usize = 1;
const MIN_OUTPUT_LEN: usize = 9;
/// Initial capacity cap before entries are decoded, so a small payload cannot pre-allocate 24x.
const MAX_PREALLOC: usize = 4096;
/// The money supply in sats.
const MAX_SATS: i64 = 2_100_000_000_000_000;
/// Compact size markers: the value follows in 2, 4 or 8 bytes.
const COMPACT_U16: u8 = 0xfd;
const COMPACT_U32: u8 = 0xfe;
const COMPACT_U64: u8 = 0xff;
/// Minimum canonical values for multi-byte compact sizes.
const MIN_COMPACT_U16: u64 = 0xfd;
const MIN_COMPACT_U32: u64 = 0x1_0000;
const MIN_COMPACT_U64: u64 = 0x1_0000_0000;

/// The unread rest of an answer.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], SpentDecodeError> {
        let (head, tail) = self
            .0
            .split_at_checked(len)
            .ok_or(SpentDecodeError::Truncated)?;
        self.0 = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], SpentDecodeError> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn compact_size(&mut self) -> Result<u64, SpentDecodeError> {
        let [first] = self.array()?;
        let (value, min) = match first {
            COMPACT_U16 => (u16::from_le_bytes(self.array()?).into(), MIN_COMPACT_U16),
            COMPACT_U32 => (u32::from_le_bytes(self.array()?).into(), MIN_COMPACT_U32),
            COMPACT_U64 => (u64::from_le_bytes(self.array()?), MIN_COMPACT_U64),
            small => (small.into(), 0),
        };
        if value < min {
            return Err(SpentDecodeError::NonCanonical(value));
        }
        Ok(value)
    }

    /// A count of entries of at least `min_len` bytes each, checked against what is left, so
    /// that it is safe to allocate for.
    fn count(&mut self, min_len: usize) -> Result<usize, SpentDecodeError> {
        let count = self.compact_size()?;
        usize::try_from(count)
            .ok()
            .filter(|n| *n <= self.0.len() / min_len)
            .ok_or(SpentDecodeError::CountTooLarge(count))
    }

    fn output(&mut self) -> Result<SpentOutput, SpentDecodeError> {
        let value = i64::from_le_bytes(self.array()?);
        if !(0..=MAX_SATS).contains(&value) {
            return Err(SpentDecodeError::Value(value));
        }
        let len = self.count(1)?;
        Ok(SpentOutput {
            value: value.unsigned_abs(),
            script_pubkey: self.take(len)?.to_vec(),
        })
    }

    fn transaction(&mut self) -> Result<Vec<SpentOutput>, SpentDecodeError> {
        let count = self.count(MIN_OUTPUT_LEN)?;
        let mut outputs = Vec::with_capacity(count.min(MAX_PREALLOC));
        for _ in 0..count {
            outputs.push(self.output()?);
        }
        Ok(outputs)
    }
}

/// Whether `body` is Core's answer about one block: `<hash> <what>`.
fn names_a_block(body: &str) -> bool {
    body.trim()
        .split_once(' ')
        .is_some_and(|(hash, what)| hash.len() == HASH_HEX_LEN && BLOCK_ERRORS.contains(&what))
}

/// See [`RpcError::is_rest_refusal`].
pub(super) fn is_refusal(status: u16, body: &str) -> bool {
    status == FORBIDDEN || (status == NOT_FOUND && !names_a_block(body))
}

fn failed_status(method: &'static str, status: u16, payload: &[u8]) -> RpcError {
    let start = &payload[..payload.len().min(ERROR_BODY_MAX)];
    RpcError::RestStatus {
        method,
        status,
        body: String::from_utf8_lossy(start).trim().to_owned(),
    }
}

/// Parse the binary answer.
fn decode_spent_outputs(payload: &[u8]) -> Result<SpentOutputs, SpentDecodeError> {
    let mut reader = Reader(payload);
    let count = reader.count(MIN_TX_LEN)?;
    let mut spent = Vec::with_capacity(count.min(MAX_PREALLOC));
    for _ in 0..count {
        spent.push(reader.transaction()?);
    }
    match reader.0.len() {
        0 => Ok(spent),
        left => Err(SpentDecodeError::TrailingBytes(left)),
    }
}

/// [`decode_spent_outputs`], off the async workers when the answer is large.
async fn decode_off_workers(payload: Bytes) -> Result<SpentOutputs, RpcError> {
    let failed = |source| RpcError::Rest {
        method: SPENT_METHOD,
        source,
    };
    if payload.len() <= INLINE_DECODE_MAX {
        return decode_spent_outputs(&payload).map_err(failed);
    }
    tokio::task::spawn_blocking(move || decode_spent_outputs(&payload))
        .await
        .map_err(|e| RpcError::Transport {
            method: SPENT_METHOD,
            detail: format!("decoding the answer: {e}"),
        })?
        .map_err(failed)
}

impl RpcClient {
    /// `GET /rest/spenttxouts/<hash>.bin`: the outputs the block's transactions spent.
    ///
    /// Runs in the lane of the current task and under the same limit as the RPC calls (REST
    /// shares the node's RPC threads). Needs no login.
    ///
    /// # Errors
    /// See [`RpcError`]; [`RpcError::is_rest_refusal`] is true when the node does not serve it.
    pub async fn spent_outputs(&self, hash: &BlockHash) -> Result<SpentOutputs, RpcError> {
        let uri = self.rest_uri(&format!("/rest/spenttxouts/{hash}.bin"))?;
        let payload = self.rest_get(SPENT_METHOD, &uri).await?;
        decode_off_workers(payload).await
    }

    /// `path` on the node's RPC port.
    fn rest_uri(&self, path: &str) -> Result<Uri, RpcError> {
        let mut parts = self.inner.uri.clone().into_parts();
        parts.path_and_query = path.parse().ok();
        Uri::from_parts(parts).map_err(|e| RpcError::Transport {
            method: SPENT_METHOD,
            detail: e.to_string(),
        })
    }

    /// One GET under the call limit, retried once after a transport error.
    async fn rest_get(&self, method: &'static str, uri: &Uri) -> Result<Bytes, RpcError> {
        let (_background, _permit) = self.acquire_permits(current_lane(), method).await?;
        match self.rest_attempt(method, uri).await {
            Err(RpcError::Transport { detail, .. }) => {
                tracing::debug!(method, %detail, "retrying rest call after transport error");
                self.rest_attempt(method, uri).await
            }
            other => other,
        }
    }

    async fn rest_attempt(&self, method: &'static str, uri: &Uri) -> Result<Bytes, RpcError> {
        let timeout = self.inner.timeout;
        let request = Request::get(uri.clone())
            .body(Full::default())
            .map_err(|e| RpcError::Transport {
                method,
                detail: e.to_string(),
            })?;
        let (status, payload) = tokio::time::timeout(timeout, self.send(method, request))
            .await
            .map_err(|_| RpcError::Timeout { method, timeout })??;
        if !status.is_success() {
            return Err(failed_status(method, status.as_u16(), &payload));
        }
        Ok(payload)
    }
}

#[cfg(test)]
mod tests;
