//! Vectors are copied from the BIP texts at github.com/bitcoin/bips (BIP32, 49, 84, 86) and
//! the version bytes from SLIP-0132 (github.com/satoshilabs/slips). BIP44 publishes no key
//! vectors: P2PKH is checked against a public key of BIP32's test vector 1.

use super::*;
use bitcoin::hex::FromHex;

// BIP32, test vector 1.
const V1_M: &str = "xpub661MyMwAqRbcFtXgS5sYJABqqG9YLmC4Q1Rdap9gSE8NqtwybGhePY2gZ29ESFjqJoCu1Rupje8YtGqsefD265TMg7usUDFdp6W1EGMcet8";
const V1_M_PRV: &str = "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi";
const V1_M_0H: &str = "xpub68Gmy5EdvgibQVfPdqkBBCHxA5htiqg55crXYuXoQRKfDBFA1WEjWgP6LHhwBZeNK1VTsfTFUHCdrfp1bgwQ9xv5ski8PX9rL2dZXvgGDnw";
const V1_M_0H_1: &str = "xpub6ASuArnXKPbfEwhqN6e3mwBcDTgzisQN1wXN9BJcM47sSikHjJf3UFHKkNAWbWMiGj7Wf5uMash7SyYq527Hqck2AxYysAA7xmALppuCkwQ";
const V1_M_0H_1_2H_2: &str = "xpub6FHa3pjLCk84BayeJxFW2SP4XRrFd1JYnxeLeU8EqN3vDfZmbqBqaGJAyiLjTAwm6ZLRQUMv1ZACTj37sR62cfN7fe5JnJ7dh8zL4fiyLHV";
const V1_M_0H_1_2H_2_1E9: &str = "xpub6H1LXWLaKsWFhvm6RVpEL9P4KfRZSW7abD2ttkWP3SSQvnyA8FSVqNTEcYFgJS2UaFcxupHiYkro49S8yGasTvXEYBVPamhGW6cFJodrTHy";

/// BIP32, test vector 5: every one of these must be refused.
const V5_PUBLIC_INVALID: [&str; 8] = [
    "xpub661MyMwAqRbcEYS8w7XLSVeEsBXy79zSzH1J8vCdxAZningWLdN3zgtU6LBpB85b3D2yc8sfvZU521AAwdZafEz7mnzBBsz4wKY5fTtTQBm",
    "xpub661MyMwAqRbcEYS8w7XLSVeEsBXy79zSzH1J8vCdxAZningWLdN3zgtU6Txnt3siSujt9RCVYsx4qHZGc62TG4McvMGcAUjeuwZdduYEvFn",
    "xpub661MyMwAqRbcEYS8w7XLSVeEsBXy79zSzH1J8vCdxAZningWLdN3zgtU6N8ZMMXctdiCjxTNq964yKkwrkBJJwpzZS4HS2fxvyYUA4q2Xe4",
    "xpub661no6RGEX3uJkY4bNnPcw4URcQTrSibUZ4NqJEw5eBkv7ovTwgiT91XX27VbEXGENhYRCf7hyEbWrR3FewATdCEebj6znwMfQkhRYHRLpJ",
    "xpub661MyMwAuDcm6CRQ5N4qiHKrJ39Xe1R1NyfouMKTTWcguwVcfrZJaNvhpebzGerh7gucBvzEQWRugZDuDXjNDRmXzSZe4c7mnTK97pTvGS8",
    "DMwo58pR1QLEFihHiXPVykYB6fJmsTeHvyTp7hRThAtCX8CvYzgPcn8XnmdfHGMQzT7ayAmfo4z3gY5KfbrZWZ6St24UVf2Qgo6oujFktLHdHY4",
    "DMwo58pR1QLEFihHiXPVykYB6fJmsTeHvyTp7hRThAtCX8CvYzgPcn8XnmdfHPmHJiEDXkTiJTVV9rHEBUem2mwVbbNfvT2MTcAqj3nesx8uBf9",
    "xpub661MyMwAqRbcEYS8w7XLSVeEsBXy79zSzH1J8vCdxAZningWLdN3zgtU6Q5JXayek4PRsn35jii4veMimro1xefsM58PgBMrvdYre8QyULY",
];

