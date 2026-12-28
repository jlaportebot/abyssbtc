//! `ABTX` v1 binary transaction lists (see `docs/API.md`).
//!
//! Layout, all little-endian: a 16-byte header (magic, version, count,
//! flags), then `n` u32 vsizes, `n` f32 fee rates and `n` 32-byte txids in
//! display byte order, for `16 + 40 n` bytes in total. Two optional sections follow when asked
//! for: the output values (flag bit 1) and the in-list spends (flag bit 2). With flag bit 3 the
//! txids and both sections are omitted: header, vsizes and fee rates, `16 + 8 n` bytes.

use crate::api::TxPack;
use crate::Txid;
use bitcoin::hashes::Hash;
use thiserror::Error;

/// `ABTX` magic bytes.
const MAGIC: &[u8; 4] = b"ABTX";
/// Supported format version.
const VERSION: u32 = 1;
/// Flag bit 0: fee rates are ancestor-package (effective) rates.
const FLAG_EFFECTIVE_RATES: u32 = 1;
/// Flag bit 1: output values follow the txids, `u32 low[n]` then `u32 high[n]`.
const FLAG_VALUES: u32 = 2;
/// Flag bit 2: `u32 m` and `m` pairs `(u32 parent, u32 child)` follow.
const FLAG_LINKS: u32 = 4;
/// Flag bit 3: no txids (and no optional sections), for clients that only draw sizes and rates.
const FLAG_NO_TXIDS: u32 = 8;
/// Every flag this version knows.
const KNOWN_FLAGS: u32 = FLAG_EFFECTIVE_RATES | FLAG_VALUES | FLAG_LINKS | FLAG_NO_TXIDS;
/// Bytes of one transaction's vsize and rate.
const RATE_LEN: usize = 8;
/// Bytes of one spend pair.
const PAIR_LEN: usize = 8;
/// Size of the fixed header in bytes.
const HEADER_LEN: usize = 16;
/// Bytes contributed by one transaction: 4 (vsize) + 4 (rate) + 32 (txid).
const TX_LEN: usize = 40;

/// Why an `ABTX` payload was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TxPackError {
    #[error("ABTX payload is {actual} bytes, expected at least {expected}")]
    Short { expected: usize, actual: usize },
    #[error("bad ABTX magic {0:?}, expected \"ABTX\"")]
    BadMagic([u8; 4]),
    #[error("unsupported ABTX version {version}, expected {VERSION}")]
    BadVersion { version: u32 },
    #[error("unsupported ABTX flags {flags:08x}; only bits 0 to 3, and not 3 with 1 or 2")]
    BadFlags { flags: u32 },
    #[error("ABTX length mismatch: expected {expected} bytes, got {actual}")]
    BadLength { expected: usize, actual: usize },
}

/// The optional sections of an `ABTX` payload.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sections {
    /// Output values (`TxPack::values`).
    pub values: bool,
    /// In-list spends (`TxPack::spends`).
    pub links: bool,
}

/// Encode `pack` as `ABTX` v1 without optional sections: exactly `16 + 40 n` bytes.
#[must_use]
pub fn encode_txpack(pack: &TxPack) -> Vec<u8> {
    encode_txpack_with(pack, Sections::default())
}

/// Encode `pack` as `ABTX` v1 with the `sections` asked for, without reallocating.
#[must_use]
pub fn encode_txpack_with(pack: &TxPack, sections: Sections) -> Vec<u8> {
    let n = pack.txids.len();
    let count = u32::try_from(n).expect("ABTX pack exceeds u32::MAX transactions");
    let mut out = Vec::with_capacity(encoded_len(pack, sections));
    let flags = u32::from(pack.effective_rates)
        | (u32::from(sections.values) * FLAG_VALUES)
        | (u32::from(sections.links) * FLAG_LINKS);
    out.extend_from_slice(MAGIC);
    put_u32s(&mut out, [VERSION, count, flags]);
    put_u32s(&mut out, pack.vsizes.iter().copied());
    put_u32s(&mut out, pack.fee_rates.iter().map(|r| r.to_bits()));
    for txid in &pack.txids {
        out.extend_from_slice(&display_order(txid));
    }
    if sections.values {
        // The low halves, then the high halves, so that both can be viewed as `u32` arrays.
        put_u32s(&mut out, pack.values.iter().map(|v| *v as u32));
        put_u32s(&mut out, pack.values.iter().map(|v| (*v >> 32) as u32));
    }
    if sections.links {
        let pairs = u32::try_from(pack.spends.len()).expect("fewer spends than u32::MAX");
        put_u32s(&mut out, [pairs]);
        put_u32s(&mut out, pack.spends.iter().flat_map(|&(p, c)| [p, c]));
    }
    out
}

