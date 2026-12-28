//! Synthetic electrs-shaped DB: same CF names, options and key layout as electrs 0.11.1.

use abyss_core::hash::{spending_prefix, txid_prefix};
use abyss_core::{Height, ScriptHash};
use abyss_electrs::{ElectrsIndex, IndexError, IndexOptions};
use bitcoin::block::{Header, Version};
use bitcoin::hashes::Hash;
use bitcoin::{BlockHash, CompactTarget, OutPoint, TxMerkleNode, Txid};
use rocksdb::{ColumnFamilyDescriptor, Options, SliceTransform, DB};
use std::path::Path;
use tempfile::TempDir;

const CFS: [&str; 6] = [
    "default", "config", "headers", "txid", "funding", "spending",
];

struct Fixture {
    primary: DB,
    _dir: TempDir,
    primary_path: std::path::PathBuf,
    secondary_path: std::path::PathBuf,
}

fn cf_opts(name: &str) -> Options {
    let mut opts = Options::default();
    opts.set_compression_type(rocksdb::DBCompressionType::Zstd);
    if name != "default" && name != "config" {
        opts.set_prefix_extractor(SliceTransform::create_fixed_prefix(8));
    }
    opts
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let primary_path = dir.path().join("primary");
    let secondary_path = dir.path().join("secondary");
    let mut db_opts = Options::default();
    db_opts.create_if_missing(true);
    db_opts.create_missing_column_families(true);
    let cfs = CFS.map(|name| ColumnFamilyDescriptor::new(name, cf_opts(name)));
    let primary = DB::open_cf_descriptors(&db_opts, &primary_path, cfs).expect("primary");
    Fixture {
        primary,
        _dir: dir,
        primary_path,
        secondary_path,
    }
}

fn row(prefix: [u8; 8], height: u32) -> Vec<u8> {
    let mut key = prefix.to_vec();
    key.extend_from_slice(&height.to_le_bytes());
    key
}

fn put(fx: &Fixture, cf: &str, key: &[u8]) {
    let handle = fx.primary.cf_handle(cf).expect("cf");
    fx.primary.put_cf(handle, key, b"").expect("put");
}

fn flush(fx: &Fixture) {
    for name in CFS {
        let handle = fx.primary.cf_handle(name).expect("cf");
        fx.primary.flush_cf(handle).expect("flush");
    }
}

fn open(fx: &Fixture) -> ElectrsIndex {
    let opts = IndexOptions {
        block_cache_bytes: 8 << 20,
        ..IndexOptions::default()
    };
    ElectrsIndex::open_secondary(&fx.primary_path, &fx.secondary_path, &opts)
        .expect("open secondary")
}

fn txid_of(first: u64, tail: u8) -> Txid {
    let mut bytes = [tail; 32];
    bytes[..8].copy_from_slice(&first.to_be_bytes());
    Txid::from_byte_array(bytes)
}

fn heights(raw: &[u32]) -> Vec<Height> {
    raw.iter().copied().map(Height).collect()
}

fn header(prev: BlockHash, nonce: u32) -> Header {
    Header {
        version: Version::ONE,
        prev_blockhash: prev,
        merkle_root: TxMerkleNode::all_zeros(),
        time: 1_231_006_505 + nonce,
        bits: CompactTarget::from_consensus(0x1d00_ffff),
        nonce,
    }
}

fn put_header(fx: &Fixture, header: &Header) {
    put(fx, "headers", &bitcoin::consensus::serialize(header));
}

#[test]
fn txid_heights_sorts_numerically_not_by_le_bytes() {
    let fx = fixture();
    let txid = txid_of(0x1122_3344_5566_7788, 1);
    // LE byte order of these differs from numeric order: 256 = 00 01 00 00, 1 = 01 00 00 00.
    for height in [256u32, 1, 70_000, 255] {
        put(&fx, "txid", &row(txid_prefix(&txid), height));
    }
    flush(&fx);
    let index = open(&fx);
    let got = index.txid_heights(&txid).expect("lookup");
    assert_eq!(got.to_vec(), heights(&[1, 255, 256, 70_000]));
}

