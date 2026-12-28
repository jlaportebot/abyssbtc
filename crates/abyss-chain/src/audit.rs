//! Comparing a mined block with the block Abyss projected for it.
//!
//! Pure computation: no I/O, no allocation beyond the result set, no sorting of the whole block.

use abyss_core::api::{AuditTx, BlockAudit, TxPack, AUDIT_MISSING_LIMIT};
use abyss_core::fee::round_rate;
use abyss_core::{BlockHash, Txid};
use bitcoin::hashes::Hash;
use rustc_hash::FxHashMap;
use std::cmp::Ordering;

/// Everything one audit needs (borrowed; no copies of the block or the projection).
pub struct AuditInput<'a> {
    /// Height of the audited block.
    pub height: u32,
    /// Hash of the audited block.
    pub hash: BlockHash,
    /// Unix time (s) of the mempool snapshot the projection came from.
    pub projected_at: u32,
    /// Unix time (s) at which Abyss connected the block.
    pub audited_at: u32,
    /// The projected next block (snapshot `packs[0]`), in selection order.
    pub template: &'a TxPack,
    /// The mined block's txids in block order, coinbase first.
    pub block_txids: &'a [Txid],
}

/// Compare a mined block with its projection. `in_mempool` says whether Abyss' mempool held a txid
/// when the block arrived (before the block's transactions were removed).
#[must_use]
pub fn audit_block(input: &AuditInput<'_>, in_mempool: impl Fn(&Txid) -> bool) -> BlockAudit {
    let template = input.template;
    let (index_of, projected_vsize, projected_fees) = summarize_template(template);

    // matched[i] == template transaction i was mined; set while scanning the block in order.
    let (matched, matched_txs, matched_vsize, mined_txs, not_projected) =
        scan_block(input.block_txids, template, &index_of);

    let missing_count = missing_count(&matched);
    let missing = collect_missing(template, &matched, missing_count);
    let mut unseen = Vec::with_capacity(not_projected.len());
    for &pos in &not_projected {
        if !in_mempool(&input.block_txids[usize::try_from(pos).unwrap_or(usize::MAX)]) {
            unseen.push(pos);
        }
    }

    let match_rate = if projected_vsize == 0 {
        0.0
    } else {
        percent_2dp(matched_vsize as f64 / projected_vsize as f64)
    };

    BlockAudit {
        height: input.height,
        hash: input.hash,
        projected_at: input.projected_at,
        audited_at: input.audited_at,
        projected_txs: u32::try_from(template.txids.len()).unwrap_or(0),
        projected_vsize,
        projected_fees,
        mined_txs,
        matched_txs,
        match_rate,
        missing_count,
        missing,
        not_projected,
        unseen,
    }
}

/// txid -> index in the template, plus the template's total vsize and projected fees.
fn summarize_template(template: &TxPack) -> (FxHashMap<Txid, usize>, u64, u64) {
    let mut index_of =
        FxHashMap::with_capacity_and_hasher(template.txids.len(), Default::default());
    let mut projected_vsize = 0u64;
    let mut projected_fee_sum = 0f64;
    for (i, txid) in template.txids.iter().enumerate() {
        index_of.insert(*txid, i);
        projected_vsize += u64::from(template.vsizes[i]);
        projected_fee_sum += f64::from(template.fee_rates[i]) * template.vsizes[i] as f64;
    }
    (index_of, projected_vsize, projected_fee_sum.floor() as u64)
}

/// Scan the mined block in order (coinbase at position 0 skipped): which template transactions
/// were hit, and which block positions were not projected.
fn scan_block(
    block_txids: &[Txid],
    template: &TxPack,
    index_of: &FxHashMap<Txid, usize>,
) -> (Vec<bool>, u32, u64, u32, Vec<u32>) {
    let mut matched = vec![false; template.txids.len()];
    let mut matched_txs = 0u32;
    let mut matched_vsize = 0u64;
    let mut mined_txs = 0u32;
    let mut not_projected = Vec::new();
    for (pos, txid) in block_txids.iter().enumerate() {
        if pos == 0 {
            continue;
        }
        mined_txs += 1;
        match index_of.get(txid) {
            Some(&i) if !matched[i] => {
                matched[i] = true;
                matched_txs += 1;
                matched_vsize += u64::from(template.vsizes[i]);
            }
            Some(_) => {}
            None => not_projected.push(u32::try_from(pos).unwrap_or(u32::MAX)),
        }
    }
    (
        matched,
        matched_txs,
        matched_vsize,
        mined_txs,
        not_projected,
    )
}

