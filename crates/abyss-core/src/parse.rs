//! Zero-copy views over serialized transactions and blocks.
//!
//! [`parse_tx`] and [`parse_block`] walk the bytes once, validate every length
//! and remember where the sections live. Nothing is copied: scripts, witness
//! data and whole transactions stay borrowed from the input. Transaction ids
//! are hashed straight from the byte ranges (version, inputs, outputs,
//! locktime) without re-serializing.

use bitcoin::block::Header;
use bitcoin::hashes::Hash;
use sha2::{Digest, Sha256};

use crate::hash::{BlockHash, OutPoint, Txid, Wtxid};

/// Serialized block header length.
pub const HEADER_LEN: usize = 80;
const VERSION_LEN: usize = 4;
const LOCKTIME_LEN: usize = 4;
const SEQUENCE_LEN: usize = 4;
const OUTPOINT_LEN: usize = 36;
const TXID_LEN: usize = 32;
const VALUE_LEN: usize = 8;
const SEGWIT_MARKER: u8 = 0x00;
const SEGWIT_FLAG: u8 = 0x01;
const SEGWIT_HEADER_LEN: usize = 2;
/// Smallest possible input: outpoint, empty script length byte, sequence.
const MIN_INPUT_LEN: usize = OUTPOINT_LEN + 1 + SEQUENCE_LEN;
/// Smallest possible output: value and empty script length byte.
const MIN_OUTPUT_LEN: usize = VALUE_LEN + 1;
/// Smallest possible transaction (version, one-byte counts, locktime).
const MIN_TX_LEN: usize = VERSION_LEN + 1 + 1 + LOCKTIME_LEN;
const COMPACT_U16_TAG: u8 = 0xfd;
const COMPACT_U32_TAG: u8 = 0xfe;
const COMPACT_U64_TAG: u8 = 0xff;
const NULL_VOUT: [u8; 4] = [0xff; 4];
const WITNESS_SCALE_FACTOR: u64 = 4;

/// Why a byte slice is not a valid serialization.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The input ended while reading `what`.
    #[error("unexpected end of data while reading {what}")]
    UnexpectedEof {
        /// The field being read.
        what: &'static str,
    },
    /// Bytes remained after a complete value.
    #[error("{count} trailing bytes after a complete value")]
    TrailingBytes {
        /// Number of unused bytes.
        count: usize,
    },
    /// A compact size used more bytes than necessary.
    #[error("non-canonical compact size encoding")]
    NonCanonicalCompactSize,
    /// A declared item count cannot fit in the remaining bytes.
    #[error("{what} count {count} cannot fit in the remaining {remaining} bytes")]
    CountTooLarge {
        /// The counted item.
        what: &'static str,
        /// Declared count.
        count: u64,
        /// Bytes left.
        remaining: usize,
    },
    /// The marker byte was zero but the segwit flag was not `0x01`.
    #[error("invalid segwit flag byte {flag:#04x}")]
    BadSegwitFlag {
        /// The byte found after the marker.
        flag: u8,
    },
    /// A segwit serialization in which every witness stack is empty.
    #[error("superfluous witness record")]
    SuperfluousWitness,
    /// The 80 byte block header did not decode.
    #[error("invalid block header")]
    BadHeader,
    /// The input is larger than the 4 GiB the offsets can address.
    #[error("input of {len} bytes is too large")]
    TooLarge {
        /// Input length.
        len: usize,
    },
}

type Result<T> = std::result::Result<T, ParseError>;

