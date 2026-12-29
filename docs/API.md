# Abyss HTTP API v1 (contract)

The server (`abyss-server`) and the frontend (`frontend/`) are built against this
file. Change it first, then both sides.

## Conventions

* Base path `/api`. JSON, UTF-8, `snake_case` keys.
* Amounts are **integer satoshis**. Fee rates are **sat/vB** floats: 2 decimals from 1
  sat/vB up, 3 significant digits below 1 (`0.0123`, `0.184`). Recommended rates (`/api/fees`)
  are rounded **up** at that precision, everything else to the nearest. Times are **unix seconds**.
* Hashes and txids are lowercase hex in **display order** (as in Core RPC).
* Optional fields are **omitted**, not `null`, unless the spec says otherwise.
* Errors: HTTP status plus `{"error": {"code": "not_found"|"bad_request"|"upstream"|"timeout"|"too_busy"|"too_large"|"pending", "message": "…"}}`.
  `202 pending` (with `Retry-After` seconds) means the request started the work that answers it: ask again then.
* Caching: every response carries a strong `ETag`. Confirmed objects with ≥ 6
  confirmations add `Cache-Control: public, max-age=31536000, immutable`.
  Everything else gets `Cache-Control: no-cache` (revalidate with
  `If-None-Match` → `304`).
* Host names: a request is answered when its `Host` is an IP address, `localhost`, or a name listed
  in the server's `allowed_hosts`; any other name gets `421` with the usual error body (code
  `bad_request`). This keeps another website from reaching the explorer through DNS rebinding.
* Every answer carries `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer` and a `Content-Security-Policy` that allows only the server's own
  files, `'wasm-unsafe-eval'` for the graph, style attributes, and the inline scripts of
  `index.html` by their hashes (computed at start).
* A connection that takes more than 60 s to send a request head is closed, which includes a
  kept-alive connection idle that long (clients reconnect). Responses, SSE streams among them,
  are not limited by it.
* A trace stream ends after 5 minutes, and a download is cut after 30 minutes (the connection is
  aborted, so it cannot pass for a whole file): clients that do not read cannot hold all places.
* Compression: gzip and brotli when `Accept-Encoding` allows.
* **No `confirmations` field on blocks or txs.** Clients compute
  `tip.height - height + 1` from `/api/tip` (and the SSE `block` event), so an
  immutable response's bytes never change. Rust source of truth for every type
  below: `crates/abyss-core/src/api.rs`.

## Types

```jsonc
// BlockSummary
{
  "height": 977375, "hash": "…", "prev_hash": "…", "next_hash": "…",   // next_hash omitted at tip
  "time": 1764000000, "median_time": 1763998000,
  "version": 536870912, "bits": "17023a04", "nonce": 123, "difficulty": 1.5e14,
  "merkle_root": "…",
  "tx_count": 5767, "size": 1580000, "weight": 3993000,
  "stats": {                   // omitted until resolved (getblockstats)
    "fees": 2300000, "subsidy": 312500000, "fee_rate_avg": 2.31,
    "fee_rate_percentiles": [1.0, 1.2, 1.9, 2.5, 6.0],   // p10 p25 p50 p75 p90
    "fee_rate_min": 1.0, "fee_rate_max": 450.2,
    "total_out": 123456789000, "inputs": 9000, "outputs": 12000,
    "exact": true              // see "Block statistics" below; omitted = false
  },
  "pool": "Foundry USA"        // coinbase-tag guess; omitted if unknown
}

// TxStatus
{ "confirmed": true, "height": 977370, "block_hash": "…", "block_time": 1764000000 }
{ "confirmed": false, "first_seen": 1764000100, "replaceable": true }

// TxInput
{
  "txid": "…", "vout": 1,                   // prevout
  "value": 150000, "address": "bc1q…",     // address omitted for non-standard scripts
  "script_type": "p2wpkh",                  // p2pkh p2sh p2wpkh p2wsh p2tr p2pk p2a op_return multisig unknown
  "sequence": 4294967293,
  "is_coinbase": false,                     // when true: txid/vout/value/address omitted, "coinbase_hex" present
  "witness_items": 2
}

// TxOutput
{
  "n": 0, "value": 100000, "address": "bc1q…", "script_type": "p2wpkh",
  "script_hex": "6a…",                      // only when address is omitted (OP_RETURN, non-standard)
  "spent": "unspent" | "spent" | "unknown",
  "spent_height": 977380,                   // present when spent and known
  "spent_by": {"txid": "…", "vin": 0}       // present when resolved (see /outspends)
}

// TxDetail
{
  "txid": "…", "wtxid": "…", "version": 2, "locktime": 0,
  "size": 222, "vsize": 141, "weight": 561,
  "fee": 2310, "fee_rate": 16.38,           // omitted for coinbase
  "value_in": 102310, "value_out": 100000,
  "coinbase": false, "rbf": true,
  "status": TxStatus,
  "inputs": [TxInput], "outputs": [TxOutput]
}

// TxSummary (block tx lists, address history)
{
  "txid": "…", "fee": 2310, "vsize": 141, "fee_rate": 16.38, "value_out": 100000,
  "n_in": 1, "n_out": 2, "coinbase": false
}

// AddressTx (address history row)
{ "txid": "…", "height": 977370, "time": 1764000000, "delta": -50000 }   // height omitted = mempool

// ScanState: how complete the address view is
{ "complete": true, "scanned_heights": 120, "total_heights": 120, "as_of_height": 977375 }
```

While `complete` is false the figures are "so far": rows are published before their spends are
looked up, so an output may still count as unspent (and the balance be too high), and a history row
is sent again on the stream when a spend changes it (merge by `txid`).
`summary` also comes during a scan, while there are rows no summary has counted: about 1 s after
them, then 2–8 s apart (longer for a history that is costly to copy, capped at 8 s), and once more
right before `done`. Its confirmed figures count exactly the confirmed rows sent before it.

## Endpoints

