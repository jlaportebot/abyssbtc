//! HTTP API wire types: the Rust form of `docs/API.md`.
//!
//! These are plain DTOs. Amounts are integer satoshis, fee rates sat/vB,
//! times unix seconds, hashes display-order hex (via `bitcoin` serde).
//! Optional fields are omitted from JSON when `None`.
//!
//! Objects that can be cached forever (blocks, confirmed txs) deliberately
//! carry no `confirmations` field: clients derive it from `/api/tip` so the
//! bytes of an immutable response never change.

use crate::hash::{BlockHash, TxMerkleNode, Txid, Wtxid};
use crate::script::ScriptType;
use crate::unconfirmed::MempoolPlace;
use crate::wallet::key::{Chain, WalletScript};
use crate::wallet::query::ScriptFrom;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `GET /api/tip`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tip {
    pub height: u32,
    pub hash: BlockHash,
    pub time: u32,
    pub median_time: u32,
    pub difficulty: f64,
}

/// One block. `GET /api/block/:id`, `GET /api/blocks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockSummary {
    pub height: u32,
    pub hash: BlockHash,
    /// Omitted for genesis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_hash: Option<BlockHash>,
    /// Omitted at the tip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_hash: Option<BlockHash>,
    pub time: u32,
    pub median_time: u32,
    pub version: i32,
    /// Compact target as 8 hex chars, e.g. `"17023a04"`.
    pub bits: String,
    pub nonce: u32,
    pub difficulty: f64,
    pub merkle_root: TxMerkleNode,
    pub tx_count: u32,
    pub size: u32,
    pub weight: u32,
    /// Block statistics; omitted until resolved (e.g. not yet fetched from `getblockstats`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<BlockStats>,
    /// Mining pool identified from the coinbase payout address or scriptSig tag (pool table, see
    /// docs/API.md "Mining pools"); omitted if unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
}

/// Fee and value statistics of a block (from `getblockstats` or a resolved block).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockStats {
    /// Total fees, sats.
    pub fees: u64,
    pub subsidy: u64,
    pub fee_rate_avg: f64,
    /// p10 p25 p50 p75 p90 fee rates, sat/vB.
    pub fee_rate_percentiles: [f64; 5],
    pub fee_rate_min: f64,
    pub fee_rate_max: f64,
    pub total_out: u64,
    pub inputs: u32,
    pub outputs: u32,
    /// True when Abyss computed every field from the block's resolved transactions (fee rates
    /// to 2 decimals). False, and omitted from JSON, for Core's `getblockstats`, whose
    /// percentile, min and max fee rates are truncated to whole sat/vB.
    #[serde(default, skip_serializing_if = "is_false")]
    pub exact: bool,
}

/// `skip_serializing_if` helper: omit a `false` flag.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(flag: &bool) -> bool {
    !*flag
}

/// Confirmation status of a transaction.
///
/// Confirmed: `confirmed=true` plus `height`, `block_hash`, `block_time`.
/// Mempool: `confirmed=false` plus `first_seen`, `replaceable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxStatus {
    pub confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_hash: Option<BlockHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_time: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaceable: Option<bool>,
}

impl TxStatus {
    /// Status of a transaction confirmed in `block_hash` at `height`.
    #[must_use]
    pub fn confirmed(height: u32, block_hash: BlockHash, block_time: u32) -> Self {
        Self {
            confirmed: true,
            height: Some(height),
            block_hash: Some(block_hash),
            block_time: Some(block_time),
            first_seen: None,
            replaceable: None,
        }
    }

    /// Status of an unconfirmed (mempool) transaction.
    #[must_use]
    pub fn mempool(first_seen: u32, replaceable: bool) -> Self {
        Self {
            confirmed: false,
            height: None,
            block_hash: None,
            block_time: None,
            first_seen: Some(first_seen),
            replaceable: Some(replaceable),
        }
    }
}

/// One RocksDB's memory, bytes (`/api/stats` -> `memory.databases`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbMemory {
    /// `rocksdb.estimate-table-readers-mem`: index and filter blocks outside the block cache.
    pub table_readers_bytes: u64,
    /// Bytes held by its block cache.
    pub block_cache_bytes: u64,
    /// `rocksdb.cur-size-all-mem-tables`.
    pub memtable_bytes: u64,
}

/// What the engine holds in memory (`/api/stats` -> `memory`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineMemory {
    /// RocksDB instances by name.
    pub databases: Vec<(&'static str, DbMemory)>,
    /// Estimated bytes of the engine's own structures by name.
    pub components: Vec<(&'static str, u64)>,
}

/// Where block resolves get the spent outputs from (`/api/stats` -> `resolve_source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResolveSource {
    /// The node's REST interface beside the raw block.
    #[default]
    Rest,
    /// `getblock <hash> 3`: the node serves no REST, or failed to several times in a row.
    Rpc,
}

/// Background work on stored block statistics (`/api/stats` -> `backfill`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BackfillStats {
    /// Old records brought up to date from what was stored, since start-up.
    pub healed: u64,
    /// Blocks resolved for exact low fee rates, since start-up.
    pub refined: u64,
    /// Blocks of the window whose low fee rates are still not exact.
    pub left: u64,
}

/// How many of the newest [`STATS_COVERAGE_BLOCKS`] blocks have statistics (`/api/stats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockStatsCoverage {
    /// Oldest height of the window.
    pub from: u32,
    /// Newest height with statistics.
    pub to: u32,
    /// Blocks of the window with statistics.
    pub known: u32,
    /// Those of them whose statistics are exact.
    pub exact: u32,
}

/// Width of the window [`BlockStatsCoverage`] counts over.
pub const STATS_COVERAGE_BLOCKS: u32 = 4_032;

/// Duration summary of one engine phase since start-up (`/api/stats` -> `phases`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PhaseStats {
    /// Completed occurrences.
    pub count: u64,
    /// Median duration, µs.
    pub p50_us: u64,
    /// 90th percentile, µs.
    pub p90_us: u64,
    /// 99th percentile, µs.
    pub p99_us: u64,
    /// Longest, µs.
    pub max_us: u64,
    /// Sum of all durations, ms.
    pub total_ms: u64,
}

/// A transaction input with its resolved prevout.
///
/// For a coinbase input `is_coinbase=true`, `coinbase_hex` is set and
/// `txid`/`vout`/`value`/`address` are omitted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TxInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txid: Option<Txid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vout: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u64>,
    /// Omitted for non-standard scripts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub script_type: ScriptType,
    pub sequence: u32,
    pub is_coinbase: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coinbase_hex: Option<String>,
    /// Witness items count (0 for legacy inputs).
    pub witness_items: u32,
}

/// Spend state of an output as far as Abyss knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpentState {
    Unspent,
    Spent,
    Unknown,
}

/// Which input spends an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpentBy {
    pub txid: Txid,
    pub vin: u32,
}

/// A transaction output and its spend state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TxOutput {
    pub n: u32,
    pub value: u64,
    /// Omitted for non-standard scripts and OP_RETURN.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub script_type: ScriptType,
    /// scriptPubKey hex; only present when `address` is omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_hex: Option<String>,
    pub spent: SpentState,
    /// Height of the spending block, when spent and known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent_height: Option<u32>,
    /// The spending input, when resolved (see `/api/tx/:txid/outspends`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent_by: Option<SpentBy>,
}

/// `GET /api/tx/:txid`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TxDetail {
    pub txid: Txid,
    pub wtxid: Wtxid,
    pub version: i32,
    pub locktime: u32,
    pub size: u32,
    pub vsize: u32,
    pub weight: u32,
    /// Omitted for coinbase or when inputs are unresolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_rate: Option<f64>,
    pub value_in: u64,
    pub value_out: u64,
    pub coinbase: bool,
    /// Signals BIP125 opt-in RBF (any input sequence < 0xfffffffe).
    pub rbf: bool,
    pub status: TxStatus,
    pub inputs: Vec<TxInput>,
    pub outputs: Vec<TxOutput>,
    /// Both heights, for the two coinbase ids that were mined twice before BIP30. The rest of
    /// the answer, and its proof, is about one of the two blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mined_twice_at: Option<[u32; 2]>,
    /// Package and projected place, for a transaction the mempool holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mempool: Option<Box<MempoolPlace>>,
}

/// One row of a block's tx list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TxSummary {
    pub txid: Txid,
    /// Omitted for coinbase or while the block's prevouts are unresolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<u64>,
    pub vsize: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_rate: Option<f64>,
    pub value_out: u64,
    pub n_in: u32,
    pub n_out: u32,
    pub coinbase: bool,
}

