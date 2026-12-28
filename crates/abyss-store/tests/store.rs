//! Behavioural tests of the store on real RocksDB in temp dirs.

mod common;

use abyss_core::{
    api::{AuditTx, BlockAudit, BlockStats},
    BlockHash, Height, OutPoint,
};
use abyss_store::{
    AddressScan, Outspend, Record, Store, StoreConfig, StoreError, Tip, SCHEMA_VERSION,
};
use bitcoin::hashes::Hash;
use common::*;
use std::sync::Arc;
use tempfile::TempDir;

fn open(dir: &TempDir) -> Store {
    Store::open(dir.path(), small_config()).expect("open")
}

fn small_config() -> StoreConfig {
    StoreConfig {
        budget_bytes: 20 * 1024 * 1024 * 1024,
        cache_bytes: 8 * 1024 * 1024,
    }
}

fn scan(as_of: u32) -> AddressScan {
    AddressScan {
        as_of_height: as_of,
        complete: true,
        scanned_heights: 3,
        total_heights: 3,
    }
}

#[test]
fn returns_none_for_unknown_keys() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    assert!(store.get_tx(&txid(1)).unwrap().is_none());
    assert!(store.block(&block_hash(1)).unwrap().is_none());
    assert!(store.block_tx_list(&block_hash(1)).unwrap().is_none());
    assert!(store
        .outspend(&OutPoint {
            txid: txid(1),
            vout: 0
        })
        .unwrap()
        .is_none());
    assert!(store.address_all(&script(1)).unwrap().is_none());
    assert!(store.tip().unwrap().is_none());
    assert!(store
        .address_newest_page(&script(1), None, 10)
        .unwrap()
        .is_empty());
}

#[test]
fn bundle_roundtrips_and_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let hash;
    {
        let store = open(&dir);
        hash = put_bundle(&store, 100, 1300, 250);
        store
            .set_tip(Tip {
                height: Height(100),
                hash,
            })
            .unwrap();
        store
            .put_headers(&[(Height(0), [7u8; 80]), (Height(1), [8u8; 80])])
            .unwrap();
    }
    let store = open(&dir);
    assert_eq!(
        store.block(&hash).unwrap().unwrap(),
        block_record(100, 1300)
    );
    let rows = store.block_tx_list(&hash).unwrap().unwrap();
    assert_eq!(rows.len(), 1300);
    assert_eq!(rows[1299], tx_row((100u64 << 20) + 1299));
    let tx = store.get_tx(&txid((100u64 << 20) + 5)).unwrap().unwrap();
    assert_eq!(tx, tx_record((100u64 << 20) + 5, 100, 5, 250));
    assert_eq!(store.tip().unwrap().unwrap().height, Height(100));
    assert_eq!(store.load_headers().unwrap(), vec![[7u8; 80], [8u8; 80]]);
}

#[test]
fn tx_list_pages_cross_chunk_boundaries() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let hash = put_bundle(&store, 5, 1100, 100);
    let all = store.block_tx_list(&hash).unwrap().unwrap();
    let page = store.block_tx_page(&hash, 500, 30).unwrap().unwrap();
    assert_eq!(page, all[500..530]);
    assert_eq!(
        store.block_tx_page(&hash, 1090, 50).unwrap().unwrap(),
        all[1090..]
    );
    assert!(store
        .block_tx_page(&hash, 5000, 10)
        .unwrap()
        .unwrap()
        .is_empty());
}

#[test]
fn empty_block_still_has_a_tx_list() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let hash = block_hash(9);
    store
        .put_block_bundle(&hash, &block_record(9, 0), &[], &[])
        .unwrap();
    assert_eq!(store.block_tx_list(&hash).unwrap(), Some(Vec::new()));
}