/// Encode only the vsizes and fee rates of `pack` (flag bit 3): exactly `16 + 8 n` bytes.
#[must_use]
pub fn encode_txpack_rates(pack: &TxPack) -> Vec<u8> {
    let n = pack.vsizes.len();
    let count = u32::try_from(n).expect("ABTX pack exceeds u32::MAX transactions");
    let mut out = Vec::with_capacity(HEADER_LEN + RATE_LEN * n);
    let flags = u32::from(pack.effective_rates) | FLAG_NO_TXIDS;
    out.extend_from_slice(MAGIC);
    put_u32s(&mut out, [VERSION, count, flags]);
    put_u32s(&mut out, pack.vsizes.iter().copied());
    put_u32s(&mut out, pack.fee_rates.iter().map(|r| r.to_bits()));
    out
}

fn encoded_len(pack: &TxPack, sections: Sections) -> usize {
    let mut len = HEADER_LEN + TX_LEN * pack.txids.len();
    if sections.values {
        len += 8 * pack.values.len();
    }
    if sections.links {
        len += 4 + PAIR_LEN * pack.spends.len();
    }
    len
}

fn put_u32s(out: &mut Vec<u8>, values: impl IntoIterator<Item = u32>) {
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

/// `txid` in display byte order: the internal byte array reversed, so hex
/// encoding it matches the human-readable txid string.
fn display_order(txid: &Txid) -> [u8; 32] {
    let mut bytes = txid.to_byte_array();
    bytes.reverse();
    bytes
}

/// Decode and validate an `ABTX` v1 payload, optional sections included.
///
/// # Errors
/// [`TxPackError`] describes every rejection reason.
pub fn decode_txpack(bytes: &[u8]) -> Result<TxPack, TxPackError> {
    let (_version, flags, count) = read_header(bytes)?;
    let has_txids = flags & FLAG_NO_TXIDS == 0;
    if !has_txids && flags & (FLAG_VALUES | FLAG_LINKS) != 0 {
        return Err(TxPackError::BadFlags { flags });
    }
    let tx_len = if has_txids { TX_LEN } else { RATE_LEN };
    let mut end = HEADER_LEN + tx_len * count;
    let values_at = end;
    if flags & FLAG_VALUES != 0 {
        end += 8 * count;
    }
    let links_at = end;
    let pairs = read_pair_count(bytes, links_at, flags)?;
    if flags & FLAG_LINKS != 0 {
        end += 4 + PAIR_LEN * pairs;
    }
    check_len(bytes, end)?;
    let values = match flags & FLAG_VALUES {
        0 => Vec::new(),
        _ => read_values(bytes, values_at, count)?,
    };
    let spends = read_spends(bytes, links_at + 4, pairs);
    Ok(TxPack {
        vsizes: read_u32s(bytes, HEADER_LEN, count)?,
        fee_rates: read_f32s(bytes, HEADER_LEN + 4 * count, count)?,
        txids: match has_txids {
            true => read_txids(bytes, HEADER_LEN + RATE_LEN * count, count)?,
            false => Vec::new(),
        },
        effective_rates: flags & FLAG_EFFECTIVE_RATES != 0,
        values,
        spends,
    })
}

/// The `count` spend pairs starting at `offset` (length validated).
fn read_spends(bytes: &[u8], offset: usize, count: usize) -> Vec<(u32, u32)> {
    (0..count)
        .map(|i| offset + PAIR_LEN * i)
        .map(|at| {
            let parent = u32::from_le_bytes(array::<4>(bytes, at));
            (parent, u32::from_le_bytes(array::<4>(bytes, at + 4)))
        })
        .collect()
}

fn check_len(bytes: &[u8], expected: usize) -> Result<(), TxPackError> {
    if bytes.len() == expected {
        return Ok(());
    }
    Err(TxPackError::BadLength {
        expected,
        actual: bytes.len(),
    })
}

/// The `m` of the spends section, zero when there is none.
fn read_pair_count(bytes: &[u8], at: usize, flags: u32) -> Result<usize, TxPackError> {
    if flags & FLAG_LINKS == 0 {
        return Ok(0);
    }
    if bytes.len() < at + 4 {
        return Err(TxPackError::BadLength {
            expected: at + 4,
            actual: bytes.len(),
        });
    }
    Ok(u32::from_le_bytes(array::<4>(bytes, at)) as usize)
}

fn read_values(bytes: &[u8], at: usize, count: usize) -> Result<Vec<u64>, TxPackError> {
    let low = read_u32s(bytes, at, count)?;
    let high = read_u32s(bytes, at + 4 * count, count)?;
    let join = |(low, high)| u64::from(high) << 32 | u64::from(low);
    Ok(low.into_iter().zip(high).map(join).collect())
}

/// Copy `N` bytes out of `bytes` at `offset` (offset bounded by the caller).
fn array<const N: usize>(bytes: &[u8], offset: usize) -> [u8; N] {
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[offset..offset + N]);
    out
}

