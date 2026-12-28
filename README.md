<div align="center">

# Abyss

**A self-hosted, institutional-grade Bitcoin block explorer built in Rust to be blazingly fast on modest hardware — with every figure explained and verifiable.**

Live public deployment: **[https://abyssbtc.vercel.app](https://abyssbtc.vercel.app)**

Blocks, transactions, addresses, live mempool & RBF replacements, block composition & large transfers,
network and mining-pool analytics, WebGL2/WASM fund-flow graphs, OFAC/entity exposure, point-in-time
balances, and stateless xpub/descriptor wallet reports — served by one Rust binary from your own node:
no `txindex`, no third-party blockchain APIs, no JavaScript framework.

[![CI](https://github.com/jlaportebot/abyssbtc/actions/workflows/ci.yml/badge.svg)](https://github.com/jlaportebot/abyssbtc/actions/workflows/ci.yml)
[![Live](https://img.shields.io/badge/live-abyssbtc.vercel.app-0ea5e9)](https://abyssbtc.vercel.app)
[![License: MIT](https://img.shields.io/badge/license-MIT-22c55e)](LICENSE)

<img src="docs/img/home.webp" alt="Home page: fee estimates, projected and mined blocks, latest blocks" width="100%">

</div>

All screenshots above and below show the built-in deterministic demo chain, not real Bitcoin data.

---

## Capabilities

<table>
<tr>
<td width="50%" valign="top"><img src="docs/img/block-bubbles.webp" alt="Bubble map of a block's transactions"><br>
<b>Blocks &amp; Audits.</b> Exact fee statistics, every transaction resolved via binary REST, interactive
transaction treemap and bubble map, fee curve, block composition (script types, coin-age bands, CDD,
OP_RETURN), and an audit comparing the pre-block projected template against the mined block.</td>
<td width="50%" valign="top"><img src="docs/img/mempool.webp" alt="Mempool history and fee estimates"><br>
<b>Live Mempool &amp; RBF Ledger.</b> Projected blocks built from ancestor/descendant packages, fee
estimates below 1 sat/vB, live interactive transaction maps, 30-day persisted fee-band history, and a
7-day persisted RBF replacement &amp; mined-conflict ledger.</td>
</tr>
<tr>
<td width="50%" valign="top"><img src="docs/img/address-map.webp" alt="Counterparty bubble map of an address"><br>
<b>Addresses &amp; Live Streaming.</b> Progressive SSE history streaming (even for 243,000-block giant
addresses with first rows in ~1 s), balance &amp; monthly flow charts, UTXO tables, and counterparty
bubble maps and flow diagrams.</td>
<td width="50%" valign="top"><img src="docs/img/exposure.webp" alt="Exposure of an address to labelled entities"><br>
<b>OFAC &amp; Entity Exposure.</b> Quantifies how much of an address's funds came from or flowed to
labelled entities directly and indirectly. Supports custom CSV label sets plus one-command OFAC SDN
imports.</td>
</tr>
<tr>
<td width="50%" valign="top"><img src="docs/img/balances.webp" alt="Balances report"><br>
<b>Point-in-Time Balances &amp; Stateless Wallet.</b> Reconciled balances for up to 100 addresses at any
block height or timestamp, plus a privacy-preserving <code>POST /api/wallet</code> view for
<code>xpub</code>/<code>ypub</code>/<code>zpub</code>/descriptors (strictly <code>no-store</code>,
never logged or persisted, refuses private keys/mnemonics).</td>
<td width="50%" valign="top"><img src="docs/img/trace.webp" alt="Trace graph"><br>
<b>WebGL2 / WASM Fund-Flow Tracing.</b> Multi-hop forward and backward fund tracing with common-input
clustering, change &amp; CoinJoin heuristics, peel-chain detection, and haircut taint — rendered at
60 fps in a dedicated WebAssembly + WebGL2 worker.</td>
</tr>
</table>

Additional built-in features:
- **Large Transfers Feed (`/transfers`)**: live cross-block feed and bubble map of high-value transfers with `sats`/`BTC` unit sync and CSV export.
- **Network & Mining Pools (`/network`, `/pools`, `/pool/:slug`)**: hashrate, difficulty epochs, halving countdown, block-strip visualizer, pool share breakdown, and per-pool block audit compliance scores.
- **Search, Live SSE, Exports & Print**: universal height/hash/txid/address search (`Ctrl K` or `/`), real-time SSE updates, streaming CSV / JSON / NDJSON / binary `ABTX` downloads, Merkle inclusion proofs, raw block/tx hex, and audit-stamped printable reports stating the exact block height used.

---

## Checkable and Scriptable

<img src="docs/img/docs.webp" alt="The documentation page" width="100%">

`/docs` defines every metric with its exact formula, assumptions, and limits, and renders an
interactive API explorer directly from the server's OpenAPI spec (`/api/openapi.json`) with live
"Try it" execution plus tested `curl` and Python examples.

---

## Architecture & Security Boundaries

Abyss can run purely on your local LAN/VPN or be published safely to the internet using a
**zero-port-forward, defense-in-depth topology**: an edge CDN & API proxy terminates public HTTPS,
authenticates over an encrypted outbound-only tunnel into separately `systemd`-sandboxed
compartments on the explorer host, and reads strictly read-only chain data from an isolated
LAN-only Bitcoin Core node.

```mermaid
flowchart TB
  subgraph PUBLIC["Public Internet"]
    USER["User Browser<br/>Vanilla ES Modules · WebGL2 / WASM Worker · SSE<br/>Strict SHA-256 CSP · HSTS · Zero 3rd-Party Requests"]
  end

  subgraph EDGE["Edge CDN & Reverse Proxy (Optional Public Exposure)"]
    CDN["Global Static CDN<br/>Content-Hashed JS / CSS / WASM / Fonts<br/>immutable 1-yr cache"]
    PROXY["Edge API Proxy<br/>Strict /api/* route + method + body-size allowlist<br/>Header stripping · Short-TTL Edge CDN caching<br/>Injects constant-time origin auth header"]
  end

  subgraph TUNNEL["Encrypted Outbound Tunnel (Zero Open Router Ports)"]
    GW["Edge Auth & Private Tunnel Backbone<br/>Drops unauthenticated bypasses at the edge (HTTP 403)<br/>Outbound-only encrypted tunnel from explorer host"]
  end

  subgraph EXPLORER["Explorer Host (x86_64 Linux · Private LAN)"]
    subgraph TUN_SANDBOX["Sandboxed Compartment 1 · Tunnel Daemon (systemd)"]
      TUN["Outbound Tunnel Client<br/>DynamicUser · ProtectHome=yes · ProtectSystem=strict<br/>Kernel eBPF IPAddressDeny: ALL RFC1918 LAN IPs<br/>Cannot reach Bitcoin Core, SSH, or LAN"]
    end

    subgraph GATE_SANDBOX["Sandboxed Compartment 2 · Loopback Ingress Gate (systemd)"]
      GATE["Loopback Public Gate (127.0.0.1)<br/>DynamicUser · IPAddressDeny=any (loopback only)<br/>Constant-time Origin Auth · Per-IP Token Buckets<br/>Public Concurrency Isolation · Host Rewrite · Error Scrubbing"]
    end

    subgraph ABYSS_SANDBOX["Sandboxed Compartment 3 · abyss.service (systemd 1.5 OK · No Swap)"]
      SRV["abyss-server (Axum)<br/>Host Check & CSP · Load-Shedding Guard<br/>128 MiB Pre-compressed LRU Cache (99.8% hit)<br/>SSE Broadcaster · CSV / NDJSON / ABTX Streams"]
      ENG["abyss-chain Engine<br/>Dual-Lane RPC Scheduler (Interactive > Background)<br/>Paced Address Stream & Stateless Wallet Scanner<br/>Block Profiler (1,008 blks) · Mempool & 7-Day RBF Ledger"]
      ANA["abyss-trace & abyss-labels<br/>Multi-Hop Flow Tracer · CoinJoin / Change Heuristics<br/>OFAC SDN & Mining Pool Exposure Engine"]
      STORE[("Own RocksDB Store<br/>Summaries · Profiles · Audits<br/>Mempool History · Address Cache")]
      SRV --> ENG
      ENG --> ANA
      ENG --> STORE
    end

    ELECTRS[("Local electrs RocksDB Index<br/>Opened Read-Only Secondary")]
  end

  subgraph NODE["Bitcoin Core Node (Private LAN-Only · Firewall INPUT DROP)"]
    CORE["Bitcoin Core v32+ (rest=1, no txindex)<br/>Read-Only JSON-RPC (LAN rpcallowip only)<br/>Binary /rest/spenttxouts/&lt;hash&gt;.bin · P2P Relay<br/>Zero wallet / broadcast / admin RPCs in Abyss"]
  end

  USER -->|"HTTPS Static Assets"| CDN
  USER <-->|"HTTPS JSON · SSE · ABTX"| PROXY
  PROXY <-->|"Authenticated HTTPS"| GW
  GW <==>|"Encrypted Outbound Tunnel"| TUN
  TUN -->|"Loopback Only"| GATE
  GATE -->|"Sanitized Loopback"| SRV
  ENG -->|"Read-Only Secondary"| ELECTRS
  ENG -->|"LAN Read-Only RPC · Binary REST · P2P"| CORE
```

### How the Engine Works Internally

```mermaid
flowchart LR
  subgraph IN["Ingress & Caching"]
    REQ["HTTP / SSE Request"] --> SEC["Security Middleware<br/>Host check · SHA-256 CSP"]
    SEC --> GUARD["Load Guard<br/>Concurrency cap · 30s timeout"]
    GUARD --> CACHE["Pre-compressed LRU Cache<br/>Gzip / Brotli · ETags<br/>Immutable 6+ blocks deep"]
  end

  subgraph SCHED["Dual-Lane Work Scheduler (abyss-chain)"]
    CACHE -->|"Cache Miss"| LANE{"Priority Lane"}
    LANE -->|"Interactive (waiting user)"| FAST["Block / Tx / Tip / Mempool<br/>Wallet & Address First Rows"]
    LANE -->|"Background (throttled)"| SLOW["Cold Address Backfill<br/>Multi-Hop Trace · Exposure<br/>1,008-Block Profile Sweep"]
  end

  subgraph DATA["Data Sources & Persistence"]
    FAST --> REST["Binary /rest/spenttxouts<br/>~331 ms cold block resolve<br/>(fallback: getblock v3)"]
    FAST --> P2P["P2P Live Feed<br/>Raw blocks · Mempool inv/tx<br/>RBF Replacement Recorder"]
    SLOW --> EL["electrs Read-Only Secondary<br/>Direct RocksDB scripthash lookup"]
    REST --> RDB[("Abyss RocksDB Store<br/>64 MiB write buffer · 20 GB budget")]
    P2P --> RDB
    EL --> RDB
  end
```

---

## Security Design Highlights

- **Read-only node boundary**: Abyss issues only read-only Bitcoin Core chain/mempool queries (`get*` + `/rest/spenttxouts/<hash>.bin`) and P2P relay subscriptions — zero `sendrawtransaction`, wallet, or node-control RPCs exist anywhere in the codebase.
- **Process sandboxing**: The shipped [deploy/abyss.service](deploy/abyss.service) locks Abyss down to systemd security exposure `1.5` (`ProtectSystem=strict`, `ProtectHome=tmpfs`, `NoNewPrivileges=yes`, `CapabilityBoundingSet=`, `MemoryDenyWriteExecute=yes`, `SystemCallFilter=@system-service`, read-only `electrs` index).
- **Browser & privacy hygiene**: Exact SHA-256 script-hash CSP (zero `'unsafe-inline'` scripts, `'wasm-unsafe-eval'` only for the WebGL2 worker), `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, Host header validation against DNS rebinding, and stateless `POST /api/wallet` (`Cache-Control: no-store`, never logged or persisted, refuses private keys and recovery phrases client-side and server-side).
- See [SECURITY.md](SECURITY.md) for responsible disclosure guidelines.

---

## Workspace & Crate Structure

| Path | Role |
|---|---|
| `crates/abyss-core` | Domain types, wire API models, script/address codecs, BIP32/xpub/descriptor wallet derivation, binary `ABTX` txpack encoder |
| `crates/abyss-net` | Bitcoin Core JSON-RPC client, binary `/rest/spenttxouts` decoder, P2P framing & live relay, dual-lane concurrency limiter |
| `crates/abyss-electrs` | Read-only RocksDB secondary reader for the local `electrs` address index |
| `crates/abyss-store` | Own RocksDB persistence layer (block summaries, profiles, audits, mempool history, RBF replacements, address caches) |
| `crates/abyss-chain` | Core query engine, mempool model & block projection, paced address stream, wallet group scanner, block profiler |
| `crates/abyss-trace` | Multi-hop fund-flow graph walker, clustering/change/CoinJoin/peel-chain heuristics, entity exposure calculator |
| `crates/abyss-labels` | Built-in mining pool labels + custom CSV / OFAC SDN label loader and lookup index |
| `crates/abyss-server` | Axum HTTP/SSE server, security/CSP middleware, load guard, precompressed LRU response cache, CSV/NDJSON exports, OpenAPI |
| `crates/abyss-layout` & `crates/abyss-webgl` | Rust → WebAssembly force-directed layout engine and WebGL2 graph & bubble-map renderer |
| `crates/abyss-bench` | Standalone high-concurrency HTTP latency & throughput benchmark harness |
| `frontend/` | Zero-dependency vanilla ES-module SPA (~20 KB gz first-load JS, ~12 KB gz CSS) + Playwright visual/e2e test suite |

---

## Performance

Measured on modest self-hosted hardware (8-core low-power x86_64 host with a 5,400 rpm disk running
Abyss, talking over LAN to Bitcoin Core `rest=1`, no `txindex` on a 2 GB Raspberry Pi 4). Full
conditions, methodology, and cold-path tables: [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

| Measure | Result |
|---|---|
| Cached response, 10 routes in turn, one connection | p50 0.15 ms, p99 0.40 ms (5,731 req/s, 0 errors) |
| The same, 64 connections | 29,376 req/s, p50 2.11 ms, p99 4.51 ms, no errors |
| Cold block resolve via binary REST (no `getblock v3`) | 0.33 to 0.46 s (`block.resolve.rest` p50 78 ms) |
| Transaction never opened before, no `txindex` | median 0.30 s, slowest of 25: 0.72 s; again 1.2 ms |
| Address never opened before, first rows, one at a time | median 0.42 s, 1.1 s at worst |
| Busiest addresses (up to 243,000 blocks of history), first rows | 1.0 to 1.4 s, the rest streams in |
| Balances of 35 addresses already read, one request | 2.6 ms |
| Warm 41-address / 289-tx xpub/zpub wallet report (`POST /api/wallet`) | 28 ms server-side |
| Exposure of an address, first time and again | up to 0.18 s, then 1.4 to 2 ms |
| Server memory | 1.25 to 1.80 GiB anon, 0 swap (`MemoryMax=3584M`) |

The frontend has zero runtime dependencies and makes zero third-party requests. First load is
**20.4 KB of JavaScript** and **12.0 KB of CSS** (gzipped) plus 24 KB of fonts; every view lazy-loads
its own modules on demand.

## Why It Is Fast

Detailed measurements and design trade-offs live in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md):

- **Direct `electrs` RocksDB secondary**: reads the electrs index directly in-process as a read-only secondary instead of serializing Electrum RPC round-trips.
- **Binary REST `/rest/spenttxouts` + P2P raw blocks**: resolves all spent prevouts for a full block in ~331 ms without `txindex` or 14 MB JSON decoding on the Bitcoin Core host.
- **Pre-serialized, pre-compressed LRU cache**: confirmed blocks and transactions are marked `immutable` 6 blocks deep and served pre-compressed with ETags (`99.8%` cache hit rate).
- **In-memory mempool model**: fed directly by Bitcoin Core P2P relay with ancestor-package block projection and 7-day RBF replacement tracking.
- **Dual-lane scheduler**: interactive waiting readers always preempt background backfills, traces, and address scans.

---

## Try It Locally

Demo mode needs no Bitcoin node: a synthetic chain served by the real Rust server and frontend.

```bash
scripts/build-wasm.sh            # optional: graph renderer, needs wasm-pack
python3 scripts/build-frontend.py
cargo run --release -p abyss-server --bin abyss -- --demo --static-dir frontend/dist
# then open http://localhost:8477
```

Against your own node, Abyss needs Bitcoin Core (RPC and P2P; developed against v32.1, `rest=1`
recommended, no `txindex`) and an `electrs` 0.11 database on the same machine, opened read-only.
Configuration is a single TOML file ([deploy/abyss.example.toml](deploy/abyss.example.toml)); the RPC
password comes from the `ABYSS_RPC_PASS` environment variable. Self-hosting guide: [docs/DEPLOY.md](docs/DEPLOY.md).

## Development

- One crate at a time: `cargo test -p <crate>`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`.
- Frontend: `python3 scripts/build-frontend.py && python3 scripts/frontend-suite.py` (Playwright + Chromium against the mock API).
- Verified `/docs` examples: `python3 scripts/check-examples.py --base <demo server>`.
- Screenshots: `python3 scripts/readme-shots.py --base <demo server>`.

## Documentation

- `/docs` on any running server (including [https://abyssbtc.vercel.app/docs](https://abyssbtc.vercel.app/docs)): live methodology & interactive API reference.
- [docs/API.md](docs/API.md) & [docs/openapi.json](docs/openapi.json): HTTP, SSE, and binary `ABTX` wire contracts.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/BENCHMARKS.md](docs/BENCHMARKS.md), [docs/DEPLOY.md](docs/DEPLOY.md), [SECURITY.md](SECURITY.md).
