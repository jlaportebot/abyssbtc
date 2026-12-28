//! The stored form of one replacement: a version byte, both sides and the replaced parent of
//! an evicted descendant. The time is in the key.

use crate::mempool::replacements::{Replacement, VersionFacts};
use abyss_core::Txid;
use abyss_store::codec::{put_varint, Reader};
use abyss_store::CodecError;
use bitcoin::hashes::Hash;

const RECORD_VERSION: u8 = 1;
const HASH_LEN: usize = 32;
const SIGNALLED: u64 = 1;

fn put_txid(buf: &mut Vec<u8>, txid: &Txid) {
    buf.extend_from_slice(&txid.to_byte_array());
}

fn put_side(buf: &mut Vec<u8>, side: &VersionFacts) {
    put_txid(buf, &side.txid);
    // Zero stands for unknown.
    put_varint(buf, side.fee.map_or(0, |fee| fee.saturating_add(1)));
    put_varint(buf, u64::from(side.vsize));
    put_varint(buf, side.value_out);
    put_varint(buf, u64::from(side.first_seen));
    put_varint(buf, u64::from(side.signalled) * SIGNALLED);
}

/// The stored form of `record`.
pub(crate) fn encode(record: &Replacement) -> Vec<u8> {
    let mut buf = vec![RECORD_VERSION];
    put_side(&mut buf, &record.old);
    put_side(&mut buf, &record.new);
    if let Some(parent) = &record.evicted_with {
        put_txid(&mut buf, parent);
    }
    buf
}

fn txid(reader: &mut Reader<'_>) -> Result<Txid, CodecError> {
    let mut bytes = [0u8; HASH_LEN];
    for byte in &mut bytes {
        *byte = reader.u8("txid")?;
    }
    Ok(Txid::from_byte_array(bytes))
}

fn side(reader: &mut Reader<'_>) -> Result<VersionFacts, CodecError> {
    Ok(VersionFacts {
        txid: txid(reader)?,
        fee: reader.varint("fee")?.checked_sub(1),
        vsize: reader.varint_u32("vsize")?,
        value_out: reader.varint("value_out")?,
        first_seen: reader.varint_u32("first_seen")?,
        signalled: reader.varint("flags")? & SIGNALLED != 0,
    })
}

/// The record stored at time `at`.
pub(crate) fn decode(at: u32, bytes: &[u8]) -> Result<Replacement, CodecError> {
    let mut reader = Reader::new(bytes);
    if reader.u8("version")? != RECORD_VERSION {
        return Err(CodecError::InvalidValue("unknown replacement version"));
    }
    let old = side(&mut reader)?;
    let new = side(&mut reader)?;
    let evicted_with = match reader.remaining() {
        0 => None,
        _ => Some(txid(&mut reader)?),
    };
    reader.finish()?;
    Ok(Replacement {
        at,
        old,
        new,
        evicted_with,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side_of(n: u8, fee: Option<u64>) -> VersionFacts {
        VersionFacts {
            txid: Txid::from_byte_array([n; 32]),
            fee,
            vsize: 141,
            value_out: 2_100_000_000_000_000,
            first_seen: 1_798_000_000,
            signalled: n % 2 == 1,
        }
    }

    #[test]
    fn a_record_survives_encoding_with_and_without_its_optional_parts() {
        for (fee, evicted_with) in [
            (None, None),
            (Some(0), Some(Txid::from_byte_array([7; 32]))),
        ] {
            let record = Replacement {
                at: 5,
                old: side_of(1, Some(1_234)),
                new: side_of(2, fee),
                evicted_with,
            };
            assert_eq!(decode(5, &encode(&record)), Ok(record));
        }
    }

    #[test]
    fn bad_bytes_are_refused() {
        let record = Replacement {
            at: 5,
            old: side_of(1, Some(1)),
            new: side_of(2, Some(2)),
            evicted_with: None,
        };
        let good = encode(&record);
        assert!(decode(5, &good[..good.len() - 1]).is_err());
        assert!(decode(5, &[9]).is_err());
        assert!(decode(5, &[]).is_err());
        let mut long = good;
        long.extend_from_slice(&[0; 33]);
        assert!(decode(5, &long).is_err());
    }
}