#[test]
fn headers_load_stops_at_a_gap() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let headers: Vec<_> = [0u32, 1, 2, 4]
        .iter()
        .map(|h| (Height(*h), [*h as u8; 80]))
        .collect();
    store.put_headers(&headers).unwrap();
    assert_eq!(store.load_headers().unwrap().len(), 3);
    assert_eq!(store.header(Height(4)).unwrap(), Some([4u8; 80]));
}

#[test]
fn refuses_a_database_with_another_schema_version() {
    let dir = TempDir::new().unwrap();
    drop(open(&dir));
    {
        let names = rocksdb::DB::list_cf(&rocksdb::Options::default(), dir.path()).unwrap();
        let db = rocksdb::DB::open_cf(&rocksdb::Options::default(), dir.path(), &names).unwrap();
        db.put(b"schema", (SCHEMA_VERSION + 1).to_le_bytes())
            .unwrap();
    }
    match Store::open(dir.path(), small_config()) {
        Err(StoreError::SchemaMismatch { found, supported }) => {
            assert_eq!((found, supported), (SCHEMA_VERSION + 1, SCHEMA_VERSION));
        }
        other => panic!("expected SchemaMismatch, got {other:?}"),
    }
}

#[test]
fn corrupt_stored_value_is_an_error_not_a_panic() {
    let dir = TempDir::new().unwrap();
    {
        let store = open(&dir);
        store.put_txs(&[(txid(1), tx_record(1, 1, 0, 50))]).unwrap();
    }
    {
        let names = rocksdb::DB::list_cf(&rocksdb::Options::default(), dir.path()).unwrap();
        let db = rocksdb::DB::open_cf(&rocksdb::Options::default(), dir.path(), &names).unwrap();
        let cf = db.cf_handle("txs").unwrap();
        db.put_cf(cf, txid(1).to_byte_array(), [1u8, 3, 200])
            .unwrap();
    }
    let store = open(&dir);
    assert!(matches!(
        store.get_tx(&txid(1)),
        Err(StoreError::Codec { .. })
    ));
}

#[test]
fn outspends_for_tx_returns_one_slot_per_output() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let spend = |n: u64, vin: u32| Outspend {
        spender: txid(n),
        vin,
        height: 50 + vin,
    };
    store
        .put_outspends(&[
            (
                OutPoint {
                    txid: txid(1),
                    vout: 0,
                },
                spend(10, 0),
            ),
            (
                OutPoint {
                    txid: txid(1),
                    vout: 2,
                },
                spend(11, 1),
            ),
            (
                OutPoint {
                    txid: txid(1),
                    vout: 7,
                },
                spend(12, 2),
            ),
            (
                OutPoint {
                    txid: txid(2),
                    vout: 1,
                },
                spend(13, 3),
            ),
        ])
        .unwrap();
    let got = store.outspends_for_tx(&txid(1), 4).unwrap();
    assert_eq!(
        got,
        vec![Some(spend(10, 0)), None, Some(spend(11, 1)), None]
    );
    assert_eq!(store.outspends_for_tx(&txid(1), 0).unwrap(), vec![]);
    assert_eq!(
        store
            .outspend(&OutPoint {
                txid: txid(2),
                vout: 1
            })
            .unwrap(),
        Some(spend(13, 3))
    );
}

#[test]
fn address_history_chunks_paginate_and_append_across_boundaries() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let sh = script(1);
    let total = 150_000u32;
    let mut expected = Vec::new();
    for start in (0..total).step_by(10_000) {
        let batch: Vec<_> = (start..start + 10_000)
            .map(|i| entry(i / 3, i % 3))
            .collect();
        expected.extend(batch.iter().copied());
        store
            .address_append(&sh, scan(start / 3), &batch, &[])
            .unwrap();
    }
    let all = store.address_all(&sh).unwrap().unwrap();
    assert_eq!(all.entries, expected);
    let mut cursor = None;
    let mut seen = Vec::new();
    loop {
        let page = store.address_newest_page(&sh, cursor, 777).unwrap();
        let Some(last) = page.last() else { break };
        cursor = Some((last.height, last.tx_pos));
        seen.extend(page);
    }
    seen.reverse();
    assert_eq!(seen, expected);
    assert_eq!(
        store.address_newest_page(&sh, None, 5).unwrap(),
        expected[expected.len() - 5..]
            .iter()
            .rev()
            .copied()
            .collect::<Vec<_>>()
    );
}

