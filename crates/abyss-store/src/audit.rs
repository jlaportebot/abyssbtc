//! The stored form of a block audit.
//!
//! An audit counts every transaction that was projected and not mined, and lists the first
//! [`AUDIT_MISSING_LIMIT`] of them. Version 1 stored the count only, so the length of the list has
//! to be derived from it; version 2 stores both.

use crate::codec::{put_varint, Reader};
use crate::error::CodecError;
use abyss_core::api::{AuditTx, BlockAudit};
use abyss_core::{BlockHash, Txid};
use bitcoin::hashes::Hash;

const VERSION_COUNT_ONLY: u8 = 1;
const VERSION: u8 = 2;
/// [`AUDIT_MISSING_LIMIT`] while version 1 was written. Fixed, whatever that constant becomes.
const LISTED_IN_VERSION_1: u32 = 1_000;
/// Smallest encoded sizes, used to bound the lists: txid, vsize and rate; a varint.
const MIN_ENTRY_LEN: usize = 32 + 1 + 4;
const MIN_POSITION_LEN: usize = 1;

type Decoded<T> = Result<T, CodecError>;

/// Version byte, then all fields in a fixed order, the lists with their lengths.
pub(crate) fn encode(audit: &BlockAudit, buf: &mut Vec<u8>) {
    buf.push(VERSION);
    put_scalars(audit, buf);
    put_varint(buf, audit.missing.len() as u64);
    put_lists(audit, buf);
}

fn put_scalars(audit: &BlockAudit, buf: &mut Vec<u8>) {
    put_varint(buf, u64::from(audit.height));
    buf.extend_from_slice(&audit.hash.to_byte_array());
    put_varint(buf, u64::from(audit.projected_at));
    put_varint(buf, u64::from(audit.audited_at));
    put_varint(buf, u64::from(audit.projected_txs));
    put_varint(buf, audit.projected_vsize);
    put_varint(buf, audit.projected_fees);
    put_varint(buf, u64::from(audit.mined_txs));
    put_varint(buf, u64::from(audit.matched_txs));
    buf.extend_from_slice(&audit.match_rate.to_le_bytes());
    put_varint(buf, u64::from(audit.missing_count));
}

fn put_lists(audit: &BlockAudit, buf: &mut Vec<u8>) {
    for m in &audit.missing {
        buf.extend_from_slice(&m.txid.to_byte_array());
        put_varint(buf, u64::from(m.vsize));
        buf.extend_from_slice(&m.fee_rate.to_le_bytes());
    }
    put_positions(buf, &audit.not_projected);
    put_positions(buf, &audit.unseen);
}

fn put_positions(buf: &mut Vec<u8>, positions: &[u32]) {
    put_varint(buf, positions.len() as u64);
    for &p in positions {
        put_varint(buf, u64::from(p));
    }
}

/// Decode what [`encode`] or an earlier build wrote.
pub(crate) fn decode(bytes: &[u8]) -> Decoded<BlockAudit> {
    let mut r = Reader::new(bytes);
    let version = r.u8("version")?;
    if !matches!(version, VERSION_COUNT_ONLY | VERSION) {
        return Err(CodecError::UnsupportedVersion {
            record: "block audit",
            found: version,
        });
    }
    let mut audit = read_scalars(&mut r)?;
    let listed = if version == VERSION_COUNT_ONLY {
        audit.missing_count.min(LISTED_IN_VERSION_1) as usize
    } else {
        r.count(MIN_ENTRY_LEN, "missing")?
    };
    audit.missing = (0..listed)
        .map(|_| read_entry(&mut r))
        .collect::<Decoded<_>>()?;
    audit.not_projected = read_positions(&mut r)?;
    audit.unseen = read_positions(&mut r)?;
    r.finish()?;
    Ok(audit)
}

/// Every field but the lists, which stay empty.
fn read_scalars(r: &mut Reader<'_>) -> Decoded<BlockAudit> {
    Ok(BlockAudit {
        height: r.varint_u32("height")?,
        hash: BlockHash::from_byte_array(r.array::<32>("hash")?),
        projected_at: r.varint_u32("projected_at")?,
        audited_at: r.varint_u32("audited_at")?,
        projected_txs: r.varint_u32("projected_txs")?,
        projected_vsize: r.varint("projected_vsize")?,
        projected_fees: r.varint("projected_fees")?,
        mined_txs: r.varint_u32("mined_txs")?,
        matched_txs: r.varint_u32("matched_txs")?,
        match_rate: f64::from_le_bytes(r.array::<8>("match_rate")?),
        missing_count: r.varint_u32("missing_count")?,
        missing: Vec::new(),
        not_projected: Vec::new(),
        unseen: Vec::new(),
    })
}

fn read_entry(r: &mut Reader<'_>) -> Decoded<AuditTx> {
    Ok(AuditTx {
        txid: Txid::from_byte_array(r.array::<32>("txid")?),
        vsize: r.varint_u32("vsize")?,
        fee_rate: f32::from_le_bytes(r.array::<4>("fee_rate")?),
    })
}

fn read_positions(r: &mut Reader<'_>) -> Decoded<Vec<u32>> {
    let count = r.count(MIN_POSITION_LEN, "positions")?;
    (0..count).map(|_| r.varint_u32("position")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use abyss_core::api::AUDIT_MISSING_LIMIT;

    fn audit(missing_count: u32) -> BlockAudit {
        let listed = missing_count.min(AUDIT_MISSING_LIMIT as u32);
        BlockAudit {
            height: 981_325,
            hash: BlockHash::from_byte_array([7; 32]),
            projected_at: 1_798_000_000,
            audited_at: 1_798_000_600,
            projected_txs: 4_000,
            projected_vsize: 997_000,
            projected_fees: 790_814,
            mined_txs: 574,
            matched_txs: 100,
            match_rate: 2.5,
            missing_count,
            missing: (0..listed)
                .map(|n| AuditTx {
                    txid: Txid::from_byte_array([n as u8; 32]),
                    vsize: 141 + n,
                    fee_rate: 0.0125,
                })
                .collect(),
            not_projected: vec![1, 300, 70_000],
            unseen: vec![300],
        }
    }

    fn encoded(audit: &BlockAudit) -> Vec<u8> {
        let mut buf = Vec::new();
        encode(audit, &mut buf);
        buf
    }

    fn encoded_as_version_1(audit: &BlockAudit) -> Vec<u8> {
        let mut buf = vec![VERSION_COUNT_ONLY];
        put_scalars(audit, &mut buf);
        put_lists(audit, &mut buf);
        buf
    }

    #[test]
    fn an_audit_that_lists_fewer_than_it_counts_reads_back() {
        for missing_count in [0, 1, LISTED_IN_VERSION_1, LISTED_IN_VERSION_1 + 1, 3_900] {
            let audit = audit(missing_count);
            assert_eq!(decode(&encoded(&audit)).expect("version 2"), audit);
            let old = encoded_as_version_1(&audit);
            assert_eq!(decode(&old).expect("version 1"), audit);
        }
    }

    #[test]
    fn a_damaged_audit_is_an_error() {
        let whole = encoded(&audit(3));
        for len in 0..whole.len() {
            assert!(decode(&whole[..len]).is_err(), "cut at {len}");
        }
        let mut unknown = whole;
        unknown[0] = VERSION + 1;
        assert!(matches!(
            decode(&unknown),
            Err(CodecError::UnsupportedVersion { found, .. }) if found == VERSION + 1
        ));
    }
}
