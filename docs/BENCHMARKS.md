# Abyss benchmarks and deploy measurements

## 2026-12-28, Wave 6 release (`5494740`, the figures in the README)

Measured on the live PS4 deployment (eight AMD Jaguar cores, 5,400 rpm disk,
`MemoryMax=3584M`, `MemorySwapMax=0`, `MALLOC_ARENA_MAX=2`) against Bitcoin Core 32.1 (`rest=1`,
no `txindex`) on the Pi 4.

`abyss-bench`, 10 URLs rotating (`urls.txt`), 10 s per run (`--warmup 2`, `-H 'Accept-Encoding: gzip'`):

| Connections | Requests/s | p50 ms | p90 ms | p99 ms | max ms | Errors |
|---|---|---|---|---|---|---|
| 1 | 5,731.0 | 0.151 | 0.205 | 0.401 | 4.643 | 0 |
| 64 | 29,376.1 | 2.113 | 3.355 | 4.507 | 12.695 | 0 |

Python localhost latency sweep (`lat.py`, 14 routes, `n = 39,724`): `all cached paths: p50 0.646 ms, p99 0.793 ms`
(every route `max <= 1.56 ms`).

Wave 6 paths and operational checks:

| Measure | Result |
|---|---|
| Cold block resolve via binary `/rest/spenttxouts` (`resolve_source: rest`) | `331 ms` total (`block.resolve.rest` p50 `78 ms`, `block.resolve.persist` max `39.7 ms`; ~8–10× faster than `getblock v3`) |
| Stall test during a 4,925-height address scan (`stall-test.sh`) | `2 / 32,142` requests > 5 ms (6–8 ms), `0` while sleeper late |
| Warm BIP 84 public test wallet (`41` addresses, `289` txs, `POST /api/wallet`) | `28 ms` server-side (`165 ms` cold-cache), `14.2 KB` gzip, `Cache-Control: no-store` |
| `/api/blocks/profile.csv` (gzip + cached) | `173 KB` gzip (`390 KB` identity, 55.6% saved), `1.1 ms` warm (`0.04 ms` app) |
| `/api/transfers.csv` (gzip + cached) | `3.9 KB` gzip (`10.8 KB` identity, 64.0% saved), `2.2 ms` warm (`0.03 ms` app) |
| `/api/mempool/replacements?limit=100` | `111 ms` cold → `0.89 ms` warm |
| Frontend first-load sizes (`design_static.py`) | first-load JS `20,444 B` gz (<= 20,480 B), `app.css` `11,998 B` gz (<= 12,288 B), fonts `24,064 B` |
| Live memory & cgroup (`5494740`, `2de882d` 7-hour soak) | `1.25–1.80 GiB` anon (`swap = 0`), `high = 0`, `oom = 0`, `sock_throttled = 0`, `max = 271` |
| Live `e2e-live.py` + `wallet-check.py` | `21/21` e2e PASS, `0` wallet findings |

## 2026-12-24, build `b88ab96` (Wave 5 baseline)

Taken on the PS4 itself with nothing else running on it: from another machine the network is measured
instead. Page and disk caches are warm unless a row says "never opened".

`abyss-bench`, 11 URLs in turn (tip, blocks, mempool, fees, network, pools, block, its transactions,
transaction, address, home page), 10 s per run:

| Connections | Requests/s | p50 ms | p99 ms | Errors |
|---|---|---|---|---|
| 1 | 5,814 | 0.159 | 0.230 | 0 |
| 64 | 29,176 | 2.1 | 4.5 (max 10) | 0 |

First openings, where the node, its network link and the PS4's hard disk set the pace (some rows are from the build before, `1cb2c5d`, whose cold paths are the same):