/// Bounds-checked forward reader.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8], pos: usize) -> Self {
        Self { buf, pos }
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, len: usize, what: &'static str) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.buf.len());
        let end = end.ok_or(ParseError::UnexpectedEof { what })?;
        let out = &self.buf[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn byte(&mut self, what: &'static str) -> Result<u8> {
        let byte = *self
            .buf
            .get(self.pos)
            .ok_or(ParseError::UnexpectedEof { what })?;
        self.pos += 1;
        Ok(byte)
    }

    fn compact_size(&mut self, what: &'static str) -> Result<u64> {
        let tag = self.byte(what)?;
        let (value, min) = match tag {
            COMPACT_U16_TAG => (u64::from(u16::from_le_bytes(self.array(what)?)), 0xfd),
            COMPACT_U32_TAG => (u64::from(u32::from_le_bytes(self.array(what)?)), 0x1_0000),
            COMPACT_U64_TAG => (u64::from_le_bytes(self.array(what)?), 0x1_0000_0000),
            small => return Ok(u64::from(small)),
        };
        if value < min {
            return Err(ParseError::NonCanonicalCompactSize);
        }
        Ok(value)
    }

    fn array<const N: usize>(&mut self, what: &'static str) -> Result<[u8; N]> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N, what)?);
        Ok(out)
    }

    /// Read an item count and reject counts that cannot fit in the remaining bytes.
    fn count(&mut self, what: &'static str, min_item_len: usize) -> Result<u32> {
        let count = self.compact_size(what)?;
        let fits = count <= (self.remaining() / min_item_len) as u64;
        match u32::try_from(count) {
            Ok(count) if fits => Ok(count),
            _ => Err(ParseError::CountTooLarge {
                what,
                count,
                remaining: self.remaining(),
            }),
        }
    }

    fn skip_var_bytes(&mut self, what: &'static str) -> Result<usize> {
        let len = self.compact_size(what)?;
        let len = usize::try_from(len).map_err(|_| ParseError::UnexpectedEof { what })?;
        self.take(len, what)?;
        Ok(len)
    }

    /// Skip one witness stack and return its item count.
    fn skip_witness_stack(&mut self) -> Result<u32> {
        let items = self.count("witness items", 1)?;
        for _ in 0..items {
            self.skip_var_bytes("witness item")?;
        }
        Ok(items)
    }
}

/// Section offsets of a validated transaction, relative to its first byte.
#[derive(Debug, Clone, Copy)]
struct Layout {
    segwit: bool,
    n_in: u32,
    n_out: u32,
    inputs_off: u32,
    outputs_off: u32,
    outputs_end: u32,
    len: u32,
}

impl Layout {
    fn in_count_off(&self) -> usize {
        if self.segwit {
            VERSION_LEN + SEGWIT_HEADER_LEN
        } else {
            VERSION_LEN
        }
    }
}

fn read_segwit_marker(cur: &mut Cursor<'_>) -> Result<bool> {
    if cur.buf.get(cur.pos) != Some(&SEGWIT_MARKER) {
        return Ok(false);
    }
    cur.pos += 1;
    match cur.byte("segwit flag")? {
        SEGWIT_FLAG => Ok(true),
        flag => Err(ParseError::BadSegwitFlag { flag }),
    }
}

fn skip_inputs(cur: &mut Cursor<'_>, n_in: u32) -> Result<()> {
    for _ in 0..n_in {
        cur.take(OUTPOINT_LEN, "prevout")?;
        cur.skip_var_bytes("scriptSig")?;
        cur.take(SEQUENCE_LEN, "sequence")?;
    }
    Ok(())
}

fn skip_outputs(cur: &mut Cursor<'_>, n_out: u32) -> Result<()> {
    for _ in 0..n_out {
        cur.take(VALUE_LEN, "output value")?;
        cur.skip_var_bytes("scriptPubKey")?;
    }
    Ok(())
}

fn skip_witnesses(cur: &mut Cursor<'_>, n_in: u32) -> Result<()> {
    let mut total_items = 0u64;
    for _ in 0..n_in {
        total_items += u64::from(cur.skip_witness_stack()?);
    }
    if total_items == 0 {
        return Err(ParseError::SuperfluousWitness);
    }
    Ok(())
}

/// Validate one transaction at the start of `buf`; returns its layout.
fn walk_tx(buf: &[u8]) -> Result<Layout> {
    let mut cur = Cursor::new(buf, 0);
    cur.take(VERSION_LEN, "version")?;
    let segwit = read_segwit_marker(&mut cur)?;
    let n_in = cur.count("input", MIN_INPUT_LEN)?;
    let inputs_off = cur.pos;
    skip_inputs(&mut cur, n_in)?;
    let n_out = cur.count("output", MIN_OUTPUT_LEN)?;
    let outputs_off = cur.pos;
    skip_outputs(&mut cur, n_out)?;
    let outputs_end = cur.pos;
    if segwit {
        skip_witnesses(&mut cur, n_in)?;
    }
    cur.take(LOCKTIME_LEN, "locktime")?;
    // Offsets fit u32 because `parse_tx` and `parse_block` bound the input length.
    Ok(Layout {
        segwit,
        n_in,
        n_out,
        inputs_off: inputs_off as u32,
        outputs_off: outputs_off as u32,
        outputs_end: outputs_end as u32,
        len: cur.pos as u32,
    })
}

