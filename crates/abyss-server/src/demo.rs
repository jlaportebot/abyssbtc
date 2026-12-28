//! A deterministic in-memory [`Explorer`] for `--demo`, tests and benchmarks.
//!
//! Behaviour is derived from the first byte of a txid so tests can pick the
//! answer they need:
//!
//! | first byte  | answer                                       |
//! |-------------|----------------------------------------------|
//! | `00..=7f`   | confirmed long ago, [`Freshness::Immutable`] |
//! | `80..=bf`   | confirmed near the tip, `UntilNextBlock`     |
//! | `c0..=ef`   | in the mempool, `MaxAge(5 s)`                |
//! | `f0`..`f4`  | `NotFound`, `Upstream`, `Timeout`, `TooBusy`, `BadRequest` |

use crate::demo_balances::{demo_balance, demo_balance_height, DemoScans, DEMO_ADDRESS_BUDGET};
use abyss_chain::network::{compute, HeaderFacts, NetworkData};
use abyss_chain::{audit_block, AuditInput};
use abyss_core::api::MempoolCoverage;
use abyss_core::api::{
    AddressFlows, AddressInfo, AddressStats, AddressTx, AddressTxs, BalanceAt, BalancePoint,
    BlockAudit, BlockStats, BlockStatsSeries, BlockSummary, BlockTxs, ComponentHealth, Fees,
    Health, MempoolInfo, MempoolStats, MempoolTx, NetworkDay, NetworkEpoch, NetworkInfo, Outspend,
    PoolDetail, PoolsWindow, ProjectedBlock, ScanState, SearchKind, SearchResult, Tip, TxDetail,
    TxInput, TxOutput, TxPack, TxStatus, TxSummary, Utxo, Wallet,
};
use abyss_core::api::{BlockStatsCoverage, STATS_COVERAGE_BLOCKS};
use abyss_core::api::{HistoryRange, LabelCategory, MempoolHistory};
use abyss_core::explorer::{AddressStreamEvent, BlockBytes, BlockDigest, ChainEvent};
use abyss_core::profile::{BlockProfile, BlockProfileCoverage, BlockProfileSeries};
use abyss_core::script::{classify, script_of, ScriptType};
use abyss_core::transfers::{TransferScope, Transfers};
use abyss_core::unconfirmed::{ReplacementList, TxReplacements};
use abyss_core::wallet::query::WalletQuery;
use abyss_core::{
    BlockHash, BlockId, Explorer, ExplorerError, ExplorerResult, Fresh, Freshness, OutPoint,
    ScriptHash, Txid,
};
use abyss_labels::LabelSet;
use bitcoin::hashes::Hash as _;
use hex;
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

mod blocks;
mod history;
mod ledger;
mod pools;
mod profile;
mod unconfirmed;
pub use unconfirmed::{demo_cpfp_child, demo_cpfp_parent, demo_replaced, demo_replacement};

/// Labels of the demo's built-in set, one per category it shows: (address, name, category).
/// The exchange address is the one the demo's transactions use.
pub const DEMO_LABELS: [(&str, &str, LabelCategory); 6] = [
    (
        "bc1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3qccfmv3",
        "Demo sanctioned entity",
        LabelCategory::Sanctioned,
    ),
    (SAMPLE_ADDRESS, "Demo exchange", LabelCategory::Exchange),
    (
        "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
        "Demo mixer",
        LabelCategory::Mixer,
    ),
    (
        "3J98t1WpEZ73CNmQviecrnyiWrnqRhWNLy",
        "Demo service",
        LabelCategory::Service,
    ),
    (
        "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa",
        "Demo personal wallet",
        LabelCategory::Personal,
    ),
    (
        "12c6DSiU4Rq3P4ZxziKxzrL5LmMBrzjrJX",
        "Demo other",
        LabelCategory::Other,
    ),
];

/// The demo's own label set, listed after the mining pools'.
#[must_use]
pub fn demo_label_set() -> LabelSet {
    let entries = DEMO_LABELS
        .iter()
        .map(|&(address, name, category)| (address.to_owned(), name.to_owned(), category));
    LabelSet::builtin("demo", "Demo labels", entries, u64::from(BASE_TIME))
}

/// Height of the demo chain tip at construction.
pub const DEMO_TIP_HEIGHT: u32 = 1000;
/// Confirmations after which demo data counts as immutable.
const IMMUTABLE_DEPTH: u32 = 6;
/// Mempool entry lifetime in demo answers.
const MEMPOOL_MAX_AGE: Duration = Duration::from_secs(5);

/// One demo stats row: `(height, time, tx_count, size, weight, fees,
/// subsidy, fee_rate_avg, p10, p50, p90, exact, pool)`.
type DemoRow = (
    u32,
    u32,
    u32,
    u32,
    u32,
    u64,
    u64,
    f64,
    f64,
    f64,
    f64,
    bool,
    i32,
);
/// Transactions per demo block.
const DEMO_BLOCK_TXS: u32 = 2500;
/// Blocks within this many of the tip carry a deterministic audit.
const DEMO_AUDIT_WINDOW: u32 = 20;
/// Demo mempool rows available.
const DEMO_MEMPOOL_ROWS: u32 = 30;
/// Chain event channel capacity (default).
const DEFAULT_EVENT_CAPACITY: usize = 256;
/// Base unix time of the demo chain.
pub const BASE_TIME: u32 = 1_700_000_000;
/// Seconds between demo blocks.
pub const BLOCK_SPACING: u32 = 600;
/// Projected blocks reported by the demo mempool view, newest block first.
const DEMO_BLOCKS: &[ProjectedBlock] = &[
    ProjectedBlock {
        vsize: 998_000,
        n_tx: 3_000,
        total_fees: 5_000_000,
        median_fee_rate: 0.21,
        fee_range: [0.18, 40.0],
    },
    ProjectedBlock {
        vsize: 500_000,
        n_tx: 1_500,
        total_fees: 2_250_000,
        median_fee_rate: 0.15,
        fee_range: [0.12, 12.0],
    },
    ProjectedBlock {
        vsize: 100_000,
        n_tx: 300,
        total_fees: 300_000,
        median_fee_rate: 0.11,
        fee_range: [0.1, 3.0],
    },
];
/// The demo node's fee floor, sat/vB.
const DEMO_FEE_FLOOR: f64 = 0.1;
/// The demo pool's `[fee_rate, vsize]` buckets: a quiet market with a few high payers.
const DEMO_HISTOGRAM: [[f64; 2]; 10] = [
    [30.0, 2_000.0],
    [10.0, 10_000.0],
    [5.0, 18_000.0],
    [2.0, 35_000.0],
    [1.0, 60_000.0],
    [0.75, 40_000.0],
    [0.5, 70_000.0],
    [0.3, 110_000.0],
    [0.2, 700_000.0],
    [0.1, 553_000.0],
];
/// Deterministic demo packs: one per projected block, built on first use.
static DEMO_PACKS: OnceLock<Vec<Arc<TxPack>>> = OnceLock::new();
/// Longest digit string treated as a block height by demo search.
const MAX_HEIGHT_DIGITS: usize = 10;
/// Positions between two made-up in-list spends.
const DEMO_SPEND_STRIDE: usize = 10;
/// Sample P2WPKH address used inside generated transactions.
const SAMPLE_ADDRESS: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";