/// `GET /api/block/:id/txs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockTxs {
    pub total: u32,
    pub page: u32,
    pub per_page: u32,
    pub txs: Vec<TxSummary>,
}

/// One element of `GET /api/tx/:txid/outspends`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outspend {
    pub spent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txid: Option<Txid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vin: Option<u32>,
    /// The output can never be spent (`OP_RETURN`, the genesis coinbase); omitted otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unspendable: bool,
}

/// Funded/spent counters of an address, confirmed or mempool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressStats {
    pub tx_count: u32,
    pub funded_count: u32,
    pub funded_sum: u64,
    pub spent_count: u32,
    pub spent_sum: u64,
    /// Mempool balance may be negative (spends of confirmed coins).
    pub balance: i64,
    /// Only in `mempool`: false when the sums, counts other than `tx_count` and the history rows
    /// leave transactions out (more than are resolved per request, or one could not be fetched).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complete: Option<bool>,
}

/// How complete an address view is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanState {
    pub complete: bool,
    pub scanned_heights: u32,
    pub total_heights: u32,
    pub as_of_height: u32,
}

/// `GET /api/address/:addr`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddressInfo {
    pub address: String,
    pub script_type: ScriptType,
    /// Electrum-convention (reversed) scripthash hex.
    pub scripthash: String,
    pub confirmed: AddressStats,
    pub mempool: AddressStats,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_height: Option<u32>,
    pub scan: ScanState,
    /// Labels of this address from the loaded label sets, in [`sort_labels`] order; omitted when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<Label>,
}

/// One address history row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressTx {
    pub txid: Txid,
    /// Omitted for mempool rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<u32>,
    /// Net effect on the address, sats (negative = sent).
    pub delta: i64,
}

/// `GET /api/address/:addr/txs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressTxs {
    pub txs: Vec<AddressTx>,
    /// Pass as `before` to get the next (older) page; omitted at the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<u32>,
    pub scan: ScanState,
}

/// One unspent output of an address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Utxo {
    pub txid: Txid,
    pub vout: u32,
    pub value: u64,
    /// Omitted for mempool outputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// A projected next block from the mempool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectedBlock {
    pub vsize: u64,
    pub n_tx: u32,
    pub total_fees: u64,
    pub median_fee_rate: f64,
    /// `[min, max]` fee rate, sat/vB.
    pub fee_range: [f64; 2],
}

/// `GET /api/mempool`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MempoolInfo {
    pub count: u32,
    pub vsize: u64,
    pub total_fee: u64,
    /// Lowest fee rate of a single transaction held, sat/vB; 0 for an empty pool.
    pub min_fee_rate: f64,
    /// The node's fee floor, sat/vB: the larger of `minrelaytxfee` and `mempoolminfee`.
    pub purge_fee_rate: f64,
    /// `[fee_rate, vsize]` buckets, descending by fee rate.
    pub fee_histogram: Vec<[f64; 2]>,
    pub projected_blocks: Vec<ProjectedBlock>,
    pub updated_at: u32,
}

/// Mempool counters pushed on the SSE `mempool` event.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MempoolStats {
    pub count: u32,
    pub vsize: u64,
    pub total_fee: u64,
    pub min_fee_rate: f64,
}

/// One row of `GET /api/mempool/recent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MempoolTx {
    pub txid: Txid,
    pub fee: u64,
    pub vsize: u32,
    pub fee_rate: f64,
    pub value_out: u64,
    pub time: u32,
}

/// `GET /api/fees`, sat/vB.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Fees {
    pub fastest: f64,
    pub half_hour: f64,
    pub hour: f64,
    pub economy: f64,
    pub minimum: f64,
}

/// Transactions as parallel arrays, served as the binary `ABTX` payload (`docs/API.md`).
///
/// `txids`, `vsizes` and `fee_rates` have the same length.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxPack {
    pub txids: Vec<Txid>,
    /// Virtual size of each transaction.
    pub vsizes: Vec<u32>,
    /// Fee rate of each transaction, sat/vB.
    pub fee_rates: Vec<f32>,
    /// Whether `fee_rates` are ancestor-package (effective) rates rather than each
    /// transaction's own rate.
    pub effective_rates: bool,
    /// Sum of each transaction's output values, sats; same length as `txids`.
    pub values: Vec<u64>,
    /// `(parent, child)` positions of transactions in this list of which the second spends an
    /// output of the first, ascending. Projected blocks always carry them; a mined block only
    /// from `Explorer::block_tx_pack_linked`.
    pub spends: Vec<(u32, u32)>,
}

/// Values over the most recent day, week and month of blocks (144, 1 008 and 4 320 blocks).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RecentWindows {
    pub day: f64,
    pub week: f64,
    pub month: f64,
}

/// Progress of the current difficulty epoch (2 016 blocks).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpochProgress {
    /// `tip_height / 2016`.
    pub index: u32,
    /// First block of the epoch.
    pub start_height: u32,
    /// First block of the next epoch: the first block mined at the new difficulty.
    pub retarget_height: u32,
    /// `tip_height - start_height + 1`.
    pub blocks_mined: u32,
    /// `retarget_height - tip_height`.
    pub blocks_left: u32,
    /// Mean seconds between the epoch's blocks so far; omitted before its second block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_block_time: Option<f64>,
    /// Projected change at the retarget as a fraction (`0.05` = +5 %) if the current pace
    /// holds, clamped to `[-0.75, 3.0]`; omitted with `avg_block_time`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub difficulty_change: Option<f64>,
    /// Estimated unix time of the retarget block.
    pub retarget_eta: u32,
    /// Change at the previous retarget as a fraction; omitted in epoch 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_change: Option<f64>,
}

/// The next subsidy halving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HalvingInfo {
    /// Height of the next halving.
    pub height: u32,
    /// `height - tip_height`.
    pub blocks_left: u32,
    /// Estimated unix time of the halving block, at 600 s per block from the tip.
    pub eta: u32,
    /// Subsidy before the halving at `height` (that of the tip block), sats.
    pub subsidy: u64,
    /// Subsidy from the halving on, sats.
    pub next_subsidy: u64,
}

/// Scheduled issuance, sats.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplyInfo {
    /// Sum of the subsidies of blocks `0..=tip_height` (includes the unspendable genesis
    /// output; subsidy that miners left unclaimed is not subtracted).
    pub issued: u64,
    /// Sum of every subsidy the schedule will ever pay (2 099 999 997 690 000).
    pub max: u64,
}

/// `GET /api/network`: chain-wide facts computed from the header chain alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkInfo {
    /// Tip height these numbers describe.
    pub height: u32,
    /// Timestamp of the tip block.
    pub time: u32,
    /// Difficulty of the tip block.
    pub difficulty: f64,
    /// Estimated hashrate, H/s, per window (Core's `getnetworkhashps` method).
    pub hashrate: RecentWindows,
    /// Mean seconds between blocks per window.
    pub block_time: RecentWindows,
    pub epoch: EpochProgress,
    pub halving: HalvingInfo,
    pub supply: SupplyInfo,
}

/// One difficulty epoch. `GET /api/network/epochs` returns every epoch, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkEpoch {
    /// `start_height / 2016`.
    pub epoch: u32,
    pub start_height: u32,
    /// Last block of the epoch; the tip for the current epoch.
    pub end_height: u32,
    /// Timestamp of the block at `start_height`.
    pub start_time: u32,
    /// Timestamp of the block at `end_height`.
    pub end_time: u32,
    /// Difficulty of the block at `start_height`.
    pub difficulty: f64,
    /// `(end_time - start_time) / (end_height - start_height)`; omitted when that is not
    /// positive or the epoch has one block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_block_time: Option<f64>,
    /// `difficulty * 2^48 / 65535 / avg_block_time`, H/s; omitted with `avg_block_time`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hashrate: Option<f64>,
    /// `difficulty / previous epoch's difficulty - 1`; omitted for epoch 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<f64>,
}

/// One UTC day of blocks, bucketed by header timestamp. `GET /api/network/days` returns
/// every complete day that has blocks, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkDay {
    /// `floor(time / 86400)`.
    pub day: u32,
    /// Blocks whose header timestamp falls in this day.
    pub blocks: u32,
    /// Lowest height among those blocks.
    pub first_height: u32,
    /// Difficulty of the highest of those blocks.
    pub difficulty: f64,
    /// Sum of those blocks' work (`difficulty * 2^48 / 65535` each) / 86 400, H/s.
    pub hashrate: f64,
}