| Method | Path | Response |
|--------|------|----------|
| GET | `/api/tip` | `{"height","hash","time","median_time","difficulty"}` |
| GET | `/api/blocks?start=<h>&limit=<n≤50>` | `[BlockSummary]` descending from `start` (default tip), default limit 10. Always every row asked for: a block whose summary is not ready within the budget (about 300 ms) is listed from its header, without `stats` and `pool`, with `tx_count`, `size` and `weight` 0 unless it is the block connected last; the answer is then not cached and the block is loaded for the next request |
| GET | `/api/block/:hash_or_height` | `BlockSummary` |
| GET | `/api/block/:hash_or_height/txs?page=<0..>&per_page=<≤100>` | `{"total","page","per_page","txs":[TxSummary]}` (coinbase first) |
| GET | `/api/tx/:txid` | `TxDetail`. Output `spent` comes from the index; `spent_by` only when already resolved. `mined_twice_at: [h1, h2]` on the two coinbase ids that two blocks hold (91 722/91 880 and 91 812/91 842); the rest of the answer and its proof are about one of the two. A transaction the mempool holds also has `mempool` (see "Unconfirmed packages"), and an output of it that another mempool transaction spends is `"spent":"spent"` with that input in `spent_by`. |
| GET | `/api/tx/:txid/outspends` | `[{"spent":false} \| {"spent":true,"height","txid","vin"}]`, one per output; `"unspendable":true` on an output that can never be spent (`OP_RETURN`, the genesis coinbase); resolves spenders (block scans, may take 100s of ms cold) |
| GET | `/api/tx/:txid/hex` | raw tx hex, `text/plain` |
| GET | `/api/tx/:txid/replacements` | `TxReplacements`: the versions of the same payment (RBF), see "Replacements". `200` for every valid txid. `no-cache` |
| GET | `/api/mempool/replacements?limit=<1..100, default 25>` | `{"replacements":[{"at","old":Version,"new":Version}],"since"}` newest first (see "Replacements"). `.csv` twin at `/api/mempool/replacements.csv`. `no-cache` |
| GET | `/api/address/:addr` | `{"address","script_type","scripthash","confirmed":{"tx_count","funded_count","funded_sum","spent_count","spent_sum","balance"},"mempool":{same keys},"first_seen_height","last_seen_height","scan":ScanState,"labels":[Label]}`; `labels` omitted when the address has none (see "Labels"). `mempool.complete` (not in `confirmed`) is false when the address has more unconfirmed transactions than are resolved per request (the newest 100) or one could not be fetched: `tx_count` still counts all of them, the other mempool figures and the history rows cover only the resolved ones |
| GET | `/api/address/:addr/txs?before=<height>&limit=<≤100>` | `{"txs":[AddressTx],"next_before":<height>,"scan":ScanState}`, newest first, mempool rows first |
| GET | `/api/address/:addr/utxos` | `[{"txid","vout","value","height"}]` (height omitted = mempool) |
| GET | `/api/address/:addr/balance?height=<h>` or `?time=<unix>` | `BalanceAt`: confirmed balance after one block (neither parameter = the tip; both, a height above the tip or a time before the genesis block = `400`). See "Point-in-time balances" |
| GET | `/api/address/:addr/flows?txs=<1..=200>&top=<1..=200>` | `AddressFlows` (see "Address flows"): who the address received from and paid to in its newest `txs` transactions (default 100), listing the `top` largest counterparties (default 60). `400` for an invalid address or parameter |
| POST | `/api/balances` | body `BalancesQuery` `{"addresses":[…≤100],"height"?,"time"?}` → `BalancesAt`, every balance after the same block. `400` for more than 100 or repeated addresses, an invalid address, or both `height` and `time`. Not cached |
| GET | `/api/address/:addr/exposure?dir=incoming\|outgoing\|both&depth=<1..4>&txs=<1..50>` | `Exposure` (see "Exposure"): how much of the address's money came from and went to labelled entities, directly and through up to `depth` transactions (default 3) from its newest `txs` confirmed transactions (default 25). `202 pending` while it is computed. `400` for an invalid address or parameter. `no-cache` |
| POST | `/api/labels/lookup` | body `{"addresses":[…]}` (at most 1 000) → `{"<address>":[Label]}` for the labelled ones; other and invalid strings are left out. `400` over 1 000 or for a malformed body. Not cached (`no-cache`) |
| GET | `/api/labels?q=<text>&category=<c>&source=<name>&page=<0..>&per_page=<≤100>` | `LabelPage` (default `per_page` 50). `q`: case-insensitive substring of a label name, or an address prefix of at least 4 characters. `400` for an unknown category. `no-cache` |
| GET | `/api/labels/sources` | `[LabelSource]`: built-in sets first, then files by name. `no-cache` |
| GET | `/api/address/:addr/stream` | **SSE**: `progress` `{ScanState}`, `txs` `{"txs":[AddressTx]}`, `summary` (address object), `done` `{}` |
| GET | `/api/mempool` | `{"count","vsize","total_fee","min_fee_rate","purge_fee_rate","fee_histogram":[[fee_rate, vsize]…],"projected_blocks":[{"vsize","n_tx","total_fees","median_fee_rate","fee_range":[min,max]}],"updated_at"}`; histogram buckets descend by fee rate. `min_fee_rate` is the lowest rate of a single transaction held (0 for an empty pool); `purge_fee_rate` is the node's fee floor, the larger of `minrelaytxfee` and `mempoolminfee`, rounded up like `/api/fees` `minimum` (see "Fee floor"). Histogram lower edges: 0, 0.1, 0.2, 0.3, 0.5, 0.75, then 1, 2, 3, 4, 5, 6, 8, 10, 12, 15, 20, 30, 40, 50, 60, 70, 80, 90, 100, 125, 150, 175, 200, 250, 300, 350, 400, 500, 600, 700, 800, 900, 1000, 1200, 1400, 1600, 1800, 2000; a bucket holds rates from its edge up to the next, and empty buckets are left out |
| GET | `/api/mempool/recent?limit=<≤200>` | `[{"txid","fee","vsize","fee_rate","value_out","time"}]` newest first |
| GET | `/api/fees` | `{"fastest","half_hour","hour","economy","minimum"}` sat/vB; `minimum` is the node's fee floor, no tier is below it, and a pool that fits in one block asks for it (see "Fee floor") |
| GET | `/api/search?q=` | `{"kind":"block"\|"tx"\|"address"\|"none","id":"…"}`. Digits = height; 64 hex = block hash if known, else txid; else address parse. |
| GET | `/api/trace?txid=&dir=forward\|backward\|both&depth=<0=unlimited>&max_nodes=<0=unlimited>&min_value=<sats>` | **SSE**: `graph` fragments `{"nodes":[GraphNode],"edges":[GraphEdge]}`, `progress` `{"nodes","edges","frontier","errors","truncated"?}`, `done` `{}` |
| GET | `/api/events?watch_tx=<txid,…>&watch_addr=<addr,…>` | **SSE**: `block` BlockSummary, `mempool` `{"count","vsize","total_fee","min_fee_rate"}` (≤ 1 per 2 s), `tx_confirmed` `{"txid","height"}`, `tx_replaced` `{"txid","by"}` when a `watch_tx` transaction is replaced, `address` `{"address","txid"}` for a pool transaction paying or spending a watched address, `{"address","height"}` for a block that does, `{"address","txid","removed":true}` when a reported transaction leaves the pool unmined (see "Watched addresses") |
| GET | `/api/tx/:txid/analysis` | `TxAnalysis` (below): shape, change guess, coinjoin facts and privacy-relevant signals, computed from the transaction alone. Same caching as `/api/tx/:txid`. |
| GET | `/api/block/:hash_or_height/txs.bin` | Binary `ABTX` (flags 0): every transaction of the block in block order with its own fee rate (coinbase rate 0). `202 pending` (with `Retry-After`) while the block's transactions are not resolved; the request starts the resolution, so retry after that many seconds. Immutable once 6 deep. |
| GET | `/api/block/:hash_or_height/audit` | `BlockAudit` (below): the mined block compared with the block Abyss projected for it just before it arrived, or `null` when the block has none (Abyss was not running, or its mempool was not loaded, when the block arrived). `404 not_found` for an unknown block. Immutable once 6 deep (also a `null` audit). |
| GET | `/api/block/:hash_or_height/profile` | `BlockProfile` (see "Block profiles"): what the block is made of and how old the coins it spent were. `202 pending` (with `Retry-After`) while there is no profile; the request starts making it. Cached like `/api/block/:id`. |
| GET | `/api/blocks/profile?from=<h>&to=<h>` | `BlockProfileSeries` (see "Block profiles") of the newest blocks that have a profile; range rules, limits and errors of `/api/blocks/stats`. |
| GET | `/api/transfers?min_value=<sats>&scope=all\|mempool\|blocks&limit=<1..200>` | `Transfers` (see "Large transfers"). |
| GET | `/api/blocks/stats?from=<h>&to=<h>` | `BlockStatsSeries` (below) for the known blocks in `from..=to`. Default `to` = tip, `from` = `to - 1007`; at most 4 032 heights per call (`400` beyond). |
| GET | `/api/address/:addr/txs.csv` | CSV export of the address history known so far (see "CSV exports"). |
| GET | `/api/address/:addr/utxos.csv` | CSV export of the address's unspent outputs. |
| GET | `/api/block/:hash_or_height/txs.csv` | CSV export of every transaction of the block. |
| GET | `/api/tx/:txid/proof` | Merkle proof of a confirmed transaction (see "Verification data"). |
| GET | `/api/block/:hash_or_height/header` | The 80 byte block header as hex (`text/plain`). |
| GET | `/api/block/:hash_or_height/raw` | The serialized block (`application/octet-stream`). |
| GET | `/api/openapi.json` | OpenAPI 3.1 description of every route (static, `docs/openapi.json`). |
| GET | `/api/mempool/blocks/:n/txs.bin?only=rates` | Binary `ABTX` (below; `only=rates` omits the txids): the transactions of projected block `n` (0 = next block) in selection order, with ancestor-package fee rates (flag bit 0 set). `404 not_found` when `n` ≥ the number of projected blocks. `Cache-Control: no-cache`, valid for one snapshot (2 s). |
| GET | `/api/network` | `NetworkInfo` (below): hashrate, block times, epoch progress, next halving, issued supply. Computed from the header chain only. |
| GET | `/api/network/epochs` | `[NetworkEpoch]`, every difficulty epoch, oldest first |
| GET | `/api/network/days?from=<day>&to=<day>&step=<days≤3650>` | `[NetworkDay]`, every complete UTC day that has blocks, oldest first. All parameters are optional: without them the whole series, one row per day. `from`/`to` are inclusive UTC day numbers (the `day` field, `floor(time / 86400)`). `step` > 1 merges the selected days into buckets aligned to multiples of `step`: `day` and `first_height` of the first listed day, `blocks` summed, `difficulty` of the last, `hashrate` the mean of the listed days. `400` for `step` outside 1..=3 650 or `from` > `to`. |
| GET | `/api/pools?blocks=<n≤4032>` | `PoolsWindow` (below): mining pool shares over the newest `n` blocks with statistics (default 1 008). `400` outside 1..=4 032. `Cache-Control: no-cache`. |
| GET | `/api/pool/:slug?limit=<n≤100>` | `PoolDetail` (below): one pool's identification rules, its shares over 144 / 1 008 / 4 032 blocks, its blocks per UTC day over that window and its newest `limit` blocks (default 25). The slug `unknown` lists unidentified blocks. `404 not_found` for a slug no pool has, `400` for a bad `limit`. `Cache-Control: no-cache`. |
| GET | `/api/health` | `{"electrs_db":C,"p2p":C,"rpc":C,"store_bytes","store_entries","uptime_s","version"}` with `C = {"ok","height"?,"latency_ms"?,"detail"?}` |
| GET | `/api/stats` | server metrics: per-route counts, latency p50/p99, cache hit rates, plus per-phase engine duration histograms under `phases`, `resolve_source` (see "Block resolves"), `backfill`, `block_stats` (statistics coverage), `block_profiles` (profile coverage, see "Block profiles"), `mempool`: `{"node_count","held","missing"}` from the last reconcile pass (absent before the first; `missing` = not read yet) |

### Statistics coverage (`/api/stats` -> `block_stats`)

