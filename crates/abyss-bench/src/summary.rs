//! Run summary: derived rates, latency percentiles, and table/JSON rendering.

use std::collections::BTreeMap;
use std::fmt::{self, Write};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;

use crate::stats::WorkerStats;

const MICROS_PER_MILLI: f64 = 1_000.0;
const QUANTILE_P50: f64 = 0.50;
const QUANTILE_P90: f64 = 0.90;
const QUANTILE_P99: f64 = 0.99;
const QUANTILE_P99_9: f64 = 0.999;

/// Final results of a run, in the shape printed by `--json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    /// Completed responses (any status); errors without a response are in `errors`.
    pub total_requests: u64,
    pub duration_secs: f64,
    pub requests_per_sec: f64,
    pub bytes_total: u64,
    pub bytes_per_sec: f64,
    pub connections: usize,
    pub status_counts: BTreeMap<u16, u64>,
    pub errors: ErrorCounts,
    pub latency_ms: LatencyMs,
}

/// Failure counters; `status` counts responses that were neither 2xx nor 304.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ErrorCounts {
    pub timeouts: u64,
    pub connect: u64,
    pub transport: u64,
    pub status: u64,
    pub reconnects: u64,
}

/// Latency of completed responses in milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LatencyMs {
    pub min: f64,
    pub p50: f64,
    pub p90: f64,
    pub p99: f64,
    pub p99_9: f64,
    pub max: f64,
}

impl Summary {
    /// Derives the summary from merged stats over the measured window `elapsed`.
    pub fn from_stats(stats: &WorkerStats, connections: usize, elapsed: Duration) -> Self {
        let secs = elapsed.as_secs_f64();
        let total_requests = stats.histogram.len();
        Self {
            total_requests,
            duration_secs: secs,
            requests_per_sec: per_second(total_requests, secs),
            bytes_total: stats.bytes,
            bytes_per_sec: per_second(stats.bytes, secs),
            connections,
            status_counts: stats.status_counts.clone(),
            errors: ErrorCounts {
                timeouts: stats.timeouts,
                connect: stats.connect_errors,
                transport: stats.transport_errors,
                status: stats.status_errors,
                reconnects: stats.reconnects,
            },
            latency_ms: latency_from(stats),
        }
    }

    /// True when any request failed without a response (timeout, connect or transport error).
    pub fn has_transport_errors(&self) -> bool {
        self.errors.timeouts + self.errors.connect + self.errors.transport > 0
    }

    /// Pretty-printed JSON with snake_case fields.
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).context("failed to serialize summary as JSON")
    }

    /// Human-readable table.
    pub fn to_table(&self) -> Result<String, fmt::Error> {
        let mut out = String::new();
        self.write_totals(&mut out)?;
        self.write_status_codes(&mut out)?;
        self.write_errors(&mut out)?;
        self.write_latency(&mut out)?;
        Ok(out)
    }

    fn write_totals(&self, out: &mut String) -> fmt::Result {
        writeln!(out, "abyss-bench summary")?;
        writeln!(out, "  requests      {:>14}", self.total_requests)?;
        writeln!(out, "  duration      {:>13.3} s", self.duration_secs)?;
        writeln!(out, "  requests/s    {:>14.2}", self.requests_per_sec)?;
        writeln!(out, "  bytes/s       {:>14.2}", self.bytes_per_sec)?;
        writeln!(out, "  bytes total   {:>14}", self.bytes_total)?;
        writeln!(out, "  connections   {:>14}", self.connections)
    }

    fn write_status_codes(&self, out: &mut String) -> fmt::Result {
        writeln!(out, "status codes")?;
        if self.status_counts.is_empty() {
            return writeln!(out, "  (none)");
        }
        for (status, count) in &self.status_counts {
            writeln!(out, "  {status:<13} {count:>14}")?;
        }
        Ok(())
    }

    fn write_errors(&self, out: &mut String) -> fmt::Result {
        let errors = &self.errors;
        writeln!(out, "errors")?;
        writeln!(out, "  timeouts      {:>14}", errors.timeouts)?;
        writeln!(out, "  connect       {:>14}", errors.connect)?;
        writeln!(out, "  transport     {:>14}", errors.transport)?;
        writeln!(out, "  non-2xx/304   {:>14}", errors.status)?;
        writeln!(out, "  reconnects    {:>14}", errors.reconnects)
    }

    fn write_latency(&self, out: &mut String) -> fmt::Result {
        let latency = &self.latency_ms;
        writeln!(out, "latency (ms)")?;
        writeln!(out, "  min           {:>14.3}", latency.min)?;
        writeln!(out, "  p50           {:>14.3}", latency.p50)?;
        writeln!(out, "  p90           {:>14.3}", latency.p90)?;
        writeln!(out, "  p99           {:>14.3}", latency.p99)?;
        writeln!(out, "  p99.9         {:>14.3}", latency.p99_9)?;
        writeln!(out, "  max           {:>14.3}", latency.max)
    }
}

