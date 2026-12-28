//! The `memory` section of `/api/stats` (`docs/API.md` "Memory").

use crate::state::AppState;
use abyss_core::api::{DbMemory, EngineMemory};
use abyss_core::Explorer;
use serde::Serialize;
use std::collections::BTreeMap;

/// Where Linux reports this process' memory.
const PROC_STATUS: &str = "/proc/self/status";
/// One label with its address, name and index entries.
const BYTES_PER_LABEL: u64 = 160;

/// The `memory` section: the kernel's figures, RocksDB's and estimates of the large structures.
#[derive(Debug, Default, Serialize)]
pub struct MemorySnapshot {
    /// `RssAnon`: resident heap and stacks.
    pub rss_anon_bytes: u64,
    /// `RssFile`: resident pages of the binary and mapped files.
    pub rss_file_bytes: u64,
    /// `VmSwap`: anonymous pages swapped out. A request that touches one waits for it.
    pub swap_bytes: u64,
    /// RocksDB instances by name.
    pub databases: BTreeMap<&'static str, DbMemory>,
    /// Estimated bytes of the large structures by name.
    pub components: BTreeMap<&'static str, u64>,
}

/// The value of a `Name:   123 kB` line, in bytes; 0 when absent.
fn status_bytes(status: &str, name: &str) -> u64 {
    status
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse::<u64>().ok())
        .map_or(0, |kib| kib * 1024)
}

fn snapshot_of(status: &str, engine: EngineMemory) -> MemorySnapshot {
    MemorySnapshot {
        rss_anon_bytes: status_bytes(status, "RssAnon"),
        rss_file_bytes: status_bytes(status, "RssFile"),
        swap_bytes: status_bytes(status, "VmSwap"),
        databases: engine.databases.into_iter().collect(),
        components: engine.components.into_iter().collect(),
    }
}

/// Gather the section: the engine's figures plus the server's own.
pub(crate) async fn collect<E: Explorer>(state: &AppState<E>) -> MemorySnapshot {
    let engine = state.explorer.memory_stats().await;
    // procfs is generated in memory: reading it does not wait for a disk.
    let status = std::fs::read_to_string(PROC_STATUS).unwrap_or_else(|e| {
        tracing::debug!(error = %e, "process memory figures unavailable");
        String::new()
    });
    let mut memory = snapshot_of(&status, engine);
    let labels: u64 = state
        .labels
        .index()
        .sources()
        .iter()
        .map(|source| source.addresses as u64 * BYTES_PER_LABEL)
        .sum();
    memory.components.extend([
        ("response_cache", state.cache.weighted_bytes()),
        ("static_files", state.statics.bytes()),
        ("labels", labels),
    ]);
    memory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines_are_read_in_bytes() {
        let status = "Name:\tabyss\nRssAnon:\t  2048 kB\nVmSwap:\t 3 kB\n";
        let memory = snapshot_of(status, EngineMemory::default());
        assert_eq!(memory.rss_anon_bytes, 2 * 1024 * 1024);
        assert_eq!(memory.swap_bytes, 3 * 1024);
        assert_eq!(memory.rss_file_bytes, 0);
    }
}
