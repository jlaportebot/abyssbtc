//! What the engine holds in memory (`/api/stats` -> `memory`).
//!
//! Database figures are RocksDB's own; the components are estimates from lengths and capacities,
//! good enough to say which part grew.

use crate::core::Core;
use abyss_core::api::{DbMemory, EngineMemory, NetworkDay, NetworkEpoch};
use std::mem::size_of;

/// A block summary with its strings and map entry.
const SUMMARY_BYTES: u64 = 512;
/// One remembered audit match rate with its map entry.
const AUDIT_RATE_BYTES: u64 = 64;
/// One transaction of a projected-block pack: txid, size, rate, value, links.
const PACK_ROW_BYTES: usize = 32 + 4 + 4 + 8 + 8;

impl Core {
    /// Read every figure. Takes RocksDB mutexes and short read locks: run it off async workers.
    pub(crate) fn memory_report(&self) -> EngineMemory {
        EngineMemory {
            databases: self.database_memory(),
            components: self.component_memory(),
        }
    }

    fn database_memory(&self) -> Vec<(&'static str, DbMemory)> {
        let mut databases = Vec::with_capacity(2);
        match self.store.memory() {
            Ok(m) => databases.push((
                "store",
                DbMemory {
                    table_readers_bytes: m.table_readers_bytes,
                    block_cache_bytes: m.block_cache_bytes,
                    memtable_bytes: m.memtable_bytes,
                },
            )),
            Err(e) => tracing::warn!(error = %e, "store memory figures unavailable"),
        }
        databases.extend(self.up.index.memory().map(|m| ("electrs", m)));
        databases
    }

    fn component_memory(&self) -> Vec<(&'static str, u64)> {
        let mempool = self.mempool.snapshot();
        let pack_rows: usize = mempool.packs.iter().map(|p| p.txids.len()).sum();
        let pack_bytes = pack_rows * PACK_ROW_BYTES + mempool.positions.estimated_bytes();
        vec![
            ("headers", self.headers.estimated_bytes() as u64),
            ("mempool_model", self.mempool.estimated_bytes() as u64),
            ("mempool_packs", pack_bytes as u64),
            (
                "mempool_history",
                self.history.lock().estimated_bytes() as u64,
            ),
            (
                "replacements",
                self.replaced.lock().estimated_bytes() as u64,
            ),
            ("raw_blocks", self.blocks.weighted_size()),
            ("tx_cache", self.tx_cache.weighted_size()),
            (
                "block_summaries",
                self.block_info.entry_count() * SUMMARY_BYTES,
            ),
            ("stats_and_pools", self.stats_index.estimated_bytes() as u64),
            (
                "block_profiles",
                self.profile_index.estimated_bytes() as u64,
            ),
            (
                "profile_failures",
                self.profile_failures.estimated_bytes() as u64,
            ),
            ("network", self.network_bytes()),
            ("address_views", self.addr.views.weighted_size()),
            ("address_flows", self.flows.kept_bytes()),
            (
                "audit_rates",
                self.audit_rates.lock().len() as u64 * AUDIT_RATE_BYTES,
            ),
        ]
    }

    fn network_bytes(&self) -> u64 {
        let rows = |snap: &crate::network::NetworkSnapshot| {
            snap.days.len() * size_of::<NetworkDay>()
                + snap.epochs.len() * size_of::<NetworkEpoch>()
        };
        self.network.snapshot().map_or(0, |snap| rows(&snap) as u64)
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;
    use crate::mempool::MempoolEntry;
    use crate::testing::{test_config, Harness, World};
    use abyss_core::{OutPoint, Txid};
    use bitcoin::hashes::Hash;
    use smallvec::SmallVec;

    #[tokio::test]
    async fn memory_report_lists_replacements_profile_failures_and_positions() {
        let h = Harness::start(World::synthetic(3), test_config());
        let core = h.chain.core();
        let txid = Txid::from_byte_array([7u8; 32]);
        core.mempool.insert(MempoolEntry {
            txid,
            fee: 500,
            vsize: 100,
            weight: 400,
            time: 1_700_000_000,
            value_out: 10_000,
            parents: SmallVec::new(),
            spends: std::iter::once(OutPoint {
                txid: Txid::from_byte_array([8u8; 32]),
                vout: 0,
            })
            .collect(),
            scripts: SmallVec::new(),
            outputs: Box::default(),
            rbf: true,
        });
        core.mempool.refresh(1_700_000_010);
        let before: std::collections::HashMap<_, _> =
            core.memory_report().components.into_iter().collect();
        assert_eq!(before.get("replacements"), Some(&0));
        assert_eq!(before.get("profile_failures"), Some(&0));
        let packs_before = before["mempool_packs"];
        assert_eq!(packs_before, PACK_ROW_BYTES as u64);

        assert!(core.mempool.snapshot().position(&txid).is_some());
        core.replaced.lock().note_absent(txid);
        core.profile_failures
            .passing(abyss_core::BlockHash::all_zeros(), "timeout".into());

        let after: std::collections::HashMap<_, _> =
            core.memory_report().components.into_iter().collect();
        assert!(after["mempool_packs"] > packs_before);
        assert!(after["replacements"] > 0);
        assert!(after["profile_failures"] > 0);
    }
}
