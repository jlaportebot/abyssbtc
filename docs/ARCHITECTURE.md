# Abyss architecture (v2, performance-first)

This file is the plan of record. Numbers below were **measured on the real
hardware on 2026-11-24**, not estimated. When a design choice looks odd, the
measurement next to it is the reason.

## 1. Hardware and data sources

| Box | Role | Notes |
|-----|------|-------|
| PS4 `<explorer-host>` | **Runs Abyss**, electrs, mempool.space, BTCPay | AMD Jaguar 8c @1.6 GHz (AVX, no AVX2, no SHA-NI), 7.5 GB RAM (~5 GB free), HDD-backed loop fs; LAN over Wi-Fi, wired GbE to the Pi 4 since 2026-11-24 (custom driver) |
| Pi 4 `<node-host>` | Bitcoin Core 32.1 | 2 GB RAM, fragile. No txindex; REST on since 2026-12-24; ZMQ firewalled. Never add load casually. |
| Pi 5 `<dev-host>` | Dev + cross-compile only | **No BTC data or services on the Pi 5** (user rule). |

### Measured source costs (from the PS4)

| Operation | Source | Cost |
|-----------|--------|------|
| any request | electrs RPC | **≥ 250 ms floor** (electrs re-syncs mempool with Core after every request event) |
| `get_history`, 243 entries | electrs RPC | ~8 s, warm or cold |
| address with > 200 index rows | electrs RPC | **refused** (`index_lookup_limit = 200`) |
| verbose `transaction.get` | electrs → Core | ~230 ms each, sequential |
| RPC round trip | Core | 16-25 ms |
| `getblock <h> 0` (3.1 MB hex) | Core | 200-250 ms (13-16 MB/s over Wi-Fi) |
| `getblock <h> 3` (all prevouts) | Core | 1.8 s, 13.8 MB JSON |
| `/rest/spenttxouts/<hash>.bin` (block 970010, 2026-12-24) | Core REST | 279 KB in 50 ms |
| `/rest/block/<hash>.bin` (same block) | Core REST | 1.7 MB in 200 ms |
| `getrawtransaction <txid> 2 <blockhash>` | Core | **73-147 ms incl. every prevout + fee** |
| `getblockstats` | Core | ~90 ms |
| `getmempoolentry` | Core | ~14 ms |
| JSON-RPC batch of N | Core | executed **sequentially** (≈ N × single) |

Consequences:

1. **Never put electrs RPC on the hot path.** Read electrs' RocksDB directly
   instead (section 3). Its 250 ms floor and 200-row limit disappear.
2. **Never fetch per-tx when a block will do**, and never fetch a block when an
   index lookup will do.
3. Core parallelism comes from **multiple HTTP connections** (rpcthreads), not
   JSON-RPC batches.
4. Everything confirmed is immutable: **fetch once, keep forever** (bounded
   store), invalidate only on reorg.
5. Block transfer is the cold-path ceiling. Since 2026-11-24 the PS4 reaches
   the Pi 4 over wired GbE; measured 2026-11-26: one 1.55 MB block over P2P in
   213 ms (7.3 MB/s), and 13-16 MB/s sustained during a long address scan. During
   that scan the PS4-side receive queue was full, so the limit was Abyss'
   sequential fetch → scan → resolve pipeline, not the link.

## 2. Process layout

One Rust binary, `abyss` (crate `abyss-server`), on the PS4 at `:8477`:

```
            ┌────────────────────────── abyss (PS4) ───────────────────────────┐
 browser ──►│ axum HTTP/SSE ─► response cache (pre-serialized, pre-compressed)  │
            │        │                                                          │
            │        ▼                                                          │
            │   abyss-chain (query engine) ──► abyss-store (RocksDB, own dir)   │
            │     │        │         │                                          │
            │     ▼        ▼         ▼                                          │
            │ electrs DB  Core P2P  Core RPC        mempool model (in memory)   │
            │ (secondary  (blocks,  (tx v2,                                     │
            │  read-only) headers,  blockstats,                                 │
            │             tx relay) mempool entries)                            │
            └──────────────────────────────────────────────────────────────────┘
```

## 3. Crates

