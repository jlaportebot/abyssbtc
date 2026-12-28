//! The bytes behind `/api/block/:id/header` and `/raw` and the txids behind `/api/tx/:txid/proof`.

use crate::testing::{pay, script, test_config, Harness, World};
use abyss_core::{BlockId, Explorer, OutPoint};
use bitcoin::hashes::Hash;
use std::sync::Arc;

#[tokio::test]
async fn header_raw_block_and_txids_agree_with_each_other() {
    let world = Arc::new(World::synthetic(1));
    let funding = OutPoint {
        txid: bitcoin::Txid::from_byte_array([9; 32]),
        vout: 0,
    };
    let paid = script(1);
    let (height, _) = world.push_block(vec![pay(&[funding], &[(&paid, 500)])]);
    let h = Harness::start(Arc::clone(&world), test_config());
    let id = BlockId::Height(height);

    let header = h.chain.block_header(id).await.expect("header").value;
    let raw = h.chain.block_raw(id).await.expect("raw").value;
    let txids = h.chain.block_txids(id).await.expect("txids").value;

    assert_eq!(header.height, height);
    assert_eq!(header.hash, raw.hash);
    assert_eq!(header.bytes[..], raw.bytes[..80]);
    let block: bitcoin::Block = bitcoin::consensus::deserialize(&raw.bytes).expect("block");
    assert_eq!(
        block.block_hash().to_byte_array(),
        header.hash.to_byte_array()
    );
    let parsed: Vec<_> = block
        .txdata
        .iter()
        .map(|tx| tx.compute_txid().to_byte_array())
        .collect();
    assert_eq!(
        txids.iter().map(|t| t.to_byte_array()).collect::<Vec<_>>(),
        parsed
    );
    assert_eq!(txids[1], world.txid(height, 1));
}