/// The demo pack for each projected block, built lazily on first use.
fn demo_packs() -> &'static Vec<Arc<TxPack>> {
    DEMO_PACKS.get_or_init(|| {
        DEMO_BLOCKS
            .iter()
            .enumerate()
            .map(|(i, block)| demo_block_pack(i as u32, block))
            .collect()
    })
}

/// One demo block's pack: `n_tx` transactions whose vsizes sum to the
/// block's vsize, with rates descending across `fee_range` (both ends hit).
fn demo_block_pack(index: u32, block: &ProjectedBlock) -> Arc<TxPack> {
    let n = block.n_tx as usize;
    let n_u64 = n as u64;
    let per_tx = block.vsize / n_u64;
    let remainder = (block.vsize % n_u64) as usize;
    let span = block.fee_range[1] - block.fee_range[0];
    let last = n.saturating_sub(1);
    let mut txids = Vec::with_capacity(n);
    let mut vsizes = Vec::with_capacity(n);
    let mut rates = Vec::with_capacity(n);
    for j in 0..n {
        let vsize = per_tx + u64::from(j < remainder);
        vsizes.push(vsize as u32);
        let rate = if last > 0 {
            block.fee_range[1] - span * (j as u64) as f64 / (last as u64) as f64
        } else {
            block.fee_range[1]
        };
        rates.push(rate as f32);
        txids.push(demo_projected_txid(index, j as u32));
    }
    let values = (0..n_u64).map(demo_value).collect();
    Arc::new(TxPack {
        txids,
        vsizes,
        fee_rates: rates,
        effective_rates: true,
        values,
        spends: demo_spends(n),
    })
}

/// A made-up output value; some are above `u32::MAX` sats.
fn demo_value(position: u64) -> u64 {
    1_000 + mix(position) % 10_000_000_000
}

/// Every tenth transaction of a demo list spends the one before it.
fn demo_spends(n: usize) -> Vec<(u32, u32)> {
    let count = u32::try_from(n).unwrap_or(u32::MAX);
    (1..count)
        .step_by(DEMO_SPEND_STRIDE)
        .map(|child| (child - 1, child))
        .collect()
}

/// Deterministic txid for projected mempool block `index`, transaction `tx`
/// (pseudo-random, unlike the height-encoded [`demo_block_txid`]).
fn demo_projected_txid(index: u32, tx: u32) -> Txid {
    let seed = mix(u64::from(index)
        .wrapping_mul(1_000_003)
        .wrapping_add(u64::from(tx)));
    let bytes = hash_bytes(seed);
    Txid::from_str(&hex::encode(bytes)).expect("hex of 32 bytes is always a valid txid")
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn hash_bytes(seed: u64) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        chunk.copy_from_slice(&mix(seed.wrapping_add(i as u64 * 7919)).to_le_bytes());
    }
    out
}

fn hash_hex(seed: u64) -> String {
    hex::encode(hash_bytes(seed))
}

/// Deterministic block hash of `height`.
#[must_use]
pub fn demo_block_hash(height: u32) -> BlockHash {
    BlockHash::from_str(&hash_hex(u64::from(height) | (1 << 40))).expect("64 hex digits")
}

/// A txid whose first byte is `class` and whose second byte is `salt`.
#[must_use]
pub fn demo_txid(class: u8, salt: u8) -> Txid {
    let text = format!("{class:02x}{salt:02x}{}", "00".repeat(30));
    Txid::from_str(&text).expect("64 hex digits")
}

/// A txid for block `height`, transaction `index` within that block.
///
/// Format: `10` + height (8 hex) + index (8 hex) + 46 zeros → 64 hex digits.
/// First byte `0x10` is in the demo's confirmed class, so `classify_txid`
/// resolves it at the block's real height instead of a random one.
#[must_use]
pub fn demo_block_txid(height: u32, index: u32) -> Txid {
    let text = format!("10{height:08x}{index:08x}{}", "00".repeat(23));
    Txid::from_str(&text).expect("64 hex digits")
}

/// Parse a txid produced by [`demo_block_txid`] back into `(height, index)`.
///
/// Returns `Some` only when the text starts with `10` and ends with 46 zeros.
#[must_use]
fn parse_demo_block_txid(txid: &Txid) -> Option<(u32, u32)> {
    let text = txid.to_string();
    if !text.starts_with("10") || !text.ends_with(&"0".repeat(46)) {
        return None;
    }
    let height = u32::from_str_radix(&text[2..10], 16).ok()?;
    let index = u32::from_str_radix(&text[10..18], 16).ok()?;
    Some((height, index))
}

fn txid_seed(txid: &Txid) -> u64 {
    let text = txid.to_string();
    u64::from_str_radix(&text[..16], 16).unwrap_or(0)
}

fn first_byte(txid: &Txid) -> u8 {
    u8::from_str_radix(&txid.to_string()[..2], 16).unwrap_or(0)
}

struct Chain {
    tip: u32,
    by_hash: HashMap<BlockHash, u32>,
}

/// Deterministic [`Explorer`] over a synthetic chain.
pub struct DemoExplorer {
    chain: RwLock<Chain>,
    events: broadcast::Sender<ChainEvent>,
    calls: AtomicU64,
    tx_calls: AtomicU64,
    delay: Duration,
    scans: DemoScans,
    mempool_count: AtomicU64,
    network: OnceLock<NetworkData>,
    /// Address behind each tag of the ledger txids handed out (see `ledger`).
    ledger: RwLock<HashMap<u64, String>>,
    /// Merkle root of each block asked about, by height.
    merkle_roots: RwLock<HashMap<u32, abyss_core::hash::TxMerkleNode>>,
    /// Pages of a block's transactions from this one on fail (see [`Self::failing_block_pages`]).
    broken_page: u32,
}