#[test]
fn appending_older_and_duplicate_entries_keeps_order_without_duplicates() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let sh = script(2);
    let newer: Vec<_> = (100..1300).map(|h| entry(h, 0)).collect();
    store.address_append(&sh, scan(1300), &newer, &[]).unwrap();
    let older: Vec<_> = (0..100).map(|h| entry(h, 1)).collect();
    let mut changed = entry(1299, 0);
    changed.spent = 77;
    let mut batch = older.clone();
    batch.push(changed);
    store.address_append(&sh, scan(1300), &batch, &[]).unwrap();
    let all = store.address_all(&sh).unwrap().unwrap().entries;
    assert_eq!(all.len(), 1300);
    assert!(all
        .windows(2)
        .all(|w| (w[0].height, w[0].tx_pos) < (w[1].height, w[1].tx_pos)));
    assert_eq!(all.last().unwrap().spent, 77);
    assert_eq!(&all[..100], &older[..]);
}

#[test]
fn funded_outpoints_track_spend_status() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let sh = script(3);
    let outs: Vec<_> = (0..1200u64).map(|n| funded((n / 10) as u32, n)).collect();
    store.address_append(&sh, scan(200), &[], &outs).unwrap();
    let spend = Outspend {
        spender: txid(999_999),
        vin: 1,
        height: 300,
    };
    let marked = store
        .address_mark_spent(
            &sh,
            &[
                (outs[1100].outpoint, spend),
                (
                    OutPoint {
                        txid: txid(5_000_000),
                        vout: 0,
                    },
                    spend,
                ),
            ],
        )
        .unwrap();
    assert_eq!(marked, 1);
    let all = store.address_all(&sh).unwrap().unwrap();
    assert_eq!(all.outpoints[1100].spent, Some(spend));
    assert_eq!(
        all.outpoints.iter().filter(|o| o.spent.is_some()).count(),
        1
    );
    assert_eq!(store.address_mark_spent(&script(404), &[]).unwrap(), 0);
}

#[test]
fn rollback_removes_exactly_the_records_above_the_height() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let hashes: Vec<BlockHash> = (1..=6).map(|h| put_bundle(&store, h, 20, 80)).collect();
    let headers: Vec<_> = (0..=6u32).map(|h| (Height(h), [h as u8; 80])).collect();
    store.put_headers(&headers).unwrap();
    store
        .set_tip(Tip {
            height: Height(6),
            hash: hashes[5],
        })
        .unwrap();
    let sp = |h: u32| Outspend {
        spender: txid(u64::from(h)),
        vin: 0,
        height: h,
    };
    let ops: Vec<_> = (1..=6u32)
        .map(|h| {
            (
                OutPoint {
                    txid: txid(1000 + u64::from(h)),
                    vout: 0,
                },
                sp(h),
            )
        })
        .collect();
    store.put_outspends(&ops).unwrap();
    let sh = script(7);
    let entries: Vec<_> = (1..=6).map(|h| entry(h, 0)).collect();
    let mut outs: Vec<_> = (1..=6u32).map(|h| funded(h, u64::from(h))).collect();
    outs[0].spent = Some(sp(5));
    outs[1].spent = Some(sp(2));
    store.address_append(&sh, scan(6), &entries, &outs).unwrap();
    let report = store.rollback_above(Height(3)).unwrap();
    assert_eq!(
        (
            report.blocks,
            report.txs,
            report.outspends,
            report.addresses
        ),
        (3, 60, 3, 1)
    );
    for (i, hash) in hashes.iter().enumerate() {
        assert_eq!(
            store.block(hash).unwrap().is_some(),
            i < 3,
            "block {}",
            i + 1
        );
        assert_eq!(store.block_tx_list(hash).unwrap().is_some(), i < 3);
        let first_tx = txid((u64::from(i as u32 + 1) << 20) + 7);
        assert_eq!(store.get_tx(&first_tx).unwrap().is_some(), i < 3);
    }
    for (i, (op, _)) in ops.iter().enumerate() {
        assert_eq!(store.outspend(op).unwrap().is_some(), i < 3);
    }
    let rec = store.address_all(&sh).unwrap().unwrap();
    assert_eq!(
        rec.entries.iter().map(|e| e.height).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(rec.outpoints.len(), 3);
    assert_eq!(
        rec.outpoints[0].spent, None,
        "spend at height 5 is reverted"
    );
    assert_eq!(rec.outpoints[1].spent, Some(sp(2)));
    assert_eq!(rec.scan.as_of_height, 3);
    assert_eq!(store.load_headers().unwrap().len(), 4);
    assert_eq!(store.tip().unwrap().unwrap().height, Height(3));
    assert_eq!(
        store.rollback_above(Height(3)).unwrap(),
        Default::default(),
        "second rollback finds nothing"
    );
    assert_eq!(store.stats().unwrap().txs, 60);
}

