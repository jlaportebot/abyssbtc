//! Per-worker measurements and their merge into a run total.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use hdrhistogram::Histogram;

const LATENCY_MIN_MICROS: u64 = 1;
const LATENCY_MAX_MICROS: u64 = 3_600_000_000;
const LATENCY_SIGNIFICANT_DIGITS: u8 = 3;
const HTTP_NOT_MODIFIED: u16 = 304;
const HTTP_SUCCESS_RANGE: std::ops::Range<u16> = 200..300;

/// Why a request produced no response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Timeout,
    Connect,
    Transport,
}

/// Measurements gathered by one worker, mergeable into a run total.
#[derive(Debug)]
pub struct WorkerStats {
    /// Latency of completed responses, in microseconds.
    pub histogram: Histogram<u64>,
    pub status_counts: BTreeMap<u16, u64>,
    pub bytes: u64,
    pub timeouts: u64,
    pub connect_errors: u64,
    pub transport_errors: u64,
    /// Responses whose status is neither 2xx nor 304.
    pub status_errors: u64,
    pub reconnects: u64,
}

impl WorkerStats {
    /// Creates empty stats with a latency histogram covering 1 us to 1 hour.
    pub fn new() -> Result<Self> {
        let histogram = Histogram::new_with_bounds(
            LATENCY_MIN_MICROS,
            LATENCY_MAX_MICROS,
            LATENCY_SIGNIFICANT_DIGITS,
        )
        .context("failed to create latency histogram")?;
        Ok(Self {
            histogram,
            status_counts: BTreeMap::new(),
            bytes: 0,
            timeouts: 0,
            connect_errors: 0,
            transport_errors: 0,
            status_errors: 0,
            reconnects: 0,
        })
    }

    /// Records a completed response: its status, body size and round-trip latency.
    pub fn record_response(&mut self, status: u16, body_bytes: u64, latency: Duration) {
        self.histogram.saturating_record(latency_micros(latency));
        *self.status_counts.entry(status).or_insert(0) += 1;
        self.bytes += body_bytes;
        if !is_expected_status(status) {
            self.status_errors += 1;
        }
    }

    /// Records a request that produced no response.
    pub fn record_failure(&mut self, kind: FailureKind) {
        match kind {
            FailureKind::Timeout => self.timeouts += 1,
            FailureKind::Connect => self.connect_errors += 1,
            FailureKind::Transport => self.transport_errors += 1,
        }
    }

    /// Records that a worker had to open a replacement connection.
    pub fn record_reconnect(&mut self) {
        self.reconnects += 1;
    }

    /// Adds `other` into `self`. Histograms merge exactly; counters add.
    pub fn merge(&mut self, other: &WorkerStats) -> Result<()> {
        self.histogram
            .add(&other.histogram)
            .map_err(|err| anyhow!("failed to merge latency histogram: {err}"))?;
        for (status, count) in &other.status_counts {
            *self.status_counts.entry(*status).or_insert(0) += count;
        }
        self.bytes += other.bytes;
        self.timeouts += other.timeouts;
        self.connect_errors += other.connect_errors;
        self.transport_errors += other.transport_errors;
        self.status_errors += other.status_errors;
        self.reconnects += other.reconnects;
        Ok(())
    }
}

/// Whether a status counts as success for the run (2xx or 304 Not Modified).
pub fn is_expected_status(status: u16) -> bool {
    HTTP_SUCCESS_RANGE.contains(&status) || status == HTTP_NOT_MODIFIED
}

/// Converts a latency to histogram microseconds, clamped to the histogram bounds.
pub fn latency_micros(latency: Duration) -> u64 {
    u64::try_from(latency.as_micros())
        .unwrap_or(u64::MAX)
        .clamp(LATENCY_MIN_MICROS, LATENCY_MAX_MICROS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn treats_2xx_and_304_as_expected() {
        assert!(is_expected_status(200));
        assert!(is_expected_status(204));
        assert!(is_expected_status(304));
        assert!(!is_expected_status(404));
        assert!(!is_expected_status(500));
        assert!(!is_expected_status(301));
    }

    #[test]
    fn latency_is_clamped_to_histogram_bounds() {
        assert_eq!(latency_micros(Duration::ZERO), 1);
        assert_eq!(latency_micros(Duration::from_micros(250)), 250);
        assert_eq!(
            latency_micros(Duration::from_secs(7200)),
            LATENCY_MAX_MICROS
        );
    }

    #[test]
    fn records_status_bytes_and_non_2xx_separately() {
        let mut stats = WorkerStats::new().unwrap();
        stats.record_response(200, 10, Duration::from_millis(2));
        stats.record_response(500, 3, Duration::from_millis(4));
        assert_eq!(stats.status_counts.get(&200), Some(&1));
        assert_eq!(stats.status_counts.get(&500), Some(&1));
        assert_eq!(stats.bytes, 13);
        assert_eq!(stats.status_errors, 1);
        assert_eq!(stats.histogram.len(), 2);
    }

    #[test]
    fn failures_are_counted_by_kind_without_latency() {
        let mut stats = WorkerStats::new().unwrap();
        stats.record_failure(FailureKind::Timeout);
        stats.record_failure(FailureKind::Connect);
        stats.record_failure(FailureKind::Transport);
        stats.record_reconnect();
        assert_eq!(
            (stats.timeouts, stats.connect_errors, stats.transport_errors),
            (1, 1, 1)
        );
        assert_eq!(stats.reconnects, 1);
        assert_eq!(stats.histogram.len(), 0);
    }

    #[test]
    fn merge_adds_counters_and_histograms() {
        let mut total = WorkerStats::new().unwrap();
        let mut worker = WorkerStats::new().unwrap();
        total.record_response(200, 1, Duration::from_millis(1));
        worker.record_response(200, 2, Duration::from_millis(9));
        worker.record_failure(FailureKind::Timeout);
        total.merge(&worker).unwrap();
        assert_eq!(total.status_counts.get(&200), Some(&2));
        assert_eq!(total.bytes, 3);
        assert_eq!(total.timeouts, 1);
        assert_eq!(total.histogram.len(), 2);
        let expected = latency_micros(Duration::from_millis(9));
        assert!(total.histogram.max() >= expected);
    }
}
