//! Wire types of unconfirmed transactions: their package and projected place
//! (`mempool` of `GET /api/tx/:txid`) and their replacement history (RBF).

use crate::hash::Txid;
use serde::{Deserialize, Serialize};

/// Where an unconfirmed transaction stands and what it is tied to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MempoolPlace {
    /// Rate at which the projection takes it, sat/vB.
    pub effective_fee_rate: f64,
    /// 0-based projected block; omitted when not in the latest projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<u32>,
    /// Virtual size picked before it; omitted with `block`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vsize_ahead: Option<u64>,
    pub ancestors: Relatives,
    pub descendants: Relatives,
    /// Ancestors first, each group parents before children; at most [`MAX_PACKAGE_ROWS`].
    pub package: Vec<PackageTx>,
    /// Rows there would be without the cap.
    pub package_total: u32,
}

/// Most rows of [`MempoolPlace::package`].
pub const MAX_PACKAGE_ROWS: usize = 50;

/// Sums over the in-pool ancestors or descendants, the transaction itself excluded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relatives {
    pub count: u32,
    pub vsize: u64,
    pub fees: u64,
}

/// How a package row is related to the transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relation {
    Ancestor,
    Descendant,
}

/// One related transaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageTx {
    pub txid: Txid,
    pub relation: Relation,
    pub fee: u64,
    pub vsize: u32,
    pub fee_rate: f64,
}

/// What became of one version, computed when asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VersionState {
    /// In the mempool.
    Pool,
    /// Replaced, and neither back in the pool nor mined.
    Replaced,
    /// In a block of the best chain.
    Mined,
    /// Neither of these.
    Gone,
}

/// One version of a payment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TxVersion {
    pub txid: Txid,
    /// Omitted when unknown: a replacement first seen in a block whose inputs could not be
    /// resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<u64>,
    pub vsize: u32,
    /// Omitted with `fee`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_rate: Option<f64>,
    pub value_out: u64,
    pub first_seen: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_at: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<Txid>,
    /// The replaced parent this one left with (it did not conflict itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evicted_with: Option<Txid>,
    /// This version signalled BIP125 replaceability.
    pub signalled: bool,
    pub state: VersionState,
}

/// `GET /api/tx/:txid/replacements`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TxReplacements {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<Txid>,
    /// The newest version; the txid asked about when nothing is known.
    pub current: Txid,
    /// Newest first, the one asked about included; empty when nothing is known.
    pub versions: Vec<TxVersion>,
}

/// One replacement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplacementEvent {
    pub at: u32,
    pub old: TxVersion,
    pub new: TxVersion,
}

/// `GET /api/mempool/replacements`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplacementList {
    /// Newest first.
    pub replacements: Vec<ReplacementEvent>,
    /// Unix time from which the record is complete.
    pub since: u32,
}