/// Shape of a transaction (`TxAnalysis::kind`), decided in this order: coinbase, coinjoin,
/// consolidation, self transfer, batch, payment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxKind {
    Coinbase,
    /// The trace's coinjoin rule: some output value of at least 10 000 sats occurs 3+ times and
    /// there are at least as many inputs.
    Coinjoin,
    /// 3+ inputs and exactly one payable (non-OP_RETURN) output.
    Consolidation,
    /// Every payable output pays an address that one of the inputs spends from.
    SelfTransfer,
    /// 5+ payable outputs.
    Batch,
    Payment,
}

/// Which rule picked the change output (the trace's change rules, first match wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeReason {
    /// The only payable output to one of the inputs' addresses.
    AddressReuse,
    /// The only output whose script type matches every input's.
    ScriptType,
    /// The only payable output that is not a multiple of 100 000 sats.
    RoundAmount,
}

/// The output Abyss believes returns change to the sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeGuess {
    pub vout: u32,
    pub reason: ChangeReason,
}

/// Facts about a coinjoin's equal outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoinjoinInfo {
    /// How many outputs share the most frequent qualifying value.
    pub equal_outputs: u32,
    /// That value, sats.
    pub denomination: u64,
}

/// A notable property of a transaction. Listed in this declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxSignal {
    /// A payable output pays an address one of the inputs spends from.
    AddressReuse,
    /// Some, but not all, payable outputs are multiples of 100 000 sats.
    RoundPayment,
    /// 2+ inputs, 2+ payable outputs, and a payable output smaller than every input.
    Uih1,
    /// 2+ inputs, 2+ payable outputs, and an input larger than every payable output.
    Uih2,
    /// The inputs use 2+ script types.
    MixedInputTypes,
    /// An input's sequence is below 0xfffffffe (BIP 125 opt-in).
    RbfSignaled,
    /// A height locktime at most 2 016 blocks below the reference height (the confirmation
    /// height, or the tip + 1 for a mempool transaction), as wallets set against fee sniping.
    AntiFeeSniping,
    /// A payable output below 546 sats.
    DustOutput,
    /// An OP_RETURN output.
    OpReturn,
    /// More than 100 inputs or outputs.
    ExchangeLike,
}

/// How `nLockTime` is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocktimeKind {
    /// `nLockTime` 0.
    None,
    /// Below 500 000 000: a block height.
    Height,
    /// 500 000 000 or more: a unix time.
    Time,
}

/// Count of inputs or outputs of one script type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeCount {
    #[serde(rename = "type")]
    pub script_type: ScriptType,
    pub count: u32,
}

/// `GET /api/tx/:txid/analysis`: heuristics computed from the transaction alone.
/// Heuristics that need input values or addresses are skipped while prevouts are unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxAnalysis {
    pub kind: TxKind,
    /// Omitted when no rule singles out one output (and always for coinbase and coinjoins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<ChangeGuess>,
    /// Present only when `kind` is `coinjoin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coinjoin: Option<CoinjoinInfo>,
    pub signals: Vec<TxSignal>,
    pub locktime_kind: LocktimeKind,
    /// `size - vsize`: virtual bytes saved by the witness discount.
    pub witness_discount_vbytes: u32,
    /// P2TR inputs spent with exactly one witness item (key path).
    pub taproot_keypath_inputs: u32,
    /// Input script types, most frequent first (ties in `ScriptType` order).
    pub input_types: Vec<TypeCount>,
    /// Output script types, most frequent first (ties in `ScriptType` order).
    pub output_types: Vec<TypeCount>,
}

/// `GET /api/block/:id/audit`: a mined block compared with the block Abyss projected for it.
///
/// Built when the block arrives, from the mempool's projected next block of the latest snapshot
/// (at most one snapshot period old). Only blocks that arrived while Abyss ran with a loaded
/// mempool have an audit; it never changes afterwards (a reorg removes it with the block).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockAudit {
    /// Height of the audited block.
    pub height: u32,
    /// Hash of the audited block.
    pub hash: BlockHash,
    /// Unix time (s) of the mempool snapshot the projection came from.
    pub projected_at: u32,
    /// Unix time (s) at which Abyss connected the block.
    pub audited_at: u32,
    /// Transactions in the projected block.
    pub projected_txs: u32,
    /// Virtual size of the projected block, vB.
    pub projected_vsize: u64,
    /// Fees the projected block would have paid, sat: the sum of rate × vsize over its
    /// transactions, rounded down.
    pub projected_fees: u64,
    /// Transactions in the mined block, coinbase excluded.
    pub mined_txs: u32,
    /// Mined transactions that were also projected.
    pub matched_txs: u32,
    /// Virtual size of the matched transactions as a percentage of the projected block's
    /// virtual size (0-100; 0 when the projection was empty).
    pub match_rate: f64,
    /// Projected transactions the block did not include. `missing` lists at most
    /// [`AUDIT_MISSING_LIMIT`] of them.
    pub missing_count: u32,
    /// The projected transactions the block did not include, highest fee rate first (ties by
    /// txid), at most [`AUDIT_MISSING_LIMIT`].
    pub missing: Vec<AuditTx>,
    /// Block positions (coinbase = 0, the order of `/api/block/:id/txs.bin`) of the mined
    /// transactions that were not projected, ascending.
    pub not_projected: Vec<u32>,
    /// The subset of `not_projected` that Abyss' mempool never held, ascending.
    pub unseen: Vec<u32>,
}

/// Most entries [`BlockAudit::missing`] lists.
pub const AUDIT_MISSING_LIMIT: usize = 1_000;

/// One projected transaction that a block did not include ([`BlockAudit::missing`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AuditTx {
    pub txid: Txid,
    /// Virtual size, vB.
    pub vsize: u32,
    /// Ancestor-package fee rate in the projection, sat/vB.
    pub fee_rate: f32,
}

/// `GET /api/blocks/stats`: per-block statistics as parallel arrays (one entry per block whose
/// statistics Abyss has; heights ascend and may have gaps).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct BlockStatsSeries {
    pub height: Vec<u32>,
    pub time: Vec<u32>,
    pub tx_count: Vec<u32>,
    pub size: Vec<u32>,
    pub weight: Vec<u32>,
    pub fees: Vec<u64>,
    pub subsidy: Vec<u64>,
    pub fee_rate_avg: Vec<f64>,
    /// p10, p50, p90 of `BlockStats::fee_rate_percentiles`.
    pub fee_rate_p10: Vec<f64>,
    pub fee_rate_p50: Vec<f64>,
    pub fee_rate_p90: Vec<f64>,
    /// `BlockStats::exact` per block.
    pub exact: Vec<bool>,
    /// Index into `pools`, or -1 when the pool is unknown.
    pub pool: Vec<i32>,
    /// Distinct pool names referenced by `pool`.
    pub pools: Vec<String>,
}

/// One mining pool's blocks within a window of recent blocks (`/api/pools`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoolShare {
    /// Display name from the pool table, e.g. "Foundry USA"; "Unknown" for blocks no rule identifies.
    pub name: String,
    /// URL id, [`pool_slug`] of the name ("unknown" for unidentified blocks).
    pub slug: String,
    /// Blocks the pool mined in the window.
    pub blocks: u32,
    /// `blocks` / [`PoolsWindow::blocks`] × 100.
    pub share: f64,
    /// Blocks that contain only the coinbase transaction.
    pub empty_blocks: u32,
    /// Sum of the blocks' fees, sats.
    pub fees: u64,
    /// Mean of the blocks' average fee rates, sat/vB.
    pub avg_fee_rate: f64,
    /// Height of the pool's newest block in the window.
    pub last_height: u32,
}

/// `GET /api/pools?blocks=N`: mining pool shares over the newest `N` blocks Abyss has statistics for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoolsWindow {
    /// Oldest height in the window.
    pub from: u32,
    /// Newest height in the window (the tip once the backfill caught up).
    pub to: u32,
    /// Blocks in the window with statistics: the denominator of every share.
    pub blocks: u32,
    /// By `blocks` descending, then name ascending; the "unknown" entry, if any, last.
    pub pools: Vec<PoolShare>,
}

/// A pool's share of one window in [`PoolDetail::windows`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PoolWindowShare {
    /// Window length in blocks (144, 1 008 or 4 032).
    pub window: u32,
    /// Blocks the pool mined in that window.
    pub blocks: u32,
    /// Share of the window's blocks with statistics, %.
    pub share: f64,
}

/// Blocks a pool mined on one UTC day ([`PoolDetail::days`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolDay {
    /// `floor(time / 86400)`, like [`NetworkDay::day`].
    pub day: u32,
    /// The pool's blocks that day.
    pub blocks: u32,
    /// All blocks with statistics that day (the day's share = `blocks` / `total`).
    pub total: u32,
}

