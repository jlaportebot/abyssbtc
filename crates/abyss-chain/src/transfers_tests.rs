use super::*;
use crate::testing::{pay, test_config, Harness, World};
use abyss_core::profile::{AgeBand, AGE_BANDS};
use abyss_core::{BlockHash, Txid};
use bitcoin::hashes::Hash;
use bitcoin::ScriptBuf;

const BTC: u64 = 100_000_000;

fn txid(n: u8) -> Txid {
    Txid::from_byte_array([n; 32])
}

fn large(n: u8, value_out: u64, to_self: u64) -> LargeTx {
    LargeTx {
        txid: txid(n),
        value_out,
        to_self,
        fee: 1_000,
        vsize: 200,
        n_in: 1,
        n_out: 2,
    }
}

fn block(height: u32, largest: Vec<LargeTx>) -> Arc<BlockProfile> {
    Arc::new(BlockProfile {
        height,
        hash: BlockHash::from_byte_array([height as u8; 32]),
        time: 1_000 + height,
        outputs: Vec::new(),
        inputs: Vec::new(),
        op_return_bytes: 0,
        segwit_txs: 0,
        rbf_txs: 0,
        tx_count: 1,
        coin_days_destroyed: 0.0,
        age_bands: [AgeBand::default(); AGE_BANDS],
        largest,
    })
}

fn pool_tx(n: u8, value_out: u64, time: u32) -> MempoolTx {
    MempoolTx {
        txid: txid(n),
        fee: 500,
        vsize: 100,
        fee_rate: 5.0,
        value_out,
        time,
    }
}

fn ids(rows: &[Transfer]) -> Vec<Txid> {
    rows.iter().map(|r| r.txid).collect()
}

#[test]
fn confirmed_rows_run_from_the_highest_block_and_filter_on_moved() {
    let blocks = [
        block(1, vec![large(1, 9 * BTC, 0)]),
        block(
            2,
            vec![
                large(2, 5 * BTC, 0),
                large(3, 9 * BTC, 8 * BTC),
                large(4, 2 * BTC, 0),
            ],
        ),
    ];
    let rows = confirmed_transfers(&blocks, 2 * BTC, 10);
    assert_eq!(ids(&rows), vec![txid(2), txid(4), txid(1)]);
    assert_eq!(rows[0].to_self, Some(0));
    assert_eq!((rows[0].height, rows[0].time), (Some(2), 1_002));
    assert_eq!(confirmed_transfers(&blocks, 2 * BTC, 1).len(), 1);
}

#[test]
fn pool_rows_are_newest_first_without_to_self_or_repeats() {
    let confirmed = confirmed_transfers(&[block(1, vec![large(3, 9 * BTC, 0)])], BTC, 10);
    let pool = [
        pool_tx(1, 2 * BTC, 10),
        pool_tx(2, 3 * BTC, 20),
        pool_tx(3, 9 * BTC, 30),
        pool_tx(4, BTC - 1, 40),
    ];
    let rows = pool_transfers(&pool, &confirmed, BTC);
    assert_eq!(ids(&rows), vec![txid(2), txid(1)]);
    assert_eq!((rows[0].to_self, rows[0].moved), (None, 3 * BTC));
    assert_eq!((rows[0].height, rows[0].n_in), (None, None));
}

#[tokio::test]
async fn a_profiled_block_shows_its_transfers_in_the_blocks_scope() {
    let world = World::synthetic(3);
    let funding = world.outpoint(1, 0, 0);
    let script = ScriptBuf::from_bytes(vec![0x51]);
    let (height, hash) = world.push_block(vec![pay(&[funding], &[(&script, 3 * BTC)])]);
    let h = Harness::start(world, test_config());
    h.chain
        .core()
        .make_profile(height, hash)
        .await
        .expect("profile");
    let core = h.chain.core();
    let found = core.transfers(BTC, TransferScope::Blocks, 10);
    assert_eq!(
        (found.blocks_from, found.blocks_to, found.blocks_known),
        (0, height, 1)
    );
    assert_eq!(found.transfers.len(), 1);
    assert_eq!(found.transfers[0].block_hash, Some(hash));
    assert!(core
        .transfers(BTC, TransferScope::Mempool, 10)
        .transfers
        .is_empty());
}