fn check_addressable(len: usize) -> Result<()> {
    match u32::try_from(len) {
        Ok(_) => Ok(()),
        Err(_) => Err(ParseError::TooLarge { len }),
    }
}

fn sha256d_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    Sha256::digest(hasher.finalize()).into()
}

/// A validated transaction borrowed from serialized bytes.
#[derive(Debug, Clone, Copy)]
pub struct TxView<'a> {
    bytes: &'a [u8],
    layout: Layout,
}

/// Parse a complete serialized transaction; the input must be consumed exactly.
///
/// # Errors
/// [`ParseError`] when the bytes are truncated, malformed or have trailing data.
pub fn parse_tx(bytes: &[u8]) -> Result<TxView<'_>> {
    check_addressable(bytes.len())?;
    let layout = walk_tx(bytes)?;
    let used = layout.len as usize;
    if used != bytes.len() {
        return Err(ParseError::TrailingBytes {
            count: bytes.len() - used,
        });
    }
    Ok(TxView { bytes, layout })
}

impl<'a> TxView<'a> {
    /// Exact serialized bytes of this transaction (witness included).
    #[must_use]
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Transaction version.
    #[must_use]
    pub fn version(&self) -> i32 {
        i32::from_le_bytes([self.bytes[0], self.bytes[1], self.bytes[2], self.bytes[3]])
    }

    /// Locktime field.
    #[must_use]
    pub fn locktime(&self) -> u32 {
        let tail = &self.bytes[self.bytes.len() - LOCKTIME_LEN..];
        u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]])
    }

    /// True for a single input spending the null outpoint.
    #[must_use]
    pub fn is_coinbase(&self) -> bool {
        if self.layout.n_in != 1 {
            return false;
        }
        let start = self.layout.inputs_off as usize;
        let prevout = &self.bytes[start..start + OUTPOINT_LEN];
        prevout[..TXID_LEN].iter().all(|b| *b == 0) && prevout[TXID_LEN..] == NULL_VOUT
    }

    /// True when the serialization carries witness data.
    #[must_use]
    pub fn has_witness(&self) -> bool {
        self.layout.segwit
    }

    /// Number of inputs.
    #[must_use]
    pub fn input_count(&self) -> u32 {
        self.layout.n_in
    }

    /// Number of outputs.
    #[must_use]
    pub fn output_count(&self) -> u32 {
        self.layout.n_out
    }

    /// Total serialized size in bytes.
    #[must_use]
    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    /// Size without marker, flag and witness data.
    #[must_use]
    pub fn base_size(&self) -> usize {
        if !self.layout.segwit {
            return self.bytes.len();
        }
        let witness_len = self.bytes.len() - LOCKTIME_LEN - self.layout.outputs_end as usize;
        self.bytes.len() - SEGWIT_HEADER_LEN - witness_len
    }

    /// BIP141 weight: `base * 3 + total`.
    #[must_use]
    pub fn weight(&self) -> u64 {
        (self.base_size() as u64) * (WITNESS_SCALE_FACTOR - 1) + self.size() as u64
    }

    /// Virtual size: weight divided by four, rounded up.
    #[must_use]
    pub fn vsize(&self) -> u64 {
        self.weight().div_ceil(WITNESS_SCALE_FACTOR)
    }

    /// Transaction id: double SHA-256 of the stripped serialization.
    #[must_use]
    pub fn txid(&self) -> Txid {
        let b = self.bytes;
        if !self.layout.segwit {
            return Txid::from_byte_array(sha256d_parts(&[b]));
        }
        let body = &b[self.layout.in_count_off()..self.layout.outputs_end as usize];
        let digest = sha256d_parts(&[&b[..VERSION_LEN], body, &b[b.len() - LOCKTIME_LEN..]]);
        Txid::from_byte_array(digest)
    }

    /// Witness transaction id: double SHA-256 of the full serialization.
    #[must_use]
    pub fn wtxid(&self) -> Wtxid {
        Wtxid::from_byte_array(sha256d_parts(&[self.bytes]))
    }

    /// Iterate inputs, including each input's witness item count.
    #[must_use]
    pub fn inputs(&self) -> Inputs<'a> {
        Inputs::new(self, true)
    }

    /// Iterate only the spent outpoints (skips witness data, fastest).
    pub fn prevouts(&self) -> impl Iterator<Item = OutPoint> + 'a {
        Inputs::new(self, false).map(|input| input.prevout())
    }

    /// Iterate outputs.
    #[must_use]
    pub fn outputs(&self) -> Outputs<'a> {
        let start = self.layout.outputs_off as usize;
        let end = self.layout.outputs_end as usize;
        Outputs {
            cur: Cursor::new(&self.bytes[..end], start),
            left: self.layout.n_out,
        }
    }

    /// Sum of output values, saturating.
    #[must_use]
    pub fn value_out(&self) -> u64 {
        self.outputs()
            .fold(0u64, |sum, out| sum.saturating_add(out.value()))
    }
}

