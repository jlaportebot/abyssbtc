//! Encoding and decoding of the small P2P control messages.

use bitcoin::block::Header;
use bitcoin::consensus::deserialize;
use bitcoin::hashes::{sha256d, Hash, HashEngine};
use bitcoin::{BlockHash, Txid, Wtxid};
use std::time::{SystemTime, UNIX_EPOCH};

/// Protocol version we announce (wtxid relay, addrv2).
pub(crate) const PROTOCOL_VERSION: i32 = 70016;
/// Our user agent.
pub(crate) const USER_AGENT: &str = "/abyss:0.2.0/";
/// Block header length.
pub(crate) const HEADER_SIZE: usize = 80;
/// Most items Core puts in one `inv`/`getdata`.
const MAX_INV_ITEMS: u64 = 50_000;
/// Most headers in one `headers` message.
const MAX_HEADERS: u64 = 2_000;
/// Wire size of an inventory entry.
const INV_ITEM_LEN: usize = 36;
/// Wire size of a network address in a `version` message (services + ip + port).
const NET_ADDR_LEN: usize = 26;
/// Flag OR-ed into inv types to request witness serialization.
const WITNESS_FLAG: u32 = 0x4000_0000;
/// `MSG_TX`.
pub(crate) const MSG_TX: u32 = 1;
/// `MSG_BLOCK`.
pub(crate) const MSG_BLOCK: u32 = 2;
/// `MSG_WTX` (BIP339).
pub(crate) const MSG_WTX: u32 = 5;
/// `MSG_WITNESS_TX`.
pub(crate) const MSG_WITNESS_TX: u32 = MSG_TX | WITNESS_FLAG;
/// `MSG_WITNESS_BLOCK`.
pub(crate) const MSG_WITNESS_BLOCK: u32 = MSG_BLOCK | WITNESS_FLAG;
const TYPE_MASK: u32 = !WITNESS_FLAG;
const SEGWIT_MARKER: [u8; 2] = [0x00, 0x01];
const OUTPOINT_LEN: usize = 36;
const SEQUENCE_LEN: usize = 4;
const VALUE_LEN: usize = 8;
const TX_VERSION_LEN: usize = 4;
const LOCKTIME_LEN: usize = 4;

/// Malformed message payload.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum MsgError {
    /// Ran past the end of the payload.
    #[error("message truncated")]
    Truncated,
    /// A count exceeded the protocol limit.
    #[error("{what} count {count} exceeds limit")]
    TooMany {
        /// Item kind.
        what: &'static str,
        /// Declared count.
        count: u64,
    },
    /// Header bytes did not parse.
    #[error("invalid block header")]
    InvalidHeader,
}

/// Forward-only byte reader.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(crate) fn take(&mut self, len: usize) -> Result<&'a [u8], MsgError> {
        let end = self.pos.checked_add(len).ok_or(MsgError::Truncated)?;
        let slice = self.data.get(self.pos..end).ok_or(MsgError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], MsgError> {
        Ok(self.take(N)?.try_into().expect("take returned N bytes"))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, MsgError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, MsgError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub(crate) fn varint(&mut self) -> Result<u64, MsgError> {
        let [first] = self.array::<1>()?;
        match first {
            0xfd => Ok(u64::from(u16::from_le_bytes(self.array()?))),
            0xfe => Ok(u64::from(self.u32()?)),
            0xff => self.u64(),
            small => Ok(u64::from(small)),
        }
    }

    pub(crate) fn varlen(&mut self) -> Result<usize, MsgError> {
        usize::try_from(self.varint()?).map_err(|_| MsgError::Truncated)
    }

    fn pos(&self) -> usize {
        self.pos
    }
}

fn put_varint(out: &mut Vec<u8>, value: u64) {
    match value {
        0..=0xfc => out.push(value as u8),
        0xfd..=0xffff => {
            out.push(0xfd);
            out.extend_from_slice(&(value as u16).to_le_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(0xfe);
            out.extend_from_slice(&(value as u32).to_le_bytes());
        }
        _ => {
            out.push(0xff);
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
}

/// Seconds since the epoch.
pub(crate) fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Nanoseconds since the epoch, used to seed nonces.
pub(crate) fn nonce_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
}

/// Payload of our `version` message.
pub(crate) fn version_payload(nonce: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(100);
    out.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&(unix_time() as i64).to_le_bytes());
    out.extend_from_slice(&[0u8; NET_ADDR_LEN]);
    out.extend_from_slice(&[0u8; NET_ADDR_LEN]);
    out.extend_from_slice(&nonce.to_le_bytes());
    put_varint(&mut out, USER_AGENT.len() as u64);
    out.extend_from_slice(USER_AGENT.as_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.push(1);
    out
}

/// The parts of the peer's `version` we use.
#[derive(Debug, Clone)]
pub(crate) struct PeerVersion {
    pub version: i32,
    pub services: u64,
    pub user_agent: String,
    pub start_height: i32,
}

/// Parse a `version` payload.
pub(crate) fn parse_version(payload: &[u8]) -> Result<PeerVersion, MsgError> {
    let mut r = Reader::new(payload);
    let version = r.u32()? as i32;
    let services = r.u64()?;
    r.take(8)?;
    r.take(NET_ADDR_LEN)?;
    r.take(NET_ADDR_LEN)?;
    r.take(8)?;
    let len = r.varlen()?;
    let user_agent = String::from_utf8_lossy(r.take(len)?).into_owned();
    let start_height = r.u32()? as i32;
    Ok(PeerVersion {
        version,
        services,
        user_agent,
        start_height,
    })
}

/// An inventory entry with the witness flag stripped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvItem {
    pub kind: u32,
    pub hash: [u8; 32],
}

/// Parse an `inv` / `notfound` / `getdata` payload.
pub(crate) fn parse_inv(payload: &[u8]) -> Result<Vec<InvItem>, MsgError> {
    let mut r = Reader::new(payload);
    let count = r.varint()?;
    if count > MAX_INV_ITEMS {
        return Err(MsgError::TooMany { what: "inv", count });
    }
    if (count as usize) * INV_ITEM_LEN > payload.len() {
        return Err(MsgError::Truncated);
    }
    let mut items = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = r.u32()? & TYPE_MASK;
        items.push(InvItem {
            kind,
            hash: r.array()?,
        });
    }
    Ok(items)
}