// BIP84.
const BIP84_PHRASE: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
const BIP84_ZPUB: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";
const BIP84_ZPRV: &str = "zprvAdG4iTXWBoARxkkzNpNh8r6Qag3irQB8PzEMkAFeTRXxHpbF9z4QgEvBRmfvqWvGp42t42nvgGpNgYSJA9iefm1yYNZKEm7z6qUWCroSQnE";
const BIP84_WIF: &str = "KyZpNDKnfs94vbrwhJneDi77V6jF64PWPF8x5cdJb8ifgg2DUc9d";
const BIP84_ADDRESSES: [(Chain, u32, &str); 3] = [
    (
        Chain::Receive,
        0,
        "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu",
    ),
    (
        Chain::Receive,
        1,
        "bc1qnjg0jd8228aq7egyzacy8cys3knf9xvrerkf9g",
    ),
    (
        Chain::Change,
        0,
        "bc1q8c6fshw2dlwun7ekn9qwf37cu2rn755upcp6el",
    ),
];

// BIP86.
const BIP86_XPUB: &str = "xpub6BgBgsespWvERF3LHQu6CnqdvfEvtMcQjYrcRzx53QJjSxarj2afYWcLteoGVky7D3UKDP9QyrLprQ3VCECoY49yfdDEHGCtMMj92pReUsQ";
const BIP86_ADDRESSES: [(Chain, u32, &str); 3] = [
    (
        Chain::Receive,
        0,
        "bc1p5cyxnuxmeuwuvkwfem96lqzszd02n6xdcjrs20cac6yqjjwudpxqkedrcr",
    ),
    (
        Chain::Receive,
        1,
        "bc1p4qhjn9zdvkux4e44uhx8tc55attvtyu358kutcqkudyccelu0was9fqzwh",
    ),
    (
        Chain::Change,
        0,
        "bc1p3qkhfews2uk44qtvauqyr2ttdsw7svhkl9nkm9s9c3x4ax5h60wqwruhk7",
    ),
];

// BIP49 (testnet in the BIP; the scripts do not depend on the network).
const BIP49_UPUB: &str = "upub5EFU65HtV5TeiSHmZZm7FUffBGy8UKeqp7vw43jYbvZPpoVsgU93oac7Wk3u6moKegAEWtGNF8DehrnHtv21XXEMYRUocHqguyjknFHYfgY";
const BIP49_SCRIPT_HASH: &str = "336caa13e08b96080a32b5d818d59b4ab3b36742";
const BIP49_WIF: &str = "cULrpoZGXiuC19Uhvykx7NugygA3k86b3hmdCeyvHYQZSxojGyXJ";

// SLIP-0132 version bytes.
const PRIVATE_VERSIONS: [(&str, u32); 10] = [
    ("xprv", 0x0488_ade4),
    ("yprv", 0x049d_7878),
    ("zprv", 0x04b2_430c),
    ("Yprv", 0x0295_b005),
    ("Zprv", 0x02aa_7a99),
    ("tprv", 0x0435_8394),
    ("uprv", 0x044a_4e28),
    ("vprv", 0x045f_18bc),
    ("Uprv", 0x0242_85b5),
    ("Vprv", 0x0257_5048),
];
const MULTISIG_VERSIONS: [(&str, u32); 2] = [("Ypub", 0x0295_b43f), ("Zpub", 0x02aa_7ed3)];
const TESTNET_VERSIONS: [(&str, u32); 5] = [
    ("tpub", 0x0435_87cf),
    ("upub", 0x044a_5262),
    ("vpub", 0x045f_1cf6),
    ("Upub", 0x0242_89ef),
    ("Vpub", 0x0257_5483),
];
const YPUB_VERSION: u32 = 0x049d_7cb2;
const XPUB: u32 = 0x0488_b21e;

/// The same key bytes under other version bytes.
fn reversioned(key: &str, version: u32) -> String {
    let mut bytes = base58::decode_check(key).unwrap();
    bytes[..4].copy_from_slice(&version.to_be_bytes());
    base58::encode_check(&bytes)
}