#[test]
fn rollback_deletes_an_address_with_nothing_left_and_truncates_big_histories() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let (small, big) = (script(10), script(11));
    store
        .address_append(&small, scan(900), &[entry(900, 0)], &[])
        .unwrap();
    let batch: Vec<_> = (0..3000).map(|i| entry(i / 2, i % 2)).collect();
    store.address_append(&big, scan(1500), &batch, &[]).unwrap();
    store.rollback_above(Height(700)).unwrap();
    assert!(store.address_all(&small).unwrap().is_none());
    let all = store.address_all(&big).unwrap().unwrap().entries;
    assert_eq!(all.len(), 1402);
    assert_eq!(all.last().unwrap().height, 700);
    assert_eq!(
        store.address_newest_page(&big, None, 1).unwrap()[0].height,
        700
    );
    store
        .address_append(&big, scan(701), &[entry(701, 0)], &[])
        .unwrap();
    assert_eq!(
        store.address_all(&big).unwrap().unwrap().entries.len(),
        1403
    );
}

#[test]
fn gc_evicts_oldest_first_and_stays_within_budget() {
    let dir = TempDir::new().unwrap();
    let budget = 400_000u64;
    let store = Store::open(
        dir.path(),
        StoreConfig {
            budget_bytes: budget,
            cache_bytes: 4 << 20,
        },
    )
    .unwrap();
    store.put_headers(&[(Height(0), [1u8; 80])]).unwrap();
    store
        .set_tip(Tip {
            height: Height(0),
            hash: block_hash(0),
        })
        .unwrap();
    for h in 1..=40u32 {
        put_bundle(&store, h, 10, 1000);
    }
    let stats = store.stats().unwrap();
    assert!(stats.bytes <= budget, "{} > {budget}", stats.bytes);
    assert!(
        stats.bytes > budget / 2,
        "evicted far too much: {}",
        stats.bytes
    );
    assert!(store.block(&block_hash(1)).unwrap().is_none());
    assert!(store.get_tx(&txid(1 << 20)).unwrap().is_none());
    assert!(store.block_tx_list(&block_hash(1)).unwrap().is_none());
    assert!(store.block(&block_hash(40)).unwrap().is_some());
    let oldest_alive = (1..=40u32)
        .find(|h| store.block(&block_hash(*h)).unwrap().is_some())
        .unwrap();
    assert!(
        (oldest_alive..=40).all(|h| store.block(&block_hash(h)).unwrap().is_some()),
        "survivors must be a newest suffix"
    );
    assert!(store
        .get_tx(&txid((u64::from(oldest_alive) << 20) + 3))
        .unwrap()
        .is_some());
    assert_eq!(
        store.load_headers().unwrap().len(),
        1,
        "headers are never evicted"
    );
    assert_eq!(
        store.tip().unwrap().unwrap().height,
        Height(0),
        "meta is never evicted"
    );
}

