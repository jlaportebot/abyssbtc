//! The query interface between the HTTP server and the chain engine.
//!
//! `abyss-chain` implements [`Explorer`]; `abyss-server` is generic over it
//! and tests against a mock. Every answer carries a [`Freshness`] so the
//! server can cache it correctly without knowing chain semantics.

use crate::api::{
    AddressFlows, AddressInfo, AddressTx, AddressTxs, BackfillStats, BalanceAt, BalancePoint,
    BlockAudit, BlockStatsCoverage, BlockStatsSeries, BlockSummary, BlockTxs, EngineMemory,
    ErrorCode, Fees, Health, MempoolCoverage, MempoolInfo, MempoolStats, MempoolTx, NetworkDay,
    NetworkEpoch, NetworkInfo, Outspend, PhaseStats, PoolDetail, PoolsWindow, ResolveSource,
    ScanState, SearchResult, Tip, TxDetail, TxPack, Utxo, Wallet,
};
use crate::api::{HistoryRange, MempoolHistory};
use crate::hash::{BlockHash, ScriptHash, Txid};
use crate::profile::{BlockProfile, BlockProfileCoverage, BlockProfileSeries};
use crate::transfers::{TransferScope, Transfers};
use crate::unconfirmed::{ReplacementList, TxReplacements};
use crate::wallet::query::WalletQuery;
use crate::OutPoint;
use bytes::Bytes;
use std::collections::HashSet;
use std::future::Future;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

/// How long an answer stays valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// Never changes (confirmed ≥ 6 deep). Cache forever, `Cache-Control: immutable`.
    Immutable,
    /// Valid until the next block (or reorg) is connected.
    UntilNextBlock,
    /// Valid for at most this long (mempool-dependent data).
    MaxAge(Duration),
}

/// An answer plus its cache lifetime.
#[derive(Debug, Clone)]
pub struct Fresh<T> {
    pub value: T,
    pub freshness: Freshness,
}

impl<T> Fresh<T> {
    /// Wrap `value` with a freshness.
    #[must_use]
    pub fn new(value: T, freshness: Freshness) -> Self {
        Self { value, freshness }
    }
}

/// A block reference from a URL: digits are a height, 64 hex chars a hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockId {
    Height(u32),
    Hash(BlockHash),
}

impl FromStr for BlockId {
    type Err = ExplorerError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if !s.is_empty() && s.len() <= 10 && s.bytes().all(|b| b.is_ascii_digit()) {
            return s.parse().map(BlockId::Height).map_err(|_| bad_block_id(s));
        }
        BlockHash::from_str(s)
            .map(BlockId::Hash)
            .map_err(|_| bad_block_id(s))
    }
}

fn bad_block_id(s: &str) -> ExplorerError {
    ExplorerError::BadRequest(format!("not a block height or hash: {s}"))
}

/// Serialized bytes of one block (all of it, or its 80 byte header) and where the block is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockBytes {
    pub height: u32,
    pub hash: BlockHash,
    pub bytes: Bytes,
}

/// Why a query failed. Maps 1:1 onto [`ErrorCode`].
#[derive(Debug, Clone, thiserror::Error)]
pub enum ExplorerError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("upstream error: {0}")]
    Upstream(String),
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("too busy: {0}")]
    TooBusy(String),
    /// The request is for more than the server answers.
    #[error("too large: {0}")]
    TooLarge(String),
    /// The request started the work that answers it; retry shortly (HTTP 202 with `Retry-After`).
    #[error("pending: {0}")]
    Pending(String),
}

impl ExplorerError {
    /// The wire error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::BadRequest(_) => ErrorCode::BadRequest,
            Self::Upstream(_) => ErrorCode::Upstream,
            Self::Timeout(_) => ErrorCode::Timeout,
            Self::TooBusy(_) => ErrorCode::TooBusy,
            Self::TooLarge(_) => ErrorCode::TooLarge,
            Self::Pending(_) => ErrorCode::Pending,
        }
    }
}

/// Result alias for explorer queries.
pub type ExplorerResult<T> = Result<Fresh<T>, ExplorerError>;

