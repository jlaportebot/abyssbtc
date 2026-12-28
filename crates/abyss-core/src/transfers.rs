//! Large transfers (`GET /api/transfers`).

use crate::hash::{BlockHash, Txid};
use serde::{Deserialize, Serialize};

/// Smallest `min_value` accepted, sats (1 BTC).
pub const MIN_TRANSFER_VALUE: u64 = 100_000_000;
/// `min_value` when the request names none, sats (100 BTC).
pub const DEFAULT_TRANSFER_VALUE: u64 = 10_000_000_000;
/// `limit` when the request names none.
pub const DEFAULT_TRANSFER_LIMIT: u32 = 50;
/// Largest `limit`; also how many pool transactions, the largest by output value, are kept.
pub const MAX_TRANSFER_LIMIT: u32 = 200;
/// Newest blocks whose largest transactions are searched.
pub const TRANSFER_BLOCKS: u32 = 144;

/// Where to look for transfers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferScope {
    /// The pool and the newest blocks.
    #[default]
    All,
    /// Unconfirmed transactions only.
    Mempool,
    /// The newest [`TRANSFER_BLOCKS`] blocks only.
    Blocks,
}

/// One large transfer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transfer {
    /// Transaction id.
    pub txid: Txid,
    /// Sum of its outputs, sats.
    pub value_out: u64,
    /// Outputs paying a script it also spends from; unknown while unconfirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_self: Option<u64>,
    /// `value_out - to_self`; `value_out` while unconfirmed. The filter is on this.
    pub moved: u64,
    /// Fee, sats.
    pub fee: u64,
    /// sat/vB.
    pub fee_rate: f64,
    /// Virtual size.
    pub vsize: u32,
    /// Input count, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_in: Option<u32>,
    /// Output count, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_out: Option<u32>,
    /// Block time, or when the node first saw it.
    pub time: u32,
    /// Block height; omitted while unconfirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Block hash; omitted while unconfirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_hash: Option<BlockHash>,
}

/// `GET /api/transfers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transfers {
    /// The filter in force, sats.
    pub min_value: u64,
    /// The scope in force.
    pub scope: TransferScope,
    /// Lowest height searched.
    pub blocks_from: u32,
    /// Highest height searched.
    pub blocks_to: u32,
    /// Blocks of that range that have a profile.
    pub blocks_known: u32,
    /// Unconfirmed first (newest first), then by block (highest first, largest `moved` first).
    pub transfers: Vec<Transfer>,
}