/// One block in a pool's history (`/api/pool/:slug`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoolBlock {
    pub height: u32,
    pub time: u32,
    pub tx_count: u32,
    /// Total fees, sats.
    pub fees: u64,
    /// Average fee rate, sat/vB.
    pub avg_fee_rate: f64,
    /// [`BlockAudit::match_rate`] when Abyss audited the block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_rate: Option<f64>,
}

/// `GET /api/pool/:slug`: one pool's identification rules, recent shares and newest blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoolDetail {
    pub name: String,
    pub slug: String,
    /// Pool website from the pool table, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Coinbase scriptSig tags that identify the pool (empty for "unknown").
    pub tags: Vec<String>,
    /// Coinbase payout addresses that identify the pool (empty for "unknown").
    pub addresses: Vec<String>,
    /// Shares over the newest 144, 1 008 and 4 032 blocks with statistics, in that order.
    pub windows: Vec<PoolWindowShare>,
    /// Per UTC day over the days the 4 032-block window covers, oldest first; days without a block
    /// of this pool are listed with `blocks: 0`.
    pub days: Vec<PoolDay>,
    /// The pool's newest blocks with statistics, newest first, at most `limit`.
    pub blocks: Vec<PoolBlock>,
    /// Mean `match_rate` of the pool's audited blocks in the 1 008-block window, whatever the
    /// listing's limit; omitted when none has an audit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_match_rate: Option<f64>,
    /// Blocks `avg_match_rate` covers.
    pub audited_blocks: u32,
}

/// Slug of an unidentified pool ([`PoolShare::slug`]).
pub const UNKNOWN_POOL_SLUG: &str = "unknown";

/// URL id of a pool name: ASCII letters and digits lowercased, every other run of characters replaced
/// by one `-`, no leading or trailing `-` ("Foundry USA" -> "foundry-usa", "BTC.com" -> "btc-com").
/// The frontend applies the same rule.
pub fn pool_slug(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// Which block `GET /api/address/:addr/balance` (and `POST /api/balances`) reports the balance after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BalancePoint {
    /// The current tip.
    Tip,
    /// The block at this height.
    Height(u32),
    /// The last block before the first block whose header time is after this unix time, so every
    /// block up to the answer has `time <= t` (a mapping that grows with `t` although block times
    /// are not monotonic).
    Time(u32),
}

/// An address's confirmed balance after one block (`GET /api/address/:addr/balance`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalanceAt {
    /// The address as requested.
    pub address: String,
    /// Height of the block the balance is after.
    pub height: u32,
    /// Hash of that block.
    pub hash: BlockHash,
    /// That block's header time.
    pub time: u32,
    /// Confirmed balance after that block, sats.
    pub balance: u64,
    /// Sats received up to and including that block.
    pub funded_sum: u64,
    /// Sats spent up to and including that block.
    pub spent_sum: u64,
    /// Confirmed transactions touching the address up to and including that block.
    pub tx_count: u32,
    /// How complete the address history behind these numbers is (as in [`AddressInfo::scan`]).
    pub scan: ScanState,
}

/// Confirmations after which a balance at a block no longer changes.
const BALANCE_SETTLED_DEPTH: u32 = 6;

impl BalanceAt {
    /// How long this answer stays right on a chain ending at `tip`. A partial one is never kept:
    /// the history it is missing may be read moments later.
    #[must_use]
    pub fn freshness(&self, tip: u32) -> crate::Freshness {
        let depth = tip.saturating_sub(self.height) + 1;
        if !self.scan.complete {
            crate::Freshness::MaxAge(std::time::Duration::ZERO)
        } else if depth >= BALANCE_SETTLED_DEPTH {
            crate::Freshness::Immutable
        } else {
            crate::Freshness::UntilNextBlock
        }
    }
}

/// One transaction of a wallet, over all of its addresses (`POST /api/wallet`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletTransaction {
    /// Transaction id.
    pub txid: Txid,
    /// Height of its block.
    pub height: u32,
    /// That block's header time.
    pub time: u32,
    /// Sats it paid into the wallet.
    pub funded: u64,
    /// Sats of the wallet it spent.
    pub spent: u64,
    /// `funded - spent`; a transfer inside the wallet has `-fee`.
    pub net: i64,
}

/// A wallet's balance after one block that changed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletBalancePoint {
    /// Height of the block.
    pub height: u32,
    /// That block's header time.
    pub time: u32,
    /// Confirmed balance after it, sats.
    pub balance: u64,
}

/// Sums over a wallet's addresses (`POST /api/wallet`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletTotals {
    /// Confirmed balance, sats.
    pub balance: u64,
    /// Sats received, the sum over the addresses.
    pub funded_sum: u64,
    /// Sats spent, the sum over the addresses.
    pub spent_sum: u64,
    /// Distinct confirmed transactions.
    pub tx_count: u32,
    /// Addresses that were ever paid.
    pub used_addresses: u32,
}

/// Where one address chain of a wallet stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletChain {
    /// Which chain.
    pub chain: Chain,
    /// Used addresses.
    pub used: u32,
    /// The highest used index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u32>,
    /// Addresses looked at: indices `0..scanned`.
    pub scanned: u32,
    /// The first index after every used one.
    pub next_unused: u32,
    /// The address at `next_unused`.
    pub next_address: String,
}

/// One used address of a wallet: [`BalanceAt`] without the block, which the wallet names once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletAddress {
    /// The address.
    pub address: String,
    /// Its chain.
    pub chain: Chain,
    /// Its index on the chain.
    pub index: u32,
    /// Only a pool transaction pays it yet.
    pub pending: bool,
    /// Confirmed balance, sats.
    pub balance: u64,
    /// Sats received.
    pub funded_sum: u64,
    /// Sats spent.
    pub spent_sum: u64,
    /// Confirmed transactions.
    pub tx_count: u32,
    /// How complete the history behind these numbers is.
    pub scan: ScanState,
    /// Height of its first transaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_height: Option<u32>,
    /// Height of its newest transaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_height: Option<u32>,
}

/// The answer of `POST /api/wallet`: addresses, totals and history as of `height`; `chains`,
/// `script_from` and `other_scripts` as of now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wallet {
    /// The script type of the addresses.
    pub script: WalletScript,
    /// Who said so.
    pub script_from: ScriptFrom,
    /// Further types with a history, when the type was found from the history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_scripts: Vec<WalletScript>,
    /// Fingerprint of the given key.
    pub fingerprint: String,
    /// Depth of the given key.
    pub depth: u8,
    /// The gap that was applied.
    pub gap: u32,
    /// Height of the block the figures are after.
    pub height: u32,
    /// Its hash.
    pub hash: BlockHash,
    /// Its header time.
    pub time: u32,
    /// False: histories are still being read, ask again.
    pub complete: bool,
    /// Sums over the addresses.
    pub totals: WalletTotals,
    /// Receive, then change.
    pub chains: Vec<WalletChain>,
    /// Used addresses, receive before change, by index.
    pub addresses: Vec<WalletAddress>,
    /// Every transaction, newest first. The JSON answer of the server lists only the newest
    /// [`MAX_WALLET_TRANSACTIONS`].
    pub transactions: Vec<WalletTransaction>,
    /// How many there are.
    pub transactions_total: u32,
    /// The balance after each block that changed it, oldest first, thinned.
    pub balance_history: Vec<WalletBalancePoint>,
}

/// Most transactions the JSON answer of `POST /api/wallet` lists.
pub const MAX_WALLET_TRANSACTIONS: usize = 200;

/// Most addresses one `POST /api/balances` may ask for.
pub const MAX_BALANCE_ADDRESSES: usize = 100;

/// `POST /api/balances` request body: at most one of `height` and `time` (neither = the tip).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalancesQuery {
    /// Addresses, at most [`MAX_BALANCE_ADDRESSES`], each at most once.
    pub addresses: Vec<String>,
    /// Report after the block at this height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Report after the block [`BalancePoint::Time`] picks for this unix time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<u32>,
}

/// `POST /api/balances`: several addresses' balances after one block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalancesAt {
    /// Height of the block every balance is after.
    pub height: u32,
    /// Hash of that block.
    pub hash: BlockHash,
    /// That block's header time.
    pub time: u32,
    /// Sum of the items' balances, sats.
    pub total: u64,
    /// Whether every item's address history is complete (`scan.complete`).
    pub complete: bool,
    /// One entry per requested address, in request order.
    pub items: Vec<BalanceAt>,
}