/// How long a projected mempool block's transaction list stays valid (one snapshot period).
pub const MEMPOOL_PACK_MAX_AGE: Duration = Duration::from_secs(2);

/// The error of an optional query an implementation does not provide.
fn unavailable(what: &str) -> ExplorerError {
    ExplorerError::NotFound(format!("{what} not available"))
}

/// Progressive results of an address scan (`/api/address/:addr/stream`).
#[derive(Debug, Clone, PartialEq)]
pub enum AddressStreamEvent {
    Progress(ScanState),
    /// Newly discovered history rows (any order; the client sorts by height).
    Txs(Vec<AddressTx>),
    Summary(AddressInfo),
    Done,
}

/// What a newly connected block touched, for SSE watch filters.
#[derive(Debug, Clone, Default)]
pub struct BlockDigest {
    pub txids: HashSet<Txid>,
    /// Scripts funded in the block.
    pub scripts: HashSet<ScriptHash>,
    /// Outpoints the block spent.
    pub spent: HashSet<OutPoint>,
}

/// What an `/api/events` watcher needs to know of an address to notice it paying.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressWatch {
    /// Outputs that no block has spent, those a pool transaction spends included.
    pub outpoints: Vec<OutPoint>,
    /// Pool transactions that already pay or spend the address.
    pub pool_txids: Vec<Txid>,
}

/// Chain events fanned out to SSE clients and the server cache.
#[derive(Debug, Clone)]
pub enum ChainEvent {
    /// A block was connected at the tip.
    Block {
        summary: Arc<BlockSummary>,
        digest: Arc<BlockDigest>,
    },
    /// Blocks above `fork_height` were disconnected; everything cached above it is stale.
    Reorg { fork_height: u32 },
    /// Periodic mempool counters (at most every 2 s).
    Mempool(MempoolStats),
    /// A transaction entered the mempool.
    MempoolTx {
        txid: Txid,
        /// The script of every output, in output order.
        outputs: Arc<Vec<ScriptHash>>,
        /// The outpoints it spends.
        spends: Arc<Vec<OutPoint>>,
    },
    /// Transactions left the mempool without being in a block: replaced, conflicted or expired.
    MempoolGone { txids: Arc<Vec<Txid>> },
    /// An unconfirmed transaction was replaced by (or conflicted out by) `by`.
    TxReplaced { txid: Txid, by: Txid },
}

