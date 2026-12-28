#![allow(dead_code)]
//! Shared factories for integration tests and the benchmark.

use abyss_core::{BlockHash, Height, OutPoint, ScriptHash, Txid};
use abyss_store::{
    AddressEntry, BlockRecord, Confirmation, FundedOutpoint, Prevout, TxRecord, TxRow,
};
use bitcoin::hashes::Hash;

pub fn txid(n: u64) -> Txid {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&n.to_le_bytes());
    bytes[8..16].copy_from_slice(&n.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_be_bytes());
    Txid::from_byte_array(bytes)
}

pub fn block_hash(n: u32) -> BlockHash {
    let mut bytes = [0u8; 32];
    bytes[..4].copy_from_slice(&n.to_le_bytes());
    bytes[31] = 0xbb;
    BlockHash::from_byte_array(bytes)
}

pub fn script(n: u32) -> ScriptHash {
    ScriptHash::of(&n.to_le_bytes())
}

pub fn block_record(height: u32, tx_count: u32) -> BlockRecord {
    BlockRecord {
        height: Height(height),
        size: 1_000_000,
        weight: 3_990_000,
        tx_count,
        median_time: 1_700_000_000 + height,
        stats: None,
        pool: Some("TestPool".into()),
        coinbase: None,
        weighted_avg: false,
        fine_rates: true,
    }
}

/// A transaction record of roughly `raw_len` raw bytes, confirmed at `height`.
pub fn tx_record(n: u64, height: u32, pos: u32, raw_len: usize) -> TxRecord {
    let raw = (0..raw_len)
        .map(|i| {
            (n as usize)
                .wrapping_mul(31)
                .wrapping_add(i.wrapping_mul(7)) as u8
        })
        .collect();
    TxRecord {
        raw,
        prevouts: Some(vec![Prevout {
            value: 10_000 + n,
            script_pubkey: vec![
                0x00,
                0x14,
                (n % 251) as u8,
                3,
                4,
                5,
                6,
                7,
                8,
                9,
                10,
                11,
                12,
                13,
                14,
                15,
                16,
                17,
                18,
                19,
                20,
                21,
            ],
        }]),
        confirmation: Some(Confirmation {
            height,
            tx_pos: pos,
        }),
    }
}

pub fn tx_row(n: u64) -> TxRow {
    TxRow {
        txid: txid(n),
        fee: if n == 0 { None } else { Some(n * 10) },
        vsize: 200 + (n % 100) as u32,
        value_out: 50_000 + n,
        n_in: 1,
        n_out: 2,
        coinbase: n == 0,
    }
}

pub fn entry(height: u32, pos: u32) -> AddressEntry {
    AddressEntry {
        height,
        tx_pos: pos,
        txid: txid(u64::from(height) * 10_000 + u64::from(pos)),
        funded: 1000,
        spent: 0,
    }
}

pub fn funded(height: u32, n: u64) -> FundedOutpoint {
    FundedOutpoint {
        outpoint: OutPoint {
            txid: txid(n),
            vout: 0,
        },
        value: 1000,
        height,
        spent: None,
    }
}

/// Insert a bundle of `n_txs` realistic txs for `height`; returns its hash.
pub fn put_bundle(
    store: &abyss_store::Store,
    height: u32,
    n_txs: u64,
    raw_len: usize,
) -> BlockHash {
    let hash = block_hash(height);
    let base = u64::from(height) << 20;
    let rows: Vec<TxRow> = (0..n_txs).map(|i| tx_row(base + i)).collect();
    let txs: Vec<(Txid, TxRecord)> = (0..n_txs)
        .map(|i| {
            (
                txid(base + i),
                tx_record(base + i, height, i as u32, raw_len),
            )
        })
        .collect();
    store
        .put_block_bundle(&hash, &block_record(height, n_txs as u32), &rows, &txs)
        .expect("bundle");
    hash
}
