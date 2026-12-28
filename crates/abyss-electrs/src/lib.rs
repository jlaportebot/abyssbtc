//! Read-only secondary view of the electrs 0.11.1 RocksDB index.
//!
//! See `docs/ARCHITECTURE.md` §4 for the on-disk format. Index rows are key-only,
//! `prefix[8] ‖ height u32 LE`; every returned height is a *candidate* (8-byte prefixes
//! collide) that the caller must confirm against the block. All methods block; call them
//! from `spawn_blocking`.

mod error;
mod headers;
mod index;
mod keys;
mod options;
mod stats;

pub use error::IndexError;
pub use index::{ElectrsIndex, Heights, INDEX_ROW_LEN};
pub use options::{IndexOptions, DEFAULT_BLOCK_CACHE_BYTES, DEFAULT_SCAN_READAHEAD_BYTES};
pub use stats::{CfStats, IndexStats};
