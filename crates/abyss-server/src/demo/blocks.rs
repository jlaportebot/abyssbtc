//! Serialized blocks of the demo chain. Its block hashes and txids are made up, so a header does
//! not hash to its block's hash and the raw block's transactions are stand-ins; the header's
//! fields, the merkle root over the demo's txids and the transaction count are those of the
//! JSON answers.

use super::{demo_block_hash, demo_block_txid, DemoExplorer, DEMO_BLOCK_TXS};
use crate::chain_data::merkle_branch;
use abyss_core::api::BlockSummary;
use abyss_core::explorer::BlockBytes;
use abyss_core::hash::TxMerkleNode;
use abyss_core::{BlockId, ExplorerResult, Fresh, Txid};
use bitcoin::block::{Header, Version};
use bitcoin::hashes::Hash;
use bitcoin::{Amount, CompactTarget, OutPoint, ScriptBuf, Transaction, TxIn, TxOut};

/// The compact target of the demo's `bits`.
const BITS: u32 = 0x1702_3a04;

/// The txids of block `height` in order.
pub(super) fn txids(height: u32) -> Vec<Txid> {
    (0..DEMO_BLOCK_TXS)
        .map(|i| demo_block_txid(height, i))
        .collect()
}

/// A small transaction that differs per position.
fn stand_in(position: u32) -> Transaction {
    Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint::null(),
            ..TxIn::default()
        }],
        output: vec![TxOut {
            value: Amount::from_sat(100_000 + u64::from(position)),
            script_pubkey: ScriptBuf::new(),
        }],
    }
}

impl DemoExplorer {
    /// The merkle root over the demo txids of `height`, computed once per block.
    pub(super) fn merkle_root(&self, height: u32) -> TxMerkleNode {
        if let Some(root) = self.merkle_roots.read().get(&height) {
            return *root;
        }
        let (root, _) = merkle_branch(&txids(height), 0);
        let root = TxMerkleNode::from_byte_array(root);
        self.merkle_roots.write().insert(height, root);
        root
    }

    fn header_of(summary: &BlockSummary) -> Header {
        Header {
            version: Version::from_consensus(summary.version),
            prev_blockhash: summary
                .prev_hash
                .unwrap_or_else(abyss_core::BlockHash::all_zeros),
            merkle_root: summary.merkle_root,
            time: summary.time,
            bits: CompactTarget::from_consensus(BITS),
            nonce: summary.nonce,
        }
    }

    /// The header of `id`, or the header followed by the transactions.
    pub(super) fn demo_block_bytes(&self, id: BlockId, whole: bool) -> ExplorerResult<BlockBytes> {
        let height = self.resolve(id)?;
        let header = Self::header_of(&self.summary(height, self.tip_height()));
        let mut bytes = bitcoin::consensus::serialize(&header);
        if whole {
            let txdata: Vec<Transaction> = (0..DEMO_BLOCK_TXS).map(stand_in).collect();
            let block = bitcoin::Block { header, txdata };
            bytes = bitcoin::consensus::serialize(&block);
        }
        let block = BlockBytes {
            height,
            hash: demo_block_hash(height),
            bytes: bytes.into(),
        };
        Ok(Fresh::new(block, self.block_freshness(height)))
    }
}
