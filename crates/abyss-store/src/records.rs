//! Storage records and their versioned binary encodings.
//!
//! Every record starts with a 1-byte version. Integers are LEB128 varints
//! (hashes are raw 32 bytes in internal order). Decoding validates every
//! length and returns [`CodecError`] on bad input.

use crate::codec::{put_bytes, put_f64, put_varint, Reader};
use crate::error::CodecError;
use abyss_core::api::BlockStats;
use abyss_core::{BlockHash, Height, OutPoint, Txid};
use bitcoin::hashes::Hash;

/// Current encoding version of every record kind.
pub const RECORD_VERSION: u8 = 1;

/// Version of the address records: state, history chunks and outpoint chunks. A store drops
/// older ones when it opens.
pub const ADDRESS_VERSION: u8 = 3;
/// Serialized block header size.
pub const HEADER_LEN: usize = 80;
/// Raw serialized block header.
pub type RawHeader = [u8; HEADER_LEN];
/// Longest coinbase scriptSig consensus allows; longer input is truncated.
pub const MAX_COINBASE_SCRIPT_SIG: usize = 100;
/// Payout scripts kept per coinbase.
pub const MAX_PAYOUTS: usize = 8;
/// Longest script an address can encode (P2WSH and P2TR are 34 bytes); longer scripts are not kept.
pub const MAX_PAYOUT_SCRIPT_LEN: usize = 34;

/// What identifies the miner of a block: its coinbase input script and payout scripts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CoinbaseInfo {
    /// The coinbase input's scriptSig, at most [`MAX_COINBASE_SCRIPT_SIG`] bytes.
    pub script_sig: Vec<u8>,
    /// Output scripts that can be addresses, in output order, at most [`MAX_PAYOUTS`].
    pub payouts: Vec<Vec<u8>>,
}

impl CoinbaseInfo {
    /// Keep the first 100 bytes of `script_sig` and, in order, the first 8 `outputs` that are
    /// 1..=34 bytes long and do not start with OP_RETURN (0x6a).
    pub fn new<'a>(script_sig: &[u8], outputs: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let script_sig = &script_sig[..script_sig.len().min(MAX_COINBASE_SCRIPT_SIG)];
        let mut payouts = Vec::new();
        for output in outputs {
            if payouts.len() >= MAX_PAYOUTS {
                break;
            }
            let len = output.len();
            if (1..=MAX_PAYOUT_SCRIPT_LEN).contains(&len) && output.first() != Some(&0x6a) {
                payouts.push(output.to_vec());
            }
        }
        Self {
            script_sig: script_sig.to_vec(),
            payouts,
        }
    }
}

const HASH_LEN: usize = 32;

fn flag(on: bool, bit: u8) -> u8 {
    if on {
        bit
    } else {
        0
    }
}

fn check_version(r: &mut Reader<'_>, record: &'static str) -> Result<(), CodecError> {
    check_version_is(r, record, RECORD_VERSION)
}

fn check_version_is(
    r: &mut Reader<'_>,
    record: &'static str,
    expected: u8,
) -> Result<(), CodecError> {
    match r.u8("version")? {
        found if found == expected => Ok(()),
        found => Err(CodecError::UnsupportedVersion { record, found }),
    }
}

fn put_txid(buf: &mut Vec<u8>, txid: &Txid) {
    buf.extend_from_slice(&txid.to_byte_array());
}

fn read_txid(r: &mut Reader<'_>) -> Result<Txid, CodecError> {
    Ok(Txid::from_byte_array(r.array::<HASH_LEN>("txid")?))
}

/// A record type with a self-contained versioned encoding.
pub trait Record: Sized {
    /// Append the encoding to `buf`.
    fn encode_into(&self, buf: &mut Vec<u8>);
    /// Decode from `bytes`, rejecting trailing data.
    fn decode(bytes: &[u8]) -> Result<Self, CodecError>;
    /// Encode into a fresh buffer.
    fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        self.encode_into(&mut buf);
        buf
    }
}

