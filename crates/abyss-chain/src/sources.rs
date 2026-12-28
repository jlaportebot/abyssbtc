//! Upstream abstractions. Real implementations live in `real`; tests use fakes.
//!
//! Traits return boxed futures so they can be used as `Arc<dyn …>`.

use crate::error::SourceError;
use abyss_core::api::BlockStats;
use abyss_core::api::DbMemory;
use abyss_core::{BlockHash, Height, OutPoint, ScriptHash, Txid};
use abyss_store::Prevout;
use bitcoin::block::Header;
use bytes::Bytes;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// A boxed, sendable future borrowing its source.
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Result alias of every source call.
pub type SourceResult<T> = Result<T, SourceError>;

/// Raw serialized blocks.
pub trait BlockSource: Send + Sync {
    /// Fetch one block (P2P first, RPC `getblock 0` as the fallback).
    fn fetch_block<'a>(&'a self, hash: &'a BlockHash) -> BoxFut<'a, SourceResult<Bytes>>;
}

/// Prevouts and fee of a transaction as reported by Core.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TxFacts {
    /// One prevout per input; `None` for coinbase or when Core cannot resolve them.
    pub prevouts: Option<Vec<Prevout>>,
    /// The serialized transaction, from the same reply.
    pub raw: Option<Vec<u8>>,
}

/// Single transactions.
pub trait TxSource: Send + Sync {
    /// Prevouts of `txid`; `block` is required for confirmed transactions (no txindex).
    fn tx_facts<'a>(
        &'a self,
        txid: &'a Txid,
        block: Option<&'a BlockHash>,
    ) -> BoxFut<'a, SourceResult<TxFacts>>;

    /// Raw serialized bytes of `txid` (P2P for mempool transactions, RPC otherwise).
    fn tx_raw<'a>(
        &'a self,
        txid: &'a Txid,
        block: Option<&'a BlockHash>,
    ) -> BoxFut<'a, SourceResult<Vec<u8>>>;

    /// A confirmed unspent output (`gettxout txid vout false`): still returned when a mempool
    /// transaction spends it; `None` when it is spent in a block or unknown.
    fn confirmed_prevout<'a>(
        &'a self,
        txid: &'a Txid,
        vout: u32,
    ) -> BoxFut<'a, SourceResult<Option<Prevout>>>;
}

/// Facts about one transaction of a resolved block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTx {
    /// Transaction id.
    pub txid: Txid,
    /// Fee in sats (never for coinbase).
    pub fee: Option<u64>,
    /// Prevouts (never for coinbase).
    pub prevouts: Option<Vec<Prevout>>,
    /// Height of the block that created each prevout, parallel to `prevouts`. Empty for the
    /// coinbase and when Core gave no height for some prevout. Not stored: used while building.
    pub prevout_heights: Vec<u32>,
}

/// Per-block statistics and bulk resolution.
pub trait StatsSource: Send + Sync {
    /// The node's binary REST interface: what each transaction of the block spent, in block and
    /// input order, the coinbase's list empty. `None` when there is no REST to ask, as here.
    fn block_spent<'a>(
        &'a self,
        _hash: &'a BlockHash,
    ) -> BoxFut<'a, SourceResult<Option<Vec<Vec<Prevout>>>>> {
        Box::pin(async { Ok(None) })
    }

    /// `getblockstats`.
    fn block_stats<'a>(&'a self, hash: &'a BlockHash) -> BoxFut<'a, SourceResult<BlockStats>>;

    /// `getblock v3`: fees and prevouts of every transaction, in block order.
    fn block_resolved<'a>(
        &'a self,
        hash: &'a BlockHash,
    ) -> BoxFut<'a, SourceResult<Vec<ResolvedTx>>>;
}

/// Mempool-level facts from Core.
pub trait MempoolSource: Send + Sync {
    /// `getrawmempool true` reduced to what the model needs; raw bytes are fetched separately.
    fn mempool_snapshot(&self) -> BoxFut<'_, SourceResult<Vec<MempoolBootEntry>>>;

    /// `getmempoolentry`: fee, sizes and first-seen time of one pool transaction.
    fn mempool_entry<'a>(&'a self, txid: &'a Txid) -> BoxFut<'a, SourceResult<MempoolBootEntry>>;

