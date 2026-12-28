//! Facts of mainnet history that no rule derives from a transaction's bytes.

use crate::txbuild::is_unspendable;
use abyss_core::Txid;
use std::str::FromStr;

/// The coinbase of the genesis block: Bitcoin Core never added its output to the UTXO set.
const GENESIS_COINBASE: &str = "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";

/// The two coinbase ids mined in two blocks each (before BIP30), with both heights.
const MINED_TWICE: [(&str, [u32; 2]); 2] = [
    (
        "e3bf3d07d4b0375638d5f1db5255fe07ba2c4cb067cd81b84ee974b6585fb468",
        [91_722, 91_880],
    ),
    (
        "d5d27987d2a3dfc724e359870c6644b40e497bdc0589a033220fe15429d88599",
        [91_812, 91_842],
    ),
];

fn is_id(txid: &Txid, hex: &str) -> bool {
    Txid::from_str(hex).is_ok_and(|known| known == *txid)
}

/// The heights of both blocks holding `txid`, for the two ids that were mined twice.
pub(crate) fn mined_twice_at(txid: &Txid) -> Option<[u32; 2]> {
    MINED_TWICE
        .iter()
        .find(|(hex, _)| is_id(txid, hex))
        .map(|(_, heights)| *heights)
}

/// True when an output of `txid` with this script can never be spent.
pub(crate) fn never_spendable(txid: &Txid, script: &[u8]) -> bool {
    is_unspendable(script) || is_id(txid, GENESIS_COINBASE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn txid(hex: &str) -> Txid {
        Txid::from_str(hex).expect("txid")
    }

    #[test]
    fn the_two_ids_mined_twice_name_both_heights() {
        let first = txid("e3bf3d07d4b0375638d5f1db5255fe07ba2c4cb067cd81b84ee974b6585fb468");
        let second = txid("d5d27987d2a3dfc724e359870c6644b40e497bdc0589a033220fe15429d88599");
        assert_eq!(mined_twice_at(&first), Some([91_722, 91_880]));
        assert_eq!(mined_twice_at(&second), Some([91_812, 91_842]));
        assert_eq!(mined_twice_at(&txid(GENESIS)), None);
    }

    #[test]
    fn the_genesis_coinbase_and_op_return_can_never_be_spent() {
        let p2pk_like = [0x41, 0x04, 0xac];
        assert!(never_spendable(&txid(GENESIS), &p2pk_like));
        assert!(never_spendable(
            &txid(&"11".repeat(32)),
            &[0x6a, 0x01, 0x00]
        ));
        assert!(!never_spendable(&txid(&"11".repeat(32)), &p2pk_like));
    }

    const GENESIS: &str = "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";
}