fn per_second(count: u64, secs: f64) -> f64 {
    if secs > 0.0 {
        count as f64 / secs
    } else {
        0.0
    }
}

fn latency_from(stats: &WorkerStats) -> LatencyMs {
    let histogram = &stats.histogram;
    let at = |quantile: f64| micros_to_millis(histogram.value_at_quantile(quantile));
    LatencyMs {
        min: micros_to_millis(histogram.min()),
        p50: at(QUANTILE_P50),
        p90: at(QUANTILE_P90),
        p99: at(QUANTILE_P99),
        p99_9: at(QUANTILE_P99_9),
        max: micros_to_millis(histogram.max()),
    }
}

fn micros_to_millis(micros: u64) -> f64 {
    micros as f64 / MICROS_PER_MILLI
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::FailureKind;

    fn sample_stats() -> WorkerStats {
        let mut stats = WorkerStats::new().unwrap();
        for millis in [1, 2, 3, 4, 100] {
            stats.record_response(200, 10, Duration::from_millis(millis));
        }
        stats
    }

    #[test]
    fn micros_convert_to_millis() {
        assert_eq!(micros_to_millis(1_500), 1.5);
        assert_eq!(micros_to_millis(0), 0.0);
    }

    #[test]
    fn percentiles_are_ordered_and_bounded_by_max() {
        let summary = Summary::from_stats(&sample_stats(), 4, Duration::from_secs(1));
        let latency = &summary.latency_ms;
        assert!(latency.min <= latency.p50);
        assert!(latency.p50 <= latency.p90);
        assert!(latency.p90 <= latency.p99);
        assert!(latency.p99 <= latency.p99_9);
        assert!(latency.p99_9 <= latency.max);
        assert!((latency.p50 - 3.0).abs() < 0.01);
    }

    #[test]
    fn rates_use_measured_window_and_guard_zero_duration() {
        let stats = sample_stats();
        let summary = Summary::from_stats(&stats, 4, Duration::from_secs(2));
        assert_eq!(summary.total_requests, 5);
        assert_eq!(summary.requests_per_sec, 2.5);
        assert_eq!(summary.bytes_per_sec, 25.0);
        let idle = Summary::from_stats(&stats, 4, Duration::ZERO);
        assert_eq!(idle.requests_per_sec, 0.0);
    }

    #[test]
    fn empty_run_reports_zero_latency() {
        let stats = WorkerStats::new().unwrap();
        let summary = Summary::from_stats(&stats, 1, Duration::from_secs(1));
        assert_eq!(summary.latency_ms.min, 0.0);
        assert_eq!(summary.latency_ms.max, 0.0);
        assert!(!summary.has_transport_errors());
    }

    #[test]
    fn transport_errors_flag_nonzero_exit() {
        let mut stats = WorkerStats::new().unwrap();
        stats.record_failure(FailureKind::Timeout);
        let summary = Summary::from_stats(&stats, 1, Duration::from_secs(1));
        assert!(summary.has_transport_errors());
    }

    #[test]
    fn table_prints_three_decimal_latency_and_status_rows() {
        let summary = Summary::from_stats(&sample_stats(), 4, Duration::from_secs(1));
        let table = summary.to_table().unwrap();
        assert!(table.contains("p99.9"));
        assert!(table.contains("  p50           "));
        assert!(table.contains("200"));
        assert!(table.contains("non-2xx/304"));
    }

    #[test]
    fn json_uses_snake_case_fields() {
        let summary = Summary::from_stats(&sample_stats(), 4, Duration::from_secs(1));
        let value: serde_json::Value = serde_json::from_str(&summary.to_json().unwrap()).unwrap();
        assert_eq!(value["total_requests"], 5);
        assert_eq!(value["status_counts"]["200"], 5);
        assert!(value["latency_ms"]["p99_9"].is_number());
        assert_eq!(value["errors"]["status"], 0);
    }
}