| Crate | Purpose | Depends on RocksDB |
|-------|---------|--------------------|
| `abyss-core` | Domain types, txid/scripthash conventions, fast parsing and block scanning. No I/O. | no |
| `abyss-net` | Network clients: Core JSON-RPC (keep-alive pool), Core P2P (blocks, headers, tx relay, BIP35 mempool), Electrum (fallback + header push). | no |
| `abyss-electrs` | Read-only **secondary** RocksDB view of the electrs 0.11.1 index: headers, txid→heights, scripthash→heights, outpoint→spend heights. | yes |
| `abyss-store` | Abyss' own persistent cache (RocksDB, its own directory): headers, block summaries, resolved txs, address histories, outspends. Byte-budgeted GC. | yes |
| `abyss-chain` | Query engine composing the above: tip, blocks, txs, addresses, outspends, mempool model, chain follower. Implements `abyss-trace`'s source trait. | via deps |
| `abyss-trace` | Flow tracing over a `TraceSource` trait: backward/forward expansion, CIO clustering, change/coinjoin heuristics, haircut taint, exposure to labelled addresses. | no |
| `abyss-labels` | Labelled address sets (CSV files and the built-in mining pool payouts), indexed by script. | no |
| `abyss-bench` | HTTP load generator. | no |
| `abyss-server` | Axum app: JSON API, SSE, static frontend, response cache. | via deps |
| `abyss-layout` | Barnes-Hut force layout, SoA + arena quadtree, native and wasm32. | no |
| `abyss-webgl` | wasm32 module for a Web Worker: OffscreenCanvas WebGL2 renderer plus layout driver. | no |
| `frontend/` | Static SPA: vanilla ES modules + CSS, no framework. | — |

Only `abyss-electrs`, `abyss-store`, `abyss-chain` and `abyss-server` link
librocksdb (slow C++ build). Keep everything else RocksDB-free so it builds and
tests fast on the Pi 5.

## 4. electrs 0.11.1 index format (read-only)

DB: `$ABYSS_ELECTRS_DB`, RocksDB 9.10, CFs
`default, config, headers, txid, funding, spending`. All index rows are
**key-only, 12 bytes: `prefix[8] ‖ height u32 little-endian`**, value empty.

| CF | prefix | meaning of a row |
|----|--------|------------------|
| `txid` | `txid[0..8]` (internal byte order) | a tx with this prefix confirmed at `height` |
| `funding` | `sha256(scriptPubKey)[0..8]` (not reversed) | an output paying this script confirmed at `height` |
| `spending` | `(be_u64(prev_txid[0..8]) + vout).to_be_bytes()` | an input spending this outpoint confirmed at `height` |
| `headers` | 80-byte serialized header is the key | one row per header |

8-byte prefixes can collide: every hit is a **candidate height** and must be
confirmed against the actual block or tx. Open with
`DB::open_cf_as_secondary` and call `try_catch_up_with_primary()` after each new
block (electrs indexes a block about 0.3 s after Core announces it).

Verified on the live DB (2026-11-24, PS4, cold page cache):

* `config` CF holds one row: `"C"` → `{"compacted":true,"format":0}`.
* The `headers` CF has 977,380 rows (all headers plus the tip pointer; electrs
  keeps the tip hash under key `"T"` in this CF). A full scan takes 4.9 s, so
  order the headers by walking `prev_blockhash` back from the tip.
* Pizza tx `a1075db5…d48d`: internal-order prefix `8dd4f5fbd5e980fc` → row
  `…d3de0000` → height 57043, in 45 ms. (The display-order prefix does not match.)
* Genesis address P2PKH: 27,413 `funding` rows in 110 ms. Rows within one prefix
  sort by little-endian height bytes, **not numerically**, so sort after reading.
* Opening as secondary takes 18 s cold. CF options: zstd, `FixedPrefix(8)`,
  **no bloom filters**, 4 KiB blocks; electrs itself runs `max_open_files=20`.
  Our instance uses `max_open_files=-1` and keeps index blocks in memory (about
  660 MB, the largest single item in section 11), so a lookup costs about one
  data-block read: 10 to 30 ms on the PS4's 5 400 rpm disk when it is cold.

## 5. Query plans

**Tip / headers.** All headers are in memory (`Vec<Header>` by height plus a
hash→height map, about 200 MB; section 12). Bootstrap from the electrs `headers` CF or abyss-store;
follow new blocks via P2P `sendheaders`. Cost: 0 network.

**Tx page** (`/api/tx/:txid`)
1. abyss-store hit → done (≤ 1 ms).
2. Mempool model hit → build from it.
3. electrs `txid` CF → candidate heights → blockhash from headers.
4. Core `getrawtransaction txid 2 blockhash` (~100 ms) gives raw tx, prevouts, fee.
5. Outspends: `spending` CF per output gives the spend height (or unspent)
   instantly. The spender txid comes from a block scan, done lazily via
   `/api/tx/:txid/outspends`.
6. Persist the result.