`{"from","to","known","exact"}` over the newest 4 032 heights: `from` is the oldest height of that
window, `to` the newest height with statistics, `known` how many blocks of the window have statistics
and `exact` how many of those are exact.

### Block resolves (`/api/stats` -> `resolve_source`)

`"rest"` or `"rpc"`. `rest`: a block's fees and prevouts come from the node's
`/rest/spenttxouts/<hash>.bin` beside the raw block. `rpc`: they come from `getblock <hash> 3`,
because the node refused REST (403, or a 404 that names no block) or failed to answer 3 times in a
row; REST is asked again 10 minutes later. It reads `rest` until the first refusal. A single block
without a usable REST answer is resolved with `getblock <hash> 3` and leaves the value as it is.

A REST resolve makes no block profile (REST does not tell the heights of the spent outputs): the
profile is made by `/api/block/:id/profile` or by the background sweep, with `getblock <hash> 3`.
Until then the block is not counted by the profile series or the `blocks` scope of
`/api/transfers`.

### Engine phases (`/api/stats` -> `phases`)

Duration histograms of the engine's internal work, one entry per phase (zero-count phases included). All durations are microseconds; `total_ms` is the sum of all durations in milliseconds.

| Phase | What is timed |
|---|---|
| `block.resolve` | Whole `resolve_block` for one block (REST or v3 answer, raw block, block info, bundle build and persist) |
| `block.resolve.rest` | `/rest/spenttxouts/<hash>.bin`, including decode |
| `block.resolve.v3` | Core `getblock <hash> 3`, including JSON decode |
| `block.resolve.build` | Building the persisted block bundle from the raw block and the answer |
| `block.resolve.persist` | Writing the block bundle to the store |
| `block.info` | Block summary on a cache miss: raw-block fetch plus `getblockstats` |
| `block.raw` | One raw-block fetch that misses the block cache |
| `tx.resolve` | A cold `/api/tx` build: store miss through to the persisted result |
| `tx.rpc` | One `getrawtransaction` call |
| `tx.outspends` | Resolving the spenders of one transaction's outputs |
| `address.first_rows` | Address request start until its first rows are published |
| `address.batch` | One funding batch: blocks plus spends |
| `electrs.catch_up` | Wait for electrs to index a new block, beside its statistics and resolve |
| `mempool.snapshot` | Rebuild of the mempool views after the pool changed |
| `mempool.entry` | One `getmempoolentry` call |

### Background statistics (`/api/stats` -> `backfill`)

`{"healed","refined","left"}`. After a start the engine brings the newest `stats_backfill_blocks` up
to date, newest first, one per `stats_backfill_interval_ms`; `healed` counts old records
recomputed from what was stored (rates below 1 sat/vB kept to 2 decimals). It then resolves the
blocks of that window that are not exact and have a rate below 1, one per
`stats_refine_interval_ms` (0 = off), never while another block is being resolved: `refined` counts
them, `left` is how many remain. The same loop then makes the missing block profiles (see "Block
profiles").

### Memory (`/api/stats` -> `memory`)

| Field | Meaning |
|-------|---------|
| `rss_anon_bytes`, `rss_file_bytes`, `swap_bytes` | `RssAnon`, `RssFile` and `VmSwap` of the process |
| `databases.{store,electrs}` | `{"table_readers_bytes","block_cache_bytes","memtable_bytes"}` as RocksDB reports them; `electrs` is absent until the index is open |
| `components` | estimated bytes by structure: `headers`, `mempool_model`, `mempool_packs`, `mempool_history`, `replacements`, `raw_blocks`, `tx_cache`, `block_summaries`, `stats_and_pools`, `block_profiles`, `profile_failures`, `network`, `address_views`, `address_flows` (balances are answered from the address views), `audit_rates`, `response_cache`, `static_files`, `labels` |

`rss_anon_bytes + swap_bytes` minus the databases and components is what the allocators hold
without using it, plus code paths not listed.

### Block statistics (`BlockSummary.stats`)

Two sources fill `stats`:

* Core's `getblockstats` (first sight of a block). Core truncates `fee_rate_percentiles`,
  `fee_rate_min` and `fee_rate_max` to whole sat/vB, so a block of sub-1 sat/vB transactions
  reports a median of 0. Abyss still computes `fee_rate_avg` exactly when it loads the block, as
  `fees * 4 / (summed weight of the non-coinbase transactions)` at the fee rate precision (0 when
  that weight is 0). `exact` is omitted.
* The block's resolved transactions (see "Block resolves"; the follower resolves every new
  block and a block page triggers it for older ones). Abyss recomputes every field and
  sets `"exact": true`: `fees` and `total_out` sum the non-coinbase transactions, `inputs`
  counts non-coinbase inputs, `outputs` counts every output (coinbase included), as Core does.
  Fee rates are `fee / vsize` per non-coinbase transaction; the percentiles are
  vsize-weighted with Core's algorithm (ascending rates; the p-th percentile is the first rate
  whose cumulative vsize reaches p × total vsize); every fee rate has the fee rate precision of "Conventions".
  A block with only a coinbase has all fee rates 0.

A summary whose stats are not `exact` is never `immutable` (`Cache-Control: no-cache`), so
clients see the exact numbers once the block is resolved.

Without `"exact": true`, a rate of 0 means "below 1 sat/vB, not known more precisely", not free
(`fee_rate_avg`, computed by Abyss, is precise all the same). The same holds for the `exact`,
`p10`, `p50` and `p90` columns of `/api/blocks/stats`; clients show such a 0 as "<1". The newest
blocks are resolved in the background (see "Background statistics").

### Network analytics (`/api/network*`)

All values come from the in-memory header chain (no upstream calls) and are recomputed when
the tip changes (`Cache-Control: no-cache`, valid until the next block). Definitions:

* Block work = `difficulty * 2^48 / 65535` (= `2^256 / (target + 1)` to f64 precision).
* `hashrate.{day,week,month}`: Core's `getnetworkhashps N` with N = 144, 1 008, 4 320 (capped
  at the tip height): the summed work of blocks `tip-N+1 ..= tip` divided by
  `max(time) - min(time)` over blocks `tip-N ..= tip`; 0 when that span is 0.
* `block_time.{day,week,month}`: `(time(tip) - time(tip - N)) / N`, same N.
* `epoch`: see `EpochProgress` in `crates/abyss-core/src/api.rs`. With
  `avg = (time(tip) - time(start_height)) / (tip - start_height)` (only when `tip > start_height`):
  `difficulty_change = 1_209_600 / clamp(avg * 2015, 302_400, 4_838_400) - 1` (Core measures 2 015
  intervals per epoch) and `retarget_eta = time(tip) + blocks_left * avg` (600 s when `avg` is
  unknown). `previous_change` = difficulty of `start_height` / difficulty of `start_height - 2016` - 1.
* `halving`: next height that is a multiple of 210 000 above the tip; subsidy at height h is
  `5_000_000_000 >> (h / 210_000)` sats (0 from the 64th halving on); `eta = time(tip) + blocks_left * 600`.
  `subsidy` is that of the tip block and `next_subsidy` that from the halving on: before and after.
* `supply.issued` = sum of subsidies of heights `0 ..= tip`; `supply.max` = 2 099 999 997 690 000.

```jsonc
// NetworkInfo
{ "height": 978397, "time": 1796169923, "difficulty": 145088938867954.28,
  "hashrate": {"day": 1.04e21, "week": 1.03e21, "month": 1.01e21},
  "block_time": {"day": 598.4, "week": 601.0, "month": 603.2},
  "epoch": {"index": 485, "start_height": 977760, "retarget_height": 979776, "blocks_mined": 638,
            "blocks_left": 1379, "avg_block_time": 597.1, "difficulty_change": 0.0049,
            "retarget_eta": 1797000000, "previous_change": -0.0121},
  "halving": {"height": 1050000, "blocks_left": 71603, "eta": 1839131723,
              "subsidy": 312500000, "next_subsidy": 156250000},
  "supply": {"issued": 2011999375000000, "max": 2099999997690000} }
// NetworkEpoch
{ "epoch": 484, "start_height": 975744, "end_height": 977759, "start_time": 1794950000,
  "end_time": 1796160000, "difficulty": 1.4685e14, "avg_block_time": 600.8,
  "hashrate": 1.0498e21, "change": 0.0213 }
// NetworkDay
{ "day": 20788, "blocks": 146, "first_height": 978100, "difficulty": 1.4508e14, "hashrate": 1.0592e21 }
```

### Transaction analysis (`/api/tx/:txid/analysis`)

Rust types: `TxAnalysis`, `TxKind`, `ChangeGuess`, `ChangeReason`, `CoinjoinInfo`, `TxSignal`,
`LocktimeKind`, `TypeCount` in `crates/abyss-core/src/api.rs` (their doc comments are the rules).
The coinjoin and change rules are the trace's (see "Trace semantics"), so a transaction gets the
same verdict on its page and in a trace. "Payable" outputs are the non-OP_RETURN ones.
Rules that need input values or addresses (change, `address_reuse`, `uih1`, `uih2`,
`self_transfer`) are skipped while any input's prevout is unknown.