impl Default for DemoExplorer {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoExplorer {
    /// A demo chain of [`DEMO_TIP_HEIGHT`] + 1 blocks.
    #[must_use]
    pub fn new() -> Self {
        Self::with_options(Duration::ZERO, DEFAULT_EVENT_CAPACITY)
    }

    /// A demo whose async queries take `delay` and whose event channel holds
    /// `event_capacity` events (small values provoke lagged subscribers).
    #[must_use]
    pub fn with_options(delay: Duration, event_capacity: usize) -> Self {
        let by_hash = (0..=DEMO_TIP_HEIGHT)
            .map(|h| (demo_block_hash(h), h))
            .collect();
        Self {
            chain: RwLock::new(Chain {
                tip: DEMO_TIP_HEIGHT,
                by_hash,
            }),
            events: broadcast::channel(event_capacity).0,
            calls: AtomicU64::new(0),
            tx_calls: AtomicU64::new(0),
            delay,
            scans: DemoScans::default(),
            mempool_count: AtomicU64::new(4200),
            network: OnceLock::new(),
            ledger: RwLock::default(),
            merkle_roots: RwLock::default(),
            broken_page: u32::MAX,
        }
    }

    /// Number of async explorer queries answered so far.
    #[must_use]
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    /// Calls of [`Explorer::tx`] alone: the home page's pre-rendering never makes one.
    #[must_use]
    pub fn tx_calls(&self) -> u64 {
        self.tx_calls.load(Ordering::SeqCst)
    }

    /// Connect a new block carrying `digest` and announce it.
    pub fn mine_block_with(&self, digest: BlockDigest) -> u32 {
        let height = {
            let mut chain = self.chain.write();
            chain.tip += 1;
            let hash = demo_block_hash(chain.tip);
            let height = chain.tip;
            chain.by_hash.insert(hash, height);
            height
        };
        let summary = Arc::new(self.summary(height, height));
        // No subscribers is fine: nobody is listening yet.
        let _ = self.events.send(ChainEvent::Block {
            summary,
            digest: Arc::new(digest),
        });
        height
    }

    /// Connect an empty block.
    pub fn mine_block(&self) -> u32 {
        self.mine_block_with(BlockDigest::default())
    }

    /// Announce a reorg above `fork_height`.
    pub fn announce_reorg(&self, fork_height: u32) {
        let _ = self.events.send(ChainEvent::Reorg { fork_height });
    }

    /// Announce a mempool transaction paying to `scripts`.
    pub fn announce_mempool_tx(&self, txid: Txid, outputs: Vec<ScriptHash>) {
        self.announce_mempool_spend(txid, outputs, Vec::new());
    }

    /// Announce a mempool transaction spending `spends` and paying to `outputs`.
    pub fn announce_mempool_spend(
        &self,
        txid: Txid,
        outputs: Vec<ScriptHash>,
        spends: Vec<OutPoint>,
    ) {
        let _ = self.events.send(ChainEvent::MempoolTx {
            txid,
            outputs: Arc::new(outputs),
            spends: Arc::new(spends),
        });
    }

    /// Announce that transactions left the mempool without being mined.
    pub fn announce_mempool_gone(&self, txids: Vec<Txid>) {
        let _ = self.events.send(ChainEvent::MempoolGone {
            txids: Arc::new(txids),
        });
    }

    /// Announce that `txid` was replaced by `by`.
    pub fn announce_replaced(&self, txid: Txid, by: Txid) {
        let _ = self.events.send(ChainEvent::TxReplaced { txid, by });
    }

    /// Announce mempool counters.
    pub fn announce_mempool_stats(&self, stats: MempoolStats) {
        let _ = self.events.send(ChainEvent::Mempool(stats));
    }

    /// Change the mempool size reported by [`Explorer::mempool`].
    pub fn set_mempool_count(&self, count: u32) {
        self.mempool_count.store(u64::from(count), Ordering::SeqCst);
    }

    /// Make every address history take `time` to be read before point-in-time balances of it
    /// are complete.
    #[must_use]
    pub fn slow_balance_scans(mut self, time: Duration) -> Self {
        self.scans = DemoScans::taking(time);
        self
    }

    /// Make pages `from..` of every block's transaction list fail, as an upstream that dies in
    /// the middle of an export would.
    #[must_use]
    pub fn failing_block_pages(mut self, from: u32) -> Self {
        self.broken_page = from;
        self
    }

    fn tip_height(&self) -> u32 {
        self.chain.read().tip
    }

    async fn enter(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.delay.is_zero() {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(self.delay).await;
        }
    }

    fn block_freshness(&self, height: u32) -> Freshness {
        if height + IMMUTABLE_DEPTH <= self.tip_height() {
            Freshness::Immutable
        } else {
            Freshness::UntilNextBlock
        }
    }

    /// The block with its merkle root over the demo txids.
    fn summary(&self, height: u32, tip: u32) -> BlockSummary {
        BlockSummary {
            merkle_root: self.merkle_root(height),
            ..self.summary_row(height, tip)
        }
    }

    /// [`Self::summary`] without the merkle root, for views over thousands of blocks.
    fn summary_row(&self, height: u32, tip: u32) -> BlockSummary {
        let seed = u64::from(height);
        BlockSummary {
            height,
            hash: demo_block_hash(height),
            prev_hash: height.checked_sub(1).map(demo_block_hash),
            next_hash: (height < tip).then(|| demo_block_hash(height + 1)),
            time: BASE_TIME + height * BLOCK_SPACING,
            median_time: BASE_TIME + height.saturating_sub(5) * BLOCK_SPACING,
            version: 0x2000_0000,
            bits: "17023a04".to_owned(),
            nonce: u32::try_from(mix(seed) & 0xffff_ffff).unwrap_or(0),
            difficulty: 1.5e14,
            merkle_root: abyss_core::hash::TxMerkleNode::all_zeros(),
            tx_count: DEMO_BLOCK_TXS,
            size: 1_580_000,
            weight: 3_993_000,
            stats: Some(BlockStats {
                fees: 2_300_000,
                subsidy: 312_500_000,
                fee_rate_avg: 2.31,
                fee_rate_percentiles: [1.0, 1.2, 1.9, 2.5, 6.0],
                fee_rate_min: 1.0,
                fee_rate_max: 450.2,
                total_out: 123_456_789_000,
                inputs: 9000,
                outputs: 12000,
                exact: false,
            }),
            pool: pools::demo_pool_name(height).map(str::to_owned),
        }
    }