/// Default `txs` of `GET /api/address/:addr/flows`.
pub const DEFAULT_FLOW_TXS: u32 = 100;
/// Most transactions one flow analysis may cover (`0` means all transactions).
pub const MAX_FLOW_TXS: u32 = u32::MAX;
/// Default `top` of `GET /api/address/:addr/flows`.
pub const DEFAULT_FLOW_TOP: u32 = 60;
/// Most counterparties one flow answer may list.
pub const MAX_FLOW_TOP: u32 = 1000;
/// Most links one flow answer may carry.
pub const MAX_FLOW_LINKS: usize = 400;

/// `GET /api/address/:addr/flows`: who an address received from and paid to in its newest
/// transactions, the data behind the address bubble map. Amounts are sats; `docs/API.md`
/// ("Address flows") states how every sat is attributed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressFlows {
    /// The address as requested.
    pub address: String,
    /// Newest transactions covered by this answer (at most the `txs` asked for).
    pub txs: u32,
    /// How many of them are analysed; every amount below covers exactly these.
    pub resolved: u32,
    /// All covered transactions are analysed and the address history is complete.
    pub complete: bool,
    /// How complete the address history is (as in [`AddressInfo::scan`]).
    pub scan: ScanState,
    /// Net sats of the transactions that increased the balance.
    pub received: u64,
    /// Net sats paid away by the transactions that decreased the balance, without `fees`.
    pub sent: u64,
    /// The address's share of the fees of the transactions that decreased the balance.
    pub fees: u64,
    /// Oldest analysed transaction time; omitted when none has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_time: Option<u32>,
    /// Newest analysed transaction time; omitted when none has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_time: Option<u32>,
    /// The largest counterparties, by `received_from + sent_to` descending, then address.
    pub counterparties: Vec<FlowCounterparty>,
    /// The counterparties beyond `top`, summed.
    pub others: FlowOthers,
    /// Part of `received` that is newly mined coins (coinbase outputs).
    pub coinbase: u64,
    /// Parts of `received` and `sent` no counterparty can be named for.
    pub unattributed: FlowAmounts,
    /// Pairs of listed counterparties that spent coins in the same transaction: at most
    /// [`MAX_FLOW_LINKS`], the most shared transactions first, then listing order.
    pub links: Vec<FlowLink>,
    /// How many such pairs there are in all.
    pub links_total: u32,
}

/// One address the analysed address received from or paid to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowCounterparty {
    pub address: String,
    pub script_type: ScriptType,
    /// Sats of `received` attributed to this address.
    pub received_from: u64,
    /// Sats of `sent` attributed to this address.
    pub sent_to: u64,
    /// Analysed transactions that moved sats between the two.
    pub txs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_time: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_time: Option<u32>,
    /// Dense cluster id: counterparties that were inputs of the same transaction share it.
    pub group: u32,
    /// Most of `sent_to` went to outputs the change heuristic picked.
    pub change: bool,
    /// Labels of this address, as in [`AddressInfo::labels`].
    #[serde(default)]
    pub labels: Vec<Label>,
}

/// Sum of the counterparties that are not listed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowOthers {
    pub count: u32,
    pub received_from: u64,
    pub sent_to: u64,
}

/// An amount in each direction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowAmounts {
    pub received: u64,
    pub sent: u64,
}

/// Two listed counterparties that were inputs of the same transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowLink {
    /// The one listed first in `counterparties`.
    pub a: String,
    pub b: String,
    /// Analysed transactions in which both were inputs.
    pub txs: u32,
}

/// What kind of entity a label names. The declaration order is the display order: most severe first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelCategory {
    /// On a sanctions list (OFAC SDN and similar).
    Sanctioned,
    /// Scams, ransomware, theft and hacks.
    Scam,
    /// Darknet markets and vendors.
    Darknet,
    /// Mixers and tumblers (not collaborative coinjoin wallets).
    Mixer,
    /// Gambling services.
    Gambling,
    /// Exchanges and brokers.
    Exchange,
    /// Mining pools (the built-in `mining-pools` set holds the pool table's payout addresses).
    MiningPool,
    /// Payment processors, custodians and other businesses.
    Service,
    /// The operator's own notes: own wallets, counterparties.
    Personal,
    /// Anything else.
    Other,
}

impl LabelCategory {
    /// Every category, most severe first.
    pub const ALL: [Self; 10] = [
        Self::Sanctioned,
        Self::Scam,
        Self::Darknet,
        Self::Mixer,
        Self::Gambling,
        Self::Exchange,
        Self::MiningPool,
        Self::Service,
        Self::Personal,
        Self::Other,
    ];

    /// The snake_case name used in the API and in label files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sanctioned => "sanctioned",
            Self::Scam => "scam",
            Self::Darknet => "darknet",
            Self::Mixer => "mixer",
            Self::Gambling => "gambling",
            Self::Exchange => "exchange",
            Self::MiningPool => "mining_pool",
            Self::Service => "service",
            Self::Personal => "personal",
            Self::Other => "other",
        }
    }

    /// Parse a label file's `category` column: a snake_case name, ASCII case-insensitive, surrounding
    /// spaces ignored, `-` or a space accepted for `_` (`Mining Pool` = `mining_pool`).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let norm: String = text
            .trim()
            .chars()
            .map(|c| match c {
                '-' | ' ' => '_',
                c => c.to_ascii_lowercase(),
            })
            .collect();
        Self::ALL.into_iter().find(|c| c.as_str() == norm)
    }
}

/// A label on an address (`AddressInfo::labels`, `/api/labels*`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Label {
    /// Entity name, e.g. `Binance` or `Lazarus Group` (1 to [`MAX_LABEL_NAME_CHARS`] characters).
    pub name: String,
    /// What kind of entity it is.
    pub category: LabelCategory,
    /// The label set it comes from: its file name without `.csv`, or `mining-pools`.
    pub source: String,
}

/// Longest label name a label file may use, in characters.
pub const MAX_LABEL_NAME_CHARS: usize = 80;
/// Most addresses one `POST /api/labels/lookup` may ask for.
pub const MAX_LABEL_LOOKUP: usize = 1000;
/// Skipped-line reasons kept per label set ([`LabelSource::errors`]).
pub const MAX_LABEL_ERRORS: usize = 10;
/// Name of the built-in label set of mining pool payout addresses.
pub const POOL_LABEL_SOURCE: &str = "mining-pools";

/// Put labels in the documented order (category, most severe first; then source; then name) and drop
/// exact duplicates.
pub fn sort_labels(labels: &mut Vec<Label>) {
    labels.sort_by(|a, b| (a.category, &a.source, &a.name).cmp(&(b.category, &b.source, &b.name)));
    labels.dedup();
}

/// `POST /api/labels/lookup` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelLookup {
    /// Addresses to look up, at most [`MAX_LABEL_LOOKUP`].
    pub addresses: Vec<String>,
}

/// One labelled address (`/api/labels`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabeledAddress {
    /// The address as the label set wrote it.
    pub address: String,
    /// Its labels, in [`sort_labels`] order.
    pub labels: Vec<Label>,
}

/// `GET /api/labels`: one page of the labelled addresses that match a query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelPage {
    /// Matching addresses over all pages.
    pub total: u32,
    /// Zero-based page index.
    pub page: u32,
    /// Page size used.
    pub per_page: u32,
    /// This page's addresses, ordered by their first label, then address.
    pub items: Vec<LabeledAddress>,
}

/// One loaded label set (`GET /api/labels/sources`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSource {
    /// The set's name, which its labels carry as `source`.
    pub name: String,
    /// Human title from a `# title:` line of the file (or of a built-in set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// File it was read from, relative to the labels directory; omitted for built-in sets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Addresses with at least one label from this set.
    pub addresses: u32,
    /// Labels per category; categories without labels are omitted.
    pub categories: BTreeMap<LabelCategory, u32>,
    /// Unix time the set was (re)loaded.
    pub loaded_at: u64,
    /// Lines skipped as invalid.
    pub skipped: u32,
    /// The first [`MAX_LABEL_ERRORS`] reasons, e.g. `line 12: unknown category "exchnage"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// Default `depth` of `/api/address/:addr/exposure`: transactions walked on each path, the address's own included.