/// An element stored inside a chunk (no per-element version byte).
pub(crate) trait Item: Sized {
    /// Smallest possible encoded size, used to bound counts.
    const MIN_LEN: usize;
    /// Version byte of a chunk of these.
    const VERSION: u8 = RECORD_VERSION;
    fn put(&self, buf: &mut Vec<u8>);
    fn get(r: &mut Reader<'_>) -> Result<Self, CodecError>;
}

/// An item with a total order, for chunked sorted series.
pub(crate) trait Keyed: Item {
    type Key: Ord + Copy;
    fn key(&self) -> Self::Key;
    /// Height component used by the per-chunk first-height index.
    fn height(&self) -> u32;
}

pub(crate) fn encode_chunk<T: Item>(items: &[T], buf: &mut Vec<u8>) {
    buf.push(T::VERSION);
    put_varint(buf, items.len() as u64);
    for item in items {
        item.put(buf);
    }
}

pub(crate) fn decode_chunk<T: Item>(
    bytes: &[u8],
    record: &'static str,
) -> Result<Vec<T>, CodecError> {
    let mut r = Reader::new(bytes);
    check_version_is(&mut r, record, T::VERSION)?;
    let count = r.count(T::MIN_LEN, "item count")?;
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        items.push(T::get(&mut r)?);
    }
    r.finish()?;
    Ok(items)
}

/// Chain tip remembered by the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tip {
    /// Tip height.
    pub height: Height,
    /// Tip block hash.
    pub hash: BlockHash,
}

impl Record for Tip {
    fn encode_into(&self, buf: &mut Vec<u8>) {
        buf.push(RECORD_VERSION);
        put_varint(buf, u64::from(self.height.0));
        buf.extend_from_slice(&self.hash.to_byte_array());
    }
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(bytes);
        check_version(&mut r, "tip")?;
        let height = Height(r.varint_u32("height")?);
        let hash = BlockHash::from_byte_array(r.array::<HASH_LEN>("hash")?);
        r.finish()?;
        Ok(Self { height, hash })
    }
}

/// Block data beyond the 80-byte header.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockRecord {
    /// Height of the block.
    pub height: Height,
    /// Serialized size in bytes.
    pub size: u32,
    /// Weight units.
    pub weight: u32,
    /// Number of transactions.
    pub tx_count: u32,
    /// Median time past.
    pub median_time: u32,
    /// Fee statistics, when known.
    pub stats: Option<BlockStats>,
    /// Mining pool name, when identified.
    pub pool: Option<String>,
    /// Coinbase input script and payout scripts that identify the miner, when kept.
    pub coinbase: Option<CoinbaseInfo>,
    /// `true` when the exact statistics' average is `fees * 4 / non-coinbase weight`. Exact
    /// records written before that (average over summed vsize) are `false` and get re-read.
    pub weighted_avg: bool,
    /// The exact rates keep 3 significant digits below 1 sat/vB. Exact records written before
    /// that hold 2 decimals there and are recomputed.
    pub fine_rates: bool,
}

const FLAG_STATS: u8 = 1;
const FLAG_POOL: u8 = 2;
const FLAG_EXACT: u8 = 4;
/// Coinbase identification data kept on the record.
const FLAG_COINBASE: u8 = 8;
/// The exact average was computed from the non-coinbase weight.
const FLAG_WEIGHTED_AVG: u8 = 16;
/// The exact rates below 1 sat/vB have 3 significant digits.
const FLAG_FINE_RATES: u8 = 32;
const KNOWN_BLOCK_FLAGS: u8 =
    FLAG_STATS | FLAG_POOL | FLAG_EXACT | FLAG_COINBASE | FLAG_WEIGHTED_AVG | FLAG_FINE_RATES;

fn put_stats(buf: &mut Vec<u8>, s: &BlockStats) {
    put_varint(buf, s.fees);
    put_varint(buf, s.subsidy);
    put_f64(buf, s.fee_rate_avg);
    for p in s.fee_rate_percentiles {
        put_f64(buf, p);
    }
    put_f64(buf, s.fee_rate_min);
    put_f64(buf, s.fee_rate_max);
    put_varint(buf, s.total_out);
    put_varint(buf, u64::from(s.inputs));
    put_varint(buf, u64::from(s.outputs));
}

fn read_stats(r: &mut Reader<'_>, exact: bool) -> Result<BlockStats, CodecError> {
    let fees = r.varint("fees")?;
    let subsidy = r.varint("subsidy")?;
    let fee_rate_avg = r.f64("fee_rate_avg")?;
    let mut fee_rate_percentiles = [0.0; 5];
    for p in &mut fee_rate_percentiles {
        *p = r.f64("percentile")?;
    }
    Ok(BlockStats {
        fees,
        subsidy,
        fee_rate_avg,
        fee_rate_percentiles,
        fee_rate_min: r.f64("fee_rate_min")?,
        fee_rate_max: r.f64("fee_rate_max")?,
        total_out: r.varint("total_out")?,
        inputs: r.varint_u32("inputs")?,
        outputs: r.varint_u32("outputs")?,
        exact,
    })
}

