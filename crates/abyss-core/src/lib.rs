//! Abyss core: the shared vocabulary of the workspace.
//!
//! * [`hash`], [`height`]: identifiers and their byte-order conventions.
//! * [`script`]: scriptPubKey classification and mainnet address conversion.
//! * [`api`]: the HTTP API wire types (`docs/API.md`).
//! * [`explorer`]: the [`explorer::Explorer`] trait between server and engine.
//! * [`profile`]: what a block is made of (`/api/block/:id/profile`).
//! * [`transfers`]: large transfers (`/api/transfers`).
//! * [`wallet`]: the wallet view from an extended public key.
//!
//! No I/O lives here.

pub mod api;
pub mod explorer;
pub mod fee;
pub mod hash;
pub mod height;
pub mod parse;
pub mod profile;
pub mod scan;
pub mod script;
pub mod transfers;
pub mod txpack;
pub mod unconfirmed;
pub mod wallet;

pub use explorer::{
    BlockId, ChainEvent, Explorer, ExplorerError, ExplorerResult, Fresh, Freshness,
};
pub use hash::{BlockHash, OutPoint, ScriptHash, Txid, Wtxid};
pub use height::Height;
pub use parse::{parse_block, parse_tx, BlockView, ParseError, TxView};
pub use scan::{FundingHit, OutPointSet, RawTxSummary, SpendingHit};
pub use script::ScriptType;