/// Everything the HTTP API can ask the chain engine.
///
/// Address arguments are raw user strings; implementations validate them and
/// return [`ExplorerError::BadRequest`] for invalid or non-mainnet addresses.
pub trait Explorer: Send + Sync + 'static {
    /// Current tip (from memory, never blocks).
    fn tip(&self) -> Fresh<Tip>;

    /// Up to `limit` blocks descending from `start` (default: tip).
    fn blocks(
        &self,
        start: Option<u32>,
        limit: u32,
    ) -> impl Future<Output = ExplorerResult<Vec<BlockSummary>>> + Send;

    /// One block summary.
    fn block(&self, id: BlockId) -> impl Future<Output = ExplorerResult<BlockSummary>> + Send;

    /// One page of a block's transactions, coinbase first.
    fn block_txs(
        &self,
        id: BlockId,
        page: u32,
        per_page: u32,
    ) -> impl Future<Output = ExplorerResult<BlockTxs>> + Send;

    /// A transaction with resolved prevouts and output spend states.
    fn tx(&self, txid: Txid) -> impl Future<Output = ExplorerResult<TxDetail>> + Send;

    /// Spenders of every output, resolving spending txids (may scan blocks).
    fn tx_outspends(
        &self,
        txid: Txid,
    ) -> impl Future<Output = ExplorerResult<Vec<Outspend>>> + Send;

    /// Raw serialized transaction bytes.
    fn tx_raw(&self, txid: Txid) -> impl Future<Output = ExplorerResult<Arc<[u8]>>> + Send;

    /// Address summary (balance, counters, scan state).
    fn address(&self, address: &str) -> impl Future<Output = ExplorerResult<AddressInfo>> + Send;

    /// One page of address history, newest first, mempool rows first.
    fn address_txs(
        &self,
        address: &str,
        before: Option<u32>,
        limit: u32,
    ) -> impl Future<Output = ExplorerResult<AddressTxs>> + Send;

    /// Unspent outputs of an address.
    fn address_utxos(
        &self,
        address: &str,
    ) -> impl Future<Output = ExplorerResult<Vec<Utxo>>> + Send;

    /// The outputs of an address, for `/api/events`. The default knows the unspent ones only.
    fn address_watch(
        &self,
        address: &str,
    ) -> impl Future<Output = Result<AddressWatch, ExplorerError>> + Send {
        let utxos = self.address_utxos(address);
        async move {
            let held = utxos.await?.value;
            let outpoints = held.iter().map(|u| OutPoint {
                txid: u.txid,
                vout: u.vout,
            });
            Ok(AddressWatch {
                outpoints: outpoints.collect(),
                pool_txids: Vec::new(),
            })
        }
    }

    /// Start (or join) a progressive scan of an address.
    ///
    /// # Errors
    /// [`ExplorerError::BadRequest`] for an invalid address.
    fn address_stream(
        &self,
        address: &str,
    ) -> Result<mpsc::Receiver<AddressStreamEvent>, ExplorerError>;

    /// Current mempool view (precomputed, never blocks).
    fn mempool(&self) -> Fresh<Arc<MempoolInfo>>;

    /// Most recent mempool transactions, newest first.
    fn mempool_recent(&self, limit: u32) -> Fresh<Vec<MempoolTx>>;

    /// Fee recommendations (precomputed).
    fn fees(&self) -> Fresh<Fees>;

    /// Transactions of projected mempool block `index` (0 = the next block) in selection
    /// order, with ancestor-package fee rates; `None` past the last projected block.
    /// Precomputed with the mempool snapshot, never blocks.
    fn mempool_block_txs(&self, index: u32) -> Fresh<Option<Arc<TxPack>>> {
        let _ = index;
        Fresh::new(None, Freshness::MaxAge(MEMPOOL_PACK_MAX_AGE))
    }

    /// Chain-wide analytics computed from the header chain (`/api/network`).
    fn network(&self) -> impl Future<Output = ExplorerResult<Arc<NetworkInfo>>> + Send {
        async { Err(unavailable("network analytics")) }
    }

    /// Every difficulty epoch, oldest first (`/api/network/epochs`).
    fn network_epochs(
        &self,
    ) -> impl Future<Output = ExplorerResult<Arc<Vec<NetworkEpoch>>>> + Send {
        async { Err(unavailable("network epochs")) }
    }

    /// Per-block statistics of the known blocks with heights in `from..=to`
    /// (`/api/blocks/stats`; the server bounds the range).
    fn block_stats_series(
        &self,
        from: u32,
        to: u32,
    ) -> impl Future<Output = ExplorerResult<BlockStatsSeries>> + Send {
        let _ = (from, to);
        async { Err(unavailable("block statistics series")) }
    }

    /// Transactions of a resolved block in block order with their own fee rates
    /// (`/api/block/:id/txs.bin`); `NotFound` until the block is resolved.
    fn block_tx_pack(
        &self,
        id: BlockId,
    ) -> impl Future<Output = ExplorerResult<Arc<TxPack>>> + Send {
        let _ = id;
        async { Err(unavailable("block transaction packs")) }
    }

    /// The block compared with the block Abyss projected for it (`/api/block/:id/audit`); `None`
    /// when the block has no audit (it arrived while Abyss was not running or before its mempool
    /// was loaded); never changes afterwards (a reorg removes it with the block).
    fn block_audit(
        &self,
        id: BlockId,
    ) -> impl Future<Output = ExplorerResult<Option<BlockAudit>>> + Send {
        let _ = id;
        async { Err(unavailable("block audits")) }
    }

    /// What a block is made of (`/api/block/:id/profile`). [`ExplorerError::Pending`] while the
    /// block is not resolved; asking starts that.
    fn block_profile(
        &self,
        id: BlockId,
    ) -> impl Future<Output = ExplorerResult<BlockProfile>> + Send {
        let _ = id;
        async { Err(unavailable("block profiles")) }
    }

    /// The profiles at hand with heights in `from..=to` (`/api/blocks/profile`; the server bounds
    /// the range).
    fn block_profile_series(
        &self,
        from: u32,
        to: u32,
    ) -> impl Future<Output = ExplorerResult<BlockProfileSeries>> + Send {
        let _ = (from, to);
        async { Err(unavailable("block profile series")) }
    }

    /// How much of the newest window has a profile (`/api/stats`).
    fn block_profile_coverage(&self) -> BlockProfileCoverage {
        BlockProfileCoverage::default()
    }

    /// Large transfers in the pool and the newest blocks (`/api/transfers`; the server checks the
    /// parameters).
    fn transfers(
        &self,
        min_value: u64,
        scope: TransferScope,
        limit: u32,
    ) -> impl Future<Output = ExplorerResult<Transfers>> + Send {
        let _ = (min_value, scope, limit);
        async { Err(unavailable("large transfers")) }
    }

    /// Every complete UTC day with blocks, oldest first (`/api/network/days`).
    fn network_days(&self) -> impl Future<Output = ExplorerResult<Arc<Vec<NetworkDay>>>> + Send {
        async { Err(unavailable("network days")) }
    }

    /// Mining pool shares over the newest `blocks` blocks with statistics (`/api/pools`);
    /// `blocks` is 1..=4032 (the server validates it).
    fn pools(&self, blocks: u32) -> impl Future<Output = ExplorerResult<PoolsWindow>> + Send {
        let _ = blocks;
        async { Err(unavailable("pool shares")) }
    }

    /// One pool by slug with its newest `limit` blocks (`/api/pool/:slug`); `NotFound` when no
    /// pool in the table has that slug and it is not "unknown".
    fn pool(
        &self,
        slug: String,
        limit: u32,
    ) -> impl Future<Output = ExplorerResult<PoolDetail>> + Send {
        let _ = (slug, limit);
        async { Err(unavailable("pool detail")) }
    }

    /// The recorded mempool history (`/api/mempool/history`).
    fn mempool_history(
        &self,
        range: HistoryRange,
    ) -> impl Future<Output = ExplorerResult<Arc<MempoolHistory>>> + Send {
        let _ = range;
        async { Err(unavailable("mempool history")) }
    }

    /// An address's confirmed balance after one block (`/api/address/:addr/balance`,
    /// `/api/balances`). `BadRequest` for a height above the tip or a time before the genesis
    /// block. Immutable once the block is 6 deep and the address history is complete.
    fn address_balance(
        &self,
        address: &str,
        at: BalancePoint,
    ) -> impl Future<Output = ExplorerResult<BalanceAt>> + Send {
        let _ = (address, at);
        async { Err(unavailable("point-in-time balances")) }
    }

    /// The wallet of an extended public key (`POST /api/wallet`), with every transaction.
    /// What is not read in time is missing (`complete` false) and is read on.
    fn wallet(&self, query: WalletQuery) -> impl Future<Output = ExplorerResult<Wallet>> + Send {
        let _ = query;
        async { Err(unavailable("wallet views")) }
    }

    /// The block's 80 byte header (`/api/block/:id/header`), from memory.
    fn block_header(&self, id: BlockId) -> impl Future<Output = ExplorerResult<BlockBytes>> + Send {
        let _ = id;
        async { Err(unavailable("block headers")) }
    }

    /// The serialized block (`/api/block/:id/raw`).
    fn block_raw(&self, id: BlockId) -> impl Future<Output = ExplorerResult<BlockBytes>> + Send {
        let _ = id;
        async { Err(unavailable("raw blocks")) }
    }

    /// Every txid of the block in block order (`/api/tx/:txid/proof`).
    fn block_txids(&self, id: BlockId) -> impl Future<Output = ExplorerResult<Vec<Txid>>> + Send {
        let _ = id;
        async { Err(unavailable("block txids")) }
    }

    /// [`Self::block_tx_pack`] with `TxPack::spends` filled: which of the block's transactions
    /// spend outputs of which.
    fn block_tx_pack_linked(
        &self,
        id: BlockId,
    ) -> impl Future<Output = ExplorerResult<Arc<TxPack>>> + Send {
        let _ = id;
        async { Err(unavailable("in-block spends")) }
    }

    /// [`Self::address_balance`], waiting at most `wait` for the address history; what is not
    /// read by then is missing from the answer (`scan.complete` false) and is read on.
    fn address_balance_within(
        &self,
        address: &str,
        at: BalancePoint,
        wait: std::time::Duration,
    ) -> impl Future<Output = ExplorerResult<BalanceAt>> + Send {
        let _ = wait;
        self.address_balance(address, at)
    }

    /// Who an address received from and paid to in its newest `txs` transactions, listing the
    /// `top` largest counterparties (`/api/address/:addr/flows`; the server bounds both).
    /// Progressive: an incomplete answer is followed by a fuller one while callers keep asking.
    fn address_flows(
        &self,
        address: &str,
        txs: u32,
        top: u32,
    ) -> impl Future<Output = ExplorerResult<AddressFlows>> + Send {
        let _ = (address, txs, top);
        async { Err(unavailable("address flows")) }
    }

    /// Resolve a free-form query to a block, tx or address.
    fn search(&self, query: &str) -> impl Future<Output = ExplorerResult<SearchResult>> + Send;

    /// The versions of the payment `txid` belongs to (`/api/tx/:txid/replacements`).
    fn tx_replacements(
        &self,
        txid: Txid,
    ) -> impl Future<Output = ExplorerResult<TxReplacements>> + Send {
        let _ = txid;
        async { Err(unavailable("replacement history")) }
    }

    /// The newest `limit` replacements (`/api/mempool/replacements`; the server bounds it).
    fn replacements(
        &self,
        limit: u32,
    ) -> impl Future<Output = ExplorerResult<ReplacementList>> + Send {
        let _ = limit;
        async { Err(unavailable("replacements")) }
    }

    /// Subscribe to chain events.
    fn subscribe(&self) -> broadcast::Receiver<ChainEvent>;

    /// Upstream health.
    fn health(&self) -> impl Future<Output = Health> + Send;

    /// Bring every view derived from the tip up to date, so that the requests after a new block
    /// only read. Returns at once where nothing is precomputed.
    fn prepare_block_views(&self) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }

    /// What the engine holds in memory (`/api/stats`). May read RocksDB properties.
    fn memory_stats(&self) -> impl Future<Output = EngineMemory> + Send {
        std::future::ready(EngineMemory::default())
    }

    /// The node's pool against ours (`/api/stats`); `None` before the first reconcile pass.
    fn mempool_coverage(&self) -> Option<MempoolCoverage> {
        None
    }

    /// Where block resolves get the spent outputs from (`/api/stats`).
    fn resolve_source(&self) -> ResolveSource {
        ResolveSource::default()
    }

    /// Progress of the background work on stored statistics (`/api/stats`).
    fn backfill_stats(&self) -> BackfillStats {
        BackfillStats::default()
    }

    /// Statistics held for the newest blocks (`/api/stats`), counted without reading the store.
    fn block_stats_coverage(&self) -> BlockStatsCoverage {
        BlockStatsCoverage::default()
    }

    /// Duration summaries of the engine's internal phases, by phase name (`/api/stats`).
    fn phase_stats(&self) -> Vec<(&'static str, PhaseStats)> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_parse_as_height() {
        assert_eq!(
            "977375".parse::<BlockId>().expect("height"),
            BlockId::Height(977_375)
        );
    }

    #[test]
    fn hex_parses_as_hash() {
        let id: BlockId = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f"
            .parse()
            .expect("hash");
        assert!(matches!(id, BlockId::Hash(_)));
    }

    #[test]
    fn garbage_is_bad_request() {
        let err = "nope".parse::<BlockId>().expect_err("invalid");
        assert_eq!(err.code(), ErrorCode::BadRequest);
    }

    #[test]
    fn height_overflow_is_bad_request() {
        assert!("99999999999".parse::<BlockId>().is_err());
    }
}