/// Read the pool name of a block record, if the FLAG_POOL flag is set.
fn decode_pool(r: &mut Reader<'_>, flags: u8) -> Result<Option<String>, CodecError> {
    if flags & FLAG_POOL == 0 {
        return Ok(None);
    }
    let name = String::from_utf8(r.bytes("pool")?.to_vec())
        .map_err(|_| CodecError::InvalidValue("pool name is not UTF-8"))?;
    Ok(Some(name))
}

/// Read the coinbase identification inputs from a block record, if the
/// FLAG_COINBASE flag is set. Returns `None` for records written before this
/// change.
fn decode_coinbase(r: &mut Reader<'_>, flags: u8) -> Result<Option<CoinbaseInfo>, CodecError> {
    if flags & FLAG_COINBASE == 0 {
        return Ok(None);
    }
    let script_sig = r.bytes("coinbase script_sig")?.to_vec();
    if script_sig.len() > MAX_COINBASE_SCRIPT_SIG {
        return Err(CodecError::InvalidValue(
            "coinbase scriptSig is longer than 100 bytes",
        ));
    }
    let n_payouts = r.varint_u32("payouts")? as usize;
    if n_payouts > MAX_PAYOUTS {
        return Err(CodecError::InvalidValue("more than 8 coinbase payouts"));
    }
    let mut payouts = Vec::with_capacity(n_payouts);
    for _ in 0..n_payouts {
        let payout = r.bytes("payout")?;
        if payout.len() > MAX_PAYOUT_SCRIPT_LEN {
            return Err(CodecError::InvalidValue(
                "coinbase payout script is longer than 34 bytes",
            ));
        }
        payouts.push(payout.to_vec());
    }
    Ok(Some(CoinbaseInfo {
        script_sig,
        payouts,
    }))
}

impl Record for BlockRecord {
    fn encode_into(&self, buf: &mut Vec<u8>) {
        buf.push(RECORD_VERSION);
        let flags = flag(self.stats.is_some(), FLAG_STATS)
            | flag(self.pool.is_some(), FLAG_POOL)
            | flag(self.stats.as_ref().is_some_and(|s| s.exact), FLAG_EXACT)
            | flag(self.coinbase.is_some(), FLAG_COINBASE)
            | flag(self.weighted_avg, FLAG_WEIGHTED_AVG)
            | flag(self.fine_rates, FLAG_FINE_RATES);
        buf.push(flags);
        for v in [
            self.height.0,
            self.size,
            self.weight,
            self.tx_count,
            self.median_time,
        ] {
            put_varint(buf, u64::from(v));
        }
        if let Some(stats) = &self.stats {
            put_stats(buf, stats);
        }
        if let Some(pool) = &self.pool {
            put_bytes(buf, pool.as_bytes());
        }
        if let Some(coinbase) = &self.coinbase {
            put_bytes(buf, &coinbase.script_sig);
            put_varint(buf, coinbase.payouts.len() as u64);
            for payout in &coinbase.payouts {
                put_bytes(buf, payout);
            }
        }
    }
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(bytes);
        check_version(&mut r, "block")?;
        let flags = r.u8("flags")?;
        if flags & !KNOWN_BLOCK_FLAGS != 0 {
            return Err(CodecError::InvalidValue("unknown block flags"));
        }
        let height = Height(r.varint_u32("height")?);
        let size = r.varint_u32("size")?;
        let weight = r.varint_u32("weight")?;
        let tx_count = r.varint_u32("tx_count")?;
        let median_time = r.varint_u32("median_time")?;
        let stats = if flags & FLAG_STATS != 0 {
            Some(read_stats(&mut r, flags & FLAG_EXACT != 0)?)
        } else {
            None
        };
        let pool = decode_pool(&mut r, flags)?;
        let coinbase = decode_coinbase(&mut r, flags)?;
        r.finish()?;
        Ok(Self {
            height,
            size,
            weight,
            tx_count,
            median_time,
            stats,
            pool,
            coinbase,
            weighted_avg: flags & FLAG_WEIGHTED_AVG != 0,
            fine_rates: flags & FLAG_FINE_RATES != 0,
        })
    }
}

/// One row of a block's transaction list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxRow {
    /// Transaction id.
    pub txid: Txid,
    /// Fee in sats, when the prevouts are resolved (never for coinbase).
    pub fee: Option<u64>,
    /// Virtual size.
    pub vsize: u32,
    /// Sum of output values, sats.
    pub value_out: u64,
    /// Input count.
    pub n_in: u32,
    /// Output count.
    pub n_out: u32,
    /// True for the coinbase transaction.
    pub coinbase: bool,
}

const ROW_HAS_FEE: u8 = 1;
const ROW_COINBASE: u8 = 2;

