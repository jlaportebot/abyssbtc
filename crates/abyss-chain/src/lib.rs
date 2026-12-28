//! Abyss query engine. See `docs/ARCHITECTURE.md` §5.
//!
//! [`Chain`] implements [`abyss_core::Explorer`] over the electrs index, Core (RPC and P2P) and
//! the Abyss store. Everything below it is plain data plus small traits ([`sources`]) so the
//! whole engine runs against fakes in tests.

#[cfg(test)]
mod abandoned_tests;
mod address;
mod audit;
mod backfill;
mod blockcache;
mod blocks;
mod chain;
mod chain_oddities;
mod config;
mod core;
mod digest;
mod error;
mod fee_floor;
pub mod feestats;
pub mod flows;
mod follower;
mod freshness;
mod headers;
mod heal;
pub mod history;
mod memory;
mod mempool;
mod mempool_boot;
mod mempool_catchup;
mod mempool_feed;
pub mod network;
mod network_view;
mod phases;
mod pool_query;
pub mod pool_stats;
pub mod pools;
mod profile;
mod profile_index;
mod profiles;
mod rate_progress;
mod real;
mod record;
mod recorder;
mod refine;
mod replacement_codec;
mod replacement_queries;
mod replacing;
mod resolve;
mod rest_state;
mod search;
pub mod sources;
mod spent;
mod stats_index;
mod transfers;
mod txbuild;
mod txs;
mod unconfirmed;
#[cfg(test)]
mod verification_tests;
pub mod wallet;

#[cfg(test)]
mod address_sched_tests;
#[cfg(test)]
mod address_spend_tests;
#[cfg(test)]
mod address_stream_tests;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod hardening_tests;
#[cfg(test)]
mod heal_tests;
#[cfg(test)]
mod latency_timing_tests;
#[cfg(test)]
mod mempool_address_tests;
#[cfg(test)]
mod mempool_boot_tests;
#[cfg(test)]
mod mempool_catchup_tests;
#[cfg(test)]
mod mempool_live_tests;
#[cfg(test)]
mod pool_query_tests;
#[cfg(test)]
mod profile_engine_tests;
#[cfg(test)]
mod record_tests;
#[cfg(test)]
mod reorg_address_tests;
#[cfg(test)]
mod rest_live_tests;
#[cfg(test)]
mod rest_resolve_tests;
#[cfg(test)]
mod scan_bounds_tests;
#[cfg(test)]
mod stored_rates_tests;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod testing_rest;
#[cfg(test)]
mod unconfirmed_engine_tests;

pub use abyss_net::lane::{current_lane, in_lane, inherit_lane, Lane};
pub use address::ScanTimings;
pub use audit::{audit_block, AuditInput};
pub use blocks::BlockLoadTimings;
pub use chain::Chain;
pub use config::{EngineConfig, RPC_PASSWORD_ENV};
pub use error::{EngineError, SourceError};
pub use mempool_boot::BootstrapStats;