| What | Result |
|---|---|
| Transaction never opened, 25 of one block | median 304 ms, 235 to 722 ms; one with 30 inputs 335 ms; again 1.2 ms |
| Address never opened, one at a time (2026-12-23) | first rows median 0.42 s, 0.18 to 1.1 s; with three giants being read beside it 0.68 s |
| Three giants opened together (243,000, 70,000 and 2,800 blocks) | first rows 1.0 to 1.4 s |
| 100 unrelated addresses never opened, one `POST /api/balances` | 35 read after 30 s, 71 after 61 s (two different sets) |
| The 35 read ones again | 2.6 ms |
| Exposure of five addresses, first time | 1 to 180 ms; again 1.4 to 2 ms |

Requests slower than 5 ms while an address with 2,802 blocks is being read: 0 of 32,159 in 20 s. Before
block checksums and JSON decoding moved off the request threads there were 122.

The node delivers about 15 MB/s over this network, that is 5.8, 7.9 and 10.2 blocks a second with one,
four and eight requests at a time. This, not Abyss's own limit of 10 a second, bounds a first full reading.

## 2026-11-26, first deployment

Commit: master `276e51f` (merge of PR #7, chain hardening). Branch `docs/benchmarks`.
Binary: `abyss` x86_64 release, md5 `7b47e00cc8aa6520401cfee095e180fa`
(the same md5 on the PS4).
Load generator: `abyss-bench` (PS4 build md5 `463d1e094eb3c4b18366a3f78932b552`).

### Conditions
* PS4 (`<explorer-host>`, x86_64 Jaguar 8c): Abyss, electrs, mempool and BTCPay share the box.
  `uptime` before each run is in the tables. Load average ranged 1.5 to 3.1 during the bench.
* Bitcoin Core on the Pi 4 (`<node-host>`). The PS4 reaches it over GbE.
* Pi 5 (`<build-host>`) runs the bench for run (c) over the LAN to the PS4.
* Every bench URL was warmed once before timing, so no run hit Core for these URLs.
* Bench shape: 10 s per run, `--warmup 2`, `-H 'Accept-Encoding: gzip'`, `--json`.
  The runs took turns under one lock.
* URLs: `/api/tip`, `/api/blocks`, `/api/block/977374`, `/api/block/977374/txs?page=0`,
  `/api/tx/a1075db5...d48d`, `/api/tx/a1075db5...d48d/outspends`, `/api/address/1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2`,
  `/api/mempool`, `/api/fees`, `/`.

### (a) PS4 localhost, one run per URL, `-c 1`
`p95` is not in the bench JSON (the bench emits p50, p90, p99, p99.9, max); it is shown as `-`.
Errors: 0 timeouts, 0 connect, 0 transport, 0 status errors in every run.

| # | endpoint | rps | p50 ms | p95 ms | p99 ms | max ms | errors | requests |
|---|----------|-----|--------|--------|--------|--------|--------|----------|
| a1 | /api/tip | 7989.8 | 0.120 | - | 0.145 | 4.343 | 0 | 79898 |
| a2 | /api/blocks | 7290.9 | 0.133 | - | 0.162 | 5.639 | 0 | 72909 |
| a3 | /api/block/977374 | 6820.4 | 0.140 | - | 0.211 | 36.671 | 0 | 68204 |
| a4 | /api/block/977374/txs?page=0 | 6511.5 | 0.148 | - | 0.192 | 4.879 | 0 | 65115 |
| a5 | /api/tx/a1075db5...d48d | 6278.6 | 0.153 | - | 0.195 | 7.471 | 0 | 62786 |
| a6 | /api/tx/.../outspends | 6739.4 | 0.142 | - | 0.187 | 8.575 | 0 | 67394 |
| a7 | /api/address/1BvBMS... | 6754.9 | 0.142 | - | 0.182 | 1.902 | 0 | 67549 |
| a8 | /api/mempool | 7826.0 | 0.121 | - | 0.171 | 1.147 | 0 | 78260 |
| a9 | /api/fees | 8007.7 | 0.119 | - | 0.145 | 0.513 | 0 | 80077 |
| a10 | / | 7917.9 | 0.120 | - | 0.154 | 4.943 | 0 | 79179 |

### (b) PS4 localhost, all URLs rotating (`--urls-file`)

| run | connections | rps | p50 ms | p95 ms | p99 ms | max ms | errors | requests | load at start |
|-----|-------------|-----|--------|--------|--------|--------|--------|----------|---------------|
| b16 | 16 | 28674.8 | 0.495 | - | 1.569 | 10.791 | 0 | 286748 | 2.31 |
| b64 | 64 | 33003.8 | 1.809 | - | 4.935 | 17.583 | 0 | 330038 | 3.09 |

### (c) Pi 5 to PS4 over LAN, all URLs rotating, `-c 16`

| run | connections | rps | p50 ms | p95 ms | p99 ms | max ms | errors | requests | load at start |
|-----|-------------|-----|--------|--------|--------|--------|--------|----------|---------------|
| c16 | 16 | 2297.7 | 6.335 | - | 16.479 | 62.687 | 0 | 22977 | 4.85 (1 min avg, PS4) |

### Cold paths (from the orchestrator; paste into BENCHMARKS.md as given)

### 2026-11-26 08:30, before the scan burst/early-answer change, while the old deployed build was running an unbounded genesis scan (PS4 under load)

| query | cold ms | note |
|---|---|---|
| block 977374 summary | 338 | raw block 213 ms (1 552 KB), getblockstats 336 ms, concurrent |
| block 977674 (3 060 txs) summary | 109 | raw block 73 ms, getblockstats 107 ms |
| block 350000 (1 795 txs) summary | 79 | raw block 56 ms, getblockstats 78 ms |
| genesis address (27 421 heights) | 1 502 | returned 2 heights / 10 rows (waited the full budget) |
| genesis scan phases | 882 to first rows | funding read+sort 461, first blocks 181, first spends 239 |
| low-activity address (2 txs) | 1 071 | complete |
| pizza tx (131 inputs) | 985 | |
| block 977374 txs page 0 after resolve | 3 300 | getblock v3 resolve |

#### Cold paths (abyss-chain live test)

Conditions: the live test starts its own engine (cold caches, its own store) and runs its three mempool
bootstrap passes in the same process, so these cold numbers include contention for the 4-call RPC pool
and the single P2P connection (32 000 bootstrap txs are fetched over the same connection). They show the
first minute after a start, not a warmed-up service: the 08:30 table above (no bootstrap in flight)
measured the same block summary at 338 ms and the pizza tx at 985 ms, and the 2026-11-25 run 175 ms.

Source: `cargo test -p abyss-chain --test live -- --include-ignored --nocapture`, run after the deploy.
Result: `CHAIN_RC=0`, `test result: ok. 2 passed; 0 failed` (217.27 s).

| query | cold ms | warm ms | note |
|---|---|---|---|
| startup (seed headers) | 30209.03 | - | Chain::start |
| tip | 0.00 | 0.00 | height 977697 |
| block 977374 sources | 1675.99 | - | raw block 1674 ms (1552 KB, 0.9 MB/s), getblockstats 238 ms |
| block 977374 summary | 1675.99 | 0.01 | 5418 txs |
| block_txs page 0 (pre-resolve) | 1.40 | 1.25 | 25 rows |
| block_txs page 0 (post-v3) | 3518.11 | 0.14 | cold = time until fees landed |
| recent block 977692 (5973 txs) | 0.01 | - | served from store, no upstream call |
| block 350000 (1795 txs) sources | 45.51 | - | raw block 44 ms (972 KB, 22.7 MB/s), getblockstats 44 ms |
| pizza tx (131 in, fee 99M) | 9335.57 | 2.43 | fee 99000000 sats |
| pizza outspends | 48.16 | 0.16 | 1 outputs |
| low-activity address | 1156.36 | 0.03 | 10 txs, complete |
| low-activity address_txs | 0.02 | 0.02 | 10 rows |
| busy genesis address | 737.32 | 0.15 | complete=false, 2/27422 heights, 2 rows |
| busy genesis address_txs | 0.07 | - | first page after the budget |
| genesis scan phases | 737.11 | - | electrs wait_ready 0, funding read+sort 317 (27422 heights), queue 0, first blocks 70, first spends 351 (ms) |
| genesis RSS | 0.00 | - | RSS MiB: before 1096, after 1096, 35 s after the request 1111 |
| search height / block hash / txid / address | 0.01 / 0.01 / 0.02 / 0.02 | 0.00 / 0.00 / 0.01 / 0.01 | |
| mempool first non-empty | 16019.59 | - | 32326 txs, 7300875 vB |

Mempool bootstrap throughput by batch size (same run):

| batch | listed | loaded | getrawmempool | inv wait | first tx | total | tx/s | RSS MiB |
|-------|--------|--------|---------------|----------|----------|-------|------|---------|
| 500 | 32372 | 32336 | 2428 ms | 3.5 s | 8.1 s | 15.3 s | 3451 | 1116.0 |
| 2000 | 32360 | 32340 | 2444 ms | 0.8 s | 4.0 s | 12.6 s | 3429 | 1222.7 |
| 5000 | 32367 | 32312 | 2400 ms | 7.8 s | 14.1 s | 21.3 s | 2911 | 1290.4 |

`mempool bootstrap finished` 29646.30 ms (32326/32384 txs, getrawmempool 14291 ms). Process RSS at end of the test: 1110.9 MiB.

### e2e (`scripts/e2e-live.py`, against the deployed build)

| run | time (end) | result | rc |
|-----|------------|--------|----|
| run3 | 12:52:37 | 21 passed, 0 failed, 0 skipped | 0 |
| run4 | 12:53:10 | 20 passed, 1 failed, 0 skipped | 1 |

run4 failure: `events` FAIL, `AssertionError: no mempool event within 30s: []`.
events: known bug, live mempool relay does not insert new txs after the bootstrap (Core 32.1 gives no fee for mempool txs from getrawtransaction v2), so mempool SSE events only appear on removals; unconfirmed tx pages also 404. Fix in progress (fix/mempool-live).

`EVENTS_WAIT_SECS` was raised from 10 to 30 in this deploy (`scripts/e2e-live.py`).

### Start-up and RSS

* `engine started elapsed_ms=13859` (journal, 12:52:17). `/api/health` answered after 14 s (`abyss healthy after 14s`); `rpc` ok at height 977697.
* `systemctl is-active abyss`: `active`.
* RSS right after deploy (`/proc/<MainPID>/status`): VmRSS 750956 kB (RssAnon 731536 kB, RssFile 19420 kB).
* RSS at 13:09:03, after the benches and both e2e runs: VmRSS 620696 kB.

### Scan-bound check (genesis address, nobody watching)

The deployed build answers the e2e genesis-address request and then stops scanning once nobody watches
(30 s grace). Measured by the orchestrator on the abyss process' own P2P socket (selected by its PID in
`ss -tnpi`, `<explorer-host>:42338 -> <node-host>:8333`), 13:28, 36 min after the deploy:

| measure | value |
|---|---|
| total received since the 12:52 deploy (blocks, txs, invs) | 49.4 MB |
| received over 60 s, idle | 45 591 bytes (759 B/s: tx/inv relay only) |
| previous build, same check (2026-11-26 08:00) | ~14 MB/s for ~45 min (over 40 GB, unbounded genesis scan) |

(An earlier sample in this deploy's notes read 46 GB from a socket filter that matched the electrs
connection, which has been open for days; it is not the abyss socket.)

### Files
* `docs/BENCHMARKS.md`: this file.
* `docs/DEPLOY.md`: measured numbers updated to this deploy, pointing here.

### Frontend size (2026-12-22)

`python3 frontend/tests/design_static.py` on the built frontend: first-load JavaScript 19 562 B gzipped,
`app.css` 11 364 B gzipped, fonts 24 064 B.