/// One transaction input.
#[derive(Debug, Clone, Copy)]
pub struct InputView<'a> {
    prevout: &'a [u8],
    script_sig: &'a [u8],
    sequence: u32,
    witness_items: u32,
}

impl<'a> InputView<'a> {
    /// The spent outpoint.
    #[must_use]
    pub fn prevout(&self) -> OutPoint {
        let mut txid = [0u8; TXID_LEN];
        txid.copy_from_slice(&self.prevout[..TXID_LEN]);
        let vout = u32::from_le_bytes([
            self.prevout[32],
            self.prevout[33],
            self.prevout[34],
            self.prevout[35],
        ]);
        OutPoint {
            txid: Txid::from_byte_array(txid),
            vout,
        }
    }

    /// Unlocking script.
    #[must_use]
    pub fn script_sig(&self) -> &'a [u8] {
        self.script_sig
    }

    /// Sequence number.
    #[must_use]
    pub fn sequence(&self) -> u32 {
        self.sequence
    }

    /// Number of witness stack items (always 0 from [`TxView::prevouts`]).
    #[must_use]
    pub fn witness_items(&self) -> u32 {
        self.witness_items
    }
}

/// Iterator over a transaction's inputs.
#[derive(Debug)]
pub struct Inputs<'a> {
    cur: Cursor<'a>,
    witness: Option<Cursor<'a>>,
    left: u32,
}

impl std::fmt::Debug for Cursor<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cursor(pos={}/{})", self.pos, self.buf.len())
    }
}

impl<'a> Inputs<'a> {
    fn new(tx: &TxView<'a>, with_witness: bool) -> Self {
        let layout = &tx.layout;
        let witness = (with_witness && layout.segwit)
            .then(|| Cursor::new(tx.bytes, layout.outputs_end as usize));
        Self {
            cur: Cursor::new(tx.bytes, layout.inputs_off as usize),
            witness,
            left: layout.n_in,
        }
    }

    fn read_input(&mut self) -> Result<InputView<'a>> {
        let prevout = self.cur.take(OUTPOINT_LEN, "prevout")?;
        let len = self.cur.compact_size("scriptSig")?;
        let script_sig = self.cur.take(len as usize, "scriptSig")?;
        let sequence = u32::from_le_bytes(self.cur.array("sequence")?);
        let witness_items = match self.witness.as_mut() {
            Some(witness) => witness.skip_witness_stack()?,
            None => 0,
        };
        Ok(InputView {
            prevout,
            script_sig,
            sequence,
            witness_items,
        })
    }
}

impl<'a> Iterator for Inputs<'a> {
    type Item = InputView<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        self.read_input().ok()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left as usize, Some(self.left as usize))
    }
}

/// One transaction output.
#[derive(Debug, Clone, Copy)]
pub struct OutputView<'a> {
    value: u64,
    script_pubkey: &'a [u8],
}

impl<'a> OutputView<'a> {
    /// Value in satoshis.
    #[must_use]
    pub fn value(&self) -> u64 {
        self.value
    }

