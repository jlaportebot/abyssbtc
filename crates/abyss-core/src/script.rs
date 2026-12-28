//! scriptPubKey classification and address conversion (mainnet only).

use bitcoin::address::NetworkUnchecked;
use bitcoin::{Address, Network, Script, ScriptBuf};
use serde::{Deserialize, Serialize};

const OP_0: u8 = 0x00;
const OP_1: u8 = 0x51;
const OP_16: u8 = 0x60;
const OP_DUP: u8 = 0x76;
const OP_EQUAL: u8 = 0x87;
const OP_EQUALVERIFY: u8 = 0x88;
const OP_HASH160: u8 = 0xa9;
const OP_CHECKSIG: u8 = 0xac;
const OP_CHECKMULTISIG: u8 = 0xae;
const OP_RETURN: u8 = 0x6a;
const PUSH_20: u8 = 0x14;
const PUSH_32: u8 = 0x20;
const PUSH_33: u8 = 0x21;
const PUSH_65: u8 = 0x41;
const P2A_PROGRAM: [u8; 2] = [0x4e, 0x73];

/// Standard script templates, serialized lowercase (`"p2wpkh"`, `"op_return"`, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptType {
    P2pk,
    P2pkh,
    P2sh,
    P2wpkh,
    P2wsh,
    P2tr,
    /// Pay-to-anchor (`OP_1 <0x4e73>`).
    P2a,
    OpReturn,
    /// Bare `m-of-n OP_CHECKMULTISIG`.
    Multisig,
    Unknown,
}

/// Classify a scriptPubKey by template. Pure byte matching, no allocation.
#[must_use]
pub fn classify(spk: &[u8]) -> ScriptType {
    match spk {
        [OP_DUP, OP_HASH160, PUSH_20, .., OP_EQUALVERIFY, OP_CHECKSIG] if spk.len() == 25 => {
            ScriptType::P2pkh
        }
        [OP_HASH160, PUSH_20, .., OP_EQUAL] if spk.len() == 23 => ScriptType::P2sh,
        [OP_0, PUSH_20, ..] if spk.len() == 22 => ScriptType::P2wpkh,
        [OP_0, PUSH_32, ..] if spk.len() == 34 => ScriptType::P2wsh,
        [OP_1, PUSH_32, ..] if spk.len() == 34 => ScriptType::P2tr,
        [OP_1, 0x02, a, b] if [*a, *b] == P2A_PROGRAM => ScriptType::P2a,
        [OP_RETURN, ..] => ScriptType::OpReturn,
        [PUSH_33, .., OP_CHECKSIG] if spk.len() == 35 => ScriptType::P2pk,
        [PUSH_65, .., OP_CHECKSIG] if spk.len() == 67 => ScriptType::P2pk,
        [m, .., n, OP_CHECKMULTISIG] if is_small_int(*m) && is_small_int(*n) => {
            ScriptType::Multisig
        }
        _ => ScriptType::Unknown,
    }
}

fn is_small_int(op: u8) -> bool {
    (OP_1..=OP_16).contains(&op)
}

/// Mainnet address for a scriptPubKey, or `None` if the script has no
/// address form (P2PK, OP_RETURN, bare multisig, non-standard).
#[must_use]
pub fn address_of(spk: &[u8]) -> Option<String> {
    Address::from_script(Script::from_bytes(spk), Network::Bitcoin)
        .ok()
        .map(|address| address.to_string())
}

/// Why an address string was rejected.
#[derive(Debug, thiserror::Error)]
pub enum AddressError {
    #[error("not a valid bitcoin address: {0}")]
    Parse(String),
    #[error("address is not for mainnet: {0}")]
    WrongNetwork(String),
}

/// Parse a mainnet address into its scriptPubKey.
///
/// # Errors
/// [`AddressError`] if the string is not a valid mainnet address.
pub fn script_of(address: &str) -> Result<ScriptBuf, AddressError> {
    let unchecked: Address<NetworkUnchecked> = address
        .parse()
        .map_err(|_| AddressError::Parse(address.to_owned()))?;
    let checked = unchecked
        .require_network(Network::Bitcoin)
        .map_err(|_| AddressError::WrongNetwork(address.to_owned()))?;
    Ok(checked.script_pubkey())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spk(hex_str: &str) -> Vec<u8> {
        hex::decode(hex_str).expect("valid hex")
    }

    #[test]
    fn classifies_standard_templates() {
        let cases = [
            (
                "76a91462e907b15cbf27d5425399ebf6fdec38b3e3e33088ac",
                ScriptType::P2pkh,
            ),
            (
                "a914748284390f9e263a4b766a75d0633c50426eb87587",
                ScriptType::P2sh,
            ),
            (
                "0014751e76e8199196d454941c45d1b3a323f1433bd6",
                ScriptType::P2wpkh,
            ),
            (
                "00201863143c14c5166804bd19203356da136c985678cd4d27a1b8c6329604903262",
                ScriptType::P2wsh,
            ),
            (
                "512050929b74c1a04954b78b4b6035e97a5e078a5a0f28ec96d547bfee9ace803ac0",
                ScriptType::P2tr,
            ),
            ("51024e73", ScriptType::P2a),
            (
                "6a24aa21a9ed0000000000000000000000000000000000000000000000000000000000000000",
                ScriptType::OpReturn,
            ),
        ];
        for (hex_str, expected) in cases {
            assert_eq!(classify(&spk(hex_str)), expected, "{hex_str}");
        }
    }

    #[test]
    fn classifies_genesis_p2pk_output() {
        let genesis_spk = "4104678afdb0fe5548271967f1a67130b7105cd6a828e03909a67962e0ea1f61deb649f6bc3f4cef38c4f35504e51ec112de5c384df7ba0b8d578a4c702b6bf11d5fac";
        assert_eq!(classify(&spk(genesis_spk)), ScriptType::P2pk);
    }

    #[test]
    fn rejects_truncated_templates() {
        assert_eq!(classify(&spk("0014751e76e8")), ScriptType::Unknown);
        assert_eq!(classify(&[]), ScriptType::Unknown);
    }

    #[test]
    fn address_roundtrips_through_script() {
        for address in [
            "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa",
            "3J98t1WpEZ73CNmQviecrnyiWrnqRhWNLy",
            "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
            "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0",
        ] {
            let script = script_of(address).unwrap_or_else(|e| panic!("{address}: {e}"));
            assert_eq!(address_of(script.as_bytes()).as_deref(), Some(address));
        }
    }

    #[test]
    fn testnet_address_is_rejected() {
        assert!(matches!(
            script_of("tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx"),
            Err(AddressError::WrongNetwork(_))
        ));
    }

    #[test]
    fn op_return_has_no_address() {
        assert_eq!(address_of(&spk("6a0548656c6c6f")), None);
    }
}