fn refusal(input: &str) -> KeyError {
    WalletKey::parse(input).expect_err("must be refused")
}

/// No stretch of the input may show up in anything the error prints.
fn assert_silent_about(input: &str, error: KeyError) {
    const WINDOW: usize = 12;
    let printed = format!("{error} {error:?}");
    let chars: Vec<char> = input.trim().chars().collect();
    for window in chars.windows(WINDOW) {
        let part: String = window.iter().collect();
        assert!(!printed.contains(&part), "error shows part of the input");
    }
}

fn address(key: &WalletKey, script: WalletScript, chain: Chain, index: u32) -> String {
    let spk = key
        .chain_key(chain)
        .unwrap()
        .script_pubkey(script, index)
        .unwrap();
    crate::script::address_of(spk.as_bytes()).unwrap()
}

#[test]
fn derives_the_bip84_addresses_from_its_zpub() {
    let key = WalletKey::parse(BIP84_ZPUB).unwrap();
    assert_eq!(key.script(), Some(WalletScript::P2wpkh));
    assert_eq!(key.depth(), 3);
    for (chain, index, expected) in BIP84_ADDRESSES {
        assert_eq!(address(&key, WalletScript::P2wpkh, chain, index), expected);
    }
}

#[test]
fn derives_the_bip86_addresses_from_its_xpub() {
    let key = WalletKey::parse(BIP86_XPUB).unwrap();
    assert_eq!(key.script(), None, "a plain xpub does not say its script");
    for (chain, index, expected) in BIP86_ADDRESSES {
        assert_eq!(address(&key, WalletScript::P2tr, chain, index), expected);
    }
}

#[test]
fn derives_the_bip49_script_of_its_account_key() {
    let key = WalletKey::parse(&reversioned(BIP49_UPUB, YPUB_VERSION)).unwrap();
    assert_eq!(key.script(), Some(WalletScript::P2shP2wpkh));
    let chain = key.chain_key(Chain::Receive).unwrap();
    let spk = chain.script_pubkey(WalletScript::P2shP2wpkh, 0).unwrap();
    let hash = <[u8; 20]>::from_hex(BIP49_SCRIPT_HASH).unwrap();
    let expected = ScriptBuf::new_p2sh(&ScriptHash160::from_byte_array(hash));
    assert_eq!(spk, expected);
}

#[test]
fn derives_the_unhardened_bip32_children() {
    let parent = WalletKey::parse(V1_M_0H).unwrap();
    let change = parent.chain_key(Chain::Change).unwrap();
    assert_eq!(change.xpub, V1_M_0H_1.parse::<Xpub>().unwrap());
}

#[test]
fn p2pkh_pays_the_hash_of_the_bip32_child_key() {
    let node = ChainKey::of(V1_M_0H_1_2H_2.parse().unwrap());
    let child: Xpub = V1_M_0H_1_2H_2_1E9.parse().unwrap();
    let expected = ScriptBuf::new_p2pkh(&PublicKey::new(child.public_key).pubkey_hash());
    let spk = node.script_pubkey(WalletScript::P2pkh, 1_000_000_000);
    assert_eq!(spk, Some(expected));
}

#[test]
fn a_hardened_index_derives_nothing() {
    let chain = WalletKey::parse(V1_M)
        .unwrap()
        .chain_key(Chain::Receive)
        .unwrap();
    assert_eq!(chain.script_pubkey(WalletScript::P2wpkh, 1 << 31), None);
}

#[test]
fn spaces_around_the_key_are_ignored() {
    let key = WalletKey::parse(&format!("  \t{BIP84_ZPUB}\r\n ")).unwrap();
    assert_eq!(
        address(&key, WalletScript::P2wpkh, Chain::Receive, 0),
        BIP84_ADDRESSES[0].2
    );
}

#[test]
fn debug_prints_only_the_fingerprint_of_the_given_key() {
    let key = WalletKey::parse(V1_M).unwrap();
    // The child records its parent's fingerprint.
    let expected = V1_M_0H
        .parse::<Xpub>()
        .unwrap()
        .parent_fingerprint
        .to_string();
    assert_eq!(key.fingerprint(), expected);
    assert_eq!(format!("{key:?}"), format!("WalletKey({expected})"));
    assert_eq!(key.depth(), 0);
}

