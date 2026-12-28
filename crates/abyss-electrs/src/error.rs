//! Error type for the electrs index reader.

use std::path::PathBuf;

/// Everything that can go wrong reading the electrs index.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    /// Opening the primary DB as a secondary instance failed.
    #[error("failed to open electrs DB {primary} as secondary at {secondary}: {source}")]
    Open {
        /// Primary (electrs) DB directory.
        primary: PathBuf,
        /// Secondary scratch directory.
        secondary: PathBuf,
        /// Underlying RocksDB error.
        source: rocksdb::Error,
    },
    /// Creating the secondary scratch directory failed.
    #[error("failed to create secondary directory {path}: {source}")]
    CreateDir {
        /// Directory that could not be created.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The primary and secondary directories are the same; that would open the DB read-write.
    #[error("secondary directory {0} must differ from the primary directory")]
    SecondaryIsPrimary(PathBuf),
    /// A required column family is missing from the opened DB.
    #[error("column family `{0}` is missing from the electrs DB")]
    MissingColumnFamily(&'static str),
    /// A RocksDB read failed.
    #[error("rocksdb {operation} failed: {source}")]
    Rocks {
        /// What we were doing.
        operation: &'static str,
        /// Underlying RocksDB error.
        source: rocksdb::Error,
    },
    /// `catch_up` failed.
    #[error("failed to catch up with the electrs primary: {0}")]
    CatchUp(rocksdb::Error),
    /// The `T` row in `headers` is not a 32-byte hash.
    #[error("tip row in headers CF has {0} bytes, expected 32")]
    CorruptTip(usize),
    /// The headers CF has no tip row, so no chain can be built.
    #[error("headers CF has no tip row (key `T`)")]
    MissingTip,
    /// The tip header is not among the stored headers.
    #[error("tip header {0} is not present in the headers CF")]
    TipHeaderNotFound(bitcoin::BlockHash),
    /// Walking `prev_blockhash` from the tip hit a header that is not stored.
    #[error("header chain broken: parent {parent} of the header at height {height} is missing")]
    BrokenHeaderChain {
        /// Missing parent hash.
        parent: bitcoin::BlockHash,
        /// Height the child would have had, counting down from the tip chain length.
        height: usize,
    },
    /// The header chain never reached a genesis header (cycle or truncated).
    #[error("header chain from the tip does not terminate at a genesis header")]
    HeaderChainNotTerminated,
    /// A transaction claims more outputs than any valid transaction can have.
    #[error("{0} outputs exceeds the supported maximum {1}")]
    TooManyOutputs(u32, u32),
}
