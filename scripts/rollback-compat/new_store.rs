//! Built against THIS tree's `abyss-store` by scripts/test-rollback-compat.sh.
//! Opens a store written by the old release and does what a new release does to
//! it: rewrites every record with the new flag bits and adds more, over several
//! sessions so that tables are flushed and compacted away.

use abyss_core::{BlockHash, Height};
use abyss_store::{BlockRecord, CoinbaseInfo, Store, StoreConfig};
use bitcoin::hashes::Hash;
use std::error::Error;

const OLD_BLOCKS: u32 = 600;
const BLOCKS: u32 = 1_200;
const SESSIONS: u32 = 8;

fn block_hash(n: u32) -> BlockHash {
    let mut bytes = [0xbb; 32];
    bytes[..4].copy_from_slice(&n.to_le_bytes());
    BlockHash::from_byte_array(bytes)
}

fn block(n: u32) -> BlockRecord {
    BlockRecord {
        height: Height(900_000 + n),
        size: 1_000_000,
        weight: 3_990_000,
        tx_count: 1,
        median_time: 1_700_000_000 + n,
        stats: None,
        pool: None,
        coinbase: Some(CoinbaseInfo {
            script_sig: vec![3; 40],
            payouts: vec![vec![0x51; 22]],
        }),
        weighted_avg: true,
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let dir = std::env::args().nth(1).ok_or("usage: new_store <dir>")?;
    for session in 0..SESSIONS {
        let store = Store::open(&dir, StoreConfig::default())?;
        for n in (session..BLOCKS).step_by(SESSIONS as usize) {
            let hash = block_hash(n);
            if n >= OLD_BLOCKS {
                store.put_block_bundle(&hash, &block(n), &[], &[])?;
            } else if !store.update_block_record(&hash, &block(n))? {
                return Err(format!("old block {n} is missing").into());
            }
        }
    }
    println!("new build rewrote {OLD_BLOCKS} records with new flags and added more");
    Ok(())
}