#[test]
fn txid_heights_includes_colliding_prefixes_and_excludes_neighbours() {
    let fx = fixture();
    let txid = txid_of(0x0000_0000_0000_00ff, 1);
    let colliding = txid_of(0x0000_0000_0000_00ff, 2);
    let neighbour = txid_of(0x0000_0000_0000_0100, 1);
    put(&fx, "txid", &row(txid_prefix(&txid), 10));
    put(&fx, "txid", &row(txid_prefix(&colliding), 20));
    put(&fx, "txid", &row(txid_prefix(&neighbour), 30));
    flush(&fx);
    let got = open(&fx).txid_heights(&txid).expect("lookup");
    assert_eq!(got.to_vec(), heights(&[10, 20]));
}

#[test]
fn txid_heights_empty_when_prefix_absent() {
    let fx = fixture();
    put(&fx, "txid", &row([9; 8], 5));
    flush(&fx);
    let got = open(&fx).txid_heights(&txid_of(1, 1)).expect("lookup");
    assert!(got.is_empty());
}

#[test]
fn txid_heights_handles_all_ff_prefix_without_upper_bound() {
    let fx = fixture();
    let txid = txid_of(u64::MAX, 7);
    put(&fx, "txid", &row([0xff; 8], 42));
    flush(&fx);
    assert_eq!(
        open(&fx).txid_heights(&txid).expect("lookup").to_vec(),
        heights(&[42])
    );
}

#[test]
fn funding_heights_is_ascending_and_deduped() {
    let fx = fixture();
    let script_hash = ScriptHash::of(b"p2pk genesis");
    for height in [300u32, 2, 300, 65_536, 0, 1] {
        put(&fx, "funding", &row(script_hash.prefix(), height));
    }
    flush(&fx);
    let got = open(&fx).funding_heights(&script_hash).expect("lookup");
    assert_eq!(got, heights(&[0, 1, 2, 300, 65_536]));
}

