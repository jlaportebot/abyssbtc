//! Where the time of a fresh address scan goes before its first rows exist.

use std::time::Duration;

/// Phase durations of one address scan, up to and including its first batch of block heights.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanTimings {
    /// Waiting for electrs to be ready.
    pub electrs_ready: Duration,
    /// Reading the funding rows of the script and sorting them newest first.
    pub funding_read: Duration,
    /// Waiting for a scan slot and the heavy-scan permit (zero for a light scan).
    pub queue_wait: Duration,
    /// Fetching and scanning the first batch of blocks.
    pub first_blocks: Duration,
    /// Looking up and applying the spends of the first batch.
    pub first_spends: Duration,
    /// Funding heights found.
    pub funding_heights: u32,
    /// Time from the start of the job to the first batch being published.
    pub first_rows_after: Duration,
}
