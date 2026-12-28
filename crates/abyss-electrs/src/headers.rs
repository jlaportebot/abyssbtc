//! Ordering of the raw `headers` rows into the best chain.

use crate::error::IndexError;
use bitcoin::block::Header;
use bitcoin::constants::genesis_block;
use bitcoin::hashes::Hash;
use bitcoin::{BlockHash, Network};

/// Order `headers` (any order, may contain stale forks) into the chain ending at `tip`,
/// genesis first. Walks `prev_blockhash` back from the tip.
pub(crate) fn order_chain(headers: &[Header], tip: BlockHash) -> Result<Vec<Header>, IndexError> {
    let mut by_hash: Vec<(BlockHash, u32)> = headers
        .iter()
        .zip(0u32..)
        .map(|(header, index)| (header.block_hash(), index))
        .collect();
    by_hash.sort_unstable();
    let find = |hash: &BlockHash| -> Option<usize> {
        let at = by_hash
            .binary_search_by(|(candidate, _)| candidate.cmp(hash))
            .ok()?;
        Some(by_hash[at].1 as usize)
    };

    let mut chain = Vec::new();
    let mut current = find(&tip).ok_or(IndexError::TipHeaderNotFound(tip))?;
    loop {
        let header = headers[current];
        chain.push(header);
        if header.prev_blockhash == BlockHash::all_zeros() {
            break;
        }
        if chain.len() > headers.len() {
            return Err(IndexError::HeaderChainNotTerminated);
        }
        let Some(parent) = find(&header.prev_blockhash) else {
            chain.push(known_genesis(&header.prev_blockhash).ok_or(
                IndexError::BrokenHeaderChain {
                    parent: header.prev_blockhash,
                    height: chain.len(),
                },
            )?);
            break;
        };
        current = parent;
    }
    chain.reverse();
    Ok(chain)
}

/// electrs does not store the genesis header (it is implicit); supply it when the lowest stored
/// header's parent is the genesis block of a known network.
fn known_genesis(hash: &BlockHash) -> Option<Header> {
    [
        Network::Bitcoin,
        Network::Testnet,
        Network::Signet,
        Network::Regtest,
    ]
    .into_iter()
    .map(|network| genesis_block(network).header)
    .find(|header| header.block_hash() == *hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::block::Version;
    use bitcoin::{CompactTarget, TxMerkleNode};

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

    fn chain_of(len: u32) -> Vec<Header> {
        let mut out: Vec<Header> = Vec::new();
        for nonce in 0..len {
            let prev = out
                .last()
                .map_or_else(BlockHash::all_zeros, Header::block_hash);
            out.push(header(prev, nonce));
        }
        out
    }

    #[test]
    fn orders_shuffled_chain_and_drops_fork() {
        let chain = chain_of(5);
        let fork = header(chain[1].block_hash(), 900);
        let mut rows = vec![chain[3], fork, chain[0], chain[4], chain[2], chain[1]];
        rows.reverse();
        let ordered = order_chain(&rows, chain[4].block_hash()).expect("chain");
        assert_eq!(ordered, chain);
    }

    #[test]
    fn prepends_mainnet_genesis_when_not_stored() {
        let genesis = genesis_block(Network::Bitcoin).header;
        let child = header(genesis.block_hash(), 1);
        let grandchild = header(child.block_hash(), 2);
        let ordered = order_chain(&[grandchild, child], grandchild.block_hash()).expect("chain");
        assert_eq!(ordered, vec![genesis, child, grandchild]);
    }

    #[test]
    fn errors_when_tip_missing() {
        let chain = chain_of(2);
        let err = order_chain(&chain[..1], chain[1].block_hash()).expect_err("tip absent");
        assert!(matches!(err, IndexError::TipHeaderNotFound(_)));
    }

    #[test]
    fn errors_when_parent_missing() {
        let chain = chain_of(3);
        let err = order_chain(&[chain[0], chain[2]], chain[2].block_hash()).expect_err("gap");
        assert!(matches!(err, IndexError::BrokenHeaderChain { .. }));
    }
}