#[test]
fn funding_heights_reads_many_rows_across_blocks() {
    let fx = fixture();
    let script_hash = ScriptHash::of(b"busy");
    for height in (0..20_000u32).rev() {
        put(&fx, "funding", &row(script_hash.prefix(), height));
    }
    flush(&fx);
    let got = open(&fx).funding_heights(&script_hash).expect("lookup");
    assert_eq!(got.len(), 20_000);
    assert!(got.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn has_funding_says_whether_the_prefix_has_a_row() {
    let fx = fixture();
    let paid = ScriptHash::of(b"paid");
    put(&fx, "funding", &row(paid.prefix(), 7));
    put(&fx, "funding", &row(paid.prefix(), 9));
    flush(&fx);
    let index = open(&fx);
    assert!(index.has_funding(&paid).expect("lookup"));
    assert!(!index
        .has_funding(&ScriptHash::of(b"never paid"))
        .expect("lookup"));
}

#[test]
fn has_funding_ignores_malformed_rows() {
    let fx = fixture();
    let only_malformed = ScriptHash::of(b"short row");
    let with_a_good_row = ScriptHash::of(b"short row first");
    put(&fx, "funding", &only_malformed.prefix());
    put(&fx, "funding", &with_a_good_row.prefix());
    put(&fx, "funding", &row(with_a_good_row.prefix(), 3));
    flush(&fx);
    let index = open(&fx);
    assert!(!index.has_funding(&only_malformed).expect("lookup"));
    assert!(index.has_funding(&with_a_good_row).expect("lookup"));
}

#[test]
fn has_funding_many_answers_in_the_order_asked_with_any_number_of_readers() {
    let fx = fixture();
    let scripts: Vec<ScriptHash> = (0..100u32)
        .map(|n| ScriptHash::of(&n.to_le_bytes()))
        .collect();
    for script in scripts.iter().step_by(3) {
        put(&fx, "funding", &row(script.prefix(), 5));
    }
    flush(&fx);
    let index = open(&fx);
    let expected: Vec<bool> = (0..100).map(|n| n % 3 == 0).collect();
    for readers in [0, 1, 4, 8, 500] {
        let found = index.has_funding_many(&scripts, readers).expect("lookups");
        assert_eq!(found, expected, "{readers} readers");
    }
    assert!(index.has_funding_many(&[], 4).expect("none").is_empty());
}

#[test]
fn spending_heights_matches_outpoint_prefix() {
    let fx = fixture();
    let txid = txid_of(0xdead_beef_0000_0000, 3);
    let spent = OutPoint { txid, vout: 1 };
    put(&fx, "spending", &row(spending_prefix(&spent), 500));
    put(
        &fx,
        "spending",
        &row(spending_prefix(&OutPoint { txid, vout: 2 }), 600),
    );
    flush(&fx);
    let index = open(&fx);
    assert_eq!(
        index.spending_heights(&spent).expect("lookup").to_vec(),
        heights(&[500])
    );
    assert!(index
        .spending_heights(&OutPoint { txid, vout: 0 })
        .expect("lookup")
        .is_empty());
}

#[test]
fn spending_heights_for_tx_crosses_byte_boundary_for_300_outputs() {
    let fx = fixture();
    let txid = txid_of(0x0102_0304_0506_07f0, 9);
    let spent_vouts = [0u32, 15, 16, 255, 256, 299];
    for vout in spent_vouts {
        put(
            &fx,
            "spending",
            &row(spending_prefix(&OutPoint { txid, vout }), 1000 + vout),
        );
    }
    put(
        &fx,
        "spending",
        &row(spending_prefix(&OutPoint { txid, vout: 300 }), 9999),
    );
    flush(&fx);
    let per_vout = open(&fx)
        .spending_heights_for_tx(&txid, 300)
        .expect("range");
    assert_eq!(per_vout.len(), 300);
    for (vout, found) in per_vout.iter().enumerate() {
        let expected = u32::try_from(vout)
            .ok()
            .filter(|v| spent_vouts.contains(v))
            .map(|v| Height(1000 + v));
        assert_eq!(found.first().copied(), expected, "vout {vout}");
    }
}

#[test]
fn spending_heights_for_tx_handles_prefix_wraparound() {
    let fx = fixture();
    let txid = txid_of(u64::MAX - 1, 4);
    for vout in 0..4u32 {
        put(
            &fx,
            "spending",
            &row(spending_prefix(&OutPoint { txid, vout }), 10 + vout),
        );
    }
    flush(&fx);
    let per_vout = open(&fx).spending_heights_for_tx(&txid, 4).expect("range");
    let flat: Vec<u32> = per_vout
        .iter()
        .flat_map(|h| h.iter().map(|x| x.0))
        .collect();
    assert_eq!(flat, vec![10, 11, 12, 13]);
}

#[test]
fn spending_heights_for_tx_zero_outputs_and_limit() {
    let fx = fixture();
    flush(&fx);
    let index = open(&fx);
    let txid = txid_of(1, 1);
    assert!(index
        .spending_heights_for_tx(&txid, 0)
        .expect("empty")
        .is_empty());
    let err = index
        .spending_heights_for_tx(&txid, u32::MAX)
        .expect_err("too many");
    assert!(matches!(err, IndexError::TooManyOutputs(..)));
}

#[test]
fn malformed_rows_are_skipped_without_panic() {
    let fx = fixture();
    let txid = txid_of(0xaaaa_bbbb_cccc_dddd, 5);
    let prefix = txid_prefix(&txid);
    put(&fx, "txid", &row(prefix, 77));
    put(&fx, "txid", &prefix); // 8 bytes: no height
    put(&fx, "txid", &[prefix.as_slice(), &[1, 2, 3]].concat()); // 11 bytes
    put(&fx, "txid", &[prefix.as_slice(), &[1, 2, 3, 4, 5]].concat()); // 13 bytes
    put(&fx, "headers", &[0u8; 79]); // short header key
    flush(&fx);
    let index = open(&fx);
    assert_eq!(
        index.txid_heights(&txid).expect("lookup").to_vec(),
        heights(&[77])
    );
    assert_eq!(index.tip_hash().expect("no tip"), None);
}

#[test]
fn tip_hash_reads_t_row_and_rejects_short_value() {
    let fx = fixture();
    let tip = BlockHash::from_byte_array([7; 32]);
    let handle = fx.primary.cf_handle("headers").expect("cf");
    fx.primary
        .put_cf(handle, b"T", tip.to_byte_array())
        .expect("put");
    flush(&fx);
    assert_eq!(open(&fx).tip_hash().expect("tip"), Some(tip));

    fx.primary.put_cf(handle, b"T", [1u8; 31]).expect("put");
    flush(&fx);
    let index = open(&fx);
    index.catch_up().expect("catch up");
    assert!(matches!(index.tip_hash(), Err(IndexError::CorruptTip(31))));
}

#[test]
fn load_headers_returns_best_chain_in_height_order_without_stale_fork() {
    let fx = fixture();
    let mut chain: Vec<Header> = Vec::new();
    for nonce in 0..6 {
        let prev = chain
            .last()
            .map_or_else(BlockHash::all_zeros, Header::block_hash);
        chain.push(header(prev, nonce));
    }
    let stale_a = header(chain[2].block_hash(), 1000);
    let stale_b = header(stale_a.block_hash(), 1001);
    for h in chain.iter().rev().chain([&stale_a, &stale_b]) {
        put_header(&fx, h);
    }
    let handle = fx.primary.cf_handle("headers").expect("cf");
    fx.primary
        .put_cf(handle, b"T", chain[5].block_hash().to_byte_array())
        .expect("tip");
    flush(&fx);
    let loaded = open(&fx).load_headers().expect("headers");
    assert_eq!(loaded, chain);
}

#[test]
fn load_headers_errors_without_tip() {
    let fx = fixture();
    put_header(&fx, &header(BlockHash::all_zeros(), 0));
    flush(&fx);
    assert!(matches!(
        open(&fx).load_headers(),
        Err(IndexError::MissingTip)
    ));
}

#[test]
fn catch_up_sees_rows_written_after_open_and_reopen_works() {
    let fx = fixture();
    let txid = txid_of(5, 5);
    put(&fx, "txid", &row(txid_prefix(&txid), 1));
    flush(&fx);
    let index = open(&fx);
    assert_eq!(
        index.txid_heights(&txid).expect("first").to_vec(),
        heights(&[1])
    );

    put(&fx, "txid", &row(txid_prefix(&txid), 2));
    flush(&fx);
    index.catch_up().expect("catch up");
    assert_eq!(
        index.txid_heights(&txid).expect("second").to_vec(),
        heights(&[1, 2])
    );

    drop(index);
    let reopened = open(&fx);
    assert_eq!(
        reopened.txid_heights(&txid).expect("reopen").to_vec(),
        heights(&[1, 2])
    );
}

#[test]
fn catch_up_survives_primary_compaction() {
    let fx = fixture();
    let txid = txid_of(6, 6);
    let handle = fx.primary.cf_handle("txid").expect("cf");
    put(&fx, "txid", &row(txid_prefix(&txid), 1));
    flush(&fx);
    let index = open(&fx);
    for height in 2..6 {
        put(&fx, "txid", &row(txid_prefix(&txid), height));
        flush(&fx);
    }
    fx.primary
        .compact_range_cf(handle, None::<&[u8]>, None::<&[u8]>);
    assert!(index.txid_heights(&txid).expect("old view").len() <= 5);
    index.catch_up().expect("catch up");
    assert_eq!(
        index.txid_heights(&txid).expect("new view").to_vec(),
        heights(&[1, 2, 3, 4, 5])
    );
}

#[test]
fn approximate_stats_reports_every_column_family() {
    let fx = fixture();
    put(&fx, "txid", &row([1; 8], 1));
    flush(&fx);
    let stats = open(&fx).approximate_stats();
    assert_eq!(stats.column_families.len(), 6);
    assert!(stats.sst_files >= 1);
    assert_eq!(stats.block_cache_capacity_bytes, 8 << 20);
}

#[test]
fn open_rejects_same_primary_and_secondary_and_missing_db() {
    let fx = fixture();
    let err = ElectrsIndex::open_secondary(
        Path::new("/x/db"),
        Path::new("/x/db"),
        &IndexOptions::default(),
    )
    .err()
    .expect("same dir");
    assert!(matches!(err, IndexError::SecondaryIsPrimary(_)));
    let dir = tempfile::tempdir().expect("tmp");
    let err = ElectrsIndex::open_secondary(
        &dir.path().join("nope"),
        &fx.secondary_path,
        &IndexOptions::default(),
    )
    .err()
    .expect("missing primary");
    assert!(matches!(err, IndexError::Open { .. }));
}

#[test]
fn index_is_send_and_sync() {
    fn assert_traits<T: Send + Sync>() {}
    assert_traits::<ElectrsIndex>();
}