pub const DEFAULT_EXPOSURE_DEPTH: u8 = 3;
/// Largest `depth` of `/api/address/:addr/exposure`.
pub const MAX_EXPOSURE_DEPTH: u8 = 4;
/// Default `txs` of `/api/address/:addr/exposure`: the address's newest confirmed transactions it starts from.
pub const DEFAULT_EXPOSURE_TXS: u32 = 25;
/// Largest `txs` of `/api/address/:addr/exposure`.
pub const MAX_EXPOSURE_TXS: u32 = 50;
/// Distinct transactions one exposure analysis may fetch.
pub const MAX_EXPOSURE_NODES: u32 = 3_000;
/// Wall-clock budget of one exposure analysis, seconds.
pub const EXPOSURE_TIME_BUDGET_SECS: u64 = 30;
/// Entities listed per direction of an exposure.
pub const MAX_EXPOSURE_ENTITIES: usize = 50;

/// Which side(s) of an address `/api/address/:addr/exposure` analyses (`dir=`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExposureDirection {
    /// Where the address's money came from.
    Incoming,
    /// Where the address's money went.
    Outgoing,
    /// Both directions.
    #[default]
    Both,
}

/// `GET /api/address/:addr/exposure`: where an address's money came from and went to, by label
/// (docs/API.md "Exposure").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Exposure {
    pub address: String,
    /// Tip height when the analysis ran.
    pub height: u32,
    /// Transactions walked on each path, the address's own included.
    pub depth: u8,
    /// Newest confirmed transactions of the address the analysis started from.
    pub txs: u32,
    /// Where the money came from; omitted for `dir=outgoing`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoming: Option<ExposureSide>,
    /// Where the money went; omitted for `dir=incoming`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outgoing: Option<ExposureSide>,
    /// Distinct transactions fetched.
    pub nodes: u32,
    /// `false` when the node cap or the time budget stopped the walk (the rest is in `other.frontier`).
    pub complete: bool,
    /// Wall-clock time of the analysis, ms.
    pub elapsed_ms: u32,
}

/// One direction of an [`Exposure`]. Every amount is a haircut share of `total`, in sats.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ExposureSide {
    /// Sats the analysed transactions paid the address (incoming) or spent from it (outgoing).
    pub total: u64,
    /// Analysed transactions that pay the address (incoming) or spend from it (outgoing).
    pub txs: u32,
    /// `true` when those are all such transactions of the address (history fully scanned).
    pub all_txs: bool,
    /// Labels reached: category severity order, then `direct + indirect` descending, then name; at most
    /// [`MAX_EXPOSURE_ENTITIES`].
    pub entities: Vec<ExposureEntity>,
    /// Per category over every label reached (listed or not), severity order, non-zero only.
    pub categories: Vec<CategoryExposure>,
    /// The rest of `total`.
    pub other: ExposureOther,
}

impl ExposureSide {
    /// Sum of the categories and the other parts: `total` up to rounding (one sat per part).
    #[must_use]
    pub fn accounted(&self) -> u64 {
        let labelled: u64 = self.categories.iter().map(|c| c.direct + c.indirect).sum();
        labelled + self.other.sum()
    }
}

/// Exposure to one label.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExposureEntity {
    /// The label credited: an address with several labels credits its first in [`sort_labels`] order.
    pub label: Label,
    /// The labelled address that took the largest amount.
    pub address: String,
    /// Sats at hop 1 (a counterparty of the address's own transactions).
    pub direct: u64,
    /// Sats at hop 2 or more.
    pub indirect: u64,
    /// Fewest hops at which the label was reached (1 = direct).
    pub hops: u8,
    /// Example path at `hops`: txids from one of the address's transactions to the transaction whose input
    /// (incoming) or output (outgoing) is the labelled address; `hops` long.
    pub path: Vec<Txid>,
}

/// Exposure per category (direct and indirect sats).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryExposure {
    pub category: LabelCategory,
    pub direct: u64,
    pub indirect: u64,
}

/// Parts of an [`ExposureSide::total`] that reached no label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExposureOther {
    /// Back to the address itself: its own inputs (incoming) or outputs (outgoing), at any hop.
    #[serde(rename = "self")]
    pub own: u64,
    /// Newly mined coins (incoming).
    pub coinbase: u64,
    /// Through a coinjoin, which is not split or followed.
    pub coinjoin: u64,
    /// Through an exchange-like transaction (more than 100 inputs or outputs), not split or followed.
    pub exchange_like: u64,
    /// Still unspent at an unlabelled address (outgoing).
    pub unspent: u64,
    /// Paid as fees on the way (outgoing).
    pub fees: u64,
    /// Not followed: an unlabelled address at the last hop, the node cap or the time budget.
    pub frontier: u64,
    /// Not followed: a lookup failed or a transaction has an input of unknown value.
    pub errors: u64,
    /// Sent to outputs that can never be spent, such as `OP_RETURN` (outgoing).
    #[serde(default)]
    pub burned: u64,
}

impl ExposureOther {
    /// Sum of every part.
    #[must_use]
    pub fn sum(&self) -> u64 {
        self.own
            + self.coinbase
            + self.coinjoin
            + self.exchange_like
            + self.unspent
            + self.fees
            + self.frontier
            + self.errors
            + self.burned
    }
}

/// What a search query resolved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    Block,
    Tx,
    Address,
    None,
}

/// `GET /api/search?q=`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    pub kind: SearchKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// `GET /api/health`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub electrs_db: ComponentHealth,
    pub p2p: ComponentHealth,
    pub rpc: ComponentHealth,
    pub store_bytes: u64,
    pub store_entries: u64,
    pub uptime_s: u64,
    pub version: String,
}

/// Health of one upstream component.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentHealth {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What a trace graph node stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// A transaction.
    Tx,
    /// An address (reserved: v1 traces put addresses on edges and utxo nodes).
    Address,
    /// A collapsed group of addresses or transactions (reserved).
    Entity,
    /// An unspent output: a leaf of a forward trace.
    Utxo,
}

/// Heuristic or structural marks on a trace node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeFlag {
    /// The trace root.
    Source,
    /// Coinbase transaction (no parents).
    Coinbase,
    /// Looks like a coinjoin: not expanded past (common-input ownership does not apply).
    Coinjoin,
    /// Very high fan-in or fan-out (exchange, batch payout, consolidation): not expanded past.
    ExchangeLike,
    /// Detected change output (utxo nodes).
    Change,
    /// Part of a peel chain of at least three hops.
    Peel,
    /// Discovered but not expanded (depth, node limit, value filter or a source error).
    Frontier,
}

/// One node of a trace graph. Ids are dense, unique within one trace.
///
/// A later fragment may re-send a node id with updated `flags`, `cluster` or
/// `taint`; clients replace the node by id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: u32,
    pub kind: NodeKind,
    /// Short display text (abbreviated txid, address, or script type).
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txid: Option<Txid>,
    /// Utxo nodes: the output's address, when standard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Tx nodes: total output value. Utxo nodes: the output value. Omitted when unknown (frontier).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u64>,
    /// Confirmation height; omitted for mempool or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<NodeFlag>,
    /// Common-input-ownership cluster of the tx's inputs (dense ids from 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster: Option<u32>,
    /// Haircut share in 0..=1: forward = tainted fraction of the value, backward = share of the
    /// root's value that came from this node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taint: Option<f64>,
}

/// How a trace edge was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// Found expanding backward from `target` (one of its inputs).
    Input,
    /// Found expanding forward from `source` (one of its outputs).
    Output,
}

/// One value flow. Always points forward in time: from the funding tx (`source`) to the
/// spending tx or utxo node (`target`). Keyed by the outpoint (`source` txid, `vout`), so an
/// outpoint appears at most once per trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub source: u32,
    pub target: u32,
    pub value: u64,
    pub kind: EdgeKind,
    /// Output index in the source tx.
    pub vout: u32,
    /// Address of the output, when standard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The output was detected as change of the source tx.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub change: bool,
}

/// SSE `graph` event of `/api/trace`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphFragment {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// `mempool` of `/api/stats`: the node's pool against ours, as of the last reconcile pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MempoolCoverage {
    /// Transactions the node listed.
    pub node_count: u32,
    /// Of those, how many are held.
    pub held: u32,
    /// Of those, how many are not read yet.
    pub missing: u32,
}

impl MempoolCoverage {
    /// Coverage of a node pool of `node_count` with `missing` of them not held.
    #[must_use]
    pub fn of(node_count: usize, missing: usize) -> Self {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        Self {
            node_count: count(node_count),
            held: count(node_count.saturating_sub(missing)),
            missing: count(missing),
        }
    }
}

