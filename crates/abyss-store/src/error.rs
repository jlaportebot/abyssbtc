//! Error types of the store.

use thiserror::Error;

/// Failure to decode a stored record. Never raised by a panic: corrupt or
/// truncated bytes always surface as one of these.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CodecError {
    /// The input ended before `what` could be read.
    #[error("input truncated while reading {what}")]
    Truncated {
        /// Name of the field being read.
        what: &'static str,
    },
    /// A LEB128 varint did not fit in 64 bits (or in the requested width).
    #[error("varint overflows the target integer")]
    VarintOverflow,
    /// The leading version byte is not one this build understands.
    #[error("unsupported {record} encoding version {found}")]
    UnsupportedVersion {
        /// Record kind.
        record: &'static str,
        /// Version byte found in the data.
        found: u8,
    },
    /// A field held a value outside its domain (bad tag, invalid UTF-8, absurd count).
    #[error("invalid value: {0}")]
    InvalidValue(&'static str),
    /// Bytes remained after the record was fully decoded.
    #[error("{0} trailing bytes after record")]
    TrailingBytes(usize),
}

/// Errors returned by [`crate::Store`].
#[derive(Debug, Error)]
pub enum StoreError {
    /// RocksDB failed.
    #[error("rocksdb error while {context}: {source}")]
    Rocks {
        /// What the store was doing.
        context: String,
        /// Underlying error.
        #[source]
        source: rocksdb::Error,
    },
    /// A stored value could not be decoded.
    #[error("corrupt record while {context}: {source}")]
    Codec {
        /// What the store was reading.
        context: String,
        /// Underlying error.
        #[source]
        source: CodecError,
    },
    /// The database was written by a different schema version.
    #[error("database schema version {found} is not supported (this build supports {supported})")]
    SchemaMismatch {
        /// Version found on disk.
        found: u32,
        /// Version this build reads and writes.
        supported: u32,
    },
    /// Internal invariant of the on-disk layout is violated.
    #[error("store layout is inconsistent: {0}")]
    Inconsistent(String),
    /// The caller passed arguments the store cannot honour.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
}

/// Result alias used across the crate.
pub type Result<T> = std::result::Result<T, StoreError>;

pub(crate) fn rocks(context: &'static str) -> impl FnOnce(rocksdb::Error) -> StoreError {
    move |source| StoreError::Rocks {
        context: context.to_owned(),
        source,
    }
}

pub(crate) fn codec(context: &'static str) -> impl FnOnce(CodecError) -> StoreError {
    move |source| StoreError::Codec {
        context: context.to_owned(),
        source,
    }
}
