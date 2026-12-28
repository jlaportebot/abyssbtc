//! Trace request parameters and their validation.

use abyss_core::{ExplorerError, Txid};
use serde::Deserialize;
use std::time::Duration;

const DEFAULT_DEPTH: u8 = 3;
const DEFAULT_MAX_NODES: u32 = 500;
/// Core RPC is capped at 4 in flight; more trace calls only queue ahead of tx lookups.
const DEFAULT_CONCURRENCY: usize = 4;
const MAX_CONCURRENCY: usize = 64;
const DEFAULT_TIME_BUDGET: Duration = Duration::from_secs(60);

/// Which way to walk from the root.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Follow spent outputs to their spenders.
    #[default]
    Forward,
    /// Follow inputs to the transactions that funded them.
    Backward,
    /// Both of the above from the root only.
    Both,
}

/// Everything that shapes one trace.
#[derive(Debug, Clone)]
pub struct TraceParams {
    /// Transaction to start from.
    pub root: Txid,
    /// Walk direction.
    pub direction: Direction,
    /// Hops from the root, `1..=MAX_DEPTH`.
    pub depth: u8,
    /// Hard cap on graph nodes, `1..=MAX_NODES`.
    pub max_nodes: u32,
    /// Flows below this many sats are neither followed nor drawn.
    pub min_value: u64,
    /// Source calls in flight at once, `1..=64`.
    pub concurrency: usize,
    /// After this long the walk stops expanding, finalizes and ends.
    pub time_budget: Duration,
}

impl TraceParams {
    /// Deepest allowed walk.
    pub const MAX_DEPTH: u8 = 8;
    /// Largest allowed graph.
    pub const MAX_NODES: u32 = 5000;

    /// Defaults: forward, depth 3, 500 nodes, no value filter, 4 in flight, 60 s.
    #[must_use]
    pub fn new(root: Txid) -> Self {
        Self {
            root,
            direction: Direction::Forward,
            depth: DEFAULT_DEPTH,
            max_nodes: DEFAULT_MAX_NODES,
            min_value: 0,
            concurrency: DEFAULT_CONCURRENCY,
            time_budget: DEFAULT_TIME_BUDGET,
        }
    }

    /// Check every bound.
    ///
    /// # Errors
    /// [`ExplorerError::BadRequest`] naming the offending parameter.
    pub fn validate(&self) -> Result<(), ExplorerError> {
        if !(1..=Self::MAX_DEPTH).contains(&self.depth) {
            return Err(bad("depth", 1, Self::MAX_DEPTH.into(), self.depth.into()));
        }
        if !(1..=Self::MAX_NODES).contains(&self.max_nodes) {
            return Err(bad(
                "max_nodes",
                1,
                Self::MAX_NODES.into(),
                self.max_nodes.into(),
            ));
        }
        if !(1..=MAX_CONCURRENCY).contains(&self.concurrency) {
            return Err(bad(
                "concurrency",
                1,
                MAX_CONCURRENCY as u64,
                self.concurrency as u64,
            ));
        }
        Ok(())
    }
}

fn bad(name: &str, min: u64, max: u64, got: u64) -> ExplorerError {
    ExplorerError::BadRequest(format!("{name} must be in {min}..={max}, got {got}"))
}