/// SSE `progress` event of `/api/trace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceProgress {
    pub nodes: u32,
    pub edges: u32,
    /// Nodes discovered and still waiting to be expanded.
    pub frontier: u32,
    /// Expansions that failed upstream (those nodes stay `frontier`).
    pub errors: u32,
    /// The node limit made the server leave something out: an output, a transaction or an
    /// expansion. Stays true for the rest of the trace; omitted from JSON when false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// Machine-readable error code of an API error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    BadRequest,
    Upstream,
    Timeout,
    TooBusy,
    /// The request is for more than the server answers (HTTP 400).
    TooLarge,
    /// The request started work that is not finished yet; retry after `Retry-After` seconds (HTTP 202).
    Pending,
}

/// Error body: `{"error": {"code": "...", "message": "..."}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

/// Inner part of [`ErrorBody`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorDetail {
    pub code: ErrorCode,
    pub message: String,
}

// Mempool history (`GET /api/mempool/history`).

/// Lower fee-rate bounds of the history's bands in thousandths of a sat/vB, for exact integer
/// comparison with `fee / vsize`. Below the first is a column of its own.
pub const HISTORY_BANDS_MILLI: [u32; 14] = [
    100, 200, 500, 1_000, 2_000, 3_000, 5_000, 8_000, 12_000, 20_000, 35_000, 60_000, 100_000,
    200_000,
];

/// [`HISTORY_BANDS_MILLI`] in sat/vB, as served.
pub const HISTORY_BANDS: [f64; HISTORY_BANDS_MILLI.len()] = sat_per_vbyte(HISTORY_BANDS_MILLI);

/// Fee-rate bounds given in thousandths of a sat/vB, in sat/vB.
#[must_use]
pub const fn sat_per_vbyte<const N: usize>(milli: [u32; N]) -> [f64; N] {
    let mut rates = [0.0; N];
    let mut i = 0;
    while i < N {
        rates[i] = milli[i] as f64 / 1000.0;
        i += 1;
    }
    rates
}

/// How far back a mempool history reaches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryRange {
    #[serde(rename = "2h")]
    Hours2,
    #[default]
    #[serde(rename = "24h")]
    Hours24,
    #[serde(rename = "7d")]
    Days7,
    #[serde(rename = "30d")]
    Days30,
}

impl HistoryRange {
    /// Every range, shortest first.
    pub const ALL: [Self; 4] = [Self::Hours2, Self::Hours24, Self::Days7, Self::Days30];

    /// The query-string spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hours2 => "2h",
            Self::Hours24 => "24h",
            Self::Days7 => "7d",
            Self::Days30 => "30d",
        }
    }

    /// The range spelled `text`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == text)
    }

    /// Length in seconds.
    #[must_use]
    pub fn seconds(self) -> u32 {
        match self {
            Self::Hours2 => 2 * 3_600,
            Self::Hours24 => 86_400,
            Self::Days7 => 7 * 86_400,
            Self::Days30 => 30 * 86_400,
        }
    }

    /// Seconds per point.
    #[must_use]
    pub fn step(self) -> u32 {
        match self {
            Self::Hours2 => 10,
            Self::Hours24 => 60,
            Self::Days7 => 600,
            Self::Days30 => 3_600,
        }
    }
}

/// One interval of the history, serialized as an array: `[time, count, vsize, total_fee,
/// min_fee_rate, fastest, half_hour, hour, [vsize per band]]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HistoryPoint(
    /// Start of the interval, aligned to the step.
    pub u32,
    /// Transactions, mean.
    pub u32,
    /// vsize, the sum of the mean bands.
    pub u64,
    /// Total fees, sats, mean.
    pub u64,
    /// Lowest fee rate, of the last sample.
    pub f64,
    /// `fastest` estimate, of the last sample.
    pub f64,
    /// `half_hour` estimate, of the last sample.
    pub f64,
    /// `hour` estimate, of the last sample.
    pub f64,
    /// vsize per band (`HISTORY_BANDS.len() + 1` columns), mean.
    pub [u64; HISTORY_BANDS.len() + 1],
);