#[test]
fn gc_evicts_stale_addresses_but_keeps_recently_appended_ones() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(
        dir.path(),
        StoreConfig {
            budget_bytes: 150_000,
            cache_bytes: 4 << 20,
        },
    )
    .unwrap();
    let old = script(1);
    store
        .address_append(
            &old,
            scan(1),
            &(0..300).map(|h| entry(h, 0)).collect::<Vec<_>>(),
            &[],
        )
        .unwrap();
    let hot = script(2);
    store
        .address_append(&hot, scan(1), &[entry(1, 0)], &[])
        .unwrap();
    for h in 1..=30u32 {
        put_bundle(&store, h, 8, 600);
        store
            .address_append(&hot, scan(h), &[entry(h + 1, 0)], &[])
            .unwrap();
    }
    assert!(
        store.address_all(&old).unwrap().is_none(),
        "stale address evicted"
    );
    assert!(
        store.address_all(&hot).unwrap().is_some(),
        "address with newer writes survives"
    );
    assert!(store.stats().unwrap().bytes <= 150_000);
}

#[test]
fn stats_count_entries_per_kind() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    put_bundle(&store, 1, 7, 100);
    store
        .put_outspends(&[(
            OutPoint {
                txid: txid(1),
                vout: 0,
            },
            Outspend {
                spender: txid(2),
                vin: 0,
                height: 1,
            },
        )])
        .unwrap();
    store
        .address_append(&script(1), scan(1), &[entry(1, 0)], &[])
        .unwrap();
    let stats = store.stats().unwrap();
    assert_eq!(
        (stats.blocks, stats.txs, stats.outspends, stats.addresses),
        (1, 7, 1, 1)
    );
    assert!(stats.bytes > 700);
}

#[test]
fn concurrent_readers_see_consistent_data_while_one_writer_appends() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(open(&dir));
    put_bundle(&store, 1, 50, 100);
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for _ in 0..300 {
                    let tx = store
                        .get_tx(&txid((1u64 << 20) + 3))
                        .unwrap()
                        .expect("always present");
                    assert_eq!(tx.confirmation.unwrap().height, 1);
                    let entries = store
                        .address_all(&script(1))
                        .unwrap()
                        .map_or(0, |a| a.entries.len());
                    assert!(entries <= 600);
                }
            })
        })
        .collect();
    for h in 2..=20u32 {
        put_bundle(&store, h, 30, 100);
        let batch: Vec<_> = (0..30).map(|i| entry(h, i)).collect();
        store
            .address_append(&script(1), scan(h), &batch, &[])
            .unwrap();
    }
    for reader in readers {
        reader.join().unwrap();
    }
    assert_eq!(
        store
            .address_all(&script(1))
            .unwrap()
            .unwrap()
            .entries
            .len(),
        19 * 30
    );
}

#[test]
fn tip_roundtrips_through_its_codec() {
    let tip = Tip {
        height: Height(977_000),
        hash: BlockHash::from_byte_array([9; 32]),
    };
    assert_eq!(Tip::decode(&tip.encode()).unwrap(), tip);
}