/// Payload of a `getdata` for `(type, hash)` pairs (type includes any witness flag).
pub(crate) fn encode_getdata(items: &[(u32, [u8; 32])]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + items.len() * INV_ITEM_LEN);
    put_varint(&mut out, items.len() as u64);
    for (kind, hash) in items {
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(hash);
    }
    out
}

/// Payload of a `getheaders`.
pub(crate) fn encode_getheaders(locator: &[BlockHash], stop: Option<BlockHash>) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + locator.len() * 32 + 32);
    out.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    put_varint(&mut out, locator.len() as u64);
    for hash in locator {
        out.extend_from_slice(&hash.to_byte_array());
    }
    out.extend_from_slice(&stop.map_or([0u8; 32], |h| h.to_byte_array()));
    out
}

/// Parse a `headers` payload.
pub(crate) fn parse_headers(payload: &[u8]) -> Result<Vec<Header>, MsgError> {
    let mut r = Reader::new(payload);
    let count = r.varint()?;
    if count > MAX_HEADERS {
        return Err(MsgError::TooMany {
            what: "headers",
            count,
        });
    }
    let mut headers = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let bytes = r.take(HEADER_SIZE)?;
        headers.push(deserialize(bytes).map_err(|_| MsgError::InvalidHeader)?);
        r.varint()?;
    }
    Ok(headers)
}

/// Block hash of a serialized block (hash of its first 80 bytes).
pub(crate) fn block_hash_of(block: &[u8]) -> Option<BlockHash> {
    let header = block.get(..HEADER_SIZE)?;
    Some(BlockHash::from_byte_array(
        sha256d::Hash::hash(header).to_byte_array(),
    ))
}

fn skip_inputs_outputs(r: &mut Reader<'_>) -> Result<(), MsgError> {
    for _ in 0..r.varint()? {
        r.take(OUTPOINT_LEN)?;
        let script_len = r.varlen()?;
        r.take(script_len)?;
        r.take(SEQUENCE_LEN)?;
    }
    for _ in 0..r.varint()? {
        r.take(VALUE_LEN)?;
        let script_len = r.varlen()?;
        r.take(script_len)?;
    }
    Ok(())
}

fn skip_witness(r: &mut Reader<'_>, inputs: u64) -> Result<(), MsgError> {
    for _ in 0..inputs {
        for _ in 0..r.varint()? {
            let item_len = r.varlen()?;
            r.take(item_len)?;
        }
    }
    Ok(())
}

fn input_count(raw: &[u8], body_start: usize) -> Result<u64, MsgError> {
    Reader::new(raw.get(body_start..).ok_or(MsgError::Truncated)?).varint()
}

/// Txid and wtxid of a serialized transaction, without building a `Transaction`.
pub(crate) fn tx_ids(raw: &[u8]) -> Result<(Txid, Wtxid), MsgError> {
    let wtxid = Wtxid::from_byte_array(sha256d::Hash::hash(raw).to_byte_array());
    let has_witness = raw.get(TX_VERSION_LEN..TX_VERSION_LEN + 2) == Some(&SEGWIT_MARKER[..]);
    if !has_witness {
        return Ok((Txid::from_byte_array(wtxid.to_byte_array()), wtxid));
    }
    let body_start = TX_VERSION_LEN + SEGWIT_MARKER.len();
    let inputs = input_count(raw, body_start)?;
    let mut r = Reader::new(raw);
    r.take(body_start)?;
    skip_inputs_outputs(&mut r)?;
    let body_end = r.pos();
    skip_witness(&mut r, inputs)?;
    let locktime = r.take(LOCKTIME_LEN)?;
    let mut engine = sha256d::Hash::engine();
    engine.input(&raw[..TX_VERSION_LEN]);
    engine.input(&raw[body_start..body_end]);
    engine.input(locktime);
    let txid = Txid::from_byte_array(sha256d::Hash::from_engine(engine).to_byte_array());
    Ok((txid, wtxid))
}