impl Item for TxRow {
    const MIN_LEN: usize = HASH_LEN + 5;
    fn put(&self, buf: &mut Vec<u8>) {
        put_txid(buf, &self.txid);
        buf.push(flag(self.fee.is_some(), ROW_HAS_FEE) | flag(self.coinbase, ROW_COINBASE));
        put_varint(buf, u64::from(self.vsize));
        put_varint(buf, self.value_out);
        put_varint(buf, u64::from(self.n_in));
        put_varint(buf, u64::from(self.n_out));
        if let Some(fee) = self.fee {
            put_varint(buf, fee);
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        let txid = read_txid(r)?;
        let flags = r.u8("row flags")?;
        if flags & !(ROW_HAS_FEE | ROW_COINBASE) != 0 {
            return Err(CodecError::InvalidValue("unknown tx row flags"));
        }
        let vsize = r.varint_u32("vsize")?;
        let value_out = r.varint("value_out")?;
        let n_in = r.varint_u32("n_in")?;
        let n_out = r.varint_u32("n_out")?;
        let fee = if flags & ROW_HAS_FEE != 0 {
            Some(r.varint("fee")?)
        } else {
            None
        };
        Ok(Self {
            txid,
            fee,
            vsize,
            value_out,
            n_in,
            n_out,
            coinbase: flags & ROW_COINBASE != 0,
        })
    }
}

/// Spent output data needed to render an input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prevout {
    /// Value in sats.
    pub value: u64,
    /// scriptPubKey bytes.
    pub script_pubkey: Vec<u8>,
}

/// Where a transaction confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Confirmation {
    /// Block height.
    pub height: u32,
    /// Index of the tx within the block.
    pub tx_pos: u32,
}

/// A transaction as stored: raw bytes plus what JSON views cannot derive from them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxRecord {
    /// Consensus-serialized transaction.
    pub raw: Vec<u8>,
    /// One prevout per input; `None` for coinbase or when unresolved.
    pub prevouts: Option<Vec<Prevout>>,
    /// Confirmation, when confirmed.
    pub confirmation: Option<Confirmation>,
}

const TX_HAS_PREVOUTS: u8 = 1;
const TX_CONFIRMED: u8 = 2;

impl Record for TxRecord {
    fn encode_into(&self, buf: &mut Vec<u8>) {
        buf.reserve(self.raw.len() + 16);
        buf.push(RECORD_VERSION);
        buf.push(
            flag(self.prevouts.is_some(), TX_HAS_PREVOUTS)
                | flag(self.confirmation.is_some(), TX_CONFIRMED),
        );
        put_bytes(buf, &self.raw);
        if let Some(prevouts) = &self.prevouts {
            put_varint(buf, prevouts.len() as u64);
            for p in prevouts {
                put_varint(buf, p.value);
                put_bytes(buf, &p.script_pubkey);
            }
        }
        if let Some(c) = &self.confirmation {
            put_varint(buf, u64::from(c.height));
            put_varint(buf, u64::from(c.tx_pos));
        }
    }
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(bytes);
        check_version(&mut r, "tx")?;
        let flags = r.u8("flags")?;
        if flags & !(TX_HAS_PREVOUTS | TX_CONFIRMED) != 0 {
            return Err(CodecError::InvalidValue("unknown tx flags"));
        }
        let raw = r.bytes("raw tx")?.to_vec();
        let prevouts = if flags & TX_HAS_PREVOUTS != 0 {
            let count = r.count(2, "prevout count")?;
            let mut list = Vec::with_capacity(count);
            for _ in 0..count {
                let value = r.varint("prevout value")?;
                list.push(Prevout {
                    value,
                    script_pubkey: r.bytes("prevout script")?.to_vec(),
                });
            }
            Some(list)
        } else {
            None
        };
        let confirmation = if flags & TX_CONFIRMED != 0 {
            Some(Confirmation {
                height: r.varint_u32("height")?,
                tx_pos: r.varint_u32("tx_pos")?,
            })
        } else {
            None
        };
        r.finish()?;
        Ok(Self {
            raw,
            prevouts,
            confirmation,
        })
    }
}

/// The input that spends an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outspend {
    /// Spending transaction.
    pub spender: Txid,
    /// Input index within the spender.
    pub vin: u32,
    /// Height at which the spender confirmed.
    pub height: u32,
}

impl Item for Outspend {
    const MIN_LEN: usize = HASH_LEN + 2;
    fn put(&self, buf: &mut Vec<u8>) {
        put_txid(buf, &self.spender);
        put_varint(buf, u64::from(self.vin));
        put_varint(buf, u64::from(self.height));
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            spender: read_txid(r)?,
            vin: r.varint_u32("vin")?,
            height: r.varint_u32("height")?,
        })
    }
}