```jsonc
{ "kind": "payment", "change": {"vout": 1, "reason": "script_type"},
  "signals": ["rbf_signaled", "anti_fee_sniping"], "locktime_kind": "height",
  "witness_discount_vbytes": 81, "taproot_keypath_inputs": 0,
  "input_types": [{"type": "p2wpkh", "count": 1}],
  "output_types": [{"type": "p2wpkh", "count": 1}, {"type": "p2tr", "count": 1}] }
```

### Block audit (`/api/block/:id/audit`)

When a block arrives, Abyss compares it with the projected next block of its latest mempool
snapshot (rebuilt every 2 s; no audit when the newest one is over 30 s old): which projected transactions the miner included (`matched_txs`,
`match_rate` by virtual size), which it left out (`missing`, highest fee rate first, at most 1 000
listed, `missing_count` in total), and which mined transactions were not projected
(`not_projected`, block positions with the coinbase at 0, the order of `/api/block/:id/txs.bin`).
`unseen` is the subset of those that Abyss' mempool never held (out-of-band or unrelayed
transactions). `projected_fees` = Σ rate × vsize of the projected transactions; compare it with
the block's `stats.fees`. Audits exist only for blocks Abyss saw arrive with a loaded mempool, so a known block without an audit answers `null` (final once 6 deep).
An audit never changes; a reorg removes it with its block. The counts always add up:
`projected_txs = matched_txs + missing_count` and `mined_txs = matched_txs + len(not_projected)`
(`mined_txs` leaves out the coinbase).
`match_rate` has 2 decimals; `missing[].fee_rate` has the precision of every fee rate.

```jsonc
{ "height": 978401, "hash": "…", "projected_at": 1796170010, "audited_at": 1796170011,
  "projected_txs": 4418, "projected_vsize": 998712, "projected_fees": 43703744,
  "mined_txs": 4391, "matched_txs": 4302, "match_rate": 97.85,
  "missing_count": 116,
  "missing": [{ "txid": "…", "vsize": 141, "fee_rate": 31.5 }],
  "not_projected": [17, 233, 4380], "unseen": [233] }
```

### Block statistics series (`/api/blocks/stats`)

One entry per block in the range whose statistics Abyss holds (every block it has loaded, plus a
background backfill of the most recent blocks, by default 4 032, at one block per 2 s). Heights
ascend and may have gaps; every array has the same length. `pool` indexes `pools` (-1 = unknown).
`Cache-Control: no-cache`.

```jsonc
{ "height": [978396, 978397], "time": [1796169300, 1796169923], "tx_count": [3919, 4760],
  "size": [1570000, 1572000], "weight": [3993000, 3992000], "fees": [1450255, 2210000],
  "subsidy": [312500000, 312500000], "fee_rate_avg": [1.45, 2.21],
  "fee_rate_p10": [0.12, 0.5], "fee_rate_p50": [1.01, 1.2], "fee_rate_p90": [3.5, 6.0],
  "exact": [true, false], "pool": [0, 1], "pools": ["Foundry USA", "AntPool"] }
```

### Block profiles (`/api/block/:id/profile`, `/api/blocks/profile`)

```jsonc
{ "height": 981400, "hash": "…", "time": 1798000000,
  "outputs": [{ "script_type": "p2wpkh", "count": 5120, "value": 123456789 }], // every output, coinbase included; most first
  "inputs":  [{ "script_type": "p2wpkh", "count": 6011, "value": 123450000 }], // spent outputs; the coinbase spends none
  "op_return_bytes": 41230,   // sum of the script lengths of all op_return outputs
  "segwit_txs": 3100,         // non-coinbase transactions with witness data
  "rbf_txs": 2100,            // non-coinbase transactions signalling BIP125
  "tx_count": 3204,           // coinbase included
  "coin_days_destroyed": 1234567.89,
  "age_bands": [{ "count": 4000, "value": 99 }],  // exactly 8
  "largest": [{ "txid": "…", "value_out": 900, "to_self": 100, "fee": 5, "vsize": 200, "n_in": 1, "n_out": 2 }] }
```

`coin_days_destroyed` sums, over the spent outputs, BTC times the days between the header times of
the funding and the spending block (0 when negative, and for an output spent in its own block), to 2
decimals. `age_bands` count the spent outputs by that age: under 1 day, 1-7 d, 7-30 d, 30-182 d,
182-365 d, 1-2 years, 2-5 years, 5 years and more (years of 365 days; a band includes its lower
edge). `to_self` is the sum of the outputs whose script the transaction also spends from. `largest`
lists up to 20 non-coinbase transactions by `value_out - to_self`, largest first, then block order.

The values of `outputs` add up to `stats.total_out`, which counts the non-coinbase transactions
only, plus the coinbase outputs; the counts of `inputs` add up to `stats.inputs`, which the counts of
`age_bands` do too.

`/api/blocks/profile` answers parallel arrays, heights ascending, with gaps where no profile is at
hand: `height`, `time`, `coin_days_destroyed`, `op_return_bytes`, `segwit_txs`, `rbf_txs`,
`tx_count`; `script_types` (those in the range, most outputs first); `outputs_count`,
`outputs_value`, `inputs_count`, `inputs_value` (one array per `script_types` entry, one number per
height); `age_value`, `age_count` (8 arrays). The series covers the newest
`profile_backfill_blocks` blocks (default 1 008); older blocks have a profile only at
`/api/block/:id/profile`.

A profile needs the heights of the spent outputs, which only `getblock` at verbosity 3 tells. It is
made when `/api/block/:id/profile` asks for it, or by the background sweep of that window, newest
first, one per `stats_refine_interval_ms`, once no low fee rate is left to refine; each costs the
node one such call (and the raw block when it is not cached). While the node serves no REST, a block
is resolved with the same call and gets its profile from it. A block whose profile
cannot be made (the node does not give every prevout, as when it pruned the undo data, or the
attempt failed) answers `502 upstream` with the reason at `/api/block/:id/profile` instead of
`202`; after a failed attempt the request after that one tries again.
`/api/stats` -> `block_profiles` is `{"from","to","known"}`: the window below the tip and how many
of its blocks have a profile.

### Large transfers (`/api/transfers`)

`min_value` (sats, default 10 000 000 000, at least 100 000 000), `scope` (`all`, `mempool`,
`blocks`; default `all`), `limit` (1..200, default 50); `400` otherwise.

```jsonc
{ "min_value": 10000000000, "scope": "all", "blocks_from": 981257, "blocks_to": 981400,
  "blocks_known": 140,    // the newest 144 blocks; blocks_known of them have a profile
  "transfers": [{ "txid": "…", "value_out": 900, "to_self": 100, "moved": 800, "fee": 5,
    "fee_rate": 1.2, "vsize": 200, "n_in": 1, "n_out": 2, "time": 1798000000,
    "height": 981400, "block_hash": "…" }] }
```

Unconfirmed rows come first, newest first, then blocks from the highest, within a block by `moved`
descending. `moved` is `value_out - to_self` and is what `min_value` filters. An unconfirmed row
has no `to_self`, `n_in`, `n_out`, `height` or `block_hash`, and its `moved` is its `value_out`;
only the 200 pool transactions with the largest `value_out` are considered. Confirmed rows come from
the block profiles' `largest`, so at most 20 per block; the coinbase is never listed.

### Mining pools (`/api/pools`, `/api/pool/:slug`)