    fn resolve(&self, id: BlockId) -> Result<u32, ExplorerError> {
        let chain = self.chain.read();
        match id {
            BlockId::Height(h) if h <= chain.tip => Ok(h),
            BlockId::Hash(hash) => chain
                .by_hash
                .get(&hash)
                .copied()
                .ok_or_else(|| ExplorerError::NotFound(format!("block {hash}"))),
            BlockId::Height(h) => Err(ExplorerError::NotFound(format!("block at height {h}"))),
        }
    }

    fn classify_block_txid(
        &self,
        txid: &Txid,
    ) -> Option<Result<(TxStatus, Freshness), ExplorerError>> {
        let (height, _) = parse_demo_block_txid(txid)?;
        let status = TxStatus::confirmed(
            height,
            demo_block_hash(height),
            BASE_TIME + height * BLOCK_SPACING,
        );
        Some(Ok((status, self.block_freshness(height))))
    }

    fn confirmed_long_ago(&self, tip: u32, seed: u64) -> (TxStatus, Freshness) {
        let height =
            u32::try_from(seed % u64::from(tip.saturating_sub(IMMUTABLE_DEPTH))).unwrap_or(0);
        (
            TxStatus::confirmed(
                height,
                demo_block_hash(height),
                BASE_TIME + height * BLOCK_SPACING,
            ),
            Freshness::Immutable,
        )
    }

    fn confirmed_near_tip(&self, tip: u32) -> (TxStatus, Freshness) {
        let height = tip - 2;
        (
            TxStatus::confirmed(
                height,
                demo_block_hash(height),
                BASE_TIME + height * BLOCK_SPACING,
            ),
            Freshness::UntilNextBlock,
        )
    }

    fn mempool_now(&self, tip: u32) -> (TxStatus, Freshness) {
        (
            TxStatus::mempool(BASE_TIME + tip * BLOCK_SPACING, true),
            Freshness::MaxAge(MEMPOOL_MAX_AGE),
        )
    }

    fn classify_txid(&self, txid: &Txid) -> Result<(TxStatus, Freshness), ExplorerError> {
        // Block txids resolve at their real block height before first-byte
        // classification (0x10 is in the 0x00..=0x7f confirmed class).
        if let Some(result) = self.classify_block_txid(txid) {
            return result;
        }
        let tip = self.tip_height();
        let seed = txid_seed(txid);
        match first_byte(txid) {
            0x00..=0x7f => Ok(self.confirmed_long_ago(tip, seed)),
            0x80..=0xbf => Ok(self.confirmed_near_tip(tip)),
            0xc0..=0xef => Ok(self.mempool_now(tip)),
            0xf0 => Err(ExplorerError::NotFound(format!("transaction {txid}"))),
            0xf1 => Err(ExplorerError::Upstream("demo upstream failure".to_owned())),
            0xf2 => Err(ExplorerError::Timeout("demo upstream timeout".to_owned())),
            0xf3 => Err(ExplorerError::TooBusy("demo engine busy".to_owned())),
            _ => Err(ExplorerError::BadRequest("demo bad request".to_owned())),
        }
    }

    fn tx_detail(txid: Txid, status: TxStatus) -> TxDetail {
        let seed = txid_seed(&txid);
        let n_in = 3 + (seed % 4) as usize;
        let n_out = 3 + ((seed >> 8) % 4) as usize;
        let inputs: Vec<TxInput> = (0..n_in).map(|i| demo_input(seed, i)).collect();
        let outputs: Vec<TxOutput> = (0..n_out).map(demo_output).collect();
        let value_in: u64 = inputs.iter().filter_map(|i| i.value).sum();
        let value_out: u64 = outputs.iter().map(|o| o.value).sum();
        let fee = value_in.saturating_sub(value_out);
        TxDetail {
            txid,
            wtxid: abyss_core::Wtxid::from_str(&hash_hex(seed ^ 0x5555)).expect("64 hex digits"),
            version: 2,
            locktime: 0,
            size: 222,
            vsize: 141,
            weight: 561,
            fee: Some(fee),
            fee_rate: Some(16.38),
            value_in,
            value_out,
            coinbase: parse_demo_block_txid(&txid).is_some_and(|(_, i)| i == 0),
            rbf: true,
            status,
            inputs,
            outputs,
            mined_twice_at: None,
            mempool: None,
        }
    }