/// Full count of template transactions the block did not include.
fn missing_count(matched: &[bool]) -> u32 {
    matched.iter().filter(|hit| !**hit).count() as u32
}

/// Order of two txids as the API shows them (hex of the reversed bytes), without formatting them.
fn display_order(a: &Txid, b: &Txid) -> Ordering {
    let (a, b) = (a.to_byte_array(), b.to_byte_array());
    a.iter().rev().cmp(b.iter().rev())
}

/// The projected transactions the block did not include, highest fee rate first (ties by txid),
/// truncated to [`AUDIT_MISSING_LIMIT`].
/// `ratio` as a percentage with 2 decimals.
fn percent_2dp(ratio: f64) -> f64 {
    const PER_CENT_HUNDREDTHS: f64 = 10_000.0;
    (ratio * PER_CENT_HUNDREDTHS).round() / 100.0
}

fn collect_missing(template: &TxPack, matched: &[bool], missing_count: u32) -> Vec<AuditTx> {
    let mut missing: Vec<(f32, Txid, u32)> = Vec::with_capacity(missing_count as usize);
    for (i, txid) in template.txids.iter().enumerate() {
        if !matched[i] {
            missing.push((template.fee_rates[i], *txid, template.vsizes[i]));
        }
    }
    missing.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| display_order(&a.1, &b.1))
    });
    missing.truncate(AUDIT_MISSING_LIMIT);
    missing
        .into_iter()
        .map(|(fee_rate, txid, vsize)| AuditTx {
            txid,
            vsize,
            fee_rate: round_rate(f64::from(fee_rate)) as f32,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use abyss_core::hash::txid_prefix;

    fn txid(n: u64) -> Txid {
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(&n.to_le_bytes());
        Txid::from_byte_array(bytes)
    }

    fn pack(entries: Vec<(u32, f32)>) -> TxPack {
        TxPack {
            txids: entries
                .iter()
                .enumerate()
                .map(|(i, _)| txid(i as u64))
                .collect(),
            vsizes: entries.iter().map(|(v, _)| *v).collect(),
            fee_rates: entries.iter().map(|(_, r)| *r).collect(),
            effective_rates: false,
            ..TxPack::default()
        }
    }

    #[test]
    fn coinbase_is_never_counted_or_listed() {
        let input = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &pack(vec![(100, 30.0), (200, 20.0), (300, 10.0)]),
            block_txids: &[txid(999), txid(0), txid(2)],
        };
        let out = audit_block(&input, |_| true);
        assert_eq!(out.mined_txs, 2);
        assert_eq!(out.matched_txs, 2);
        assert!(out.not_projected.is_empty());
        assert!(out.unseen.is_empty());
        assert_eq!(out.missing_count, 1);
        assert_eq!(out.missing.len(), 1);
    }

    #[test]
    fn match_rate_is_by_template_vsize_and_never_nan() {
        let input = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &pack(vec![(100, 30.0), (200, 20.0), (300, 10.0)]),
            block_txids: &[txid(999), txid(0), txid(2)],
        };
        let out = audit_block(&input, |_| true);
        assert_eq!(out.match_rate, 66.67, "400 of 600, 2 decimals");

        let empty = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &pack(vec![]),
            block_txids: &[txid(1), txid(2)],
        };
        let out = audit_block(&empty, |_| true);
        assert_eq!(out.match_rate, 0.0);
        assert_eq!(out.not_projected, vec![1]);
        assert!(out.unseen.is_empty());
    }

    #[test]
    fn missing_rates_have_the_precision_of_every_other_rate() {
        let input = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &pack(vec![(100, 6.270_270_3), (100, 0.012_345_67)]),
            block_txids: &[txid(999)],
        };
        let out = audit_block(&input, |_| true);
        assert_eq!(out.missing[0].fee_rate, 6.27);
        assert_eq!(out.missing[1].fee_rate, 0.0123);
    }

    #[test]
    fn projected_fees_are_floored() {
        let template = pack(vec![(141, 1.5), (110, 2.25)]);
        let input = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &template,
            block_txids: &[txid(999)],
        };
        let out = audit_block(&input, |_| true);
        assert_eq!(out.projected_fees, 459); // floor(141*1.5 + 110*2.25)
        assert_eq!(out.missing_count, 2);
        assert_eq!(out.missing[0].fee_rate, 2.25);
        assert_eq!(out.missing[1].fee_rate, 1.5);
    }

    #[test]
    fn missing_is_capped_and_ordered_by_rate_then_txid() {
        let mut entries = Vec::new();
        for i in 0..1_250u32 {
            entries.push((150, (i % 7 + 1) as f32));
        }
        let input = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &pack(entries),
            block_txids: &[txid(999)], // only the coinbase: nothing mined
        };
        let out = audit_block(&input, |_| true);
        assert_eq!(out.missing_count, 1_250);
        assert_eq!(out.missing.len(), AUDIT_MISSING_LIMIT);
        assert_eq!(out.missing[0].fee_rate, 7.0);
        assert_eq!(out.missing[0].txid, txid(6));
        let mut prev = f32::INFINITY;
        let mut prev_txid = String::new();
        for m in &out.missing {
            let rate_ok =
                m.fee_rate < prev || (m.fee_rate == prev && m.txid.to_string() > prev_txid);
            assert!(rate_ok, "missing order broken at {:?}", m.txid);
            prev = m.fee_rate;
            prev_txid = m.txid.to_string();
        }
    }

    #[test]
    fn unseen_only_covers_not_projected_txids_the_pool_never_held() {
        let input = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &pack(vec![(100, 30.0)]),
            block_txids: &[txid(999), txid(0), txid(5), txid(6)],
        };
        let out = audit_block(&input, |t| *t == txid(5));
        assert_eq!(out.not_projected, vec![2, 3]);
        assert_eq!(out.unseen, vec![3]);
        assert_eq!(out.matched_txs, 1);
        assert_eq!(out.unseen.len(), 1);
    }

    #[test]
    fn missing_entries_are_excluded_from_unseen() {
        // txid 1 is projected and mined; txid 2 projected but missing; txid 3 mined, never projected.
        let input = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &pack(vec![(100, 30.0), (200, 20.0)]),
            block_txids: &[txid(999), txid(0), txid(3)],
        };
        let out = audit_block(&input, |t| *t == txid(3));
        assert_eq!(out.not_projected, vec![2]);
        assert!(out.unseen.is_empty());
        assert_eq!(out.missing_count, 1);
        assert_eq!(out.missing[0].txid, txid(1));
        // txid(1) is projected-and-missing, so it cannot appear in unseen even though the pool holds it.
        assert!(!out.unseen.contains(&1));
    }

    #[test]
    fn large_inputs_ask_the_pool_only_about_unprojected_transactions() {
        let mut entries = Vec::new();
        for i in 0..6_000u32 {
            entries.push((200, (i % 50 + 1) as f32));
        }
        let mut block_txids = vec![txid(999)];
        block_txids.extend((300..6_300u64).map(txid));
        let mut in_pool = [false; 6_400];
        for t in 0..6_200u64 {
            in_pool[t as usize] = true;
        }
        let input = AuditInput {
            height: 1,
            hash: BlockHash::all_zeros(),
            projected_at: 10,
            audited_at: 11,
            template: &pack(entries),
            block_txids: &block_txids,
        };
        let lookups = std::cell::Cell::new(0);
        let out = audit_block(&input, |t| {
            lookups.set(lookups.get() + 1);
            let n = u64::from_le_bytes(t.to_byte_array()[..8].try_into().unwrap_or([0; 8]));
            in_pool[n as usize]
        });
        assert_eq!(lookups.get(), 300, "one pool lookup per unprojected one");
        assert_eq!(out.matched_txs, 5_700);
        assert_eq!(out.missing_count, 300);
        assert_eq!(out.missing.len(), 300);
        assert_eq!(out.not_projected.len(), 300);
        assert_eq!(out.unseen.len(), 100);
    }

    #[test]
    fn txid_prefix_helper_exists() {
        let _ = txid_prefix(&txid(1));
    }
}