    /// The lowest fee rate the node accepts now, sat per 1000 vB (`getmempoolinfo`).
    fn fee_floor(&self) -> BoxFut<'_, SourceResult<u64>>;

    /// `getrawmempool false`.
    fn mempool_txids(&self) -> BoxFut<'_, SourceResult<Vec<Txid>>>;

    /// Raw transactions for relay announcements (by txid or wtxid), in whatever order the
    /// peer serves them; items the peer no longer has are skipped.
    fn fetch_announced<'a>(
        &'a self,
        items: &'a [abyss_net::TxInvItem],
    ) -> BoxFut<'a, Vec<(Txid, Vec<u8>)>>;
}

/// One entry of `getrawmempool true` (or one `getmempoolentry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MempoolBootEntry {
    /// Transaction id.
    pub txid: Txid,
    /// Fee in sats.
    pub fee: u64,
    /// Virtual size.
    pub vsize: u32,
    /// Weight units.
    pub weight: u32,
    /// First-seen unix time.
    pub time: u32,
}

/// Candidate heights from the electrs index (every height is a candidate to verify).
pub trait IndexSource: Send + Sync {
    /// True once the index is open.
    fn is_ready(&self) -> bool;

    /// The memory the index's RocksDB holds, when it is open. Blocking.
    fn memory(&self) -> Option<DbMemory> {
        None
    }

    /// Wait until the index is open.
    ///
    /// # Errors
    /// [`SourceError::Timeout`] after `timeout`, [`SourceError::Unavailable`] when opening failed.
    fn wait_ready(&self, timeout: Duration) -> BoxFut<'_, SourceResult<()>>;

    /// Pick up rows electrs wrote since the last call; returns electrs' tip hash.
    fn catch_up(&self) -> BoxFut<'_, SourceResult<Option<BlockHash>>>;

    /// electrs' best block hash without catching up.
    fn tip_hash(&self) -> BoxFut<'_, SourceResult<Option<BlockHash>>>;

    /// Heights of transactions whose txid prefix matches.
    fn txid_heights<'a>(&'a self, txid: &'a Txid) -> BoxFut<'a, SourceResult<Vec<Height>>>;

    /// Heights of outputs paying `script`'s prefix, ascending.
    fn funding_heights<'a>(
        &'a self,
        script: &'a ScriptHash,
    ) -> BoxFut<'a, SourceResult<Vec<Height>>>;

    /// [`Self::funding_heights`] of each script (same order), read in key order in one go.
    fn funding_heights_many<'a>(
        &'a self,
        scripts: &'a [ScriptHash],
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>>;

    /// Whether the index has any funding row for each script (same order), looked up in key
    /// order by a few readers. Reads one row each, however long the history.
    fn has_funding_many<'a>(
        &'a self,
        scripts: &'a [ScriptHash],
    ) -> BoxFut<'a, SourceResult<Vec<bool>>>;

    /// Spend-height candidates for each outpoint (same order).
    fn spending_heights<'a>(
        &'a self,
        outpoints: &'a [OutPoint],
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>>;

    /// Spend-height candidates for outputs `0..n` of `txid` (element `i` is vout `i`).
    fn spending_heights_for_tx<'a>(
        &'a self,
        txid: &'a Txid,
        n_outputs: u32,
    ) -> BoxFut<'a, SourceResult<Vec<Vec<Height>>>>;

    /// All headers of the best chain, genesis first (slow: used once on an empty store).
    fn load_headers(&self) -> BoxFut<'_, SourceResult<Vec<Header>>>;
}

/// Header-level chain information from Core.
pub trait ChainSource: Send + Sync {
    /// `getbestblockhash`.
    fn best_block_hash(&self) -> BoxFut<'_, SourceResult<BlockHash>>;

    /// Headers following the first locator hash Core knows, up to 2000.
    fn headers_after<'a>(
        &'a self,
        locator: &'a [BlockHash],
    ) -> BoxFut<'a, SourceResult<Vec<Header>>>;

    /// `getblockcount` round trip: `(height, latency)`.
    fn ping(&self) -> BoxFut<'_, SourceResult<(u32, Duration)>>;
}
