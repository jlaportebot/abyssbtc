//! Minimal typed views of Bitcoin Core RPC results (only fields Abyss uses).

use super::serde_helpers::{hex_vec_opt, sats, sats_opt, script_pubkey, Script};
use abyss_core::api::BlockStats;
use abyss_core::{BlockHash, Txid};
use bitcoin::{TxMerkleNode, Wtxid};
use rustc_hash::FxHashMap;
use serde::Deserialize;

/// `getblockchaininfo`.
#[derive(Debug, Clone, Deserialize)]
pub struct ChainInfo {
    /// Network name (`main`).
    pub chain: String,
    /// Validated block count.
    pub blocks: u32,
    /// Known header count.
    pub headers: u32,
    /// Hash of the best validated block.
    #[serde(rename = "bestblockhash")]
    pub best_block_hash: BlockHash,
    /// Current difficulty.
    pub difficulty: f64,
    /// Sync progress estimate in `0..=1`.
    #[serde(rename = "verificationprogress")]
    pub verification_progress: f64,
    /// True while the node is in initial block download.
    #[serde(rename = "initialblockdownload")]
    pub initial_block_download: bool,
    /// True for pruned nodes.
    pub pruned: bool,
}

/// `getblockheader <hash> true`.
#[derive(Debug, Clone, Deserialize)]
pub struct HeaderInfo {
    /// Block hash.
    pub hash: BlockHash,
    /// Confirmations, `-1` when not on the best chain.
    pub confirmations: i64,
    /// Height.
    pub height: u32,
    /// Block version.
    pub version: i32,
    /// Merkle root.
    #[serde(rename = "merkleroot")]
    pub merkle_root: TxMerkleNode,
    /// Block timestamp.
    pub time: u32,
    /// Median time of the previous 11 blocks.
    #[serde(rename = "mediantime")]
    pub median_time: u32,
    /// Nonce.
    pub nonce: u32,
    /// Compact target as hex.
    pub bits: String,
    /// Difficulty.
    pub difficulty: f64,
    /// Transaction count.
    #[serde(rename = "nTx")]
    pub tx_count: u32,
    /// Parent block (absent for genesis).
    #[serde(default, rename = "previousblockhash")]
    pub previous_block_hash: Option<BlockHash>,
    /// Child block on the best chain, if any.
    #[serde(default, rename = "nextblockhash")]
    pub next_block_hash: Option<BlockHash>,
}

/// One transaction input as shown by verbosity 2/3.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcVin {
    /// Spent txid (absent for coinbase).
    #[serde(default)]
    pub txid: Option<Txid>,
    /// Spent output index (absent for coinbase).
    #[serde(default)]
    pub vout: Option<u32>,
    /// Sequence number.
    pub sequence: u32,
    /// Coinbase scriptSig bytes (coinbase inputs only).
    #[serde(default, deserialize_with = "hex_vec_opt")]
    pub coinbase: Option<Vec<u8>>,
    /// The spent output (present when Core could load undo data).
    #[serde(default)]
    pub prevout: Option<RpcPrevout>,
}

/// The output spent by an input.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcPrevout {
    /// Value in sats.
    #[serde(deserialize_with = "sats")]
    pub value: u64,
    /// scriptPubKey bytes.
    #[serde(rename = "scriptPubKey", deserialize_with = "script_pubkey")]
    pub script_pubkey: Script,
    /// Height of the creating block.
    #[serde(default)]
    pub height: Option<u32>,
    /// True when the prevout is a coinbase output.
    #[serde(default)]
    pub generated: bool,
}

/// One transaction output.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcVout {
    /// Value in sats.
    #[serde(deserialize_with = "sats")]
    pub value: u64,
    /// Output index.
    pub n: u32,
    /// scriptPubKey bytes.
    #[serde(rename = "scriptPubKey", deserialize_with = "script_pubkey")]
    pub script_pubkey: Script,
}

/// The parts of a `getrawtransaction` verbosity 2 reply that give the transaction itself and
/// its prevouts. Kept apart from [`RpcTx`], which also parses every entry of a `getblock` v3.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcSpendingTx {
    /// The serialized transaction.
    #[serde(default, deserialize_with = "hex_vec_opt")]
    pub hex: Option<Vec<u8>>,
    /// Inputs, each with its prevout when Core can resolve it.
    pub vin: Vec<RpcVin>,
}

/// A decoded transaction (`getrawtransaction` verbosity 2, or a `getblock` v3 entry).
#[derive(Debug, Clone, Deserialize)]
pub struct RpcTx {
    /// Transaction id.
    pub txid: Txid,
    /// Witness transaction id (`hash` in the JSON).
    #[serde(rename = "hash")]
    pub wtxid: Wtxid,
    /// Version.
    pub version: i32,
    /// Serialized size with witness.
    pub size: u32,
    /// Virtual size.
    pub vsize: u32,
    /// Weight units.
    pub weight: u32,
    /// Lock time.
    pub locktime: u32,
    /// Fee in sats (absent for coinbase or when prevouts are unavailable).
    #[serde(default, deserialize_with = "sats_opt")]
    pub fee: Option<u64>,
    /// Inputs.
    pub vin: Vec<RpcVin>,
    /// Outputs.
    pub vout: Vec<RpcVout>,
    /// Containing block, when confirmed.
    #[serde(default)]
    pub blockhash: Option<BlockHash>,
    /// Containing block time, when confirmed.
    #[serde(default)]
    pub blocktime: Option<u32>,
    /// Confirmations, when confirmed.
    #[serde(default)]
    pub confirmations: Option<u32>,
}