/// `GET /api/mempool/history`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MempoolHistory {
    pub range: HistoryRange,
    /// Seconds per point.
    pub step: u32,
    /// Start of the first interval the range covers.
    pub from: u32,
    /// Start of the newest completed interval.
    pub to: u32,
    /// [`HISTORY_BANDS`].
    pub bands: Vec<f64>,
    /// Ascending in time; an interval without samples has no point.
    pub points: Vec<HistoryPoint>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn pool_slugs_follow_the_documented_rule() {
        assert_eq!(pool_slug("Foundry USA"), "foundry-usa");
        assert_eq!(pool_slug("BTC.com"), "btc-com");
        assert_eq!(pool_slug("  MARA Pool!! "), "mara-pool");
        assert_eq!(pool_slug("1THash&58COIN"), "1thash-58coin");
        assert_eq!(pool_slug("Ünïcode Pool"), "n-code-pool");
        assert_eq!(pool_slug("---"), "");
    }

    #[test]
    fn pool_detail_omits_absent_link_and_match_rate() {
        let detail = PoolDetail {
            name: "Unknown".into(),
            slug: UNKNOWN_POOL_SLUG.into(),
            link: None,
            tags: vec![],
            addresses: vec![],
            windows: vec![PoolWindowShare {
                window: 144,
                blocks: 3,
                share: 2.08,
            }],
            days: vec![PoolDay {
                day: 20_791,
                blocks: 3,
                total: 144,
            }],
            blocks: vec![PoolBlock {
                height: 9,
                time: 1,
                tx_count: 1,
                fees: 0,
                avg_fee_rate: 0.0,
                match_rate: None,
            }],
            avg_match_rate: None,
            audited_blocks: 0,
        };
        let json = serde_json::to_value(&detail).expect("serialize");
        assert!(json.get("link").is_none() && json.get("avg_match_rate").is_none());
        assert!(json["blocks"][0].get("match_rate").is_none());
        let back: PoolDetail = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, detail);
    }

    #[test]
    fn mempool_status_omits_block_fields() {
        let json = serde_json::to_value(TxStatus::mempool(1_764_000_100, true)).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({"confirmed": false, "first_seen": 1_764_000_100, "replaceable": true})
        );
    }

    #[test]
    fn hashes_serialize_in_display_order() {
        let hash =
            BlockHash::from_str("000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f")
                .expect("genesis hash");
        let json =
            serde_json::to_value(TxStatus::confirmed(0, hash, 1_231_006_505)).expect("serialize");
        assert_eq!(
            json["block_hash"],
            "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f"
        );
    }

    #[test]
    fn graph_edge_omits_false_change_and_absent_address() {
        let edge = GraphEdge {
            source: 0,
            target: 1,
            value: 5,
            kind: EdgeKind::Output,
            vout: 2,
            address: None,
            change: false,
        };
        let json = serde_json::to_value(&edge).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({"source": 0, "target": 1, "value": 5, "kind": "output", "vout": 2})
        );
        let back: GraphEdge = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, edge);
    }

    #[test]
    fn graph_node_flags_are_snake_case_and_empty_fields_omitted() {
        let node = GraphNode {
            id: 7,
            kind: NodeKind::Utxo,
            label: "bc1q…".into(),
            txid: None,
            address: None,
            value: Some(1),
            height: None,
            flags: vec![NodeFlag::ExchangeLike, NodeFlag::Frontier],
            cluster: None,
            taint: None,
        };
        let json = serde_json::to_value(&node).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({"id": 7, "kind": "utxo", "label": "bc1q…", "value": 1,
                               "flags": ["exchange_like", "frontier"]})
        );
    }

    fn stats(exact: bool) -> BlockStats {
        BlockStats {
            fees: 1_450_255,
            subsidy: 312_500_000,
            fee_rate_avg: 1.45,
            fee_rate_percentiles: [0.12, 0.5, 1.01, 2.0, 3.5],
            fee_rate_min: 0.1,
            fee_rate_max: 98.0,
            total_out: 730_333_022_955,
            inputs: 7_885,
            outputs: 11_626,
            exact,
        }
    }

    #[test]
    fn block_stats_omit_exact_when_false_and_roundtrip() {
        let json = serde_json::to_value(stats(false)).expect("serialize");
        assert!(json.get("exact").is_none());
        let back: BlockStats = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, stats(false));
        let json = serde_json::to_value(stats(true)).expect("serialize");
        assert_eq!(json["exact"], true);
        let back: BlockStats = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, stats(true));
    }

    #[test]
    fn network_epoch_omits_absent_optionals() {
        let epoch = NetworkEpoch {
            epoch: 0,
            start_height: 0,
            end_height: 0,
            start_time: 1_231_006_505,
            end_time: 1_231_006_505,
            difficulty: 1.0,
            avg_block_time: None,
            hashrate: None,
            change: None,
        };
        let json = serde_json::to_value(&epoch).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({"epoch": 0, "start_height": 0, "end_height": 0,
                               "start_time": 1_231_006_505, "end_time": 1_231_006_505,
                               "difficulty": 1.0})
        );
        let back: NetworkEpoch = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, epoch);
    }

    #[test]
    fn error_codes_are_snake_case() {
        let body = ErrorBody {
            error: ErrorDetail {
                code: ErrorCode::TooBusy,
                message: "slow down".into(),
            },
        };
        let json = serde_json::to_value(body).expect("serialize");
        assert_eq!(json["error"]["code"], "too_busy");
    }

    #[test]
    fn block_audit_serializes_the_documented_keys_and_roundtrips() {
        let txid = Txid::from_str(&"ab".repeat(32)).expect("txid");
        let audit = BlockAudit {
            height: 978_401,
            hash: BlockHash::from_str(&"00".repeat(32)).expect("hash"),
            projected_at: 1_796_170_010,
            audited_at: 1_796_170_011,
            projected_txs: 2,
            projected_vsize: 282,
            projected_fees: 4_620,
            mined_txs: 2,
            matched_txs: 1,
            match_rate: 50.0,
            missing_count: 1,
            missing: vec![AuditTx {
                txid,
                vsize: 141,
                fee_rate: 16.5,
            }],
            not_projected: vec![2],
            unseen: vec![2],
        };
        let json = serde_json::to_value(&audit).expect("serialize");
        let keys: Vec<&str> = json
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        for key in [
            "height",
            "hash",
            "projected_at",
            "audited_at",
            "projected_txs",
            "projected_vsize",
            "projected_fees",
            "mined_txs",
            "matched_txs",
            "match_rate",
            "missing_count",
            "missing",
            "not_projected",
            "unseen",
        ] {
            assert!(keys.contains(&key), "missing key {key}");
        }
        assert_eq!(keys.len(), 14);
        assert_eq!(
            json["missing"][0],
            serde_json::json!({"txid": "ab".repeat(32), "vsize": 141, "fee_rate": 16.5})
        );
        let back: BlockAudit = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, audit);
    }
    #[test]
    fn label_categories_parse_their_names_and_file_spellings() {
        for c in LabelCategory::ALL {
            assert_eq!(LabelCategory::parse(c.as_str()), Some(c));
            let json = serde_json::to_string(&c).expect("serialize");
            assert_eq!(json, format!("\"{}\"", c.as_str()));
        }
        assert_eq!(
            LabelCategory::parse(" Mining Pool "),
            Some(LabelCategory::MiningPool)
        );
        assert_eq!(
            LabelCategory::parse("MINING-POOL"),
            Some(LabelCategory::MiningPool)
        );
        assert_eq!(LabelCategory::parse("exchnage"), None);
        assert_eq!(LabelCategory::parse(""), None);
        let mut sorted = LabelCategory::ALL;
        sorted.sort();
        assert_eq!(
            sorted,
            LabelCategory::ALL,
            "declaration order is the severity order"
        );
    }

    #[test]
    fn labels_sort_by_category_source_name_and_dedup() {
        let label = |name: &str, category, source: &str| Label {
            name: name.into(),
            category,
            source: source.into(),
        };
        let mut labels = vec![
            label("Binance", LabelCategory::Exchange, "notes"),
            label("Garantex", LabelCategory::Sanctioned, "ofac-sdn"),
            label("Binance", LabelCategory::Exchange, "exchanges"),
            label("Garantex", LabelCategory::Sanctioned, "ofac-sdn"),
        ];
        sort_labels(&mut labels);
        assert_eq!(
            labels,
            vec![
                label("Garantex", LabelCategory::Sanctioned, "ofac-sdn"),
                label("Binance", LabelCategory::Exchange, "exchanges"),
                label("Binance", LabelCategory::Exchange, "notes"),
            ]
        );
    }

    #[test]
    fn label_sources_round_trip_with_category_keys() {
        let source = LabelSource {
            name: "ofac-sdn".into(),
            title: Some("OFAC SDN list, published 2026-11-26".into()),
            file: Some("ofac-sdn.csv".into()),
            addresses: 2,
            categories: BTreeMap::from([(LabelCategory::Sanctioned, 2)]),
            loaded_at: 1_796_000_000,
            skipped: 0,
            errors: vec![],
        };
        let json = serde_json::to_value(&source).expect("serialize");
        assert_eq!(json["categories"]["sanctioned"], 2);
        assert!(json.get("errors").is_none());
        let back: LabelSource = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, source);
    }

    #[test]
    fn address_info_without_labels_omits_the_key() {
        let json = serde_json::json!({
            "address": "bc1qexample", "script_type": "p2wpkh", "scripthash": "00",
            "confirmed": {"tx_count": 0, "funded_count": 0, "funded_sum": 0, "spent_count": 0, "spent_sum": 0, "balance": 0},
            "mempool": {"tx_count": 0, "funded_count": 0, "funded_sum": 0, "spent_count": 0, "spent_sum": 0, "balance": 0},
            "scan": {"complete": true, "scanned_heights": 1, "total_heights": 1, "as_of_height": 1}
        });
        let info: AddressInfo = serde_json::from_value(json).expect("labels default to empty");
        assert!(info.labels.is_empty());
        let out = serde_json::to_value(&info).expect("serialize");
        assert!(out.get("labels").is_none());
    }
    #[test]
    fn balances_query_takes_height_or_time_or_neither() {
        let q: BalancesQuery =
            serde_json::from_str(r#"{"addresses":["a","b"],"time":1790000000}"#).expect("parse");
        assert_eq!(
            (q.height, q.time, q.addresses.len()),
            (None, Some(1_790_000_000), 2)
        );
        let q: BalancesQuery = serde_json::from_str(r#"{"addresses":[]}"#).expect("parse");
        assert_eq!((q.height, q.time), (None, None));
        let json = serde_json::to_value(&q).expect("serialize");
        assert!(json.get("height").is_none() && json.get("time").is_none());
    }

    fn sample_side() -> ExposureSide {
        use bitcoin::hashes::Hash as _;
        ExposureSide {
            total: 1_000,
            txs: 2,
            all_txs: true,
            entities: vec![ExposureEntity {
                label: Label {
                    name: "Garantex".into(),
                    category: LabelCategory::Sanctioned,
                    source: "ofac-sdn".into(),
                },
                address: "bc1qexample".into(),
                direct: 100,
                indirect: 50,
                hops: 1,
                path: vec![Txid::all_zeros()],
            }],
            categories: vec![CategoryExposure {
                category: LabelCategory::Sanctioned,
                direct: 100,
                indirect: 50,
            }],
            other: ExposureOther {
                own: 600,
                frontier: 250,
                ..ExposureOther::default()
            },
        }
    }

    #[test]
    fn exposure_other_uses_the_self_key() {
        let other = ExposureOther {
            own: 5,
            ..ExposureOther::default()
        };
        let json = serde_json::to_value(other).expect("serialize");
        assert_eq!(json["self"], 5);
        assert!(json.get("own").is_none());
        let back: ExposureOther = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, other);
    }

    #[test]
    fn exposure_side_accounts_for_its_total() {
        let side = sample_side();
        assert_eq!(side.other.sum(), 850);
        assert_eq!(side.accounted(), side.total);
    }

    #[test]
    fn exposure_omits_the_side_not_asked_for() {
        let exposure = Exposure {
            address: "bc1qexample".into(),
            height: 900_000,
            depth: DEFAULT_EXPOSURE_DEPTH,
            txs: 2,
            incoming: Some(sample_side()),
            outgoing: None,
            nodes: 7,
            complete: true,
            elapsed_ms: 12,
        };
        let json = serde_json::to_value(&exposure).expect("serialize");
        assert!(json.get("outgoing").is_none());
        assert_eq!(
            json["incoming"]["entities"][0]["label"]["category"],
            "sanctioned"
        );
        let back: Exposure = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, exposure);
    }

    #[test]
    fn exposure_direction_parses_its_names() {
        for (text, dir) in [
            ("\"incoming\"", ExposureDirection::Incoming),
            ("\"outgoing\"", ExposureDirection::Outgoing),
            ("\"both\"", ExposureDirection::Both),
        ] {
            assert_eq!(
                serde_json::from_str::<ExposureDirection>(text).expect("parse"),
                dir
            );
        }
        assert_eq!(ExposureDirection::default(), ExposureDirection::Both);
        assert!(serde_json::from_str::<ExposureDirection>("\"in\"").is_err());
    }
}