Abyss identifies the pool that mined a block from its coinbase transaction with the pool table of
[mempool/mining-pools](https://github.com/mempool/mining-pools) (MIT licence), compiled into the
binary: first by the coinbase outputs' payout addresses, then by the scriptSig tags. A block that no
rule matches counts as "Unknown" (slug `unknown`). Shares are computed in memory from the block
statistics index, the same blocks as `/api/blocks/stats`, so a window covers only the blocks Abyss
has statistics for: `blocks` is the denominator of every `share`. Slugs: ASCII letters and digits
lowercased, every other run of characters replaced by one `-`, no `-` at either end ("Foundry USA"
→ `foundry-usa`, "BTC.com" → `btc-com`). When the compiled pool table changes, Abyss re-identifies
the blocks of the statistics backfill window in the background.

What each figure counts:

- **Window**: the `n` heights ending at `to`, the newest block with statistics; `from = to - n + 1` (0 at the
  earliest).
- **Counted blocks** (`blocks`): the window's blocks that have statistics and a determined miner. A block
  stored before Abyss kept coinbase data, with no pool name, is left out until the backfill has read it
  again: it is not yet "Unknown". So `blocks < to - from + 1` means the figures are **partial**. Blocks
  older than the backfill window that lack coinbase data stay out until then.
- `share` = `blocks` of the pool / counted blocks x 100, 2 decimals. `empty_blocks`: coinbase only. `fees`:
  sum of the blocks' fees. `avg_fee_rate`: plain mean of the blocks' average fee rates (each block counts
  once), 2 decimals; a block still awaiting its recomputed average contributes the stored one.
  `last_height`: the pool's newest counted block.
- **Detail** (`/api/pool/:slug`): `windows`, `days` and `blocks` use the counted blocks of the 4 032-block
  window only, so a pool idle for that long lists none. A window's share is over its counted blocks
  (`/api/pools?blocks=<window>` says how many that is). `days`: every UTC day (header time) from the oldest
  counted block to the newest; `total` is the counted blocks of that day, so the first and last days are
  usually part days, and `total: 0` is a day with none counted. `match_rate`: from the block's stored audit.
  `avg_match_rate`: mean `match_rate` of the pool's audited blocks among the counted blocks of the
  1 008-block window, whatever `limit` is, 2 decimals; `audited_blocks` is how many blocks that is (the
  average is omitted when it is 0).

```jsonc
// GET /api/pools?blocks=1008
{ "from": 977394, "to": 978401, "blocks": 1008,
  "pools": [{ "name": "Foundry USA", "slug": "foundry-usa", "blocks": 301, "share": 29.86,
              "empty_blocks": 1, "fees": 1204511211, "avg_fee_rate": 2.41, "last_height": 978400 }] }
// GET /api/pool/foundry-usa?limit=1
{ "name": "Foundry USA", "slug": "foundry-usa", "link": "https://foundrydigital.com",
  "tags": ["Foundry USA Pool"], "addresses": ["12KKDt4Mj7N5UAkQMN7LtPZMayenXHa8KL"],
  "windows": [{ "window": 144, "blocks": 44, "share": 30.56 },
              { "window": 1008, "blocks": 301, "share": 29.86 },
              { "window": 4032, "blocks": 1190, "share": 29.51 }],
  "days": [{ "day": 20791, "blocks": 44, "total": 144 }],
  "blocks": [{ "height": 978400, "time": 1796169923, "tx_count": 4760, "fees": 2210000,
               "avg_fee_rate": 2.21, "match_rate": 98.4 }],
  "avg_match_rate": 98.4, "audited_blocks": 287 }
```

### Point-in-time balances (`/api/address/:addr/balance`, `/api/balances`)

Rust types: `BalancePoint`, `BalanceAt`, `BalancesQuery`, `BalancesAt`. The balance "after block H" counts
every confirmed transaction of the address up to and including H (mempool excluded).

- `height=H`: the block at height H.
- `time=T` (unix seconds): the last block before the first block whose header time is after T, so every
  block up to the answer has `time <= T`. Block times are not monotonic; this rule still picks a later block
  for a later T, which keeps period-end reports (e.g. `T` = 2026-09-30T23:59:59Z) consistent. A `T` in
  the future answers with the tip block: a client should compare the answer's `time` and warn.
- `scan` tells how complete the address history is (as in `AddressInfo`); with `complete: false` the numbers
  cover the scanned part only. Caching: `immutable` once the block is 6 deep and `scan.complete`, else
  `no-cache`.
- `POST /api/balances` resolves the block once (the tip, `height` or `time`) and reports every address after
  that same block; `total` is the sum and `complete` is true when every item's scan is complete.
- A `POST /api/balances` request waits at most about 6 s in all. Addresses not read by then are listed
  anyway, with what is known and `scan.complete: false` (so `complete: false` and a `total` that is a
  partial figure); their scans keep running while requests keep coming, so post again until `complete`.

```jsonc
// BalanceAt
{ "address": "bc1q…", "height": 917000, "hash": "…", "time": 1759276700, "balance": 125000000,
  "funded_sum": 300000000, "spent_sum": 175000000, "tx_count": 14,
  "scan": { "complete": true, "scanned_heights": 917001, "total_heights": 917001, "as_of_height": 978400 } }
```

### Wallet by extended public key (`POST /api/wallet`)

Rust types: `WalletQuery`, `Wallet`, `WalletAddress`, `WalletChain`, `WalletTransaction`,
`WalletBalancePoint`. Body (at most 1 KB):

```jsonc
{ "key": "xpub…|ypub…|zpub…",
  "script"?: "p2pkh"|"p2sh-p2wpkh"|"p2wpkh"|"p2tr",
  "gap"?: 20,                 // 1..100
  "height"?: 917000, "time"?: 1759276700 }   // at most one, as in `/api/balances`
```

```jsonc
{ "script": "p2wpkh", "script_from": "key"|"request"|"history",
  "other_scripts": ["p2pkh"]?,   // further types with history, only when found from the history
  "fingerprint": "d34db33f", "depth": 3, "gap": 20,   // of the given key itself
  "height", "hash", "time", "complete": true,
  "totals": { "balance", "funded_sum", "spent_sum", "tx_count", "used_addresses" },
  "chains": [ { "chain": "receive"|"change", "used": 12, "last_used": 17?, "scanned": 38,
                "next_unused": 18, "next_address": "bc1q…" } ],          // both, receive first
  "addresses": [ { "address", "chain", "index", "pending", "balance", "funded_sum", "spent_sum",
                   "tx_count", "scan", "first_height"?, "last_height"? } ], // used ones only
  "transactions": [ { "txid", "height", "time", "funded", "spent", "net" } ], // newest first, <= 200
  "transactions_total": 1234,
  "balance_history": [ { "height", "time", "balance" } ] }              // oldest first, <= 500
```

- **Keys.** Only public keys, only the unhardened children `m/<0|1>/<index>`. `ypub` and `zpub` say
  their script type (a contradicting `script` is `400`). For an `xpub` without `script`, the type of
  the four with the most used addresses among the first `gap` receive addresses is taken (none or a
  tie: `p2wpkh`, `p2tr`, `p2sh-p2wpkh`, `p2pkh` in this order). A private key (`xprv`, `yprv`,
  `zprv`, `tprv`, `uprv`, `vprv`, WIF, raw hex) or a phrase of 12 to 24 words is refused before any
  use with `400` "this looks like a private key or a recovery phrase: never enter it anywhere but in
  your wallet". Multisig (`Ypub`, `Zpub`) and testnet keys are `400` with what they are. No answer,
  log line, metric or stored row holds any part of the submitted value.
- **What stays.** Each used address's history is kept in Abyss' own store like that of any opened
  address, without a link to the key or to the other addresses.
- **Used.** The index has a funding row for the address, or a pool transaction pays it (`pending`:
  nothing confirmed yet, balance 0). A chain's search ends after `gap` unused addresses in a row, so
  `next_unused` never proposes an address somebody is already paying to.
- **As of `height`.** `addresses`, `totals` and the history are as of `height`: an address whose
  complete history has nothing at or below it is left out, and so is a `pending` one below the tip
  (an address still being read stays listed, `scan.complete` false). `chains`, `script_from` and
  `other_scripts` describe the present, because their purpose is to name an address nobody has
  used yet.
- **Figures.** All are as of `height`; later blocks do not leak in. The sum of the addresses'
  balances is `totals.balance` and the last point of `balance_history`; `net` over all transactions
  sums to it too. A transfer inside the wallet has `net` = -fee. No fee is listed. A history longer
  than 500 points is thinned evenly, keeping the first, last, highest and lowest.
- **Progress.** A request waits about 6 s for histories in all. If the index takes more than 18 s
  to say which addresses are used, the answer is `503 too_busy` with `Retry-After`. `complete: false`: some are not read
  yet; post the same body again, the reading goes on while requests keep coming. Each block the
  wallet touches is read once, however many addresses it concerns.
- **Limits.** At most 1,000 used addresses (`400 too_large`). Two wallet requests are worked on at
  once; more get `503 too_busy` with `Retry-After`. Every answer, errors too, has
  `Cache-Control: no-store`.
- **Downloads** (same body, streamed as under "Streamed exports"):
  `POST /api/wallet.csv`: `chain,index,address,height,block_hash,time,time_utc,balance_sats,funded_sats,spent_sats,tx_count,pending,scan_complete`;
  `POST /api/wallet/transactions.csv`, every transaction and not only 200:
  `txid,height,time,time_utc,funded_sats,spent_sats,net_sats`.

### Address flows (`/api/address/:addr/flows`)

Rust types: `AddressFlows`, `FlowCounterparty`, `FlowOthers`, `FlowAmounts`, `FlowLink`. The data behind
the address bubble map. All amounts are integer sats and cover exactly the `resolved` transactions.

**Which transactions.** The newest `txs` of the address: its mempool transactions (newest first seen
first), then confirmed ones, newest first.

**Attribution**, per transaction. `net` = the address's outputs minus its inputs.

- `net >= 0`: `received += net`. It is split over the *other* inputs in proportion to their value
  (`received_from`). The address's share of the fee is not counted here.
- `net < 0`: the address's share of the fee is `fee x own input value / total input value`, at most `|net|`
  (`fees`). The rest is `sent`, split over the *other* outputs in proportion to their value (`sent_to`).
  In a transaction funded by several owners this can name a co-funder whose change is among the outputs.
- Splits round by largest remainder, ties to the lower index, so no sat is lost or created.
- Newly mined coins are `coinbase` (part of `received`). Shares of inputs or outputs without an address,
  and everything a coinjoin moves, are `unattributed` (part of `received` / `sent`). Coinjoin means the
  rule of `/api/tx/:txid/analysis`: at least 3 equal outputs and at least as many inputs, so some batch
  payouts are treated as coinjoins too.
- A transaction with an unknown input value is not analysed at all (never partly).

So in every answer, incomplete ones included:

```
received = sum(counterparties.received_from) + others.received_from + coinbase + unattributed.received
sent     = sum(counterparties.sent_to)       + others.sent_to       + unattributed.sent
```

and for a complete answer that covers the whole history, `received - sent - fees` is the balance
(mempool included). `received` and `sent` are *net* per transaction: change coming back is in neither, so
they are smaller than `funded_sum` / `spent_sum` of `/api/address/:addr`.

**Counterparties** are ordered by `received_from + sent_to` descending, then address; those beyond `top`
are summed in `others`. Addresses that only shared a transaction and moved no sats are not listed. `txs`
counts the analysed transactions that moved sats between the two. `change` is true when more than half
of `sent_to` went to outputs the change heuristic picked. `group` is a dense id in listing order:
addresses that were inputs of one non-coinjoin transaction share it, directly or through other addresses
(listed or not). `links` has every pair of listed counterparties that were inputs of one such transaction,
with the number of those transactions. `links` holds at most 400 of them, the most shared transactions
first, then listing order; `links_total` is how many there are. `group` is not affected by the limit.
`labels` are those of the counterparty, as in `AddressInfo.labels`; a reloaded label file shows at once. `first_time` / `last_time` are block times, or the
first-seen time of mempool transactions; they are omitted when none is known.

**Progressive.** A request answers within about 1.5 s with what is analysed so far: `resolved` of `txs`,
`complete: false`. Poll the same URL to watch it grow. The work runs in the background lane and stops
about 30 s after the last request. A transaction costs at most one `getrawtransaction` call (no block is
downloaded for it), at most 3 are in flight over all addresses, and calls share the pace of address scans. `complete` is true when `resolved == txs` **and** `scan.complete`
(while the history scan runs, `txs` can still rise). A transaction that could not be fetched is left out
of the sums and retried by a later request.

**Caching.** Incomplete: `no-cache`. Complete: the lifetime of `/api/address` (a few seconds), so a new
unconfirmed payment shows on both.

```jsonc
// AddressFlows
{ "address": "bc1q…", "txs": 100, "resolved": 100, "complete": true, "scan": ScanState,
  "received": 150000000, "sent": 90000000, "fees": 45000, "first_time": 1700000000, "last_time": 1700600000,
  "counterparties": [
    { "address": "bc1q…", "script_type": "p2wpkh", "received_from": 40000000, "sent_to": 0, "txs": 3,
      "first_time": 1700100000, "last_time": 1700500000, "group": 0, "change": false, "labels": [] } ],
  "others": { "count": 12, "received_from": 500000, "sent_to": 700000 },
  "coinbase": 0, "unattributed": { "received": 0, "sent": 1000000 },
  "links": [ { "a": "bc1q…", "b": "bc1q…", "txs": 2 } ], "links_total": 1 }
```

### Labels (`/api/labels*`, `AddressInfo.labels`)

Rust types: `Label`, `LabelCategory`, `LabelLookup`, `LabeledAddress`, `LabelPage`, `LabelSource`, `sort_labels`.
Labels name the entity behind an address. They come from label sets, all loaded into memory at start:

- **Built-in** `mining-pools`: every payout address of the pool table (see "Mining pools"), category
  `mining_pool`, name = pool name.
- **Label files**: every `*.csv` directly in the directory named by `labels_dir` in `abyss.toml` (no labels
  directory = built-in sets only). A set's name is its file name without `.csv`. The server checks the
  directory every 30 s (file names, sizes, modification times) and reloads it when something changed, so a
  new or edited file is live within a minute; a set that fails to load keeps its previous labels. A labels
  directory that does not exist means the built-in sets only; a directory that exists but cannot be read
  keeps everything already loaded and gives the reason in every source's `errors`. An index holds at most
  2 000 000 labelled scripts and as many distinct labels; a source says in `errors` how many entries it dropped.

Label file format: UTF-8 CSV with a header row naming the columns `address`, `name` and `category` (any order,
ASCII case-insensitive; other columns are ignored). Fields may be double-quoted (`""` inside quotes is a
quote). Blank lines and lines starting with `#` are ignored; a `# title: <text>` line before the header sets
the set's `title`. A line is skipped (and counted in `skipped`, with the reason in `errors`) when the address is
not a valid mainnet address, the name is empty or longer than 80 characters, or the category is unknown.
Categories, most severe first: `sanctioned`, `scam`, `darknet`, `mixer`, `gambling`, `exchange`, `mining_pool`,
`service`, `personal`, `other` (files may also write `Mining Pool` or `mining-pool`).

```csv
# title: Exchange deposit addresses (own research, 2026-12)
address,name,category,note
bc1qm34lsc65zpw79lxes69zkqmk6ee3ewf0j77s3h,Binance,exchange,hot wallet
```

Lookups go by output script, so equivalent spellings of an address (case of bech32) share labels. An address
can carry labels from several sets; they are listed in `sort_labels` order (category, then source, then name),
exact duplicates once. `scripts/import-ofac.py sdn.xml > <labels_dir>/ofac-sdn.csv` turns OFAC's SDN list
(`sdn.xml` from the US Treasury) into a label file: every `Digital Currency Address - XBT` with the entry's
name, category `sanctioned`, and the list's publish date in its title.

```jsonc
// Label
{ "name": "Garantex", "category": "sanctioned", "source": "ofac-sdn" }
// LabelPage
{ "total": 1, "page": 0, "per_page": 50,
  "items": [{ "address": "bc1q…", "labels": [{ "name": "Garantex", "category": "sanctioned", "source": "ofac-sdn" }] }] }
// LabelSource
{ "name": "ofac-sdn", "title": "OFAC SDN list, published 2026-11-26", "file": "ofac-sdn.csv",
  "addresses": 541, "categories": { "sanctioned": 541 }, "loaded_at": 1796200000, "skipped": 0 }
```

### Watched addresses

A spend does not carry the script it spends, so for each `watch_addr` Abyss loads the address'
unspent outputs when the stream opens (again after a block that pays it) and matches the inputs of
pool transactions and blocks against them; no node call is made per transaction, and a client
watching no address loads nothing. Reports start when the address has loaded, which for an address
never looked at takes as long as its first view. A transaction that was in the pool before the stream opened is not
announced, but its removal or mining is. An address with more than 100 000
unspent outputs (counting those seen while anybody watches it) is not tracked: its payments in the
pool and in blocks that fund it are reported, its spends are not. A transaction that leaves the pool because it was
mined before Abyss has the block can show as `removed`, followed by the block's event.

### Unconfirmed packages (`mempool` of `/api/tx/:txid`)

```jsonc
"mempool": { "effective_fee_rate": 12.34,   // rate of the package that pulls it into its projected block
  "block": 0,                                // 0-based projected block
  "vsize_ahead": 123456,                     // vsize picked before it in that order
  "ancestors":   {"count": 1, "vsize": 200, "fees": 300},   // in the mempool, itself excluded
  "descendants": {"count": 0, "vsize": 0, "fees": 0},
  "package": [ {"txid", "relation": "ancestor"|"descendant", "fee", "vsize", "fee_rate"} ],
  "package_total": 1 }
```

`effective_fee_rate` equals `fee_rate` for a transaction that stands alone. `package` lists
ancestors first, each group parents before children, at most 50 rows; `package_total` counts
them all. A walk stops at 500 ancestors and 500 descendants. The place comes from the latest
mempool snapshot (rebuilt every 2 s). For a transaction that arrived after it, `block` and
`vsize_ahead` are omitted and `effective_fee_rate` is the rate of the transaction with its
ancestors, never above its own.

### Replacements

```jsonc
// GET /api/tx/:txid/replacements
{ "replaced_by": "…",        // what replaced the txid asked about; omitted if nothing did
  "current": "…",            // newest version; the txid asked about when nothing is known
  "versions": [ {"txid", "fee"?, "vsize", "fee_rate"?, "value_out", "first_seen",
                 "replaced_at"?, "replaced_by"?, "evicted_with"?, "signalled",
                 "state": "pool"|"replaced"|"mined"|"gone"} ] }   // newest first, the asked one included
```

A replacement is a mempool transaction leaving because another spends the same outputs, in the
mempool (RBF) or in a block (the transaction conflicted out counts as replaced by the mined one).
`signalled` says whether that version signalled BIP125. `state` is worked out on each request, so
a reorg that unmines a version moves it back to `pool`, `replaced` or `gone`. A transaction that
spends outputs of a replaced one leaves with it: it has `replaced_by` = the same new transaction
and `evicted_with` = its parent, and it is not a version of the payment, so it appears in
`versions` only when asked by its own txid. When one transaction replaces several payments, its
own `versions` lists all of them; asked about one of the old ones, only that payment is listed. A
version that comes back (a block mines the original after all) is current again. At most 100
versions are listed. `fee` and `fee_rate` are omitted only for a replacement first seen in a block
whose inputs the node could not resolve; its `first_seen` is when that block arrived.

`/api/mempool/replacements` lists every replacement, those of evicted descendants included
(`old.evicted_with`).

**What is complete.** Only what this server's node relayed can be known: a replacement that
happened elsewhere and never reached its mempool is not here, nor is one made while Abyss was not
running. `since` is the time from which the record has run without a gap longer than 10 minutes (a
restart of a minute is no gap, though what was replaced during it is not recorded). Records are
kept 7 days, at most 50 000, on disk, outside the store's byte budget; `since` never reaches
further back than what is kept.

### Fee floor

The floor comes from the node's `getmempoolinfo` (`minrelaytxfee`, `mempoolminfee`, BTC/kvB; 1e-05 is
1 sat/vB), the larger of the two. It is read in the background at start and every 30 s, never on a
request. Until the first answer, and while the call fails, the last known value stands, else 0.1
(Bitcoin Core's default since v30).

### Mempool history (`/api/mempool/history`)

`GET /api/mempool/history?range=<2h|24h|7d|30d, default 24h>` -> `MempoolHistory`; 400 for any other range.

```jsonc
{ "range": "24h", "step": 60,        // seconds per point: 2h 10, 24h 60, 7d 600, 30d 3600
  "from": 1797850800, "to": 1797937140,   // starts of the first interval covered and the newest completed one
  "bands": [0.1,0.2,0.5,1,2,3,5,8,12,20,35,60,100,200],   // lower fee-rate bound of each band, sat/vB, ascending
  "points": [ [time, count, vsize, total_fee, min_fee_rate, fastest, half_hour, hour,
               [vsize per band, bands+1 values]], ... ] }   // ascending in time
```

What each figure counts:

* The source is the engine's own mempool model, sampled every 10 s on the wall clock. Nothing is asked
  upstream and nothing is sampled on a request.
* `time` is the start of an interval, aligned to `step`. Only completed intervals are reported.
* `count` (transactions), `vsize` (vbytes), `total_fee` (sats) and each band are the **mean** over the
  interval's samples, each rounded to a whole number. `vsize` is the sum of the rounded bands, so the bands
  always add up to it. `min_fee_rate`, `fastest`, `half_hour` and `hour` are those of the interval's **last**
  sample.
* A transaction is counted in the band of its own fee rate (fee / vsize, without ancestors or descendants).
  The first column holds what is below the first bound, then one column from each bound on (15 columns).
  Minutes persisted by an earlier version with the 11 bounds from 1 sat/vB up are skipped at start (one log
  line), never converted.
* No invented points: an interval without a sample is absent. Nothing is recorded while the mempool is still
  bootstrapping, or when it has not been checked against the node for two reconcile intervals. An interval
  that was only partly sampled (start-up, shutdown) is the mean of the samples it has. **Clients must not
  join points further apart than 3 steps.**
* Completed minutes are persisted for 30 days (outside the block/transaction cache budget) and reloaded at
  start, so `24h`, `7d` and `30d` survive a restart; the minute running at shutdown is lost. `2h` (10 s
  points) is kept in memory only and starts empty.
* `Cache-Control: no-cache` with an ETag of the body, which changes once per step.

CSV twin: `GET /api/mempool/history.csv?range=` with the columns
`time,count,vsize,total_fee,min_fee_rate,fastest,half_hour,hour,vsize_0,vsize_0.1,vsize_0.2,vsize_0.5,vsize_1,...,vsize_200`
(one per band, named by its lower bound), CRLF line ends, as a download.

### Exposure (`/api/address/:addr/exposure`)

Where an address's money came from and where it went, attributed to labels (see "Labels") with the
haircut rule: amounts are split in proportion to value at every transaction, so every sat of the
analysed amount ends in exactly one part (`entities`/`categories` or `other`).

* Starting points: the address's newest `txs` confirmed transactions. **Incoming** takes those
  that pay the address, each contributing the sats it paid the address; **outgoing** takes those
  that spend from it, each contributing the sats it spent from the address. A starting transaction
  is hop 1; `depth` is the most transactions walked on one path (default 3, at most 4).
* Incoming walk: a transaction's attributed sats are split over its inputs in proportion to their
  values. Per input, in this order: the address itself → `other.self`; a coinbase input →
  `other.coinbase`; an address with a label → that label (`direct` at hop 1, else `indirect`) and
  the walk ends there; otherwise the walk goes on into the transaction that created the input, or,
  at hop `depth`, the share goes to `other.frontier`.
* Outgoing walk: a transaction's attributed sats are split over its outputs in proportion to their
  values and the fee's share goes to `other.fees` (shares of the transaction's input value). Per
  output: the address itself → `other.self`; a labelled address → that label, the walk ends;
  an output that can never be spent (`OP_RETURN`) → `other.burned`; unspent → `other.unspent`; spent → the walk goes on into the spending transaction (or
  `other.frontier` at hop `depth`). Outputs without an address are treated like unlabelled ones.
