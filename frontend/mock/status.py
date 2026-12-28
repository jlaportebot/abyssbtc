"""Mock for /api/health and /api/stats, in the shapes of docs/API.md and the server's metrics."""
import time

import fixtures as fx

PHASES = ("block.resolve", "block.resolve.rest", "block.resolve.v3", "block.resolve.build", "block.resolve.persist",
          "block.info", "block.raw", "tx.resolve", "tx.rpc", "tx.outspends", "address.first_rows", "address.batch",
          "mempool.entry", "electrs.catch_up", "mempool.snapshot")
ROUTES = ("/api/blocks", "/api/block/:id", "/api/tx/:txid", "/api/address/:addr", "/api/mempool", "/api/health")
COMPONENTS = ("headers", "mempool_model", "mempool_packs", "mempool_history", "raw_blocks", "tx_cache", "block_summaries",
              "stats_and_pools", "block_profiles", "replacements", "profile_failures", "network", "address_views",
              "address_flows", "audit_rates", "response_cache", "static_files", "labels")


def health():
    tip = fx.tip_height()
    part = lambda ms: {"ok": True, "height": tip, "latency_ms": ms}
    return {"electrs_db": part(0.4), "p2p": part(12.5), "rpc": part(3.2), "store_bytes": 734_003_200,
            "store_entries": 18_250, "uptime_s": int(time.time() - fx.START), "version": "mock"}


def _timing(i):
    return {"count": 40 * (i + 1), "p50_us": 180 * (i + 1), "p90_us": 700 * (i + 1), "p99_us": 2400 * (i + 1), "max_us": 9000 * (i + 1)}


def stats():
    routes = {name: {**_timing(i), "bytes_out": 52_000 * (i + 1)} for i, name in enumerate(ROUTES)}
    phases = {name: {**_timing(i), "total_ms": 12 * (i + 1)} for i, name in enumerate(PHASES)}
    requests = sum(r["count"] for r in routes.values())
    hits, misses, coalesced = requests * 3 // 4, requests // 5, requests - requests * 3 // 4 - requests // 5
    database = {"table_readers_bytes": 4_000_000, "block_cache_bytes": 32_000_000, "memtable_bytes": 8_000_000}
    return {
        "uptime_s": int(time.time() - fx.START), "requests": requests, "bytes_out": sum(r["bytes_out"] for r in routes.values()),
        "shed": 0, "timeouts": 0,
        "cache": {"hits": hits, "misses": misses, "coalesced": coalesced, "hit_rate": hits / requests, "entries": 312, "weighted_bytes": 9_400_000},
        "routes": routes, "phases": phases, "resolve_source": "rest",
        "mempool": {"node_count": 5_332, "held": 5_320, "missing": 12},
        "memory": {"rss_anon_bytes": 412_000_000, "rss_file_bytes": 96_000_000, "swap_bytes": 0,
                   "databases": {"store": database, "electrs": database},
                   "components": {name: 1_500_000 * (i + 1) for i, name in enumerate(COMPONENTS)}},
    }
