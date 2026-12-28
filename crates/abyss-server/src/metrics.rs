//! Cheap request metrics: sharded latency histograms, atomic counters.

use crate::cache::Outcome;
use crate::memory::MemorySnapshot;
use abyss_core::api::PhaseStats;
use abyss_core::api::{BackfillStats, BlockStatsCoverage, MempoolCoverage, ResolveSource};
use abyss_core::profile::BlockProfileCoverage;
use hdrhistogram::Histogram;
use parking_lot::Mutex;
use serde::Serialize;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Histograms per route; threads pick one by index so they rarely contend.
const LATENCY_SHARDS: usize = 4;
/// Largest recordable latency, µs (60 s). Larger values saturate.
const MAX_LATENCY_US: u64 = 60_000_000;
/// Significant decimal digits kept by each histogram (~1 % precision).
const HISTOGRAM_SIGFIG: u8 = 2;

static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static SHARD: Cell<usize> = Cell::new(NEXT_SHARD.fetch_add(1, Ordering::Relaxed) % LATENCY_SHARDS);
}

struct RouteStats {
    count: AtomicU64,
    bytes_out: AtomicU64,
    shards: Vec<Mutex<Histogram<u32>>>,
}

impl RouteStats {
    fn new() -> Self {
        let shards = (0..LATENCY_SHARDS)
            .map(|_| {
                Mutex::new(
                    Histogram::new_with_bounds(1, MAX_LATENCY_US, HISTOGRAM_SIGFIG)
                        .expect("constant histogram bounds are valid"),
                )
            })
            .collect();
        Self {
            count: AtomicU64::new(0),
            bytes_out: AtomicU64::new(0),
            shards,
        }
    }

    fn merged(&self) -> Histogram<u32> {
        let mut total = Histogram::<u32>::new_with_bounds(1, MAX_LATENCY_US, HISTOGRAM_SIGFIG)
            .expect("constant histogram bounds are valid");
        for shard in &self.shards {
            // Same bounds on both sides, so adding cannot fail.
            let _ = total.add(&*shard.lock());
        }
        total
    }
}

/// Server-wide metrics.
pub struct Metrics {
    labels: Vec<&'static str>,
    index: HashMap<&'static str, usize>,
    routes: Vec<RouteStats>,
    hits: AtomicU64,
    misses: AtomicU64,
    coalesced: AtomicU64,
    shed: AtomicU64,
    timeouts: AtomicU64,
    started: Instant,
}

/// Latency summary of one route.
#[derive(Debug, Serialize)]
pub struct RouteSnapshot {
    /// Requests served.
    pub count: u64,
    /// Response body bytes sent (identity or encoded, as sent).
    pub bytes_out: u64,
    /// Median latency, µs.
    pub p50_us: u64,
    /// 90th percentile, µs.
    pub p90_us: u64,
    /// 99th percentile, µs.
    pub p99_us: u64,
    /// Slowest request, µs.
    pub max_us: u64,
}

/// Response cache counters.
#[derive(Debug, Serialize)]
pub struct CacheSnapshot {
    /// Requests answered from the cache.
    pub hits: u64,
    /// Requests that ran an explorer call.
    pub misses: u64,
    /// Requests that shared another request's explorer call.
    pub coalesced: u64,
    /// `hits / (hits + misses + coalesced)`.
    pub hit_rate: f64,
    /// Entries currently cached (approximate).
    pub entries: u64,
    /// Weighted bytes currently cached.
    pub weighted_bytes: u64,
}

/// `/api/stats` body.
#[derive(Debug, Serialize)]
pub struct StatsSnapshot {
    /// Seconds since start.
    pub uptime_s: u64,
    /// Total requests.
    pub requests: u64,
    /// Total response body bytes.
    pub bytes_out: u64,
    /// Requests refused with 503 by the concurrency limit.
    pub shed: u64,
    /// Requests that hit the request timeout.
    pub timeouts: u64,
    /// Response cache counters.
    pub cache: CacheSnapshot,
    /// Per-route stats, keyed by route pattern.
    pub routes: BTreeMap<&'static str, RouteSnapshot>,
    /// Duration summaries of the engine's internal phases, by phase name.
    pub phases: BTreeMap<&'static str, PhaseStats>,
    /// Memory use; the handler fills it in, [`Metrics::snapshot`] leaves it empty.
    pub memory: MemorySnapshot,
    /// The node's mempool against ours; filled in by the handler.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mempool: Option<MempoolCoverage>,
    /// Where block resolves get the spent outputs from; the handler fills it in.
    pub resolve_source: ResolveSource,
    /// Background work on stored statistics; the handler fills it in.
    pub backfill: BackfillStats,
    /// How many of the newest blocks have statistics; the handler fills it in.
    pub block_stats: BlockStatsCoverage,
    /// How many of the newest blocks have a profile; the handler fills it in.
    pub block_profiles: BlockProfileCoverage,
}

/// One route's row of `/api/stats`.
fn route_snapshot(stats: &RouteStats, count: u64) -> RouteSnapshot {
    let hist = stats.merged();
    RouteSnapshot {
        count,
        bytes_out: stats.bytes_out.load(Ordering::Relaxed),
        p50_us: hist.value_at_quantile(0.50),
        p90_us: hist.value_at_quantile(0.90),
        p99_us: hist.value_at_quantile(0.99),
        max_us: hist.max(),
    }
}