#[test]
fn update_block_record_rewrites_stats_without_touching_rows() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let hash = put_bundle(&store, 100, 1300, 250);
    let rows_before = store.block_tx_list(&hash).unwrap().unwrap();
    assert_eq!(rows_before.len(), 1300);

    let mut record = store.block(&hash).unwrap().unwrap();
    let exact = BlockStats {
        fees: 42,
        subsidy: 312_500_000,
        fee_rate_avg: 1.25,
        fee_rate_percentiles: [0.5, 1.0, 2.5, 4.0, 8.0],
        fee_rate_min: 0.5,
        fee_rate_max: 8.0,
        total_out: 7_000,
        inputs: 11,
        outputs: 19,
        exact: true,
    };
    record.stats = Some(exact.clone());
    assert!(store.update_block_record(&hash, &record).unwrap());
    let got = store.block(&hash).unwrap().unwrap();
    assert_eq!(got.stats, Some(exact));
    // The tx list is untouched: every row is still readable.
    assert_eq!(store.block_tx_list(&hash).unwrap().unwrap(), rows_before);

    // Rewriting a record that does not exist is a no-op.
    let missing = block_hash(4242);
    let mut gone = record.clone();
    gone.height = Height(4242);
    assert!(!store.update_block_record(&missing, &gone).unwrap());
    assert!(store.block(&missing).unwrap().is_none());
}

#[test]
fn block_records_scans_every_stored_record() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir);
    let one = put_bundle(&store, 10, 3, 250);
    let two = put_bundle(&store, 20, 7, 250);
    let three = put_bundle(&store, 30, 0, 250);

    let records: Vec<_> = store.block_records().unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(
        records,
        vec![
            (one, store.block(&one).unwrap().unwrap()),
            (two, store.block(&two).unwrap().unwrap()),
            (three, store.block(&three).unwrap().unwrap()),
        ]
    );
    // An empty store yields an empty series.
    let empty = open(&TempDir::new().unwrap());
    assert!(empty.block_records().unwrap().is_empty());
}

fn audit_at(height: u32, hash: BlockHash) -> BlockAudit {
    BlockAudit {
        height,
        hash,
        projected_at: 100 + height,
        audited_at: 101 + height,
        projected_txs: 3,
        projected_vsize: 600,
        projected_fees: 459,
        mined_txs: 2,
        matched_txs: 1,
        match_rate: 66.67,
        missing_count: 2,
        missing: vec![
            AuditTx {
                txid: txid(2),
                vsize: 141,
                fee_rate: 31.5,
            },
            AuditTx {
                txid: txid(3),
                vsize: 110,
                fee_rate: 22.5,
            },
        ],
        not_projected: vec![1, 3],
        unseen: vec![3],
    }
}

#[test]
fn block_audit_roundtrips_and_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let hash = block_hash(7);
    let audit = audit_at(7, hash);
    {
        let store = open(&dir);
        store.put_block_audit(Height(7), &hash, &audit).unwrap();
        let got = store.block_audit(&hash).unwrap().unwrap();
        assert_eq!(got, audit);
    }
    // Reopen: the audit is still readable.
    {
        let store = open(&dir);
        let got = store.block_audit(&hash).unwrap().unwrap();
        assert_eq!(got, audit);
    }
    // Unknown hash -> None.
    {
        let store = open(&dir);
        assert!(store.block_audit(&block_hash(4242)).unwrap().is_none());
    }
}

#[test]
fn rollback_above_removes_block_audits_above_the_fork() {
    let dir = TempDir::new().unwrap();
    {
        let store = open(&dir);
        store
            .put_block_audit(Height(7), &block_hash(7), &audit_at(7, block_hash(7)))
            .unwrap();
        store
            .put_block_audit(Height(8), &block_hash(8), &audit_at(8, block_hash(8)))
            .unwrap();
        store
            .put_block_audit(Height(9), &block_hash(9), &audit_at(9, block_hash(9)))
            .unwrap();
    }
    {
        let store = open(&dir);
        store.rollback_above(Height(8)).unwrap();
        assert!(store.block_audit(&block_hash(7)).unwrap().is_some());
        assert!(store.block_audit(&block_hash(8)).unwrap().is_some());
        assert!(store.block_audit(&block_hash(9)).unwrap().is_none());
    }
    // Reopen: the rollback is durable.
    {
        let store = open(&dir);
        assert!(store.block_audit(&block_hash(7)).unwrap().is_some());
        assert!(store.block_audit(&block_hash(8)).unwrap().is_some());
        assert!(store.block_audit(&block_hash(9)).unwrap().is_none());
    }
}