    /// Locking script.
    #[must_use]
    pub fn script_pubkey(&self) -> &'a [u8] {
        self.script_pubkey
    }
}

/// Iterator over a transaction's outputs.
#[derive(Debug)]
pub struct Outputs<'a> {
    cur: Cursor<'a>,
    left: u32,
}

impl<'a> Outputs<'a> {
    fn read_output(&mut self) -> Result<OutputView<'a>> {
        let value = u64::from_le_bytes(self.cur.array("output value")?);
        let len = self.cur.compact_size("scriptPubKey")?;
        let script_pubkey = self.cur.take(len as usize, "scriptPubKey")?;
        Ok(OutputView {
            value,
            script_pubkey,
        })
    }
}

impl<'a> Iterator for Outputs<'a> {
    type Item = OutputView<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        self.read_output().ok()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left as usize, Some(self.left as usize))
    }
}

/// Transaction position inside a block.
#[derive(Debug, Clone, Copy)]
struct BlockTx {
    start: u32,
    layout: Layout,
}

/// A validated block borrowed from serialized bytes.
#[derive(Debug)]
pub struct BlockView<'a> {
    bytes: &'a [u8],
    header: Header,
    hash: BlockHash,
    txs: Vec<BlockTx>,
}

/// Parse a complete serialized block (header, count, transactions).
///
/// Every transaction is validated and the input must be consumed exactly.
/// This performs one allocation: the per-transaction offset table.
///
/// # Errors
/// [`ParseError`] when any part is truncated, malformed or followed by extra bytes.
pub fn parse_block(bytes: &[u8]) -> Result<BlockView<'_>> {
    check_addressable(bytes.len())?;
    let header_bytes = bytes.get(..HEADER_LEN).ok_or(ParseError::UnexpectedEof {
        what: "block header",
    })?;
    let header: Header =
        bitcoin::consensus::deserialize(header_bytes).map_err(|_| ParseError::BadHeader)?;
    let hash = BlockHash::from_byte_array(sha256d_parts(&[header_bytes]));
    let mut cur = Cursor::new(bytes, HEADER_LEN);
    let tx_count = cur.count("transaction", MIN_TX_LEN)?;
    let mut txs = Vec::with_capacity(tx_count as usize);
    for _ in 0..tx_count {
        let layout = walk_tx(&bytes[cur.pos..])?;
        txs.push(BlockTx {
            start: cur.pos as u32,
            layout,
        });
        cur.pos += layout.len as usize;
    }
    if cur.remaining() != 0 {
        return Err(ParseError::TrailingBytes {
            count: cur.remaining(),
        });
    }
    Ok(BlockView {
        bytes,
        header,
        hash,
        txs,
    })
}

impl<'a> BlockView<'a> {
    /// Decoded 80 byte header.
    #[must_use]
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Block hash (double SHA-256 of the header bytes).
    #[must_use]
    pub fn block_hash(&self) -> BlockHash {
        self.hash
    }

    /// Number of transactions.
    #[must_use]
    pub fn tx_count(&self) -> u32 {
        self.txs.len() as u32
    }

    /// The raw serialized block.
    #[must_use]
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Transaction at `index`, borrowed from the block bytes.
    #[must_use]
    pub fn tx(&self, index: u32) -> Option<TxView<'a>> {
        self.txs
            .get(index as usize)
            .map(|entry| self.view_of(entry))
    }

    fn view_of(&self, entry: &BlockTx) -> TxView<'a> {
        let start = entry.start as usize;
        TxView {
            bytes: &self.bytes[start..start + entry.layout.len as usize],
            layout: entry.layout,
        }
    }

    /// Iterate `(index, tx)` in block order.
    #[must_use]
    pub fn txs(&self) -> Txs<'_, 'a> {
        Txs {
            block: self,
            next: 0,
        }
    }
}

/// Iterator over a block's transactions.
#[derive(Debug)]
pub struct Txs<'b, 'a> {
    block: &'b BlockView<'a>,
    next: usize,
}

impl<'a> Iterator for Txs<'_, 'a> {
    type Item = (u32, TxView<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.block.txs.get(self.next)?;
        let index = self.next as u32;
        self.next += 1;
        Some((index, self.block.view_of(entry)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.block.txs.len() - self.next;
        (left, Some(left))
    }
}
