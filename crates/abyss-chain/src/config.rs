//! Engine configuration, deserialized from the server's `[engine]` TOML table.

use crate::error::EngineError;
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Duration;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

/// Environment variable holding the Core RPC password (never a config file).
pub const RPC_PASSWORD_ENV: &str = "ABYSS_RPC_PASS";

/// Everything the engine needs; every field has a default, so an empty table is valid.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EngineConfig {
    /// Core JSON-RPC base URL.
    pub rpc_url: String,
    /// Core JSON-RPC user (the password comes from [`RPC_PASSWORD_ENV`]).
    pub rpc_user: String,
    /// Concurrent RPC calls allowed (Core runs `rpcthreads=4`).
    pub rpc_max_concurrent: usize,
    /// Shared RPC slots reserved for interactive calls; background work may
    /// use at most `rpc_max_concurrent - rpc_reserved_interactive` slots at
    /// once.
    #[serde(default = "default_rpc_reserved_interactive")]
    pub rpc_reserved_interactive: usize,
    /// Core P2P address (`host:port`).
    pub p2p_addr: String,
    /// electrs RocksDB directory (opened read-only as a secondary).
    pub electrs_db: PathBuf,
    /// Scratch directory for the electrs secondary instance.
    pub electrs_secondary_dir: PathBuf,
    /// electrs index block cache, MiB.
    pub electrs_cache_mb: u64,
    /// How long a query waits for the electrs index to finish opening, ms.
    pub electrs_wait_ms: u64,
    /// Abyss store directory.
    pub store_path: PathBuf,
    /// Store byte budget, GiB.
    pub store_budget_gb: u64,
    /// Store block cache, MiB.
    pub store_cache_mb: u64,
    /// Raw block cache, MiB.
    pub block_cache_mb: u64,
    /// Newest blocks that are never evicted from the raw block cache.
    pub pinned_blocks: usize,
    /// Decoded transaction cache, MiB.
    pub tx_cache_mb: u64,
    /// Lifetime of an unconfirmed transaction in the decoded cache, ms.
    pub unconfirmed_tx_ttl_ms: u64,
    /// Block summaries kept in memory.
    pub summary_cache_entries: u64,
    /// Blocks fetched concurrently by one scan.
    pub fetch_concurrency: usize,
    /// Address scans that may be heavy at once (the rest queue).
    pub max_heavy_address_jobs: usize,
    /// Unscanned heights above which an address scan counts as heavy.
    pub heavy_scan_heights: usize,
    /// Seconds an address scan keeps running with nobody waiting for it before it pauses.
    pub address_idle_grace_secs: u64,
    /// Address scans that run at once (the rest wait first-come first-served).
    pub address_max_active_scans: usize,
    /// Blocks per second all address scans together may fetch from Core.
    pub address_scan_blocks_per_sec: u32,
    /// Scan block fetches allowed back to back before the rate limit applies.
    pub address_scan_burst: u32,
    /// Synchronous budget of an address request, ms.
    pub address_budget_ms: u64,
    /// Newest funding heights an address request waits for.
    pub address_budget_heights: u32,
    /// Total time `blocks()` may spend on cold block stats, ms.
    pub blocks_budget_ms: u64,
    /// Newest blocks whose summaries are warmed at startup.
    pub warm_blocks: u32,
    /// Newest blocks whose transaction lists are resolved (`getblock v3`) at startup.
    pub warm_resolve_blocks: u32,
    /// Interval of the `getbestblockhash` safety poll, s.
    pub safety_poll_secs: u64,
    /// Interval of the mempool reconcile against `getrawmempool`, s.
    pub mempool_reconcile_secs: u64,
    /// Raw transactions requested from the peer per mempool bootstrap batch.
    pub mempool_bootstrap_batch: usize,
    /// Longest the mempool bootstrap waits for the peer's first transaction `inv`, ms.
    pub mempool_first_inv_wait_ms: u64,
    /// Follow the mempool (disable for read-only history use).
    pub mempool_enabled: bool,
    /// Newest blocks the background backfill fetches stats for; 0 disables it.
    #[serde(default = "default_stats_backfill_blocks")]
    pub stats_backfill_blocks: u32,
    /// Delay between backfilled blocks, ms (gentle on a Pi 4).
    #[serde(default = "default_stats_backfill_interval_ms")]
    pub stats_backfill_interval_ms: u64,
    /// Delay between blocks of the window resolved for exact low fee rates, ms; 0 disables it.
    #[serde(default = "default_stats_refine_interval_ms")]
    pub stats_refine_interval_ms: u64,
    /// Newest blocks whose profile is held in memory and made by the refine loop, newest first;
    /// 0 disables both.
    #[serde(default = "default_profile_backfill_blocks")]
    pub profile_backfill_blocks: u32,
}

