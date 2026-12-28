//! Serde helpers: exact BTC to satoshi conversion and fast hex decoding.

use serde::de::{self, Deserializer, Visitor};
use serde::Deserialize;
use smallvec::SmallVec;
use std::fmt;

/// Inline capacity that fits every standard scriptPubKey (P2TR is 34 bytes).
pub const SCRIPT_INLINE_LEN: usize = 34;

/// A script held inline when small, on the heap otherwise.
pub type Script = SmallVec<[u8; SCRIPT_INLINE_LEN]>;

const SATS_PER_BTC: f64 = 100_000_000.0;
const MAX_MONEY_SATS: u64 = 21_000_000 * 100_000_000;

/// Convert a BTC amount as printed by Core into integer satoshis.
///
/// Returns `None` for negative, non-finite or above-supply amounts.
#[must_use]
pub fn btc_to_sats(btc: f64) -> Option<u64> {
    if !btc.is_finite() || btc < 0.0 {
        return None;
    }
    let sats = (btc * SATS_PER_BTC).round();
    if sats > MAX_MONEY_SATS as f64 {
        return None;
    }
    Some(sats as u64)
}

fn sats_from_f64<E: de::Error>(btc: f64) -> Result<u64, E> {
    btc_to_sats(btc).ok_or_else(|| E::custom(format!("invalid BTC amount {btc}")))
}

/// `#[serde(deserialize_with)]` for a BTC amount into sats.
pub fn sats<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    sats_from_f64(f64::deserialize(d)?)
}

/// `#[serde(deserialize_with)]` for an optional BTC amount into sats.
pub fn sats_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Option::<f64>::deserialize(d)?
        .map(sats_from_f64)
        .transpose()
}

fn decode_hex<E: de::Error>(text: &str, dst: &mut [u8]) -> Result<(), E> {
    faster_hex::hex_decode(text.as_bytes(), dst).map_err(|e| E::custom(format!("invalid hex: {e}")))
}

struct HexVecVisitor;

impl Visitor<'_> for HexVecVisitor {
    type Value = Vec<u8>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a hex string")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Vec<u8>, E> {
        let mut out = vec![0u8; text.len() / 2];
        decode_hex(text, &mut out)?;
        Ok(out)
    }
}

struct HexScriptVisitor;

impl Visitor<'_> for HexScriptVisitor {
    type Value = Script;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a hex string")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Script, E> {
        let mut out = Script::from_elem(0, text.len() / 2);
        decode_hex(text, &mut out)?;
        Ok(out)
    }
}

/// Hex string into `Vec<u8>`.
pub fn hex_vec<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    d.deserialize_str(HexVecVisitor)
}

/// Hex string into an inline-capable script buffer.
pub fn hex_script<'de, D: Deserializer<'de>>(d: D) -> Result<Script, D::Error> {
    d.deserialize_str(HexScriptVisitor)
}

/// Optional hex string into `Option<Vec<u8>>`.
pub fn hex_vec_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
    struct OptVisitor;
    impl<'de> Visitor<'de> for OptVisitor {
        type Value = Option<Vec<u8>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an optional hex string")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
            hex_vec(d).map(Some)
        }
    }
    d.deserialize_option(OptVisitor)
}

/// `scriptPubKey` object: only its `hex` field is kept.
pub fn script_pubkey<'de, D: Deserializer<'de>>(d: D) -> Result<Script, D::Error> {
    #[derive(Deserialize)]
    struct Wrapper {
        #[serde(deserialize_with = "hex_script")]
        hex: Script,
    }
    Wrapper::deserialize(d).map(|w| w.hex)
}

/// A `Vec<u8>` decoded from a JSON hex string (the `result` of verbosity-0 calls).
pub struct HexBytes(pub Vec<u8>);

impl<'de> Deserialize<'de> for HexBytes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        hex_vec(d).map(HexBytes)
    }
}