    fn address_info(address: &str) -> Result<AddressInfo, ExplorerError> {
        let script = script_of(address).map_err(|e| ExplorerError::BadRequest(e.to_string()))?;
        let stats = AddressStats {
            tx_count: 12,
            funded_count: 7,
            funded_sum: 5_000_000,
            spent_count: 5,
            spent_sum: 1_200_000,
            balance: 3_800_000,
            complete: None,
        };
        Ok(AddressInfo {
            address: address.to_owned(),
            script_type: classify(script.as_bytes()),
            scripthash: ScriptHash::of(script.as_bytes()).electrum_hex(),
            confirmed: stats,
            mempool: AddressStats {
                complete: Some(true),
                ..AddressStats::default()
            },
            first_seen_height: Some(10),
            last_seen_height: Some(900),
            scan: ScanState {
                complete: true,
                scanned_heights: 120,
                total_heights: 120,
                as_of_height: DEMO_TIP_HEIGHT,
            },
            labels: Vec::new(),
        })
    }
}

fn demo_input(seed: u64, index: usize) -> TxInput {
    TxInput {
        txid: Some(Txid::from_str(&hash_hex(seed ^ (index as u64 + 100))).expect("64 hex digits")),
        vout: Some(u32::try_from(index).unwrap_or(0)),
        value: Some(150_000 + 1000 * index as u64),
        address: Some(SAMPLE_ADDRESS.to_owned()),
        script_type: ScriptType::P2wpkh,
        sequence: 0xffff_fffd,
        is_coinbase: false,
        coinbase_hex: None,
        witness_items: 2,
    }
}

fn demo_output(n: usize) -> TxOutput {
    TxOutput {
        n: u32::try_from(n).unwrap_or(0),
        value: 100_000 + 500 * n as u64,
        address: Some(SAMPLE_ADDRESS.to_owned()),
        script_type: ScriptType::P2wpkh,
        script_hex: None,
        spent: abyss_core::api::SpentState::Unspent,
        spent_height: None,
        spent_by: None,
    }
}

/// Mined block positions the demo projection did not have (every 10th), and the ones among them
/// the pool never held (every 50th).
fn demo_missing_positions() -> (Vec<u32>, Vec<u32>) {
    let not_projected: Vec<u32> = (10..DEMO_BLOCK_TXS).step_by(10).collect();
    let unseen = (50..DEMO_BLOCK_TXS).step_by(50).collect();
    (not_projected, unseen)
}

/// The demo block as its audit sees it: coinbase, then the template's transactions in order with
/// a stranger at every position that was not projected.
fn demo_mined_txids(height: u32, template: &TxPack, not_projected: &[u32]) -> Vec<Txid> {
    let mut projected = template.txids.iter().copied();
    (0..DEMO_BLOCK_TXS)
        .map(|position| {
            let stranger = position == 0 || not_projected.binary_search(&position).is_ok();
            let next = if stranger { None } else { projected.next() };
            next.unwrap_or_else(|| demo_block_txid(height, position))
        })
        .collect()
}

/// Deterministic audit of a demo block, computed by the engine's own comparison so that every
/// figure comes from one consistent set.
fn demo_block_audit(height: u32, hash: BlockHash, template: &TxPack) -> BlockAudit {
    let (not_projected, unseen) = demo_missing_positions();
    let block_txids = demo_mined_txids(height, template, &not_projected);
    let unseen: HashSet<Txid> = unseen
        .iter()
        .filter_map(|&position| block_txids.get(position as usize).copied())
        .collect();
    let input = AuditInput {
        height,
        hash,
        projected_at: BASE_TIME,
        audited_at: BASE_TIME,
        template,
        block_txids: &block_txids,
    };
    audit_block(&input, |txid| !unseen.contains(txid))
}

impl Explorer for DemoExplorer {
    fn tip(&self) -> Fresh<Tip> {
        let height = self.tip_height();
        let value = Tip {
            height,
            hash: demo_block_hash(height),
            time: BASE_TIME + height * BLOCK_SPACING,
            median_time: BASE_TIME + height.saturating_sub(5) * BLOCK_SPACING,
            difficulty: 1.5e14,
        };
        Fresh::new(value, Freshness::UntilNextBlock)
    }

    async fn pools(&self, blocks: u32) -> ExplorerResult<PoolsWindow> {
        self.enter().await;
        Ok(Fresh::new(
            self.demo_pool_shares(blocks),
            Freshness::UntilNextBlock,
        ))
    }

    async fn pool(&self, slug: String, limit: u32) -> ExplorerResult<PoolDetail> {
        self.enter().await;
        Ok(Fresh::new(
            self.demo_pool_detail(&slug, limit)?,
            Freshness::UntilNextBlock,
        ))
    }

    async fn network(&self) -> ExplorerResult<Arc<NetworkInfo>> {
        Ok(Fresh::new(
            Arc::new(self.network_data().info.clone()),
            Freshness::UntilNextBlock,
        ))
    }

    async fn network_epochs(&self) -> ExplorerResult<Arc<Vec<NetworkEpoch>>> {
        Ok(Fresh::new(
            Arc::new(self.network_data().epochs.clone()),
            Freshness::UntilNextBlock,
        ))
    }

    async fn network_days(&self) -> ExplorerResult<Arc<Vec<NetworkDay>>> {
        Ok(Fresh::new(
            Arc::new(self.network_data().days.clone()),
            Freshness::UntilNextBlock,
        ))
    }

    async fn blocks(&self, start: Option<u32>, limit: u32) -> ExplorerResult<Vec<BlockSummary>> {
        self.enter().await;
        let tip = self.tip_height();
        let start = start.unwrap_or(tip);
        if start > tip {
            return Err(ExplorerError::NotFound(format!("block at height {start}")));
        }
        let blocks = (0..limit)
            .map_while(|i| start.checked_sub(i))
            .map(|h| self.summary(h, tip))
            .collect();
        Ok(Fresh::new(blocks, Freshness::UntilNextBlock))
    }

    fn block_stats_coverage(&self) -> BlockStatsCoverage {
        let to = self.tip_height();
        let from = to.saturating_sub(STATS_COVERAGE_BLOCKS - 1);
        let exact = self.demo_stats_series(from, to).exact;
        BlockStatsCoverage {
            from,
            to,
            known: exact.len() as u32,
            exact: exact.iter().filter(|exact| **exact).count() as u32,
        }
    }

    fn mempool_coverage(&self) -> Option<MempoolCoverage> {
        let held = DEMO_MEMPOOL_ROWS as usize;
        Some(MempoolCoverage::of(held, 0))
    }

    async fn block_stats_series(&self, from: u32, to: u32) -> ExplorerResult<BlockStatsSeries> {
        Ok(Fresh::new(
            self.demo_stats_series(from, to),
            Freshness::MaxAge(Duration::from_secs(5)),
        ))
    }

    async fn block_profile(&self, id: BlockId) -> ExplorerResult<BlockProfile> {
        self.enter().await;
        self.demo_profile(id)
    }

    async fn block_profile_series(&self, from: u32, to: u32) -> ExplorerResult<BlockProfileSeries> {
        Ok(Fresh::new(
            self.demo_profile_series(from, to),
            Freshness::MaxAge(Duration::from_secs(5)),
        ))
    }

    fn block_profile_coverage(&self) -> BlockProfileCoverage {
        self.demo_profile_coverage()
    }

    async fn transfers(
        &self,
        min_value: u64,
        scope: TransferScope,
        limit: u32,
    ) -> ExplorerResult<Transfers> {
        self.demo_transfers(min_value, scope, limit)
    }

    async fn block(&self, id: BlockId) -> ExplorerResult<BlockSummary> {
        self.enter().await;
        let height = self.resolve(id)?;
        Ok(Fresh::new(
            self.summary(height, self.tip_height()),
            self.block_freshness(height),
        ))
    }

    async fn block_txs(&self, id: BlockId, page: u32, per_page: u32) -> ExplorerResult<BlockTxs> {
        self.enter().await;
        if page >= self.broken_page {
            return Err(ExplorerError::Upstream("demo upstream failure".to_owned()));
        }
        let height = self.resolve(id)?;
        let first = page.saturating_mul(per_page);
        let last = first.saturating_add(per_page).min(DEMO_BLOCK_TXS);
        let txs = (first..last)
            .map(|i| TxSummary {
                txid: demo_block_txid(height, i),
                fee: (i > 0).then_some(2310),
                vsize: 141,
                fee_rate: (i > 0).then_some(16.38),
                value_out: 100_000,
                n_in: 1,
                n_out: 2,
                coinbase: i == 0,
            })
            .collect();
        Ok(Fresh::new(
            BlockTxs {
                total: DEMO_BLOCK_TXS,
                page,
                per_page,
                txs,
            },
            self.block_freshness(height),
        ))
    }

