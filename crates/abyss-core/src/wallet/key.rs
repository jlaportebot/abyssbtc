//! Reading an extended public key and deriving the wallet's scripts from it.
//!
//! Only public keys are ever read, and only the unhardened children `m/<0|1>/<index>`.
//! Anything that looks like a secret is refused before it is decoded, and no error of
//! this module carries any part of what was submitted.

use bitcoin::bip32::{ChildNumber, Xpub};
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::{Secp256k1, VerifyOnly};
use bitcoin::{base58, CompressedPublicKey, PublicKey, ScriptBuf, ScriptHash as ScriptHash160};
use serde::{Deserialize, Serialize};
use std::fmt;

#[cfg(test)]
mod tests;

/// Characters of a serialized extended key.
const KEY_CHARS: usize = 111;
/// Bytes of a serialized extended key, without the checksum.
const KEY_BYTES: usize = 78;
/// Fewest words of a recovery phrase.
const MIN_PHRASE_WORDS: usize = 12;
/// Hex digits of a raw private key.
const RAW_KEY_DIGITS: usize = 64;
/// Lengths of a private key in wallet import format (uncompressed, compressed).
const WIF_CHARS: std::ops::RangeInclusive<usize> = 51..=52;
/// First characters of a wallet import format key, mainnet and testnet.
const WIF_FIRST: [char; 5] = ['5', 'K', 'L', '9', 'c'];
/// Characters of a passphrase-encrypted private key (BIP38), which starts `6P`.
const ENCRYPTED_KEY_CHARS: usize = 58;
const PUBLIC_PREFIXES: [&str; 3] = ["xpub", "ypub", "zpub"];
const PRIVATE_PREFIXES: [&str; 10] = [
    "xprv", "yprv", "zprv", "Yprv", "Zprv", "tprv", "uprv", "vprv", "Uprv", "Vprv",
];
/// The version bytes of an `xpub`, which the other public forms are rewritten to.
const XPUB_VERSION: [u8; 4] = [0x04, 0x88, 0xb2, 0x1e];

/// The single-signature script types a wallet key can stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WalletScript {
    /// Legacy `1…` addresses (BIP44).
    #[serde(rename = "p2pkh")]
    P2pkh,
    /// Wrapped `SegWit` `3…` addresses (BIP49).
    #[serde(rename = "p2sh-p2wpkh")]
    P2shP2wpkh,
    /// Native `SegWit` `bc1q…` addresses (BIP84).
    #[serde(rename = "p2wpkh")]
    P2wpkh,
    /// Taproot `bc1p…` addresses (BIP86, key path only).
    #[serde(rename = "p2tr")]
    P2tr,
}

impl WalletScript {
    /// All four, the one to assume first when nothing tells them apart.
    pub const BY_PREFERENCE: [Self; 4] = [Self::P2wpkh, Self::P2tr, Self::P2shP2wpkh, Self::P2pkh];

    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::P2pkh => "p2pkh",
            Self::P2shP2wpkh => "p2sh-p2wpkh",
            Self::P2wpkh => "p2wpkh",
            Self::P2tr => "p2tr",
        }
    }
}

/// The two address chains of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chain {
    /// `m/0/…`: addresses given out to be paid.
    Receive,
    /// `m/1/…`: where the wallet sends its own change.
    Change,
}

impl Chain {
    /// Both chains, receive first.
    pub const BOTH: [Self; 2] = [Self::Receive, Self::Change];

    fn child(self) -> u32 {
        match self {
            Self::Receive => 0,
            Self::Change => 1,
        }
    }
}