/// `getblock <hash> 3`.
#[derive(Debug, Clone, Deserialize)]
pub struct BlockV3 {
    /// Block hash.
    pub hash: BlockHash,
    /// Height.
    pub height: u32,
    /// Block timestamp.
    pub time: u32,
    /// Transaction count.
    #[serde(rename = "nTx")]
    pub tx_count: u32,
    /// All transactions with prevouts and fees.
    pub tx: Vec<RpcTx>,
}

/// The fee floors of `getmempoolinfo`, BTC per 1000 vB.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct MempoolLimits {
    /// The relay floor (`minrelaytxfee`).
    #[serde(rename = "minrelaytxfee")]
    pub min_relay_tx_fee: f64,
    /// What a transaction must pay to enter the pool now: it rises while the pool is full.
    #[serde(rename = "mempoolminfee")]
    pub mempool_min_fee: f64,
}

/// `getmempoolentry` / `getrawmempool true` fee breakdown.
#[derive(Debug, Clone, Deserialize)]
pub struct MempoolFees {
    /// Base fee in sats.
    #[serde(deserialize_with = "sats")]
    pub base: u64,
    /// Fee including all in-mempool ancestors, sats.
    #[serde(deserialize_with = "sats")]
    pub ancestor: u64,
    /// Fee including all in-mempool descendants, sats.
    #[serde(deserialize_with = "sats")]
    pub descendant: u64,
}

/// A mempool entry.
#[derive(Debug, Clone, Deserialize)]
pub struct MempoolEntry {
    /// Virtual size.
    pub vsize: u32,
    /// Weight units.
    pub weight: u32,
    /// Fees.
    pub fees: MempoolFees,
    /// Unix time the node first saw the tx.
    pub time: u64,
    /// Chain height when the tx entered the mempool.
    pub height: u32,
    /// Descendant count (including itself).
    #[serde(rename = "descendantcount")]
    pub descendant_count: u32,
    /// Descendant vsize (including itself).
    #[serde(rename = "descendantsize")]
    pub descendant_size: u32,
    /// Ancestor count (including itself).
    #[serde(rename = "ancestorcount")]
    pub ancestor_count: u32,
    /// Ancestor vsize (including itself).
    #[serde(rename = "ancestorsize")]
    pub ancestor_size: u32,
    /// In-mempool parents.
    #[serde(default)]
    pub depends: Vec<Txid>,
    /// In-mempool children.
    #[serde(default, rename = "spentby")]
    pub spent_by: Vec<Txid>,
    /// BIP125 signalling; absent on Core versions that dropped the field.
    #[serde(default, rename = "bip125-replaceable")]
    pub bip125_replaceable: Option<bool>,
}

/// `getrawmempool true`.
pub type MempoolMap = FxHashMap<Txid, MempoolEntry>;

/// `gettxout`: an unspent output.
#[derive(Debug, Clone, Deserialize)]
pub struct TxOut {
    /// Tip the answer is relative to.
    #[serde(rename = "bestblock")]
    pub best_block: BlockHash,
    /// Confirmations (0 for mempool outputs).
    pub confirmations: u32,
    /// Value in sats.
    #[serde(deserialize_with = "sats")]
    pub value: u64,
    /// scriptPubKey bytes.
    #[serde(rename = "scriptPubKey", deserialize_with = "script_pubkey")]
    pub script_pubkey: Script,
    /// True for coinbase outputs.
    pub coinbase: bool,
}

/// Raw `getblockstats` result in Core's field names.
#[derive(Debug, Deserialize)]
pub(crate) struct RawBlockStats {
    #[serde(rename = "totalfee")]
    pub total_fee: u64,
    pub subsidy: u64,
    #[serde(rename = "avgfeerate")]
    pub avg_fee_rate: f64,
    pub feerate_percentiles: [f64; 5],
    #[serde(rename = "minfeerate")]
    pub min_fee_rate: f64,
    #[serde(rename = "maxfeerate")]
    pub max_fee_rate: f64,
    pub total_out: u64,
    pub ins: u32,
    pub outs: u32,
}

impl From<RawBlockStats> for BlockStats {
    fn from(raw: RawBlockStats) -> Self {
        Self {
            fees: raw.total_fee,
            subsidy: raw.subsidy,
            fee_rate_avg: raw.avg_fee_rate,
            fee_rate_percentiles: raw.feerate_percentiles,
            fee_rate_min: raw.min_fee_rate,
            fee_rate_max: raw.max_fee_rate,
            total_out: raw.total_out,
            inputs: raw.ins,
            outputs: raw.outs,
            exact: false,
        }
    }
}
