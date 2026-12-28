//! Hash types and their byte-order conventions.
//!
//! Bitcoin hashes have two byte orders. **Internal** order is the raw
//! double-SHA256 output: it is what the P2P wire, the electrs index and the
//! Abyss store use. **Display** order is the reverse: RPC JSON, URLs and the
//! UI use it. `bitcoin::Txid` and `bitcoin::BlockHash` hold internal order and
//! print (and serde-serialize) display order, so use them everywhere and only
//! touch raw bytes through `to_byte_array` / `from_byte_array`.

pub use bitcoin::{BlockHash, OutPoint, TxMerkleNode, Txid, Wtxid};

use sha2::{Digest, Sha256};
use std::fmt;

/// Length of the hash prefixes electrs keys its index rows on.
pub const HASH_PREFIX_LEN: usize = 8;

/// `sha256(scriptPubKey)` in natural (non-reversed) byte order.
///
/// electrs' `funding` column family keys on the first 8 bytes of this value.
/// The Electrum protocol prints it byte-reversed: see [`ScriptHash::electrum_hex`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScriptHash(pub [u8; 32]);

impl ScriptHash {
    /// Hash a scriptPubKey.
    #[must_use]
    pub fn of(script_pubkey: &[u8]) -> Self {
        Self(Sha256::digest(script_pubkey).into())
    }

    /// The 8-byte prefix electrs uses as the `funding` row key prefix.
    #[must_use]
    pub fn prefix(&self) -> [u8; HASH_PREFIX_LEN] {
        let mut out = [0u8; HASH_PREFIX_LEN];
        out.copy_from_slice(&self.0[..HASH_PREFIX_LEN]);
        out
    }

    /// Electrum-protocol hex (byte-reversed), as shown by Electrum/Esplora tools.
    #[must_use]
    pub fn electrum_hex(&self) -> String {
        let mut reversed = self.0;
        reversed.reverse();
        hex::encode(reversed)
    }
}

impl fmt::Debug for ScriptHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ScriptHash({})", hex::encode(self.0))
    }
}

/// First 8 internal-order bytes of a txid: the electrs `txid` row key prefix.
#[must_use]
pub fn txid_prefix(txid: &Txid) -> [u8; HASH_PREFIX_LEN] {
    let mut out = [0u8; HASH_PREFIX_LEN];
    out.copy_from_slice(&txid.as_raw_hash()[..HASH_PREFIX_LEN]);
    out
}

/// electrs' `spending` row key prefix for an outpoint:
/// `(u64::from_be_bytes(txid[0..8]) wrapping_add vout).to_be_bytes()`.
///
/// Consecutive vouts of one txid map to consecutive keys, so all outputs of a
/// transaction can be checked with a single forward iteration.
#[must_use]
pub fn spending_prefix(outpoint: &OutPoint) -> [u8; HASH_PREFIX_LEN] {
    let base = u64::from_be_bytes(txid_prefix(&outpoint.txid));
    base.wrapping_add(u64::from(outpoint.vout)).to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::hashes::Hash;
    use std::str::FromStr;

    const PIZZA_TXID: &str = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d";

    #[test]
    fn txid_prefix_uses_internal_byte_order() {
        let txid = Txid::from_str(PIZZA_TXID).expect("valid txid");
        // Verified against the live electrs `txid` CF (row 8dd4f5fbd5e980fc ‖ height 57043).
        assert_eq!(hex::encode(txid_prefix(&txid)), "8dd4f5fbd5e980fc");
    }

    #[test]
    fn spending_prefix_adds_vout_big_endian() {
        let txid = Txid::from_str(PIZZA_TXID).expect("valid txid");
        let base = spending_prefix(&OutPoint { txid, vout: 0 });
        let next = spending_prefix(&OutPoint { txid, vout: 1 });
        assert_eq!(u64::from_be_bytes(next), u64::from_be_bytes(base) + 1);
    }

    #[test]
    fn spending_prefix_wraps_instead_of_overflowing() {
        let txid = Txid::from_byte_array([0xff; 32]);
        let prefix = spending_prefix(&OutPoint { txid, vout: 2 });
        assert_eq!(u64::from_be_bytes(prefix), 1);
    }

    #[test]
    fn electrum_hex_is_reversed_sha256() {
        // P2WPKH bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4; Electrum scripthash verified on live electrs.
        let script = hex::decode("0014751e76e8199196d454941c45d1b3a323f1433bd6").expect("hex");
        let sh = ScriptHash::of(&script);
        assert_eq!(
            sh.electrum_hex(),
            "9623df75239b5daa7f5f03042d325b51498c4bb7059c7748b17049bf96f73888"
        );
        assert_eq!(hex::encode(sh.prefix()), "8838f796bf4970b1");
    }
}