/// Why a submitted key was refused. No variant holds any part of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// A private key or a recovery phrase.
    #[error(
        "this looks like a private key or a recovery phrase: never enter it anywhere but in your wallet"
    )]
    Secret,
    /// A SLIP-132 multisig public key.
    #[error("{0} is a multisig key: only single-signature xpub, ypub and zpub keys are supported")]
    Multisig(&'static str),
    /// A testnet public key.
    #[error("{0} is a testnet key: only mainnet keys are supported")]
    Testnet(&'static str),
    /// The request's `script` is not the one the key's prefix states.
    #[error("this key is for {0} addresses: leave `script` out or give {0}")]
    Contradiction(&'static str),
    /// Anything else.
    #[error("not a valid extended public key (xpub, ypub or zpub)")]
    Invalid,
}

/// What the version bytes of a public key say.
enum Version {
    Single(Option<WalletScript>),
    Refused(KeyError),
}

fn version_of(version: u32) -> Version {
    use KeyError::{Invalid, Multisig, Secret, Testnet};
    match version {
        0x0488_b21e => Version::Single(None),
        0x049d_7cb2 => Version::Single(Some(WalletScript::P2shP2wpkh)),
        0x04b2_4746 => Version::Single(Some(WalletScript::P2wpkh)),
        0x0295_b43f => Version::Refused(Multisig("Ypub")),
        0x02aa_7ed3 => Version::Refused(Multisig("Zpub")),
        0x0435_87cf => Version::Refused(Testnet("tpub")),
        0x044a_5262 => Version::Refused(Testnet("upub")),
        0x045f_1cf6 => Version::Refused(Testnet("vpub")),
        0x0242_89ef => Version::Refused(Testnet("Upub")),
        0x0257_5483 => Version::Refused(Testnet("Vpub")),
        0x0488_ade4 | 0x049d_7878 | 0x04b2_430c | 0x0295_b005 | 0x02aa_7a99 | 0x0435_8394
        | 0x044a_4e28 | 0x045f_18bc | 0x0242_85b5 | 0x0257_5048 => Version::Refused(Secret),
        _ => Version::Refused(Invalid),
    }
}

fn is_phrase(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|word| !word.is_empty())
        .count()
        >= MIN_PHRASE_WORDS
}

fn has_private_prefix(text: &str) -> bool {
    // A lone public key may hold these four letters by chance; it is not scanned.
    let lone_public =
        text.len() <= KEY_CHARS && PUBLIC_PREFIXES.iter().any(|p| text.starts_with(p));
    !lone_public && PRIVATE_PREFIXES.iter().any(|p| text.contains(p))
}

fn is_raw_key(text: &str) -> bool {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    digits.len() == RAW_KEY_DIGITS && digits.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_encoded_private_key(text: &str) -> bool {
    if !text.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let wif = WIF_CHARS.contains(&text.len()) && text.starts_with(WIF_FIRST);
    wif || (text.len() == ENCRYPTED_KEY_CHARS && text.starts_with("6P"))
}

fn looks_secret(text: &str) -> bool {
    is_phrase(text) || has_private_prefix(text) || is_raw_key(text) || is_encoded_private_key(text)
}

/// The bytes of a serialized extended key with a good checksum.
fn key_bytes(text: &str) -> Result<[u8; KEY_BYTES], KeyError> {
    if text.len() > KEY_CHARS + 1 {
        return Err(KeyError::Invalid);
    }
    // The decoder's error names characters of the input, so it is not kept.
    let bytes = base58::decode_check(text).map_err(|_| KeyError::Invalid)?;
    bytes.try_into().map_err(|_| KeyError::Invalid)
}

/// A root key has no parent and no child number (BIP32).
fn is_consistent(xpub: &Xpub) -> bool {
    xpub.depth > 0
        || (xpub.parent_fingerprint.to_bytes() == [0; 4]
            && xpub.child_number == ChildNumber::from(0))
}

/// An account's extended public key. `Debug` prints its fingerprint only.
#[derive(Clone)]
pub struct WalletKey {
    xpub: Xpub,
    script: Option<WalletScript>,
}

impl fmt::Debug for WalletKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WalletKey({})", self.fingerprint())
    }
}

impl WalletKey {
    /// Read an `xpub`, `ypub` or `zpub`, with any space around it.
    ///
    /// # Errors
    /// [`KeyError`] says why the value was refused, never what it was.
    pub fn parse(input: &str) -> Result<Self, KeyError> {
        let text = input.trim();
        if looks_secret(text) {
            return Err(KeyError::Secret);
        }
        let mut bytes = key_bytes(text)?;
        let version = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let script = match version_of(version) {
            Version::Single(script) => script,
            Version::Refused(error) => return Err(error),
        };
        bytes[..XPUB_VERSION.len()].copy_from_slice(&XPUB_VERSION);
        let xpub = Xpub::decode(&bytes).map_err(|_| KeyError::Invalid)?;
        if !is_consistent(&xpub) {
            return Err(KeyError::Invalid);
        }
        Ok(Self { xpub, script })
    }

    /// The script type the key's prefix states (`ypub`, `zpub`); `None` for an `xpub`.
    #[must_use]
    pub fn script(&self) -> Option<WalletScript> {
        self.script
    }

    /// Fingerprint of the given key itself, eight hex digits.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        self.xpub.fingerprint().to_string()
    }

    /// Depth of the given key in its tree.
    #[must_use]
    pub fn depth(&self) -> u8 {
        self.xpub.depth
    }

    /// Derive the key of one chain; do it once and derive every address from it.
    ///
    /// # Errors
    /// [`KeyError::Invalid`] in the (practically impossible) case BIP32 has no such child.
    pub fn chain_key(&self, chain: Chain) -> Result<ChainKey, KeyError> {
        let secp = Secp256k1::verification_only();
        let child = ChildNumber::from(chain.child());
        let xpub = self
            .xpub
            .ckd_pub(&secp, child)
            .map_err(|_| KeyError::Invalid)?;
        Ok(ChainKey { xpub, secp })
    }
}

/// The public key of one chain, from which its addresses' scripts are derived.
#[derive(Clone)]
pub struct ChainKey {
    xpub: Xpub,
    secp: Secp256k1<VerifyOnly>,
}

impl ChainKey {
    #[cfg(test)]
    fn of(xpub: Xpub) -> Self {
        let secp = Secp256k1::verification_only();
        Self { xpub, secp }
    }

    /// The scriptPubKey of address `index`; `None` for a hardened index, which a public
    /// key cannot derive.
    #[must_use]
    pub fn script_pubkey(&self, script: WalletScript, index: u32) -> Option<ScriptBuf> {
        let child = ChildNumber::from_normal_idx(index).ok()?;
        let key = self.xpub.ckd_pub(&self.secp, child).ok()?.public_key;
        let compressed = CompressedPublicKey(key);
        Some(match script {
            WalletScript::P2pkh => ScriptBuf::new_p2pkh(&PublicKey::new(key).pubkey_hash()),
            WalletScript::P2wpkh => ScriptBuf::new_p2wpkh(&compressed.wpubkey_hash()),
            WalletScript::P2shP2wpkh => {
                let witness = ScriptBuf::new_p2wpkh(&compressed.wpubkey_hash());
                let hash = ScriptHash160::hash(witness.as_bytes());
                ScriptBuf::new_p2sh(&hash)
            }
            WalletScript::P2tr => ScriptBuf::new_p2tr(&self.secp, key.x_only_public_key().0, None),
        })
    }
}