impl Record for Outspend {
    fn encode_into(&self, buf: &mut Vec<u8>) {
        buf.push(RECORD_VERSION);
        self.put(buf);
    }
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(bytes);
        check_version(&mut r, "outspend")?;
        let value = Self::get(&mut r)?;
        r.finish()?;
        Ok(value)
    }
}

/// Progress of the scan that built an address history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AddressScan {
    /// Chain height the history is complete up to for scanned heights.
    pub as_of_height: u32,
    /// True when every candidate height has been scanned.
    pub complete: bool,
    /// Candidate heights scanned so far.
    pub scanned_heights: u32,
    /// Candidate heights to scan in total.
    pub total_heights: u32,
}

/// One transaction touching an address, ordered by `(height, tx_pos)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressEntry {
    /// Confirmation height.
    pub height: u32,
    /// Position of the tx in its block.
    pub tx_pos: u32,
    /// Transaction id.
    pub txid: Txid,
    /// Sats paid to the address by this tx.
    pub funded: u64,
    /// Sats of the address spent by this tx.
    pub spent: u64,
}

impl Item for AddressEntry {
    const VERSION: u8 = ADDRESS_VERSION;
    const MIN_LEN: usize = HASH_LEN + 4;
    fn put(&self, buf: &mut Vec<u8>) {
        put_varint(buf, u64::from(self.height));
        put_varint(buf, u64::from(self.tx_pos));
        put_txid(buf, &self.txid);
        put_varint(buf, self.funded);
        put_varint(buf, self.spent);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            height: r.varint_u32("height")?,
            tx_pos: r.varint_u32("tx_pos")?,
            txid: read_txid(r)?,
            funded: r.varint("funded")?,
            spent: r.varint("spent")?,
        })
    }
}

impl Keyed for AddressEntry {
    type Key = (u32, u32);
    fn key(&self) -> (u32, u32) {
        (self.height, self.tx_pos)
    }
    fn height(&self) -> u32 {
        self.height
    }
}

/// An output paying the address, with its spend status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FundedOutpoint {
    /// The output.
    pub outpoint: OutPoint,
    /// Value in sats.
    pub value: u64,
    /// Height at which it was funded.
    pub height: u32,
    /// The spend, if spent.
    pub spent: Option<Outspend>,
}

impl Item for FundedOutpoint {
    const VERSION: u8 = ADDRESS_VERSION;
    const MIN_LEN: usize = HASH_LEN + 4;
    fn put(&self, buf: &mut Vec<u8>) {
        put_txid(buf, &self.outpoint.txid);
        put_varint(buf, u64::from(self.outpoint.vout));
        put_varint(buf, self.value);
        put_varint(buf, u64::from(self.height));
        match &self.spent {
            Some(spend) => {
                buf.push(1);
                spend.put(buf);
            }
            None => buf.push(0),
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        let txid = read_txid(r)?;
        let vout = r.varint_u32("vout")?;
        let value = r.varint("value")?;
        let height = r.varint_u32("height")?;
        let spent = if r.bool("spent flag")? {
            Some(Outspend::get(r)?)
        } else {
            None
        };
        Ok(Self {
            outpoint: OutPoint { txid, vout },
            value,
            height,
            spent,
        })
    }
}

impl Keyed for FundedOutpoint {
    type Key = (u32, [u8; HASH_LEN], u32);
    fn key(&self) -> Self::Key {
        (
            self.height,
            self.outpoint.txid.to_byte_array(),
            self.outpoint.vout,
        )
    }
    fn height(&self) -> u32 {
        self.height
    }
}

/// Bookkeeping of one address: scan state plus chunk directory.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct AddressMeta {
    pub scan: AddressScan,
    pub hist_len: u64,
    pub out_len: u64,
    /// Sequence number of the latest write (GC freshness).
    pub last_seq: u64,
    /// First height of every history chunk.
    pub hist_firsts: Vec<u32>,
    /// First height of every outpoint chunk.
    pub out_firsts: Vec<u32>,
}

