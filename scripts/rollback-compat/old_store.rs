//! Built against the OLD release's `abyss-store` by scripts/test-rollback-compat.sh.
//! `write <dir>` creates a store with [`BLOCKS`] records; `verify <dir>` reads each one.

use abyss_core::{BlockHash, Height, Txid};
use abyss_store::{BlockRecord, Store, StoreConfig, TxRow};
use bitcoin::hashes::Hash;
use std::error::Error;

const BLOCKS: u32 = 600;
const SESSIONS: u32 = 3;

fn block_hash(n: u32) -> BlockHash {
    let mut bytes = [0xbb; 32];
    bytes[..4].copy_from_slice(&n.to_le_bytes());
    BlockHash::from_byte_array(bytes)
}

fn block(n: u32) -> BlockRecord {
    BlockRecord {
        height: Height(900_000 + n),
        size: 1_000_000 + n,
        weight: 3_990_000,
        tx_count: 1,
        median_time: 1_700_000_000 + n,
        stats: None,
        pool: Some(format!("pool-{n}")),
    }
}

fn row(n: u32) -> TxRow {
    TxRow {
        txid: Txid::from_byte_array(block_hash(n).to_byte_array()),
        fee: None,
        vsize: 100 + n,
        value_out: 5_000,
        n_in: 1,
        n_out: 1,
        coinbase: true,
    }
}

fn write(dir: &str) -> Result<(), Box<dyn Error>> {
    for session in 0..SESSIONS {
        let store = Store::open(dir, StoreConfig::default())?;
        for n in (session..BLOCKS).step_by(SESSIONS as usize) {
            store.put_block_bundle(&block_hash(n), &block(n), &[row(n)], &[])?;
        }
    }
    Ok(())
}

fn verify(dir: &str) -> Result<(), Box<dyn Error>> {
    let store = Store::open(dir, StoreConfig::default())?;
    for n in 0..BLOCKS {
        let hash = block_hash(n);
        let found = store.block(&hash)?.ok_or(format!("block {n} is missing"))?;
        if found != block(n) || store.block_tx_list(&hash)? != Some(vec![row(n)]) {
            return Err(format!("block {n} differs").into());
        }
    }
    println!("old build read all {BLOCKS} block records");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).zip(args.get(2)) {
        Some((mode, dir)) if mode == "write" => write(dir),
        Some((mode, dir)) if mode == "verify" => verify(dir),
        _ => Err("usage: old_store write|verify <dir>".into()),
    }
}