#[test]
fn a_damaged_checksum_is_refused_without_echo() {
    let mut damaged = BIP86_XPUB.to_owned();
    damaged.pop();
    damaged.push('R');
    assert_eq!(refusal(&damaged), KeyError::Invalid);
    assert_silent_about(&damaged, refusal(&damaged));
}

#[test]
fn the_invalid_keys_of_bip32_vector_5_are_refused() {
    for key in V5_PUBLIC_INVALID {
        assert_eq!(refusal(key), KeyError::Invalid, "{key}");
        assert_silent_about(key, refusal(key));
    }
}

#[test]
fn every_private_prefix_is_refused_as_a_secret() {
    for (prefix, version) in PRIVATE_VERSIONS {
        let key = reversioned(V1_M_PRV, version);
        assert!(key.starts_with(prefix), "{prefix}");
        assert_eq!(refusal(&key), KeyError::Secret, "{prefix}");
        assert_silent_about(&key, refusal(&key));
    }
    assert_eq!(refusal(BIP84_ZPRV), KeyError::Secret);
}

#[test]
fn a_private_key_is_recognized_in_any_wrapping_or_damage() {
    let truncated = &V1_M_PRV[..40];
    let descriptor = format!("wpkh([d34db33f/84h/0h/0h]{BIP84_ZPRV}/0/*)");
    let after_public = format!("{BIP86_XPUB} {V1_M_PRV}");
    for input in [truncated, &descriptor, &after_public] {
        assert_eq!(refusal(input), KeyError::Secret);
        assert_silent_about(input, refusal(input));
    }
}

#[test]
fn other_private_key_forms_are_secrets() {
    let raw = "c9bdb49cfbaedca21c4b1f3a7803c34636b1d7dc55a717132443fc3f4c5867e8";
    let prefixed = format!("0x{raw}");
    let upper_prefixed = format!("0X{}", raw.to_ascii_uppercase());
    for input in [BIP84_WIF, BIP49_WIF, raw, &prefixed, &upper_prefixed] {
        assert_eq!(refusal(input), KeyError::Secret);
        assert_silent_about(input, refusal(input));
    }
}

#[test]
fn recovery_phrases_of_12_to_24_words_are_secrets() {
    let twelve = BIP84_PHRASE.to_owned();
    let twenty_four = format!("{}art", "abandon ".repeat(23));
    let lines = BIP84_PHRASE.replace(' ', "\n");
    let commas = BIP84_PHRASE.replace(' ', ",");
    for input in [twelve, twenty_four, lines, commas] {
        assert_eq!(refusal(&input), KeyError::Secret);
        assert_silent_about(&input, refusal(&input));
    }
}

#[test]
fn the_secret_message_is_the_contracts() {
    assert_eq!(
        KeyError::Secret.to_string(),
        "this looks like a private key or a recovery phrase: never enter it anywhere but in your wallet"
    );
}

#[test]
fn multisig_and_testnet_keys_are_named() {
    for (name, version) in MULTISIG_VERSIONS {
        let key = reversioned(V1_M, version);
        assert_eq!(refusal(&key), KeyError::Multisig(name));
        assert_silent_about(&key, refusal(&key));
    }
    for (name, version) in TESTNET_VERSIONS {
        let key = reversioned(V1_M, version);
        assert_eq!(refusal(&key), KeyError::Testnet(name));
        assert!(refusal(&key).to_string().contains(name));
    }
    assert_eq!(refusal(BIP49_UPUB), KeyError::Testnet("upub"));
    assert_eq!(reversioned(V1_M, XPUB), V1_M, "the helper keeps the key");
}

#[test]
fn anything_else_is_invalid() {
    let long = "x".repeat(100_000);
    for input in [
        "",
        "   ",
        "hello",
        "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu",
        &long,
    ] {
        assert_eq!(refusal(input), KeyError::Invalid);
    }
}