impl Record for AddressMeta {
    fn encode_into(&self, buf: &mut Vec<u8>) {
        buf.push(ADDRESS_VERSION);
        put_varint(buf, u64::from(self.scan.as_of_height));
        buf.push(u8::from(self.scan.complete));
        put_varint(buf, u64::from(self.scan.scanned_heights));
        put_varint(buf, u64::from(self.scan.total_heights));
        put_varint(buf, self.hist_len);
        put_varint(buf, self.out_len);
        put_varint(buf, self.last_seq);
        for firsts in [&self.hist_firsts, &self.out_firsts] {
            put_varint(buf, firsts.len() as u64);
            for f in firsts {
                put_varint(buf, u64::from(*f));
            }
        }
    }
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(bytes);
        check_version_is(&mut r, "address", ADDRESS_VERSION)?;
        let scan = AddressScan {
            as_of_height: r.varint_u32("as_of_height")?,
            complete: r.bool("complete")?,
            scanned_heights: r.varint_u32("scanned_heights")?,
            total_heights: r.varint_u32("total_heights")?,
        };
        let hist_len = r.varint("hist_len")?;
        let out_len = r.varint("out_len")?;
        let last_seq = r.varint("last_seq")?;
        let hist_firsts = read_firsts(&mut r)?;
        let out_firsts = read_firsts(&mut r)?;
        r.finish()?;
        Ok(Self {
            scan,
            hist_len,
            out_len,
            last_seq,
            hist_firsts,
            out_firsts,
        })
    }
}