    async fn block_header(&self, id: BlockId) -> ExplorerResult<BlockBytes> {
        self.enter().await;
        self.demo_block_bytes(id, false)
    }

    async fn block_raw(&self, id: BlockId) -> ExplorerResult<BlockBytes> {
        self.enter().await;
        self.demo_block_bytes(id, true)
    }

    async fn block_txids(&self, id: BlockId) -> ExplorerResult<Vec<Txid>> {
        self.enter().await;
        let height = self.resolve(id)?;
        Ok(Fresh::new(
            blocks::txids(height),
            self.block_freshness(height),
        ))
    }

    async fn block_tx_pack(&self, id: BlockId) -> ExplorerResult<Arc<TxPack>> {
        self.enter().await;
        let height = self.resolve(id)?;
        let n = DEMO_BLOCK_TXS as usize;
        let mut txids = Vec::with_capacity(n);
        let mut vsizes = Vec::with_capacity(n);
        let mut fee_rates = Vec::with_capacity(n);
        for i in 0..DEMO_BLOCK_TXS {
            let fee = (i > 0).then_some(2_310);
            let vsize = 141;
            txids.push(demo_block_txid(height, i));
            vsizes.push(vsize);
            fee_rates.push(fee.map_or(0.0, |f| f as f32 / vsize as f32));
        }
        let values = (0..txids.len() as u64).map(demo_value).collect();
        Ok(Fresh::new(
            Arc::new(TxPack {
                txids,
                vsizes,
                fee_rates,
                effective_rates: false,
                values,
                spends: Vec::new(),
            }),
            self.block_freshness(height),
        ))
    }

    async fn block_tx_pack_linked(&self, id: BlockId) -> ExplorerResult<Arc<TxPack>> {
        let listed = self.block_tx_pack(id).await?;
        let mut pack = TxPack::clone(&listed.value);
        pack.spends = demo_spends(pack.txids.len());
        Ok(Fresh::new(Arc::new(pack), listed.freshness))
    }

    /// Deterministic audit for demo blocks within [`DEMO_AUDIT_WINDOW`] of the tip; older blocks
    /// never had one (the demo's mempool was never loaded).
    async fn block_audit(&self, id: BlockId) -> ExplorerResult<Option<BlockAudit>> {
        self.enter().await;
        let height = self.resolve(id)?;
        let tip = self.tip_height();
        let freshness = self.block_freshness(height);
        if height > tip || height < tip.saturating_sub(DEMO_AUDIT_WINDOW) {
            return Ok(Fresh::new(None, freshness));
        }
        let hash = demo_block_hash(height);
        let Some(template) = demo_packs().first() else {
            return Ok(Fresh::new(None, freshness));
        };
        Ok(Fresh::new(
            Some(demo_block_audit(height, hash, template)),
            freshness,
        ))
    }

    async fn tx(&self, txid: Txid) -> ExplorerResult<TxDetail> {
        self.tx_calls.fetch_add(1, Ordering::SeqCst);
        self.enter().await;
        if let Some((entry, me)) = self.ledger_entry(&txid) {
            let detail = self.ledger_tx(txid, entry, &me);
            return Ok(Fresh::new(detail, self.ledger_freshness(entry)));
        }
        if txid == demo_replaced() {
            return Err(ExplorerError::NotFound(format!("transaction {txid}")));
        }
        let (status, freshness) = self.classify_txid(&txid)?;
        let mut detail = Self::tx_detail(txid, status);
        if !detail.status.confirmed {
            detail.mempool = Some(Box::new(unconfirmed::place(txid)));
        }
        Ok(Fresh::new(detail, freshness))
    }

    async fn tx_replacements(&self, txid: Txid) -> ExplorerResult<TxReplacements> {
        self.enter().await;
        let answer = unconfirmed::replacements_of(txid);
        Ok(Fresh::new(answer, Freshness::MaxAge(MEMPOOL_MAX_AGE)))
    }

    async fn replacements(&self, limit: u32) -> ExplorerResult<ReplacementList> {
        self.enter().await;
        let mut list = unconfirmed::replacement_list();
        list.replacements.truncate(limit as usize);
        Ok(Fresh::new(list, Freshness::MaxAge(MEMPOOL_MAX_AGE)))
    }

    async fn tx_outspends(&self, txid: Txid) -> ExplorerResult<Vec<Outspend>> {
        self.enter().await;
        if let Some((entry, me)) = self.ledger_entry(&txid) {
            let spends = self.ledger_outspends(entry, &me);
            return Ok(Fresh::new(spends, self.ledger_freshness(entry)));
        }
        let (_, freshness) = self.classify_txid(&txid)?;
        let spends = (0..3).map(|i| {
            if i == 1 {
                Outspend {
                    spent: true,
                    height: Some(DEMO_TIP_HEIGHT - 50),
                    txid: Some(txid),
                    vin: Some(0),
                    unspendable: false,
                }
            } else {
                Outspend {
                    spent: false,
                    height: None,
                    txid: None,
                    vin: None,
                    unspendable: false,
                }
            }
        });
        Ok(Fresh::new(spends.collect(), freshness))
    }

    async fn tx_raw(&self, txid: Txid) -> ExplorerResult<Arc<[u8]>> {
        self.enter().await;
        let (_, freshness) = self.classify_txid(&txid)?;
        let raw: Arc<[u8]> = hash_bytes(txid_seed(&txid)).to_vec().into();
        Ok(Fresh::new(raw, freshness))
    }

    async fn address(&self, address: &str) -> ExplorerResult<AddressInfo> {
        self.enter().await;
        Ok(Fresh::new(
            Self::address_info(address)?,
            Freshness::UntilNextBlock,
        ))
    }