fn default_rpc_reserved_interactive() -> usize {
    1
}

fn default_stats_backfill_blocks() -> u32 {
    4_032
}

fn default_stats_backfill_interval_ms() -> u64 {
    2_000
}

fn default_profile_backfill_blocks() -> u32 {
    1_008
}

fn default_stats_refine_interval_ms() -> u64 {
    30_000
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            rpc_url: "http://127.0.0.1:8332".into(),
            rpc_user: "bitcoin".into(),
            rpc_max_concurrent: 4,
            rpc_reserved_interactive: 1,
            p2p_addr: "127.0.0.1:8333".into(),
            electrs_db: "/var/lib/electrs/db/bitcoin".into(),
            electrs_secondary_dir: "/var/lib/abyss/secondary".into(),
            electrs_cache_mb: 128,
            electrs_wait_ms: 5_000,
            store_path: "/var/lib/abyss/db".into(),
            store_budget_gb: 20,
            store_cache_mb: 128,
            block_cache_mb: 320,
            pinned_blocks: 12,
            tx_cache_mb: 32,
            unconfirmed_tx_ttl_ms: 30_000,
            summary_cache_entries: 20_000,
            fetch_concurrency: 4,
            max_heavy_address_jobs: 2,
            heavy_scan_heights: 24,
            address_idle_grace_secs: 30,
            address_max_active_scans: 3,
            address_scan_blocks_per_sec: 10,
            address_scan_burst: 32,
            address_budget_ms: 1_500,
            address_budget_heights: 200,
            blocks_budget_ms: 300,
            warm_blocks: 12,
            warm_resolve_blocks: 3,
            safety_poll_secs: 30,
            mempool_reconcile_secs: 60,
            mempool_bootstrap_batch: 500,
            mempool_first_inv_wait_ms: 15_000,
            mempool_enabled: true,
            stats_backfill_blocks: default_stats_backfill_blocks(),
            stats_backfill_interval_ms: default_stats_backfill_interval_ms(),
            stats_refine_interval_ms: default_stats_refine_interval_ms(),
            profile_backfill_blocks: default_profile_backfill_blocks(),
        }
    }
}