* A coinjoin or an exchange-like transaction (the trace's rules, see "Trace semantics") is not
  split or followed: its attributed sats go to `other.coinjoin` or `other.exchange_like`, also when
  it is a starting transaction. A transaction with an input of unknown value, and a lookup that
  fails, send their sats to `other.errors`.
* An address with several labels credits the first in `sort_labels` order (most severe category
  first); the analysed address's own labels play no part (its inputs and outputs are `self`).
  `entities` keep, per label, the address that took the most and one example `path` at the fewest
  `hops`. A transaction reached on several paths adds up what arrives on each.
* Limits: at most 3 000 distinct transactions fetched and 30 s per analysis; what was still to be
  followed then goes to `other.frontier` and `complete` is `false`. Amounts are rounded to whole
  sats at the end, so `total` and the sum of the parts (`ExposureSide::accounted`) differ by at most
  one sat per part.
* The first request starts the analysis and answers `202 pending` (with `Retry-After`) until it is
  done; at most 2 analyses run at once, the others wait their turn (still `202`). The answer is kept
  until the next block or label reload, with two exceptions. A partial answer (`complete: false`)
  is kept for 60 s only: the next request starts a new analysis, which finds the caches warm and
  reads further. An answer finished less than 30 s ago is served although a block has arrived since
  (its `height` says which block it is for), so that a block arriving during an analysis does not
  make the reader wait twice; after a reorg nothing computed before it is served. A failed analysis
  answers its error for 30 s.
* An analysis nobody has asked about for 10 s is cancelled. It waits up to 30 s for the address
  history to be read completely; if that is not enough it starts from what is known, with
  `complete: false` (the starting transactions may not be the newest) and `all_txs: false`. At most
  16 analyses may be running or waiting (`503` beyond).

```jsonc
// GET /api/address/bc1q…/exposure?dir=incoming
{ "address": "bc1q…", "height": 978780, "depth": 3, "txs": 25, "nodes": 412, "complete": true, "elapsed_ms": 5230,
  "incoming": { "total": 150000000, "txs": 12, "all_txs": true,
    "entities": [{ "label": { "name": "Garantex", "category": "sanctioned", "source": "ofac-sdn" },
                   "address": "bc1q…", "direct": 0, "indirect": 1200000, "hops": 2,
                   "path": ["9c1f…", "41aa…"] }],
    "categories": [{ "category": "sanctioned", "direct": 0, "indirect": 1200000 },
                   { "category": "exchange", "direct": 90000000, "indirect": 0 }],
    "other": { "self": 30000000, "coinbase": 0, "coinjoin": 0, "exchange_like": 0, "unspent": 0,
               "fees": 0, "frontier": 28800000, "errors": 0, "burned": 0 } } }
```

### CSV exports

RFC 4180 (`text/csv; charset=utf-8`, CRLF line ends, a header row, no quoting needed since no
field contains a comma), `Content-Disposition: attachment; filename="<name>"`. Amounts are integer
sats, times unix seconds, an unknown value is an empty field.

| Path | File name | Columns |
|------|-----------|---------|
| `/api/address/:addr/txs.csv` | `<addr>-txs.csv` | `txid,height,time,delta_sats` newest first, mempool rows first (empty `height`/`time`) |
| `/api/address/:addr/utxos.csv` | `<addr>-utxos.csv` | `txid,vout,value_sats,height` |
| `/api/mempool/replacements.csv` | `replacements.csv` | `at,old_txid,old_fee,old_vsize,old_fee_rate,old_value_out,evicted_with,new_txid,new_fee,new_vsize,new_fee_rate,new_value_out,new_state` newest first |
| `/api/block/:id/txs.csv` | `block-<height>-txs.csv` | `index,txid,fee_sats,vsize,fee_rate,value_out_sats,n_in,n_out,coinbase` (`fee_rate` with 2 decimals, below 1 sat/vB with 3 significant digits; fee fields empty until the block is resolved) |

The address exports contain what the address view knows when the request arrives; the response
header `X-Abyss-Scan-Complete: true|false` says whether that is the full history (also `false` when
`txs.csv` stops at its 100 000 rows).

### Streamed exports

Same CSV conventions, except that free text (label and pool names, label sources) is quoted as
RFC 4180 requires, and a cell starting with `=`, `+`, `-`, `@`, tab or CR gets a leading apostrophe
so that a spreadsheet does not run it. Every `time` column is followed by the same instant in
ISO 8601 UTC (`time_utc`). Numbers are spelled as in the JSON answers.

| Path | File name | Columns |
|------|-----------|---------|
| `/api/blocks/stats.csv?from&to` | `blocks-stats-<from>-<to>-h<tip>.csv` | `height,time,time_utc,tx_count,size,weight,fees_sats,subsidy_sats,fee_rate_avg,fee_rate_p10,fee_rate_p50,fee_rate_p90,exact,pool` |
| `/api/blocks/profile.csv?from&to` | `blocks-profile-<from>-<to>-h<tip>.csv` | `height,time,time_utc,tx_count,coin_days_destroyed,op_return_bytes,segwit_txs,rbf_txs`, then `outputs_count_<type>,outputs_value_<type>,inputs_count_<type>,inputs_value_<type>` for each of `p2pk p2pkh p2sh p2wpkh p2wsh p2tr p2a op_return multisig unknown`, then `age_count_<band>,age_value_<band>` for each of `lt1d 1d_7d 7d_30d 30d_182d 182d_1y 1y_2y 2y_5y ge5y` |
| `/api/transfers.csv?min_value&scope&limit` | `transfers-<min_value>-h<tip>.csv` | `txid,value_out_sats,to_self_sats,moved_sats,fee_sats,fee_rate,vsize,n_in,n_out,time,time_utc,height,block_hash` (unknown values empty) |
| `/api/network/epochs.csv` | `network-epochs-h<tip>.csv` | `epoch,start_height,end_height,start_time,start_time_utc,end_time,end_time_utc,difficulty,avg_block_time,hashrate,change` |
| `/api/network/days.csv` | `network-days-h<tip>.csv` | `day,time,time_utc,blocks,first_height,difficulty,hashrate` |
| `/api/pools.csv?blocks` | `pools-<from>-<to>-h<tip>.csv` | `name,slug,blocks,share,empty_blocks,fees_sats,avg_fee_rate,last_height,window_from,window_to,window_blocks` |
| `/api/labels.csv?q&category&source` | `labels-<category or all>[-filtered]-h<tip>.csv` | `address,name,category,source`, one line per label, in search order |
| `POST /api/balances.csv` (body as `/api/balances`) | `balances-h<height>.csv` | `address,height,block_hash,time,time_utc,balance_sats,funded_sats,spent_sats,tx_count,scan_complete` |
| `/api/address/:addr/flows.csv?txs&top` | `<addr>-flows-newest<txs>-top<top>-h<height>.csv` | `kind,address,script_type,received_from_sats,sent_to_sats,fee_sats,count,first_time,first_time_utc,last_time,last_time_utc,group,change,labels` |
| `/api/address/:addr/txs.ndjson` | `<addr>-txs-h<tip>.ndjson` | one `AddressTx` per line, the whole history, newest first |
| `/api/address/:addr/utxos.ndjson` | `<addr>-utxos-h<tip>.ndjson` | one `Utxo` per line |
| `/api/block/:id/txs.ndjson` | `block-<height>-txs.ndjson` | one `TxSummary` per line, in block order |

* `flows.csv` rows have `kind` `counterparty`, `others`, `coinbase`, `unattributed` or `fees`; the
  sums of the three amount columns are `received`, `sent` and `fees` of the JSON answer.
* Completeness: `X-Abyss-Complete: true|false` (`X-Abyss-Scan-Complete` for the two address
  `.ndjson`); a partial file also has `-partial` before its extension.
* The body is chunked (`400` over HTTP/1.0), `Cache-Control: no-cache`, no `ETag`. An export that
  fails half way (upstream error, reorg under a history being paged) aborts the connection: the
  body never ends cleanly. A reader that takes nothing for 60 s loses the download.
* At most 8 streamed exports and raw blocks are being read at once (`503 too_busy` beyond).

### Verification data

`GET /api/tx/:txid/proof` -> `{"height","block_hash","merkle_root","pos","merkle":[...]}`: `pos` is
the transaction's index in the block and `merkle` the sibling hashes from the leaf level up, in
display byte order (as in Electrum's `get_merkle`). Hashing the txid with them (bit `i` of `pos`
set: the sibling is on the left) gives `merkle_root`, which the server checks against the block's
header before answering. `404` for an unknown or unconfirmed transaction. `raw` has
`Content-Length`, an `ETag` of the block hash and
`Content-Disposition: attachment; filename="block-<height>.bin"`.

### Binary transaction lists (`ABTX` v1)

`application/octet-stream`, little-endian, `16 + 40 n` bytes for `n` transactions. The
sections are 4-byte aligned, so clients can view them as typed arrays without copying.

| Offset | Size | Field |
|--------|------|-------|
| 0 | 4 | magic, ASCII `ABTX` |
| 4 | 4 | u32 version = 1 |
| 8 | 4 | u32 `n` |
| 12 | 4 | u32 flags: bit 0 = fee rates are ancestor-package (effective) rates; bit 1 = output values follow; bit 2 = in-block spends follow; bit 3 = txids omitted: the header, `n` vsizes and `n` rates, nothing else (`16 + 8 n` bytes, never with bit 1 or 2); other bits 0 |
| 16 | 4 n | u32 vsize per transaction |
| 16 + 4 n | 4 n | f32 fee rate per transaction, sat/vB |
| 16 + 8 n | 32 n | txid per transaction, 32 bytes in display byte order (hex-encode them as they are) |

Both `txs.bin` routes take `?with=values,links` (either or both; any other name is `400`). Without it
the payload is exactly the one above. Projected blocks (not block lists) also take `?only=rates`,
which sets bit 3; together with `with=`, with another value, or on a block list it is `400`. The sections asked for follow the txids in this order, everything
4-byte aligned:

| Flag | Size | Field |
|------|------|-------|
| bit 1 (`values`) | 4 n + 4 n | u32 low halves of every transaction's total output value in sats, then u32 high halves (`value = high * 2^32 + low`) |
| bit 2 (`links`) | 4 + 8 m | u32 `m`, then `m` pairs `(u32 parent, u32 child)`: positions in this list where the child spends an output of the parent. Ascending, each pair once |

For a mined block `links` reads the raw block (from Core if it is not cached).

Graph types for `/api/trace` (Rust: `GraphNode`, `GraphEdge`, `GraphFragment`,
`TraceProgress` in `crates/abyss-core/src/api.rs`):

```jsonc
// GraphNode: ids are dense u32s, unique within one trace session
{ "id": 0, "kind": "tx"|"address"|"entity"|"utxo", "label": "…",
  "txid": "…", "address": "…", "value": 100000, "height": 977370,
  "flags": ["source","coinbase","coinjoin","exchange_like","change","peel","frontier"],
  "cluster": 3, "taint": 0.42 }
// GraphEdge: points forward in time (funding tx -> spending tx or utxo); one per outpoint
{ "source": 0, "target": 1, "value": 100000, "kind": "input"|"output", "vout": 1,
  "address": "bc1q…", "change": true }
// progress
{ "nodes": 120, "edges": 180, "frontier": 35, "errors": 0 }  // "truncated": true once cut by max_nodes
```

Trace semantics (v1):

* Nodes are transactions (`tx`) and unspent outputs (`utxo`, forward leaves). Addresses
  ride on edges and utxo nodes; `address`/`entity` kinds are reserved.
* The root expands in the requested direction(s). A node reached forward only expands
  forward, one reached backward only backward (so `both` stays a bounded neighbourhood).
  Breadth-first by depth (root = depth 0); nodes at `depth` are `frontier`.
* Not expanded past (flagged, still drawn): coinjoins (≥ 3 equal outputs and at least as
  many inputs), `exchange_like` txs (> 100 inputs or outputs), and anything once
  `max_nodes` is reached. Flows below `min_value` are neither followed nor drawn.
* `cluster`: union-find over input addresses (common-input ownership, skipped for
  coinjoins) plus detected change addresses. Change detection, in order: output to one of
  the inputs' addresses; the only output whose script type matches all inputs; the only
  non-round output (round = multiple of 100 000 sats).
* `taint` (haircut): forward, the root's outputs are 1.0 and a tx's taint is the tainted
  share of its input value; backward, the share of the root's value that came from the
  node. Computed when the traversal ends and sent as a final `graph` fragment that
  re-sends the affected nodes (clients merge by id).
* Errors: an unknown/invalid root fails before the stream starts (normal JSON error,
  404/400). Upstream errors during the walk leave that node `frontier` and count in
  `progress.errors`. The stream always ends with `done`.
* `progress.truncated` is `true` (omitted otherwise) once `max_nodes` made the server leave something
  out: an output, a transaction or an expansion. It stays true and is in the last `progress` event.
  A cut by depth, by time or by `min_value` does not set it.

## Frontend routes (served as `index.html`)

| Route | Page |
|---|---|
| `/` | Home |
| `/block/:hash_or_height` | Block; tabs `?tab=visualize`, `?tab=data` |
| `/tx/:txid` | Transaction |
| `/address/:addr` | Address; tabs `?tab=visualize`, `?tab=exposure`, `?tab=data` |
| `/mempool` | Mempool; tabs `?tab=visualize`, `?tab=data` |
| `/network` | Network |
| `/pools`, `/pool/:slug` | Mining pools and one pool |
| `/labels` | Labelled addresses and their sources |
| `/balances` | Balances of a list of addresses at a block or date |
| `/trace/:txid` | Trace graph |
| `/search?q=` | Search results |
| `/docs` | Methodology and API reference; `?tab=api`, and `#<heading id>` links |

Static assets live under `/assets/` with content-hashed names
(`Cache-Control: immutable`).