    async fn address_txs(
        &self,
        address: &str,
        before: Option<u32>,
        limit: u32,
    ) -> ExplorerResult<AddressTxs> {
        self.enter().await;
        let info = Self::address_info(address)?;
        let top = before.unwrap_or(DEMO_TIP_HEIGHT);
        let txs: Vec<AddressTx> = (0..limit.min(top))
            .map(|i| {
                let (txid, delta) = self.ledger_row(address, top - i);
                AddressTx {
                    txid,
                    height: Some(top - i),
                    time: Some(BASE_TIME + (top - i) * BLOCK_SPACING),
                    delta,
                }
            })
            .collect();
        let next_before = txs.last().and_then(|t| t.height).filter(|h| *h > 1);
        Ok(Fresh::new(
            AddressTxs {
                txs,
                next_before,
                scan: info.scan,
            },
            Freshness::UntilNextBlock,
        ))
    }

    async fn wallet(&self, query: WalletQuery) -> ExplorerResult<Wallet> {
        self.enter().await;
        let wallet = crate::demo_wallet::demo_wallet(&query, self.tip_height())?;
        Ok(Fresh::new(wallet, Freshness::MaxAge(Duration::ZERO)))
    }

    async fn address_balance(&self, address: &str, at: BalancePoint) -> ExplorerResult<BalanceAt> {
        self.address_balance_within(address, at, DEMO_ADDRESS_BUDGET)
            .await
    }

    async fn address_balance_within(
        &self,
        address: &str,
        at: BalancePoint,
        wait: Duration,
    ) -> ExplorerResult<BalanceAt> {
        self.enter().await;
        let info = Self::address_info(address)?;
        let tip = self.tip_height();
        let height = demo_balance_height(at, tip)?;
        let wait = wait.min(DEMO_ADDRESS_BUDGET);
        let complete = self.scans.wait_for(address, wait).await;
        let balance = demo_balance(info, (height, demo_block_hash(height)), tip, complete);
        let freshness = balance.freshness(tip);
        Ok(Fresh::new(balance, freshness))
    }

    async fn address_flows(
        &self,
        address: &str,
        txs: u32,
        top: u32,
    ) -> ExplorerResult<AddressFlows> {
        self.enter().await;
        let flows = crate::demo_flows::demo_flows(address, txs, top)?;
        Ok(Fresh::new(flows, Freshness::UntilNextBlock))
    }

    async fn address_utxos(&self, address: &str) -> ExplorerResult<Vec<Utxo>> {
        self.enter().await;
        Self::address_info(address)?;
        let utxos = (0..3u32)
            .map(|i| Utxo {
                txid: demo_txid(0x01, u8::try_from(i).unwrap_or(0)),
                vout: i,
                value: 10_000 * u64::from(i + 1),
                height: Some(100 + i),
            })
            .collect();
        Ok(Fresh::new(utxos, Freshness::UntilNextBlock))
    }

    fn address_stream(
        &self,
        address: &str,
    ) -> Result<mpsc::Receiver<AddressStreamEvent>, ExplorerError> {
        let info = Self::address_info(address)?;
        let (tx, rx) = mpsc::channel(8);
        tokio::spawn(async move {
            let scan = info.scan;
            let rows = vec![AddressTx {
                txid: demo_txid(0x02, 1),
                height: Some(500),
                time: Some(BASE_TIME),
                delta: 1000,
            }];
            let sequence = [
                AddressStreamEvent::Progress(scan),
                AddressStreamEvent::Txs(rows),
                AddressStreamEvent::Summary(info),
                AddressStreamEvent::Done,
            ];
            for event in sequence {
                if tx.send(event).await.is_err() {
                    return;
                }
            }
        });
        Ok(rx)
    }

    fn mempool(&self) -> Fresh<Arc<MempoolInfo>> {
        let count = u32::try_from(self.mempool_count.load(Ordering::SeqCst)).unwrap_or(0);
        let info = MempoolInfo {
            count,
            vsize: u64::from(count) * 250,
            total_fee: u64::from(count) * 3000,
            min_fee_rate: DEMO_FEE_FLOOR,
            purge_fee_rate: DEMO_FEE_FLOOR,
            fee_histogram: DEMO_HISTOGRAM.to_vec(),
            projected_blocks: DEMO_BLOCKS.to_vec(),
            updated_at: BASE_TIME,
        };
        Fresh::new(Arc::new(info), Freshness::MaxAge(Duration::from_secs(2)))
    }

    async fn mempool_history(&self, range: HistoryRange) -> ExplorerResult<Arc<MempoolHistory>> {
        let history = Arc::new(self.demo_history(range));
        Ok(Fresh::new(
            history,
            Freshness::MaxAge(Duration::from_secs(10)),
        ))
    }

    fn mempool_recent(&self, limit: u32) -> Fresh<Vec<MempoolTx>> {
        let rows = (0..limit.min(DEMO_MEMPOOL_ROWS))
            .map(|i| MempoolTx {
                txid: demo_txid(0xc0, u8::try_from(i).unwrap_or(0)),
                fee: 2310,
                vsize: 141,
                fee_rate: 16.38,
                value_out: 100_000,
                time: BASE_TIME + i,
            })
            .collect();
        Fresh::new(rows, Freshness::MaxAge(Duration::from_secs(2)))
    }

    fn fees(&self) -> Fresh<Fees> {
        Fresh::new(
            Fees {
                fastest: 0.21,
                half_hour: 0.15,
                hour: 0.11,
                economy: 0.1,
                minimum: DEMO_FEE_FLOOR,
            },
            Freshness::MaxAge(Duration::from_secs(10)),
        )
    }

    fn mempool_block_txs(&self, index: u32) -> Fresh<Option<Arc<TxPack>>> {
        let packs = demo_packs();
        Fresh::new(
            packs.get(index as usize).cloned(),
            Freshness::MaxAge(Duration::from_secs(2)),
        )
    }

    async fn search(&self, query: &str) -> ExplorerResult<SearchResult> {
        self.enter().await;
        let result = if !query.is_empty()
            && query.len() <= MAX_HEIGHT_DIGITS
            && query.bytes().all(|b| b.is_ascii_digit())
        {
            SearchResult {
                kind: SearchKind::Block,
                id: Some(query.to_owned()),
            }
        } else if Txid::from_str(query).is_ok() {
            SearchResult {
                kind: SearchKind::Tx,
                id: Some(query.to_owned()),
            }
        } else if script_of(query).is_ok() {
            SearchResult {
                kind: SearchKind::Address,
                id: Some(query.to_owned()),
            }
        } else {
            SearchResult {
                kind: SearchKind::None,
                id: None,
            }
        };
        Ok(Fresh::new(
            result,
            Freshness::MaxAge(Duration::from_secs(30)),
        ))
    }