fn read_firsts(r: &mut Reader<'_>) -> Result<Vec<u32>, CodecError> {
    let count = r.count(1, "chunk count")?;
    (0..count)
        .map(|_| r.varint_u32("chunk first height"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn txid() -> impl Strategy<Value = Txid> {
        any::<[u8; 32]>().prop_map(Txid::from_byte_array)
    }

    fn stats() -> impl Strategy<Value = BlockStats> {
        (
            any::<u64>(),
            any::<u64>(),
            -1e9f64..1e9,
            proptest::array::uniform5(0f64..1e6),
            (any::<u64>(), any::<u32>(), any::<u32>()),
            any::<bool>(),
        )
            .prop_map(
                |(fees, subsidy, avg, pct, (total_out, inputs, outputs), exact)| BlockStats {
                    fees,
                    subsidy,
                    fee_rate_avg: avg,
                    fee_rate_percentiles: pct,
                    fee_rate_min: 0.5,
                    fee_rate_max: 1e5,
                    total_out,
                    inputs,
                    outputs,
                    exact,
                },
            )
    }

    fn row() -> impl Strategy<Value = TxRow> {
        (
            txid(),
            proptest::option::of(any::<u64>()),
            any::<u32>(),
            any::<u64>(),
            any::<u32>(),
            any::<u32>(),
            any::<bool>(),
        )
            .prop_map(
                |(txid, fee, vsize, value_out, n_in, n_out, coinbase)| TxRow {
                    txid,
                    fee,
                    vsize,
                    value_out,
                    n_in,
                    n_out,
                    coinbase,
                },
            )
    }

    fn entry() -> impl Strategy<Value = AddressEntry> {
        (
            any::<u32>(),
            any::<u32>(),
            txid(),
            any::<u64>(),
            any::<u64>(),
        )
            .prop_map(|(height, tx_pos, txid, funded, spent)| AddressEntry {
                height,
                tx_pos,
                txid,
                funded,
                spent,
            })
    }

    fn outspend() -> impl Strategy<Value = Outspend> {
        (txid(), any::<u32>(), any::<u32>()).prop_map(|(spender, vin, height)| Outspend {
            spender,
            vin,
            height,
        })
    }

    proptest! {
        #[test]
        fn block_record_roundtrips(height in any::<u32>(), a in any::<u32>(), b in any::<u32>(), c in any::<u32>(),
                                   s in proptest::option::of(stats()), pool in proptest::option::of("\\PC{0,20}")) {
            let rec = BlockRecord { height: Height(height), size: a, weight: b, tx_count: c, median_time: a, stats: s, pool, coinbase: None, weighted_avg: false, fine_rates: false };
            prop_assert_eq!(BlockRecord::decode(&rec.encode()).unwrap(), rec);
        }

        #[test]
        fn tx_record_roundtrips(raw in proptest::collection::vec(any::<u8>(), 0..400),
                                prevouts in proptest::option::of(proptest::collection::vec((any::<u64>(), proptest::collection::vec(any::<u8>(), 0..40)), 0..6)),
                                conf in proptest::option::of((any::<u32>(), any::<u32>()))) {
            let rec = TxRecord {
                raw,
                prevouts: prevouts.map(|v| v.into_iter().map(|(value, script_pubkey)| Prevout { value, script_pubkey }).collect()),
                confirmation: conf.map(|(height, tx_pos)| Confirmation { height, tx_pos }),
            };
            prop_assert_eq!(TxRecord::decode(&rec.encode()).unwrap(), rec);
        }

        #[test]
        fn row_chunk_roundtrips(rows in proptest::collection::vec(row(), 0..20)) {
            let mut buf = Vec::new();
            encode_chunk(&rows, &mut buf);
            prop_assert_eq!(decode_chunk::<TxRow>(&buf, "rows").unwrap(), rows);
        }

        #[test]
        fn entry_chunk_roundtrips(items in proptest::collection::vec(entry(), 0..20)) {
            let mut buf = Vec::new();
            encode_chunk(&items, &mut buf);
            prop_assert_eq!(decode_chunk::<AddressEntry>(&buf, "entries").unwrap(), items);
        }

        #[test]
        fn outpoint_chunk_roundtrips(items in proptest::collection::vec((txid(), any::<u32>(), any::<u64>(), any::<u32>(), proptest::option::of(outspend())), 0..20)) {
            let items: Vec<_> = items.into_iter()
                .map(|(t, vout, value, height, spent)| FundedOutpoint { outpoint: OutPoint { txid: t, vout }, value, height, spent })
                .collect();
            let mut buf = Vec::new();
            encode_chunk(&items, &mut buf);
            prop_assert_eq!(decode_chunk::<FundedOutpoint>(&buf, "outs").unwrap(), items);
        }

        #[test]
        fn outspend_and_tip_roundtrip(o in outspend(), h in any::<u32>(), hash in any::<[u8; 32]>()) {
            prop_assert_eq!(Outspend::decode(&o.encode()).unwrap(), o);
            let tip = Tip { height: Height(h), hash: BlockHash::from_byte_array(hash) };
            prop_assert_eq!(Tip::decode(&tip.encode()).unwrap(), tip);
        }

        #[test]
        fn address_meta_roundtrips(a in any::<u32>(), done in any::<bool>(), hl in any::<u64>(), ol in any::<u64>(), seq in any::<u64>(),
                                   hf in proptest::collection::vec(any::<u32>(), 0..10), of in proptest::collection::vec(any::<u32>(), 0..10)) {
            let meta = AddressMeta {
                scan: AddressScan { as_of_height: a, complete: done, scanned_heights: a / 2, total_heights: a },
                hist_len: hl, out_len: ol, last_seq: seq, hist_firsts: hf, out_firsts: of,
            };
            prop_assert_eq!(AddressMeta::decode(&meta.encode()).unwrap(), meta);
        }

        #[test]
        fn decoders_never_panic_on_garbage(data in proptest::collection::vec(any::<u8>(), 0..200)) {
            let _ = BlockRecord::decode(&data);
            let _ = TxRecord::decode(&data);
            let _ = Outspend::decode(&data);
            let _ = Tip::decode(&data);
            let _ = AddressMeta::decode(&data);
            let _ = decode_chunk::<TxRow>(&data, "rows");
            let _ = decode_chunk::<AddressEntry>(&data, "entries");
            let _ = decode_chunk::<FundedOutpoint>(&data, "outs");
        }

        #[test]
        fn truncating_a_valid_record_is_an_error(raw in proptest::collection::vec(any::<u8>(), 1..100), cut in 0usize..1000) {
            let rec = TxRecord { raw, prevouts: Some(vec![Prevout { value: 5, script_pubkey: vec![1, 2, 3] }]), confirmation: None };
            let bytes = rec.encode();
            let cut = cut % bytes.len();
            prop_assert!(TxRecord::decode(&bytes[..cut]).is_err());
        }
    }

    #[test]
    fn unknown_version_is_rejected() {
        let mut bytes = Outspend {
            spender: Txid::from_byte_array([1; 32]),
            vin: 0,
            height: 1,
        }
        .encode();
        bytes[0] = 9;
        assert_eq!(
            Outspend::decode(&bytes),
            Err(CodecError::UnsupportedVersion {
                record: "outspend",
                found: 9
            })
        );
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let mut bytes = Tip {
            height: Height(1),
            hash: BlockHash::from_byte_array([2; 32]),
        }
        .encode();
        bytes.push(0);
        assert_eq!(Tip::decode(&bytes), Err(CodecError::TrailingBytes(1)));
    }

    #[test]
    fn invalid_utf8_pool_is_rejected() {
        let rec = BlockRecord {
            height: Height(1),
            size: 1,
            weight: 1,
            tx_count: 1,
            median_time: 1,
            stats: None,
            pool: Some("ab".into()),
            coinbase: None,
            weighted_avg: false,
            fine_rates: true,
        };
        let mut bytes = rec.encode();
        let last = bytes.len() - 1;
        bytes[last] = 0xff;
        assert!(BlockRecord::decode(&bytes).is_err());
    }

    #[test]
    fn coinbase_info_keeps_bounded_identification_data() {
        let op_return = [0x6a_u8, 0x04, 0xaa, 0x21, 0xa9, 0xed];
        let empty: [u8; 0] = [];
        let too_long = [0x51_u8; 35];
        let valid: Vec<Vec<u8>> = (0_u8..12)
            .map(|i| {
                [0x00_u8, 0x14]
                    .into_iter()
                    .chain(std::iter::repeat_n(i, 20))
                    .collect()
            })
            .collect();
        let mut outputs: Vec<&[u8]> = vec![&op_return[..], &empty[..], &too_long[..]];
        outputs.extend(valid.iter().map(Vec::as_slice));
        let coinbase = CoinbaseInfo::new(&[7_u8; 150], outputs);
        assert_eq!(coinbase.script_sig, vec![7_u8; MAX_COINBASE_SCRIPT_SIG]);
        assert_eq!(
            coinbase.payouts,
            valid.into_iter().take(8).collect::<Vec<Vec<u8>>>()
        );
    }

    #[test]
    fn coinbase_record_roundtrips_with_and_without_data() {
        let with_data = BlockRecord {
            height: Height(1),
            size: 1,
            weight: 1,
            tx_count: 1,
            median_time: 1,
            stats: None,
            pool: None,
            coinbase: Some(CoinbaseInfo::new(
                &[3_u8; 50],
                [&[0x00, 0x14][..], &[0x01; 34][..]],
            )),
            weighted_avg: false,
            fine_rates: true,
        };
        let without_data = BlockRecord {
            height: Height(1),
            size: 1,
            weight: 1,
            tx_count: 1,
            median_time: 1,
            stats: None,
            pool: Some("ab".into()),
            coinbase: None,
            weighted_avg: false,
            fine_rates: true,
        };
        for record in [with_data, without_data] {
            assert_eq!(
                BlockRecord::decode(&record.encode()).expect("decodes"),
                record
            );
        }
    }

    /// Bytes as written before the coinbase and weighted-average flags existed: an exact record
    /// with a pool still decodes, and reads back as needing a new average.
    #[test]
    fn block_record_written_by_an_older_version_still_decodes() {
        let current = BlockRecord {
            stats: Some(BlockStats {
                fees: 5,
                subsidy: 6,
                fee_rate_avg: 1.5,
                fee_rate_percentiles: [1.0; 5],
                fee_rate_min: 1.0,
                fee_rate_max: 2.0,
                total_out: 7,
                inputs: 1,
                outputs: 2,
                exact: true,
            }),
            pool: Some("ab".into()),
            fine_rates: false,
            ..record(None)
        };
        let mut old = vec![RECORD_VERSION, FLAG_STATS | FLAG_POOL | FLAG_EXACT];
        old.extend_from_slice(&current.encode()[2..]);
        let decoded = BlockRecord::decode(&old).expect("decodes");
        assert_eq!(decoded, current);
        assert!(!decoded.weighted_avg && !decoded.fine_rates);
        let healed = BlockRecord {
            weighted_avg: true,
            fine_rates: true,
            ..current
        };
        assert_eq!(BlockRecord::decode(&healed.encode()), Ok(healed));
    }

    fn record(coinbase: Option<CoinbaseInfo>) -> BlockRecord {
        BlockRecord {
            height: Height(1),
            size: 1,
            weight: 1,
            tx_count: 1,
            median_time: 1,
            stats: None,
            pool: None,
            coinbase,
            weighted_avg: false,
            fine_rates: true,
        }
    }

    #[test]
    fn coinbase_decode_rejects_overlong_script_sig() {
        let record = record(Some(CoinbaseInfo {
            script_sig: vec![1_u8; MAX_COINBASE_SCRIPT_SIG + 1],
            payouts: Vec::new(),
        }));
        assert!(BlockRecord::decode(&record.encode()).is_err());
    }

    #[test]
    fn coinbase_decode_rejects_too_many_payouts() {
        let record = record(Some(CoinbaseInfo {
            script_sig: Vec::new(),
            payouts: (0..MAX_PAYOUTS + 1).map(|_| vec![0x01_u8; 22]).collect(),
        }));
        assert!(BlockRecord::decode(&record.encode()).is_err());
    }

    #[test]
    fn coinbase_decode_rejects_overlong_payout() {
        let record = record(Some(CoinbaseInfo {
            script_sig: Vec::new(),
            payouts: vec![vec![0x01_u8; MAX_PAYOUT_SCRIPT_LEN + 1]],
        }));
        assert!(BlockRecord::decode(&record.encode()).is_err());
    }
}
