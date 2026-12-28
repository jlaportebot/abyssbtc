//! Block parsing and scanning benchmarks on a real 1.5 MB mainnet block.
use std::collections::HashSet;
use std::hint::black_box;
use std::path::PathBuf;

use abyss_core::hash::OutPoint;
use abyss_core::parse::parse_block;
use abyss_core::scan::{block_txids, scan_inputs, scan_outputs, scan_outputs_of, ScriptSet};
use bitcoin::consensus::deserialize;
use bitcoin::Block;
use bitcoin_slices::{bsl, Visit};
use criterion::{criterion_group, criterion_main, Criterion, Throughput};

const WANTED_OUTPOINTS: usize = 100;

fn load() -> Vec<u8> {
    let default = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/recent.bin");
    let path = std::env::var_os("ABYSS_BENCH_BLOCK").map_or(default, PathBuf::from);
    std::fs::read(path).expect("fixture recent.bin")
}

fn bench_parse(c: &mut Criterion, raw: &[u8]) {
    let mut group = c.benchmark_group("parse");
    group.throughput(Throughput::Bytes(raw.len() as u64));
    group.bench_function("abyss_parse_block", |b| {
        b.iter(|| parse_block(black_box(raw)).map(|x| x.tx_count()))
    });
    group.bench_function("bitcoin_slices_visit_empty", |b| {
        b.iter(|| {
            bsl::Block::visit(black_box(raw), &mut bitcoin_slices::EmptyVisitor {}).map(|_| ())
        })
    });
    group.bench_function("bitcoin_deserialize_block", |b| {
        b.iter(|| deserialize::<Block>(black_box(raw)).map(|x| x.txdata.len()))
    });
    group.finish();
}

fn bench_txids(c: &mut Criterion, raw: &[u8]) {
    let mut group = c.benchmark_group("txids");
    group.throughput(Throughput::Bytes(raw.len() as u64));
    let block = parse_block(raw).expect("parses");
    group.bench_function("abyss_all_txids", |b| {
        b.iter(|| block_txids(black_box(&block)))
    });
    group.bench_function("abyss_parse_plus_txids", |b| {
        b.iter(|| parse_block(black_box(raw)).map(|blk| block_txids(&blk)))
    });
    group.bench_function("bitcoin_deserialize_plus_compute_txid", |b| {
        b.iter(|| {
            let blk: Block = deserialize(black_box(raw)).expect("parses");
            blk.txdata
                .iter()
                .map(|t| t.compute_txid())
                .collect::<Vec<_>>()
        })
    });
    group.finish();
}

/// Sizes of the script sets timed.
const SET_SIZES: [usize; 3] = [1, 100, 1_000];

fn bench_script_sets(c: &mut Criterion, raw: &[u8]) {
    let mut group = c.benchmark_group("script_set");
    group.throughput(Throughput::Bytes(raw.len() as u64));
    let block = parse_block(raw).expect("parses");
    for size in SET_SIZES {
        // Scripts of the common length that no output pays: every output of it is hashed.
        let scripts: Vec<[u8; 22]> = (0..size as u64)
            .map(|n| {
                let mut script = [0u8; 22];
                script[1] = 0x14;
                script[2..10].copy_from_slice(&n.to_le_bytes());
                script
            })
            .collect();
        let set = ScriptSet::new(scripts.iter().map(<[u8; 22]>::as_slice));
        group.bench_function(format!("{size}_scripts"), |b| {
            b.iter(|| scan_outputs_of(black_box(&block), &set))
        });
    }
    group.finish();
}

fn bench_scans(c: &mut Criterion, raw: &[u8]) {
    let mut group = c.benchmark_group("scan");
    group.throughput(Throughput::Bytes(raw.len() as u64));
    let block = parse_block(raw).expect("parses");
    let hit_script = block
        .tx(1000)
        .and_then(|t| t.outputs().next())
        .expect("output")
        .script_pubkey()
        .to_vec();
    let miss_script = vec![0x6a, 0x01, 0x02, 0x03];
    group.bench_function("scan_outputs_miss", |b| {
        b.iter(|| scan_outputs(black_box(&block), &miss_script))
    });
    group.bench_function("scan_outputs_hit", |b| {
        b.iter(|| scan_outputs(black_box(&block), &hit_script))
    });
    group.bench_function("parse_plus_scan_outputs_hit", |b| {
        b.iter(|| parse_block(black_box(raw)).map(|blk| scan_outputs(&blk, &hit_script)))
    });
    let wanted: Vec<OutPoint> = block
        .txs()
        .skip(1)
        .flat_map(|(_, t)| t.prevouts().collect::<Vec<_>>())
        .step_by(37)
        .take(WANTED_OUTPOINTS)
        .collect();
    let set: HashSet<OutPoint> = wanted.iter().copied().collect();
    let absent = [OutPoint::null()];
    group.bench_function("scan_inputs_1_absent", |b| {
        b.iter(|| scan_inputs(black_box(&block), &absent[..]))
    });
    let mut sorted = wanted;
    sorted.sort();
    group.bench_function("scan_inputs_100_hashset", |b| {
        b.iter(|| scan_inputs(black_box(&block), &set))
    });
    group.bench_function("scan_inputs_100_sorted", |b| {
        b.iter(|| scan_inputs(black_box(&block), sorted.as_slice()))
    });
    group.bench_function("parse_plus_scan_inputs_100_sorted", |b| {
        b.iter(|| parse_block(black_box(raw)).map(|blk| scan_inputs(&blk, sorted.as_slice())))
    });
    group.finish();
}

fn benches(c: &mut Criterion) {
    let raw = load();
    bench_parse(c, &raw);
    bench_txids(c, &raw);
    bench_scans(c, &raw);
    bench_script_sets(c, &raw);
}

criterion_group!(group, benches);
criterion_main!(group);