impl Metrics {
    /// Metrics for the given route labels; the last label is the fallback.
    ///
    /// # Panics
    /// If `labels` is empty.
    #[must_use]
    pub fn new(labels: &[&'static str]) -> Self {
        assert!(
            !labels.is_empty(),
            "at least the fallback label is required"
        );
        Self {
            labels: labels.to_vec(),
            index: labels.iter().enumerate().map(|(i, l)| (*l, i)).collect(),
            routes: labels.iter().map(|_| RouteStats::new()).collect(),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            coalesced: AtomicU64::new(0),
            shed: AtomicU64::new(0),
            timeouts: AtomicU64::new(0),
            started: Instant::now(),
        }
    }

    /// Index of a matched route pattern (the fallback for unknown or `None`).
    #[must_use]
    pub fn route_index(&self, pattern: Option<&str>) -> usize {
        pattern
            .and_then(|p| self.index.get(p).copied())
            .unwrap_or(self.labels.len() - 1)
    }

    /// Record one finished request.
    pub fn record(&self, route: usize, elapsed: Duration, bytes_out: u64) {
        let stats = &self.routes[route];
        stats.count.fetch_add(1, Ordering::Relaxed);
        stats.bytes_out.fetch_add(bytes_out, Ordering::Relaxed);
        let micros = u64::try_from(elapsed.as_micros())
            .unwrap_or(u64::MAX)
            .max(1);
        let shard = SHARD.with(Cell::get);
        stats.shards[shard].lock().saturating_record(micros);
    }

    /// Count a cache outcome.
    pub fn cache_outcome(&self, outcome: Outcome) {
        let counter = match outcome {
            Outcome::Hit => &self.hits,
            Outcome::Miss => &self.misses,
            Outcome::Coalesced => &self.coalesced,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Count a request shed by the concurrency limit.
    pub fn count_shed(&self) {
        self.shed.fetch_add(1, Ordering::Relaxed);
    }

    /// Count a request that timed out.
    pub fn count_timeout(&self) {
        self.timeouts.fetch_add(1, Ordering::Relaxed);
    }

    /// Merge shards and produce the `/api/stats` body.
    #[must_use]
    pub fn snapshot(
        &self,
        cache_entries: u64,
        cache_bytes: u64,
        phases: impl IntoIterator<Item = (&'static str, PhaseStats)>,
    ) -> StatsSnapshot {
        let mut routes = BTreeMap::new();
        let (mut requests, mut bytes_out) = (0, 0);
        for (label, stats) in self.labels.iter().zip(&self.routes) {
            let count = stats.count.load(Ordering::Relaxed);
            if count == 0 {
                continue;
            }
            let route = route_snapshot(stats, count);
            requests += count;
            bytes_out += route.bytes_out;
            routes.insert(*label, route);
        }
        StatsSnapshot {
            uptime_s: self.started.elapsed().as_secs(),
            requests,
            bytes_out,
            shed: self.shed.load(Ordering::Relaxed),
            timeouts: self.timeouts.load(Ordering::Relaxed),
            cache: self.cache_snapshot(cache_entries, cache_bytes),
            routes,
            phases: phases.into_iter().collect(),
            memory: MemorySnapshot::default(),
            mempool: None,
            resolve_source: ResolveSource::default(),
            backfill: BackfillStats::default(),
            block_stats: BlockStatsCoverage::default(),
            block_profiles: BlockProfileCoverage::default(),
        }
    }

    fn cache_snapshot(&self, entries: u64, weighted_bytes: u64) -> CacheSnapshot {
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let coalesced = self.coalesced.load(Ordering::Relaxed);
        let total = hits + misses + coalesced;
        #[allow(clippy::cast_precision_loss)]
        let hit_rate = if total == 0 {
            0.0
        } else {
            hits as f64 / total as f64
        };
        CacheSnapshot {
            hits,
            misses,
            coalesced,
            hit_rate,
            entries,
            weighted_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_reflect_recorded_latencies() {
        let metrics = Metrics::new(&["/a", "fallback"]);
        for micros in 1..=100u64 {
            metrics.record(0, Duration::from_micros(micros * 10), 5);
        }
        let snap = metrics.snapshot(0, 0, Vec::new());
        let route = &snap.routes["/a"];
        assert_eq!(route.count, 100);
        assert_eq!(route.bytes_out, 500);
        assert!((480..=520).contains(&route.p50_us), "p50 {}", route.p50_us);
        assert!(route.p99_us >= 980, "p99 {}", route.p99_us);
        assert!(route.max_us >= 1000);
    }

    #[test]
    fn unknown_pattern_maps_to_fallback_label() {
        let metrics = Metrics::new(&["/a", "fallback"]);
        assert_eq!(metrics.route_index(Some("/zzz")), 1);
        assert_eq!(metrics.route_index(None), 1);
        assert_eq!(metrics.route_index(Some("/a")), 0);
    }

    #[test]
    fn hit_rate_counts_all_outcomes() {
        let metrics = Metrics::new(&["fallback"]);
        metrics.cache_outcome(Outcome::Hit);
        metrics.cache_outcome(Outcome::Miss);
        metrics.cache_outcome(Outcome::Coalesced);
        metrics.cache_outcome(Outcome::Hit);
        let cache = metrics.snapshot(0, 0, Vec::new()).cache;
        assert_eq!((cache.hits, cache.misses, cache.coalesced), (2, 1, 1));
        assert!((cache.hit_rate - 0.5).abs() < 1e-9);
    }
}