impl EngineConfig {
    /// Parse the server's opaque `[engine]` table.
    ///
    /// # Errors
    /// [`EngineError::Config`] on unknown keys, wrong types or invalid values.
    pub fn from_toml(table: &toml::Table) -> Result<Self, EngineError> {
        let cfg: Self = toml::Value::Table(table.clone())
            .try_into()
            .map_err(|e: toml::de::Error| EngineError::Config(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Reject values the engine cannot run with.
    ///
    /// # Errors
    /// [`EngineError::Config`] naming the offending field.
    pub fn validate(&self) -> Result<(), EngineError> {
        let positive = [
            ("rpc_max_concurrent", self.rpc_max_concurrent as u64),
            ("fetch_concurrency", self.fetch_concurrency as u64),
            ("max_heavy_address_jobs", self.max_heavy_address_jobs as u64),
            ("block_cache_mb", self.block_cache_mb),
            ("safety_poll_secs", self.safety_poll_secs),
            ("unconfirmed_tx_ttl_ms", self.unconfirmed_tx_ttl_ms),
            (
                "address_max_active_scans",
                self.address_max_active_scans as u64,
            ),
            (
                "address_scan_blocks_per_sec",
                u64::from(self.address_scan_blocks_per_sec),
            ),
            ("address_scan_burst", u64::from(self.address_scan_burst)),
        ];
        match positive.iter().find(|(_, value)| *value == 0) {
            Some((name, _)) => Err(EngineError::Config(format!("{name} must be > 0"))),
            None => Ok(()),
        }
    }

    /// Raw block cache capacity in bytes.
    #[must_use]
    pub fn block_cache_bytes(&self) -> u64 {
        self.block_cache_mb * MIB
    }

    /// Decoded transaction cache capacity in bytes.
    #[must_use]
    pub fn tx_cache_bytes(&self) -> u64 {
        self.tx_cache_mb * MIB
    }

    /// Store byte budget.
    #[must_use]
    pub fn store_budget_bytes(&self) -> u64 {
        self.store_budget_gb * GIB
    }

    /// Store block cache in bytes.
    #[must_use]
    pub fn store_cache_bytes(&self) -> usize {
        (self.store_cache_mb * MIB) as usize
    }

    /// electrs block cache in bytes.
    #[must_use]
    pub fn electrs_cache_bytes(&self) -> usize {
        (self.electrs_cache_mb * MIB) as usize
    }

    /// Wait bound for the electrs index.
    #[must_use]
    pub fn electrs_wait(&self) -> Duration {
        Duration::from_millis(self.electrs_wait_ms)
    }

    /// Synchronous budget of an address request.
    #[must_use]
    pub fn address_budget(&self) -> Duration {
        Duration::from_millis(self.address_budget_ms)
    }

    /// How long an unwatched address scan keeps running before it pauses.
    #[must_use]
    pub fn address_idle_grace(&self) -> Duration {
        Duration::from_secs(self.address_idle_grace_secs)
    }

    /// Time `blocks()` may spend on cold stats.
    #[must_use]
    pub fn blocks_budget(&self) -> Duration {
        Duration::from_millis(self.blocks_budget_ms)
    }

    /// The RPC password from [`RPC_PASSWORD_ENV`] (empty when unset).
    #[must_use]
    pub fn rpc_password_from_env() -> String {
        std::env::var(RPC_PASSWORD_ENV).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<EngineConfig, EngineError> {
        EngineConfig::from_toml(&text.parse::<toml::Table>().expect("valid toml"))
    }

    #[test]
    fn partial_table_overrides_only_named_fields() {
        let cfg = parse("block_cache_mb = 64\nrpc_user = \"u\"").expect("parses");
        assert_eq!(cfg.block_cache_mb, 64);
        assert_eq!(cfg.rpc_user, "u");
        assert_eq!(cfg.pinned_blocks, EngineConfig::default().pinned_blocks);
    }

    #[test]
    fn unknown_key_is_a_config_error() {
        assert!(matches!(
            parse("rpc_pass = \"x\""),
            Err(EngineError::Config(_))
        ));
    }

    #[test]
    fn zero_unconfirmed_ttl_is_rejected_and_default_is_thirty_seconds() {
        assert!(matches!(
            parse("unconfirmed_tx_ttl_ms = 0"),
            Err(EngineError::Config(_))
        ));
        assert_eq!(EngineConfig::default().unconfirmed_tx_ttl_ms, 30_000);
    }

    #[test]
    fn zero_concurrency_is_rejected() {
        assert!(matches!(
            parse("fetch_concurrency = 0"),
            Err(EngineError::Config(_))
        ));
    }

    #[test]
    fn zero_scan_limits_are_rejected() {
        for key in [
            "address_max_active_scans",
            "address_scan_blocks_per_sec",
            "address_scan_burst",
        ] {
            assert!(matches!(
                parse(&format!("{key} = 0")),
                Err(EngineError::Config(_))
            ));
        }
    }

    #[test]
    fn scan_burst_defaults_to_32_and_is_read_from_toml() {
        assert_eq!(EngineConfig::default().address_scan_burst, 32);
        let cfg = parse("address_scan_burst = 8").expect("parse");
        assert_eq!(cfg.address_scan_burst, 8);
    }

    #[test]
    fn scan_bounds_default_to_the_pi4_safe_values() {
        let cfg = EngineConfig::default();
        assert_eq!(
            (
                cfg.address_idle_grace_secs,
                cfg.address_max_active_scans,
                cfg.address_scan_blocks_per_sec
            ),
            (30, 3, 10)
        );
    }

    #[test]
    fn empty_table_gives_defaults() {
        let cfg = EngineConfig::from_toml(&toml::Table::new()).expect("defaults parse");
        assert_eq!(cfg, EngineConfig::default());
    }
}