/// Check and read the 16-byte header.
fn read_header(bytes: &[u8]) -> Result<(u32, u32, usize), TxPackError> {
    if bytes.len() < HEADER_LEN {
        return Err(TxPackError::Short {
            expected: HEADER_LEN,
            actual: bytes.len(),
        });
    }
    if &bytes[0..4] != MAGIC {
        return Err(TxPackError::BadMagic(array::<4>(bytes, 0)));
    }
    let version = u32::from_le_bytes(array::<4>(bytes, 4));
    if version != VERSION {
        return Err(TxPackError::BadVersion { version });
    }
    let flags = u32::from_le_bytes(array::<4>(bytes, 12));
    if flags & !KNOWN_FLAGS != 0 {
        return Err(TxPackError::BadFlags { flags });
    }
    let count = u32::from_le_bytes(array::<4>(bytes, 8)) as usize;
    Ok((version, flags, count))
}

/// Read `count` little-endian u32s starting at `offset` (length validated).
fn read_u32s(bytes: &[u8], offset: usize, count: usize) -> Result<Vec<u32>, TxPackError> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset + 4 * i;
        out.push(u32::from_le_bytes(array::<4>(bytes, base)));
    }
    Ok(out)
}

/// Read `count` little-endian f32s starting at `offset` (length validated).
fn read_f32s(bytes: &[u8], offset: usize, count: usize) -> Result<Vec<f32>, TxPackError> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset + 4 * i;
        out.push(f32::from_le_bytes(array::<4>(bytes, base)));
    }
    Ok(out)
}

/// Read `count` txids in display byte order starting at `offset`
/// (length validated).
fn read_txids(bytes: &[u8], offset: usize, count: usize) -> Result<Vec<Txid>, TxPackError> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset + 32 * i;
        let mut raw = array::<32>(bytes, base);
        raw.reverse();
        out.push(Txid::from_byte_array(raw));
    }
    Ok(out)
}

#[cfg(test)]
mod section_tests {
    use super::*;

    fn pack() -> TxPack {
        TxPack {
            txids: vec![
                Txid::from_byte_array([1; 32]),
                Txid::from_byte_array([2; 32]),
            ],
            vsizes: vec![100, 200],
            fee_rates: vec![1.0, 2.0],
            effective_rates: true,
            values: vec![5, (7 << 32) + 9],
            spends: vec![(0, 1)],
        }
    }

    fn words(bytes: &[u8]) -> Vec<u32> {
        bytes
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect()
    }

    #[test]
    fn without_sections_the_bytes_are_those_of_version_one() {
        let bytes = encode_txpack(&pack());
        assert_eq!(bytes.len(), 16 + 40 * 2);
        assert_eq!(words(&bytes[12..16]), [1]);
    }

    #[test]
    fn values_then_spends_follow_the_txids() {
        let both = Sections {
            values: true,
            links: true,
        };
        let bytes = encode_txpack_with(&pack(), both);
        assert_eq!(words(&bytes[12..16]), [7]);
        assert_eq!(words(&bytes[96..]), [5, 9, 0, 7, 1, 0, 1]);
        assert_eq!(decode_txpack(&bytes).expect("decodes"), pack());
    }

    #[test]
    fn each_section_can_be_sent_alone() {
        let only_links = Sections {
            values: false,
            links: true,
        };
        let out = decode_txpack(&encode_txpack_with(&pack(), only_links)).expect("decodes");
        assert_eq!((out.values.len(), out.spends), (0, vec![(0, 1)]));
        let only_values = Sections {
            values: true,
            links: false,
        };
        let out = decode_txpack(&encode_txpack_with(&pack(), only_values)).expect("decodes");
        assert_eq!((out.values, out.spends.len()), (pack().values, 0));
    }

    #[test]
    fn an_unknown_flag_is_rejected() {
        let mut bytes = encode_txpack(&pack());
        bytes[12] |= 16;
        let err = decode_txpack(&bytes).expect_err("flag 4");
        assert!(matches!(err, TxPackError::BadFlags { .. }), "{err}");
    }

    #[test]
    fn a_rates_only_pack_has_no_txids_and_keeps_the_rate_kind() {
        let bytes = encode_txpack_rates(&pack());
        assert_eq!(bytes.len(), 16 + 8 * 2);
        let out = decode_txpack(&bytes).expect("decodes");
        assert!(out.txids.is_empty());
        assert!(out.effective_rates);
        assert_eq!(
            (out.vsizes, out.fee_rates),
            (pack().vsizes, pack().fee_rates)
        );
    }

    #[test]
    fn omitted_txids_exclude_the_optional_sections() {
        for section in [2, 4] {
            let mut bytes = encode_txpack_rates(&pack());
            bytes[12] |= section;
            let err = decode_txpack(&bytes).expect_err("section without txids");
            assert!(matches!(err, TxPackError::BadFlags { .. }), "{err}");
        }
    }

    #[test]
    fn a_cut_off_spends_section_is_rejected() {
        let both = Sections {
            values: true,
            links: true,
        };
        let bytes = encode_txpack_with(&pack(), both);
        for cut in [1, 8, 12] {
            let short = &bytes[..bytes.len() - cut];
            let err = decode_txpack(short).expect_err("short");
            assert!(matches!(err, TxPackError::BadLength { .. }), "{err}");
        }
    }
}