    fn subscribe(&self) -> broadcast::Receiver<ChainEvent> {
        self.events.subscribe()
    }

    async fn health(&self) -> Health {
        self.enter().await;
        let ok = |height| ComponentHealth {
            ok: true,
            height,
            latency_ms: Some(0.1),
            detail: None,
        };
        Health {
            electrs_db: ok(Some(self.tip_height())),
            p2p: ok(Some(self.tip_height())),
            rpc: ok(None),
            store_bytes: 0,
            store_entries: 0,
            uptime_s: 1,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }
}

/// A set of every scripthash in `addresses`, for building digests in tests.
///
/// # Errors
/// If an address is not a valid mainnet address.
pub fn scripts_of(
    addresses: &[&str],
) -> Result<HashSet<ScriptHash>, abyss_core::script::AddressError> {
    addresses
        .iter()
        .map(|a| script_of(a).map(|s| ScriptHash::of(s.as_bytes())))
        .collect()
}

impl DemoExplorer {
    /// The demo chain's network analytics, computed exactly once on first use.
    fn network_data(&self) -> &NetworkData {
        self.network.get_or_init(|| {
            let mut facts = Vec::with_capacity(DEMO_TIP_HEIGHT as usize + 1);
            let mut previous_time: Option<u32> = None;
            for h in 0..=DEMO_TIP_HEIGHT {
                let mut time = BASE_TIME + h * BLOCK_SPACING;
                // Deterministic jitter, never below the previous block's time minus 600 s.
                time = time.saturating_add((h * 7919) % 120);
                if let Some(previous) = previous_time {
                    time = time.max(previous.saturating_sub(600));
                }
                previous_time = Some(time);
                facts.push(HeaderFacts {
                    time,
                    bits: 0x1702_3a04,
                });
            }
            compute(&facts).expect("demo chain starts at genesis")
        })
    }
}

impl DemoExplorer {
    /// Demo series over `from..=to`, capped at the tip: the same numbers as
    /// `/api/block/:h` so the two endpoints agree.
    fn demo_stats_series(&self, from: u32, to: u32) -> BlockStatsSeries {
        let tip = self.tip_height();
        let mut pool_index: HashMap<String, i32> = HashMap::new();
        let mut pools: Vec<String> = Vec::new();
        let rows: Vec<DemoRow> = (from..=to)
            .take_while(|&h| h <= tip)
            .map(|h| self.demo_stats_row(h, tip, &mut pool_index, &mut pools))
            .collect();
        let mut series = BlockStatsSeries::default();
        for row in rows {
            series.height.push(row.0);
            series.time.push(row.1);
            series.tx_count.push(row.2);
            series.size.push(row.3);
            series.weight.push(row.4);
            series.fees.push(row.5);
            series.subsidy.push(row.6);
            series.fee_rate_avg.push(row.7);
            series.fee_rate_p10.push(row.8);
            series.fee_rate_p50.push(row.9);
            series.fee_rate_p90.push(row.10);
            series.exact.push(row.11);
            series.pool.push(row.12);
        }
        series.pools = pools;
        series
    }

    /// One demo row for height `h`: `(height, time, tx_count, size, weight,
    /// fees, subsidy, fee_rate_avg, p10, p50, p90, exact, pool)`.
    fn demo_stats_row(
        &self,
        h: u32,
        tip: u32,
        pool_index: &mut HashMap<String, i32>,
        pools: &mut Vec<String>,
    ) -> DemoRow {
        let summary = self.summary_row(h, tip);
        let stats = summary.stats.expect("demo blocks always have stats");
        let index = match summary.pool {
            Some(name) => *pool_index.entry(name.clone()).or_insert_with(|| {
                pools.push(name.clone());
                (pools.len() - 1) as i32
            }),
            None => -1,
        };
        (
            h,
            summary.time,
            summary.tx_count,
            summary.size,
            summary.weight,
            stats.fees,
            stats.subsidy,
            stats.fee_rate_avg,
            stats.fee_rate_percentiles[0],
            stats.fee_rate_percentiles[2],
            stats.fee_rate_percentiles[4],
            stats.exact,
            index,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_block_txid_round_trip() {
        for height in [0u32, 1, 990, 1000] {
            for index in [0u32, 1, 255, 256, 2499] {
                let txid = demo_block_txid(height, index);
                assert_eq!(
                    parse_demo_block_txid(&txid),
                    Some((height, index)),
                    "round-trip failed for height {height}, index {index}"
                );
            }
        }
    }

    #[test]
    fn demo_block_txid_unique() {
        let mut seen = std::collections::HashSet::new();
        for height in [989u32, 990] {
            for index in 0..DEMO_BLOCK_TXS {
                let txid = demo_block_txid(height, index);
                assert!(
                    seen.insert(txid),
                    "duplicate txid for height {height}, index {index}"
                );
            }
        }
    }

    #[test]
    fn demo_block_txid_no_overlap_between_blocks() {
        let mut seen = std::collections::HashSet::new();
        for height in [989u32, 990] {
            for index in 0..DEMO_BLOCK_TXS {
                let txid = demo_block_txid(height, index);
                assert!(!seen.contains(&txid), "txid overlaps between blocks");
                seen.insert(txid);
            }
        }
    }

    #[test]
    fn demo_block_txid_coinbase_only_at_index_zero() {
        let txid = demo_block_txid(990, 0);
        assert!(
            parse_demo_block_txid(&txid).is_some_and(|(_, i)| i == 0),
            "index 0 should be coinbase"
        );
        let txid = demo_block_txid(990, 1);
        assert!(
            parse_demo_block_txid(&txid).is_some_and(|(_, i)| i != 0),
            "index 1 should not be coinbase"
        );
    }

    #[test]
    fn demo_block_txid_status_height_matches_block() {
        let explorer = DemoExplorer::new();
        let txid = demo_block_txid(990, 5);
        let (status, _) = explorer.classify_txid(&txid).expect("classify block txid");
        assert!(status.confirmed);
        assert_eq!(
            status.height,
            Some(990),
            "txid should resolve at block height 990"
        );
    }

    #[test]
    fn f0_txid_still_not_found() {
        let explorer = DemoExplorer::new();
        let text = format!("f0{}", "0".repeat(62));
        let txid = Txid::from_str(&text).expect("valid txid");
        let err = explorer.classify_txid(&txid).unwrap_err();
        assert!(matches!(err, ExplorerError::NotFound(_)));
    }
}
