//! Error types: startup failures ([`EngineError`]) and upstream failures ([`SourceError`]).

use abyss_core::ExplorerError;
use abyss_net::{P2pError, RpcError};
use abyss_store::StoreError;
use std::path::PathBuf;

/// Why [`crate::Chain::start`] failed.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The `[engine]` table is invalid.
    #[error("invalid engine config: {0}")]
    Config(String),
    /// The store could not be opened or read at startup.
    #[error("failed to open the store at {path}: {source}")]
    Store {
        /// Store directory.
        path: PathBuf,
        /// Underlying failure.
        source: StoreError,
    },
    /// The initial header chain could not be built.
    #[error("failed to load the header chain: {0}")]
    Headers(String),
    /// The electrs index could not be opened.
    #[error("failed to open the electrs index: {0}")]
    Index(String),
    /// A blocking startup task panicked.
    #[error("startup task failed: {0}")]
    Task(String),
}

/// Failure of one upstream (Core RPC, P2P, electrs index).
#[derive(Debug, Clone, thiserror::Error)]
pub enum SourceError {
    /// The upstream does not have the object.
    #[error("not found: {0}")]
    NotFound(String),
    /// The upstream is unreachable or still starting.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// The upstream did not answer in time.
    #[error("timed out: {0}")]
    Timeout(String),
    /// Any other upstream failure.
    #[error("{0}")]
    Other(String),
}

impl From<SourceError> for ExplorerError {
    fn from(err: SourceError) -> Self {
        match err {
            SourceError::NotFound(m) => Self::NotFound(m),
            SourceError::Timeout(m) => Self::Timeout(m),
            SourceError::Unavailable(m) | SourceError::Other(m) => Self::Upstream(m),
        }
    }
}

impl From<RpcError> for SourceError {
    fn from(err: RpcError) -> Self {
        if err.is_not_found() {
            return Self::NotFound(err.to_string());
        }
        match err {
            RpcError::Timeout { .. } => Self::Timeout(err.to_string()),
            RpcError::Transport { .. } => Self::Unavailable(err.to_string()),
            _ => Self::Other(err.to_string()),
        }
    }
}

impl From<P2pError> for SourceError {
    fn from(err: P2pError) -> Self {
        match err {
            P2pError::NotFound { .. } => Self::NotFound(err.to_string()),
            P2pError::Timeout => Self::Timeout(err.to_string()),
            P2pError::NotConnected | P2pError::Disconnected | P2pError::Closed => {
                Self::Unavailable(err.to_string())
            }
        }
    }
}

/// Map a store failure to the API error taxonomy.
pub(crate) fn store_err(err: &StoreError) -> ExplorerError {
    ExplorerError::Upstream(format!("store: {err}"))
}

/// Map a failed blocking task (panic or cancellation) to the API error taxonomy.
pub(crate) fn join_err(err: &tokio::task::JoinError) -> ExplorerError {
    ExplorerError::Upstream(format!("internal task failed: {err}"))
}
