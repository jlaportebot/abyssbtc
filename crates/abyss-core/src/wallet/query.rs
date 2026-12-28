//! What a wallet request asks for, once its key has been read.

use super::key::{KeyError, WalletKey, WalletScript};
use crate::api::BalancePoint;
use serde::{Deserialize, Serialize};

/// One `POST /api/wallet`. Its `Debug` shows the key's fingerprint only.
#[derive(Debug, Clone)]
pub struct WalletQuery {
    /// The account's public key.
    pub key: WalletKey,
    /// The script type, stated by the key's prefix or by the request; `None` to find it from
    /// the history.
    pub script: Option<(WalletScript, ScriptFrom)>,
    /// Unused addresses in a row that end the search on a chain (`1..=MAX_GAP`).
    pub gap: u32,
    /// The block every figure is as of.
    pub at: BalancePoint,
}

/// Who said which script type the key stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptFrom {
    /// The key's own prefix (`ypub`, `zpub`).
    Key,
    /// The request's `script`.
    Request,
    /// The addresses that have a history.
    History,
}

impl WalletKey {
    /// The script type given the request's `script`; `None` when neither side names one.
    ///
    /// # Errors
    /// [`KeyError::Contradiction`] when the request names another type than the key's prefix.
    pub fn stated_script(
        &self,
        requested: Option<WalletScript>,
    ) -> Result<Option<(WalletScript, ScriptFrom)>, KeyError> {
        match (self.script(), requested) {
            (Some(own), Some(asked)) if own != asked => Err(KeyError::Contradiction(own.as_str())),
            (Some(own), _) => Ok(Some((own, ScriptFrom::Key))),
            (None, asked) => Ok(asked.map(|s| (s, ScriptFrom::Request))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The account key of the BIP84 test vector (the `zpub` of `m/84'/0'/0'`).
    const ZPUB: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";

    #[test]
    fn the_prefix_states_the_script_and_a_contradiction_is_refused() {
        let key = WalletKey::parse(ZPUB).expect("key");
        let own = Some((WalletScript::P2wpkh, ScriptFrom::Key));
        assert_eq!(key.stated_script(None), Ok(own));
        assert_eq!(key.stated_script(Some(WalletScript::P2wpkh)), Ok(own));
        let refused = key.stated_script(Some(WalletScript::P2pkh));
        assert_eq!(refused, Err(KeyError::Contradiction("p2wpkh")));
    }
}
