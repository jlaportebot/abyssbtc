//! Abyss persistent cache. See `docs/ARCHITECTURE.md` §6.
//!
//! Everything confirmed on-chain is immutable, so the engine fetches it once
//! and keeps it here, bounded by a byte budget with FIFO eviction. The API is
//! synchronous and `Send + Sync`: call it through `spawn_blocking`.
//!
//! Layout (one RocksDB, one column family per access pattern): `headers`
//! (height → 80 bytes), `blocks`, `block_txs` (chunked tx lists), `txs`,
//! `outspends`, `addr_state` + `addr_hist` + `addr_outs` (chunked), plus the
//! `profiles` (block hash → block profile), the `by_height` reorg index and the `gc_log`
//! eviction queue. The profiles, the mempool history and the replacement record are kept apart
//! from the eviction budget.

pub mod address;
mod audit;
pub mod codec;
pub mod error;
mod gc;
mod history;
mod memory;
mod options;
mod profile;
pub mod records;
mod replacements;
mod rollback;
mod store;
mod upgrade;

pub use address::{AddressRecord, ITEMS_PER_CHUNK};
pub use error::{CodecError, Result, StoreError};
pub use gc::StoreStats;
pub use memory::StoreMemory;
pub use options::StoreConfig;
pub use records::{
    AddressEntry, AddressScan, BlockRecord, CoinbaseInfo, Confirmation, FundedOutpoint, Outspend,
    Prevout, RawHeader, Record, Tip, TxRecord, TxRow, HEADER_LEN,
};
pub use replacements::ReplacementRow;
pub use rollback::RollbackReport;
pub use store::{Store, ROWS_PER_CHUNK, SCHEMA_VERSION};
