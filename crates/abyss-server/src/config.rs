//! Server configuration (TOML). Every field has a default.

use serde::Deserialize;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default listen address.
pub const DEFAULT_LISTEN: &str = "0.0.0.0:8477";
/// Default response-cache budget: 128 MiB.
pub const DEFAULT_CACHE_BYTES: u64 = 128 * 1024 * 1024;
/// Default per-request timeout.
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
/// Default cap on requests being handled at once.
pub const DEFAULT_MAX_CONCURRENT_REQUESTS: usize = 2048;
/// Default cap on open SSE streams.
pub const DEFAULT_MAX_SSE_CLIENTS: usize = 1024;

/// Why a configuration could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("failed to read config {path}")]
    Read {
        /// The config path.
        path: PathBuf,
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },
    /// The TOML was malformed or had unknown keys.
    #[error("failed to parse config: {0}")]
    Parse(#[from] toml::de::Error),
    /// A value is out of range.
    #[error("invalid config: {0}")]
    Invalid(&'static str),
}

/// `abyss-server` settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    /// Address to listen on.
    pub listen: SocketAddr,
    /// Directory with the built frontend (`index.html` + hashed assets).
    pub static_dir: Option<PathBuf>,
    /// Response cache budget in bytes.
    pub cache_bytes: u64,
    /// Per-request timeout in milliseconds (504 `timeout` when exceeded).
    pub request_timeout_ms: u64,
    /// Concurrent in-flight requests before shedding with 503 `too_busy`.
    pub max_concurrent_requests: usize,
    /// Concurrent SSE streams before refusing with 503 `too_busy`.
    pub max_sse_clients: usize,
    /// Directory of label files (`*.csv`, see docs/API.md "Labels"); omitted = built-in sets only.
    pub labels_dir: Option<PathBuf>,
    /// Host names, besides IP addresses and `localhost`, that requests may be addressed to.
    pub allowed_hosts: Vec<String>,
    /// Opaque settings for the chain engine; interpreted by the engine later.
    pub engine: toml::Table,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: DEFAULT_LISTEN
                .parse()
                .expect("DEFAULT_LISTEN is a valid socket address"),
            static_dir: None,
            cache_bytes: DEFAULT_CACHE_BYTES,
            request_timeout_ms: DEFAULT_REQUEST_TIMEOUT_MS,
            max_concurrent_requests: DEFAULT_MAX_CONCURRENT_REQUESTS,
            max_sse_clients: DEFAULT_MAX_SSE_CLIENTS,
            labels_dir: None,
            allowed_hosts: Vec::new(),
            engine: toml::Table::new(),
        }
    }
}

impl ServerConfig {
    /// Parse and validate a TOML document.
    ///
    /// # Errors
    /// [`ConfigError`] for bad TOML, unknown keys or out-of-range values.
    pub fn from_toml_str(text: &str) -> Result<Self, ConfigError> {
        let cfg: Self = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Read, parse and validate a config file.
    ///
    /// # Errors
    /// [`ConfigError`] if the file is unreadable or invalid.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::from_toml_str(&text)
    }

    /// The request timeout as a [`Duration`].
    #[must_use]
    pub fn request_timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.cache_bytes == 0 {
            return Err(ConfigError::Invalid("cache_bytes must be > 0"));
        }
        if self.request_timeout_ms == 0 {
            return Err(ConfigError::Invalid("request_timeout_ms must be > 0"));
        }
        if self.max_concurrent_requests == 0 || self.max_sse_clients == 0 {
            return Err(ConfigError::Invalid("concurrency limits must be > 0"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_document_yields_defaults() {
        let cfg = ServerConfig::from_toml_str("").expect("parse");
        assert_eq!(cfg.listen.port(), 8477);
        assert_eq!(cfg.cache_bytes, DEFAULT_CACHE_BYTES);
        assert!(cfg.engine.is_empty());
    }

    #[test]
    fn unknown_field_is_rejected() {
        assert!(ServerConfig::from_toml_str("listn = \"1.2.3.4:1\"").is_err());
    }

    #[test]
    fn engine_table_is_kept_opaque() {
        let cfg = ServerConfig::from_toml_str("[engine]\nanything = 1\n[engine.nested]\nx = \"y\"")
            .expect("parse");
        assert_eq!(cfg.engine["anything"].as_integer(), Some(1));
    }

    #[test]
    fn zero_limits_are_rejected() {
        assert!(ServerConfig::from_toml_str("max_concurrent_requests = 0").is_err());
        assert!(ServerConfig::from_toml_str("cache_bytes = 0").is_err());
    }

    #[test]
    fn example_config_parses_and_matches_defaults() {
        let text = include_str!("../../../deploy/abyss.example.toml");
        let cfg = ServerConfig::from_toml_str(text).expect("example parses");
        let default = ServerConfig::default();
        assert_eq!(cfg.listen, default.listen);
        assert_eq!(cfg.cache_bytes, default.cache_bytes);
        assert_eq!(cfg.request_timeout_ms, default.request_timeout_ms);
        assert_eq!(cfg.max_concurrent_requests, default.max_concurrent_requests);
        assert_eq!(cfg.max_sse_clients, default.max_sse_clients);
    }
}