**Block page.** Summary = header + `getblockstats` (~90 ms, cached forever).
Tx list = the raw block (P2P, RPC as fallback) beside `/rest/spenttxouts/<hash>.bin`
(279 KB, 50 ms for block 970010), so the fee page of a block never opened takes about as long
as the raw block: well under a second. The spent outputs come by position only, so every count
is checked against the raw block, and fee = spent - outputs may not be negative. All
transactions are persisted and served paginated. The follower does this for each new block, so
recent blocks are instant; it does not wait for electrs, whose index is needed only to refresh
stored addresses. A block whose summary is not ready when a list is asked for appears with what
its header says and no statistics.

Without a usable REST answer the block is resolved with `getblock <hash> 3` (1.8 s and 13.8 MB
of JSON when measured, seconds and swapping on the 2 GB node), one at a time. REST counts as off
for 10 minutes after a 403, a 404 that names no block, or 3 failures in a row. A 404 about one
block (`not found`, `undo not available`) concerns that block only.

**Block profile.** Needs the creating height of every spent output, which only `getblock <h> 3`
tells: one such call per profile, in the background, on request or by the sweep of the newest
`profile_backfill_blocks` blocks. Opening a block page starts none.

**Address page.** script = address → `sha256` prefix → `funding` CF heights →
fetch those blocks (P2P, newest first, pipelined) → scan outputs for the exact
script bytes (memcmp, no hashing) → funded outpoints → what spent them (below) →
spender txs. Results stream progressively (SSE). Busy addresses are capped per request (newest N heights)
with a resumable background full scan; progress is persisted. Cached
addresses stay fresh because the follower appends activity from each new
block. Cost is roughly (#distinct heights) × block transfer.

**What spent an output.** One index probe per output is fine for ten outputs and
takes minutes for the 15 000 an address can receive in one block. So a batch first
looks through the blocks it already holds. For what is still open it compares the cost
of probing (15 ms per output) with the cost of reading every block from the oldest open
output to the tip (100 ms per block, both measured on the PS4) and takes the cheaper way;
probes run in index order, so the disk head moves one way. What the batch received is
shown before its spends are known, marked as incomplete. A scan can stop between chunks
of about a second of work; a batch that stops half way is not saved, because an output
saved before its spend was looked for would count as unspent for good.

**Who scans first.** An exchange address has over 100 000 funding heights, hours at
the rate limit, and must not stand in the way of a reader's one-transaction address.
A scan *opens* in the urgent lane: all of it if it has at most 32 heights to read,
else its newest 8. Short scans go before long ones, the newest request first. The
rest of a long scan runs in the *bulk* lane, one 8-height batch per turn, so watched
scans advance round-robin. All fetches share one rate limit
(`address_scan_blocks_per_sec`); bulk leaves a reserve of the burst, so urgent
fetches overtake it. Of the spender blocks an opening needs, the first 32 are
urgent. While two or more scans are in the bulk lane, one that nobody watches
pauses at its next batch; alone, it gets `address_idle_grace_secs`.

**Mempool.** P2P BIP35 `mempool` plus `inv` relay gives the raw txs. Fees,
vsize and ancestry come from one `getrawmempool true` at start, then
`getmempoolentry` for new txids. Core announces only part of a burst to each peer, so a
reconcile pass compares both pools every `mempool_reconcile_secs`: up to 100 missing
transactions are read one by one, more than that with one `getrawmempool true` (or, in a
pool above 20 000, batches of `getmempoolentry`), and the pass repeats after 5 s while it
leaves many behind. `/api/stats` -> `mempool` says how many are missing. Derived views (fee histogram, projected
blocks, recent txs, RBF) are recomputed at most every 2 s into
pre-serialized JSON.

## 6. Caching tiers

1. **Response cache**: `moka` with a byte weigher, holding
   `CachedBody { json: Bytes, gzip: Bytes, etag }`. Confirmed objects
   ≥ 6 deep are served with `Cache-Control: public, max-age=31536000, immutable`.
   What the home page asks for is rendered again as soon as a block or a mempool update
   arrives, so the first reader after it does not pay for the work.
2. **Object cache**: decoded `Arc<…>` for headers, blocks and txs (moka, byte-bounded).
3. **abyss-store**: RocksDB, zstd, byte budget (default 20 GB), FIFO GC by
   insertion sequence. Reorg ⇒ drop entries above the fork height.

## 7. Real time

`GET /api/events` (SSE): `block`, `mempool` (stats delta ≤ 1/2 s), `tx` (watched
txid confirmed), `address` (watched address activity). One upstream P2P
connection drives all of it, so there is no RPC polling for liveness.

## 8. Frontend

Vanilla ES modules, no framework, no runtime dependencies; target < 60 KB
gzipped excluding wasm (current sizes in `docs/BENCHMARKS.md`). The graph renderer (wasm-bindgen
glue and wasm) is loaded only by the pages that draw a graph. History-API router. Pages: see "Frontend routes" in `docs/API.md`; each page is a
lazy module. `/docs` renders the methodology and, from `/api/openapi.json`, the API
reference. `print.css` and `lib/print.js` make address, transaction, block and
balances pages print as reports. Prefetch on hover. In-memory
LRU of API responses plus ETag revalidation.

The graph view runs entirely in a **Web Worker**: the canvas is transferred
(`OffscreenCanvas`), and the worker owns the wasm module (layout + WebGL2
renderer). Positions never cross to JS: the renderer uploads straight from wasm
memory. The main thread sends graph data as transferred `ArrayBuffer`s and input
events; the worker replies with hover/selection ids.

## 9. Flow tracing

Graph = tx nodes plus address/entity nodes, with value-weighted edges.
Backward: inputs → prevouts (`getrawtransaction v2`) → `txid` CF → recurse.
Forward: outputs → `spending` CF height → block scan → spender → recurse.
Limits: depth, max nodes, min value, stop at high fan-in/out (exchange-like)
and coinjoins (flagged). When the node limit leaves anything out, the progress events
say `truncated`, and the page says that the picture is cut. Heuristics: CIO, change
detection (script type, round amounts, fresh address), coinjoin (equal outputs), peel
chains. Haircut taint from a source. Results stream as graph fragments.

## 10. Build, deploy, benchmark

* Cross-compile on the Pi 5: `scripts/build-ps4.sh` (target
  `x86_64-unknown-linux-gnu`, `-C target-cpu=btver2`, x86_64-linux-gnu-gcc/g++
  for librocksdb). wasm via `wasm-pack`/wasm-bindgen. Keep `-j` ≤ 3: the Pi 5
  has about 3 GB free.
* Deploy: `scripts/deploy.sh` rsyncs the binary and static files to the install directory and
  restarts `abyss.service` on the PS4.
* Tests: unit tests run on the Pi 5. Anything touching the electrs DB or Core
  runs on the PS4 (cross-compiled test binaries, `--ignored` live tests).
* Benchmarks: `abyss-bench` (Rust HTTP load client, p50/p95/p99) run on the PS4
  (localhost) and from the LAN. Results go in `docs/BENCHMARKS.md` with date,
  commit and conditions.

## 11. Verification log

* 2026-11-24: electrs RPC/Core RPC latencies above measured from the PS4.
* 2026-11-24: stopped the unused cAdvisor container on the PS4. It was
  burning ~740 % CPU (48 % system time) and nothing scraped it. Restore with
  `docker update --restart unless-stopped cadvisor && docker start cadvisor`;
  inspect backup at `~/backups/cadvisor-inspect-20261124.json`.
* 2026-11-26: the first deployed build scanned the genesis address (27 421
  funding heights) to completion with nobody watching, after one e2e request:
  over 40 GB of P2P block transfers from the Pi 4 in about 45 minutes (the Pi 4
  stayed healthy: load 0.7-0.8, 52 °C). Address scans are now bounded (watched
  only, 30 s grace, 10 blocks/s after a 32-block burst; §5 "Who scans first"); see
  `abyss-chain` `address/`.
* 2026-11-26: the graph layout step (5 000 nodes, 10 000 edges) is 4.6 ms p50
  single-threaded on the Pi 5; threads are not an option because the layout runs
  in a wasm32 Web Worker.

## 12. Memory

Read from `/api/stats` -> `memory` on the PS4 (mainnet, 981 395 blocks), where the process
holds ~1.5 to 1.8 GB of its own memory (`rss_anon`) and no swap:

| Part | Size | Why |
|---|---|---|
| electrs index blocks (`table_readers`) | 660 MB | a lookup reads one data block, no index block, from the disk |
| headers, times and the hash map | ~200 MB | no request for a height, a hash or a date touches a disk |
| RocksDB block caches and memtables | 215 MB | electrs 100, own store 115 |
| raw blocks | ~235 MB | address scans and block pages of the newest blocks |
| response cache | up to 128 MB | finished, compressed answers |
| mempool model, summaries, pools, history | 15 MB | |

glibc is limited to two arenas (`MALLOC_ARENA_MAX=2`, with `MALLOC_TRIM_THRESHOLD_=131072` and
`MIMALLOC_PURGE_DELAY=100`): with its default of 64 the same data took about three times the memory
in a test. The unit (`MemoryMax=3584M`, `MemorySwapMax=0`, no `MemoryHigh`) forbids swap and caps
the service, so growth ends in a clean restart, not in cgroup livelock or slow answers for
everything else on the machine.
