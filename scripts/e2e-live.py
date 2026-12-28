#!/usr/bin/env python3
"""End-to-end check of a running Abyss against docs/API.md and Bitcoin Core.

    python3 scripts/e2e-live.py [--base URL] [--no-core] [--demo]

Exit 0 = every check passed. stdlib only. The Core comparison reads
ABYSS_RPC_URL / ABYSS_RPC_USER / ABYSS_RPC_PASS (or BITCOIN_RPC_HOST,
BITCOIN_RPC_PORT, BITCOIN_RPC_USER, BITCOIN_RPC_PASSWORD) from the
environment; credentials are never printed. At most 4 Core calls run at once.
--demo targets `abyss --demo` (synthetic chain): fixtures change, Core
comparisons and the live-only checks are skipped.
"""
import argparse
import base64
import gzip
import hashlib
import http.client
import json
import os
import re
import socket
import statistics
import sys
import threading
import time
import urllib.parse
from decimal import Decimal

DEFAULT_BASE = "http://127.0.0.1:8477"
BLOCK_HEIGHT = 977374
PIZZA_TXID = "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d"
PIZZA_HEIGHT = 57043
GENESIS_ADDRESS = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"
CORE_MAX_CONCURRENT = 4
WARM_REPEATS = 3
HTTP_TIMEOUT = 60
# Right after a restart the mempool bootstrap (15-30 s for ~32 000 txs) runs before
# live relay events flow, so 10 s was too short for a run started just after a deploy.
EVENTS_WAIT_SECS = 30
STREAM_WAIT_SECS = 60
PARTIAL_STREAM_SECS = 15
TRACE_WAIT_SECS = 90
SATS_PER_BTC = Decimal(100_000_000)
HEX64 = re.compile(r"^[0-9a-f]{64}$")
IMMUTABLE = "public, max-age=31536000, immutable"
ENV_FILE = ""


class Skip(Exception):
    """Raised by a check that does not apply to this run."""


class Resp:
    def __init__(self, status, headers, body, elapsed):
        self.status, self.headers, self.body, self.elapsed = status, headers, body, elapsed

    def json(self):
        return json.loads(self.body, parse_float=Decimal)


class Http:
    def __init__(self, base):
        parts = urllib.parse.urlsplit(base)
        self.host, self.port = parts.hostname, parts.port or 80

    def get(self, path, headers=None):
        conn = http.client.HTTPConnection(self.host, self.port, timeout=HTTP_TIMEOUT)
        started = time.perf_counter()
        try:
            conn.request("GET", path, headers=dict(headers or {"Accept-Encoding": "identity"}))
            resp = conn.getresponse()
            body = resp.read()
            elapsed = time.perf_counter() - started
            return Resp(resp.status, {k.lower(): v for k, v in resp.getheaders()}, body, elapsed)
        finally:
            conn.close()

    def sse(self, path, stop, max_secs):
        """Read SSE events until stop(events) is true, the stream ends, or max_secs pass."""
        conn = http.client.HTTPConnection(self.host, self.port, timeout=5)
        started = time.perf_counter()
        conn.request("GET", path, headers={"Accept": "text/event-stream"})
        resp = conn.getresponse()
        if resp.status != 200:
            body = resp.read()
            conn.close()
            raise AssertionError(f"{path}: HTTP {resp.status} {body[:200]!r}")
        events, first, ended = [], None, False
        name, data = None, []
        deadline = started + max_secs
        while time.perf_counter() < deadline and not stop(events):
            conn.sock.settimeout(max(0.1, deadline - time.perf_counter()))
            try:
                line = resp.fp.readline()
            except (socket.timeout, TimeoutError, OSError):
                break
            if not line:
                ended = True
                break
            line = line.decode("utf-8", "replace").rstrip("\r\n")
            if line.startswith("event:"):
                name = line[6:].strip()
            elif line.startswith("data:"):
                data.append(line[5:].strip())
            elif line == "" and name:
                if first is None:
                    first = time.perf_counter() - started
                events.append((name, json.loads("\n".join(data) or "null", parse_float=Decimal)))
                name, data = None, []
        conn.close()
        return events, first, ended


class Core:
    """Minimal Bitcoin Core JSON-RPC client; at most CORE_MAX_CONCURRENT calls at once."""

    def __init__(self, url, user, password):
        parts = urllib.parse.urlsplit(url)
        self.host, self.port = parts.hostname, parts.port or 8332
        token = base64.b64encode(f"{user}:{password}".encode()).decode()
        self.auth = f"Basic {token}"
        self.gate = threading.BoundedSemaphore(CORE_MAX_CONCURRENT)

    def call(self, method, *params):
        payload = json.dumps({"jsonrpc": "1.0", "id": "e2e", "method": method, "params": list(params)})
        with self.gate:
            conn = http.client.HTTPConnection(self.host, self.port, timeout=HTTP_TIMEOUT)
            try:
                conn.request("POST", "/", payload, {"Authorization": self.auth})
                resp = conn.getresponse()
                body = json.loads(resp.read(), parse_float=Decimal)
            finally:
                conn.close()
        if body.get("error"):
            raise AssertionError(f"core {method}: {body['error']}")
        return body["result"]


def core_from_env():
    env = dict(os.environ)
    if not (env.get("ABYSS_RPC_PASS") or env.get("BITCOIN_RPC_PASSWORD")):
        env.update(read_env_file(ENV_FILE))
    url = env.get("ABYSS_RPC_URL")
    user = env.get("ABYSS_RPC_USER") or env.get("BITCOIN_RPC_USER")
    password = env.get("ABYSS_RPC_PASS") or env.get("BITCOIN_RPC_PASSWORD")
    if not url and env.get("BITCOIN_RPC_HOST"):
        url = f"http://{env['BITCOIN_RPC_HOST']}:{env.get('BITCOIN_RPC_PORT', '8332')}"
    if not (url and user and password):
        return None
    return Core(url, user, password)


def read_env_file(path):
    out = {}
    try:
        with open(path, encoding="utf-8") as handle:
            for line in handle:
                key, sep, value = line.strip().partition("=")
                if sep and key.startswith(("BITCOIN_RPC_", "ABYSS_RPC_")):
                    out[key] = value.strip().strip("'\"")
    except OSError:
        pass
    return out


def sats(btc):
    return int((Decimal(btc) * SATS_PER_BTC).to_integral_value())


def need(cond, message):
    if not cond:
        raise AssertionError(message)


def shape(obj, spec, where):
    """spec maps key -> type or tuple of types; a key starting with '?' is optional."""
    need(isinstance(obj, dict), f"{where}: expected an object, got {type(obj).__name__}")
    for key, types in spec.items():
        optional = key.startswith("?")
        name = key.lstrip("?")
        if name not in obj:
            need(optional, f"{where}: missing '{name}'")
            continue
        need(obj[name] is not None, f"{where}.{name} is null (optional fields are omitted)")
        value = obj[name]
        wanted = types if isinstance(types, tuple) else (types,)
        ok = isinstance(value, wanted) and not (isinstance(value, bool) and bool not in wanted)
        need(ok, f"{where}.{name}: expected {wanted}, got {type(value).__name__}")


NUM = (int, Decimal)
TIP = {"height": int, "hash": str, "time": int, "median_time": int, "difficulty": NUM}
STATS = {"fees": int, "subsidy": int, "fee_rate_avg": NUM, "fee_rate_percentiles": list,
         "fee_rate_min": NUM, "fee_rate_max": NUM, "total_out": int, "inputs": int, "outputs": int}
BLOCK = {"height": int, "hash": str, "?prev_hash": str, "?next_hash": str, "time": int,
         "median_time": int, "version": int, "bits": str, "nonce": int, "difficulty": NUM,
         "merkle_root": str, "tx_count": int, "size": int, "weight": int, "?stats": dict,
         "?pool": str}
TXSUM = {"txid": str, "?fee": int, "vsize": int, "?fee_rate": NUM, "value_out": int,
         "n_in": int, "n_out": int, "coinbase": bool}
TXD = {"txid": str, "wtxid": str, "version": int, "locktime": int, "size": int, "vsize": int,
       "weight": int, "?fee": int, "?fee_rate": NUM, "value_in": int, "value_out": int,
       "coinbase": bool, "rbf": bool, "status": dict, "inputs": list, "outputs": list}
TXIN = {"?txid": str, "?vout": int, "?value": int, "?address": str, "?script_type": str,
        "sequence": int, "is_coinbase": bool, "?coinbase_hex": str, "?witness_items": int}
TXOUT = {"n": int, "value": int, "?address": str, "script_type": str, "?script_hex": str,
         "spent": str, "?spent_height": int, "?spent_by": dict}
ASTATS = {k: int for k in ("tx_count", "funded_count", "funded_sum", "spent_count", "spent_sum")}
ASTATS["balance"] = int
SCAN = {"complete": bool, "scanned_heights": int, "total_heights": int, "as_of_height": int}
ADDR = {"address": str, "script_type": str, "scripthash": str, "confirmed": dict, "mempool": dict,
        "?first_seen_height": int, "?last_seen_height": int, "scan": dict}
MEMPOOL = {"count": int, "vsize": int, "total_fee": int, "min_fee_rate": NUM, "fee_histogram": list,
           "projected_blocks": list, "updated_at": int}
RECENT = {"txid": str, "fee": int, "vsize": int, "fee_rate": NUM, "value_out": int, "time": int}
FEES = {k: NUM for k in ("fastest", "half_hour", "hour", "economy", "minimum")}
COMPONENT = {"ok": bool, "?height": int, "?latency_ms": NUM, "?detail": str}
HEALTH = {"electrs_db": dict, "p2p": dict, "rpc": dict, "store_bytes": int, "store_entries": int,
          "uptime_s": int, "version": str}
NODE = {"id": int, "kind": str, "?label": str, "?txid": str, "?address": str, "?value": int,
        "?height": int, "?flags": list, "?cluster": int, "?taint": NUM}
EDGE = {"source": int, "target": int, "value": int, "kind": str, "?vout": int, "?address": str,
        "?change": bool}
PROGRESS = {"nodes": int, "edges": int, "frontier": int, "errors": int}


class Suite:
    def __init__(self, http_client, core, demo):
        self.http, self.core, self.demo = http_client, core, demo
        self.results = []  # (name, status, detail)
        self.latency = {}  # label -> (cold_ms, warm_ms or None)
        self.ctx = {}

    def check(self, fn):
        name = fn.__name__.removeprefix("check_")
        try:
            fn(self)
            self.results.append((name, "PASS", ""))
        except Skip as why:
            self.results.append((name, "SKIP", str(why)))
        except Exception as err:  # report every failure; a check must never stop the run
            self.results.append((name, "FAIL", f"{type(err).__name__}: {err}"))

    def fetch(self, label, path, warm=WARM_REPEATS):
        """GET path, record cold latency (first call) and warm median under label."""
        first = self.http.get(path)
        runs = [self.http.get(path).elapsed for _ in range(warm)]
        warm_ms = statistics.median(runs) * 1000 if runs else None
        self.latency.setdefault(label, (first.elapsed * 1000, warm_ms))
        return first

    def ok_json(self, label, path, warm=WARM_REPEATS):
        resp = self.fetch(label, path, warm)
        need(resp.status == 200, f"{path}: HTTP {resp.status} {resp.body[:200]!r}")
        need(resp.headers.get("content-type", "").startswith("application/json"),
             f"{path}: content-type {resp.headers.get('content-type')}")
        need("etag" in resp.headers, f"{path}: no ETag")
        return resp.json()

    def need_core(self):
        if self.core is None:
            raise Skip("no Core comparison (--no-core, --demo or no credentials)")
        return self.core

    def need_live(self):
        if self.demo:
            raise Skip("live chain data only")


def is_hex64(value):
    return isinstance(value, str) and HEX64.match(value) is not None


def tip_height(s):
    return s.ctx["tip"]["height"]


def check_tip(s):
    tip = s.ok_json("tip", "/api/tip")
    shape(tip, TIP, "tip")
    need(is_hex64(tip["hash"]), "tip.hash is not 64 lowercase hex")
    s.ctx["tip"] = tip
    if not s.demo:
        need(tip["height"] >= BLOCK_HEIGHT, f"tip {tip['height']} is below {BLOCK_HEIGHT}")


def check_recent_blocks(s):
    blocks = s.ok_json("blocks", "/api/blocks?limit=10")
    need(isinstance(blocks, list) and len(blocks) == 10, "expected 10 blocks")
    for block in blocks:
        shape(block, BLOCK, "block")
    heights = [b["height"] for b in blocks]
    need(heights == list(range(heights[0], heights[0] - 10, -1)), f"not descending: {heights}")
    need(heights[0] >= tip_height(s) - 1, "newest block is not the tip")
    big = s.http.get("/api/blocks?limit=51")
    need(big.status == 400, f"limit=51 gave HTTP {big.status}")
    s.ctx["tip_block"] = blocks[0]


def check_block(s):
    block_id = 900 if s.demo else BLOCK_HEIGHT
    by_height = s.fetch("block (height)", f"/api/block/{block_id}")
    need(by_height.status == 200, f"HTTP {by_height.status}")
    block = by_height.json()
    shape(block, BLOCK, "block")
    by_hash = s.fetch("block (hash)", f"/api/block/{block['hash']}")
    need(by_hash.body == by_height.body, "block by hash differs from block by height")
    need(by_height.headers.get("cache-control") == IMMUTABLE,
         f"deep block Cache-Control: {by_height.headers.get('cache-control')}")
    s.ctx["block"] = block


def check_block_vs_core(s):
    s.need_live()
    core, block = s.need_core(), s.ctx["block"]
    head = core.call("getblockheader", block["hash"], True)
    full = core.call("getblock", block["hash"], 1)
    pairs = {"height": "height", "version": "version", "merkle_root": "merkleroot",
             "time": "time", "median_time": "mediantime", "nonce": "nonce", "bits": "bits",
             "tx_count": "nTx", "prev_hash": "previousblockhash", "next_hash": "nextblockhash"}
    for ours, theirs in pairs.items():
        need(block.get(ours) == head.get(theirs), f"{ours}: {block.get(ours)} != core {head.get(theirs)}")
    need(abs(block["difficulty"] - head["difficulty"]) <= head["difficulty"] * Decimal("1e-9"),
         "difficulty differs")
    need(block["tx_count"] == len(full["tx"]), "tx_count != len(getblock tx)")
    need(block["size"] == full["size"] and block["weight"] == full["weight"], "size/weight differ")
    s.ctx["block_txids"] = full["tx"]
    if "stats" in block:
        compare_block_stats(core, block)


def compare_block_stats(core, block):
    stats = core.call("getblockstats", block["hash"], ["totalfee", "subsidy"])
    need(block["stats"]["fees"] == stats["totalfee"], "stats.fees != core totalfee")
    need(block["stats"]["subsidy"] == stats["subsidy"], "stats.subsidy != core subsidy")
    pct = block["stats"]["fee_rate_percentiles"]
    need(len(pct) == 5 and pct == sorted(pct), "fee_rate_percentiles not 5 sorted values")


def check_block_txs(s):
    block_id = 900 if s.demo else BLOCK_HEIGHT
    page0 = s.ok_json("block txs p0", f"/api/block/{block_id}/txs?page=0&per_page=25")
    shape(page0, {"total": int, "page": int, "per_page": int, "txs": list}, "txs page")
    need(page0["total"] == s.ctx["block"]["tx_count"], "total != tx_count")
    need(page0["txs"][0]["coinbase"] is True, "first tx is not the coinbase")
    for row in page0["txs"]:
        shape(row, TXSUM, "tx summary")
    page1 = s.ok_json("block txs p1", f"/api/block/{block_id}/txs?page=1&per_page=25")
    ids = [t["txid"] for t in page0["txs"]] + [t["txid"] for t in page1["txs"]]
    need(len(set(ids)) == len(ids), "pages overlap")
    if "block_txids" in s.ctx:
        need(ids == s.ctx["block_txids"][:len(ids)], "txids differ from Core's getblock order")
    big = s.ok_json("block txs 100", f"/api/block/{block_id}/txs?page=0&per_page=100")
    need(len(big["txs"]) == min(100, big["total"]), "per_page=100 returned the wrong size")
    need(s.http.get(f"/api/block/{block_id}/txs?per_page=101").status == 400, "per_page=101 not 400")


def tx_path(txid, suffix=""):
    return f"/api/tx/{txid}{suffix}"


def check_pizza_tx(s):
    s.need_live()
    tx = s.ok_json("tx (pizza)", tx_path(PIZZA_TXID))
    shape(tx, TXD, "tx")
    shape(tx["status"], {"confirmed": bool, "height": int, "block_hash": str, "block_time": int}, "status")
    need(tx["status"]["height"] == PIZZA_HEIGHT, f"pizza height {tx['status']['height']}")
    for item in tx["inputs"]:
        shape(item, TXIN, "input")
    for item in tx["outputs"]:
        shape(item, TXOUT, "output")
    need(tx["value_out"] == sum(o["value"] for o in tx["outputs"]), "value_out != sum(outputs)")
    s.ctx["pizza"] = tx
    if s.core:
        compare_tx_with_core(s, tx)


def compare_tx_with_core(s, tx):
    raw = s.core.call("getrawtransaction", tx["txid"], 2, tx["status"]["block_hash"])
    need(tx["vsize"] == raw["vsize"] and tx["size"] == raw["size"], "size/vsize differ from Core")
    need(tx["weight"] == raw["weight"], "weight differs from Core")
    need(tx["value_out"] == sum(sats(v["value"]) for v in raw["vout"]), "value_out differs from Core")
    need(len(tx["inputs"]) == len(raw["vin"]) and len(tx["outputs"]) == len(raw["vout"]), "io counts differ")
    for ours, theirs in zip(tx["inputs"], raw["vin"]):
        if "coinbase" in theirs:
            need(ours["is_coinbase"], "coinbase input not flagged")
            continue
        need(ours["txid"] == theirs["txid"] and ours["vout"] == theirs["vout"], "prevout differs")
        need(ours["value"] == sats(theirs["prevout"]["value"]), "input value differs from Core")
    if "fee" in raw:
        need(tx.get("fee") == sats(raw["fee"]), f"fee {tx.get('fee')} != core {sats(raw['fee'])}")
    elif not tx["coinbase"]:
        need(tx["value_in"] - tx["value_out"] == tx.get("fee"), "fee != value_in - value_out")


def check_pizza_outspends(s):
    s.need_live()
    spends = s.ok_json("outspends", tx_path(PIZZA_TXID, "/outspends"))
    pizza = s.ctx["pizza"]
    need(isinstance(spends, list) and len(spends) == len(pizza["outputs"]), "one entry per output")
    for entry in spends:
        shape(entry, {"spent": bool, "?height": int, "?txid": str, "?vin": int}, "outspend")
    spent = [(i, e) for i, e in enumerate(spends) if e["spent"]]
    need(spent, "the pizza outputs are known to be spent")
    index, entry = spent[0]
    spender = s.http.get(tx_path(entry["txid"]))
    need(spender.status == 200, f"spender tx HTTP {spender.status}")
    vin = spender.json()["inputs"][entry["vin"]]
    need(vin["txid"] == PIZZA_TXID and vin["vout"] == index, "spender input does not point back")


def double_sha256_txid(raw):
    return hashlib.sha256(hashlib.sha256(raw).digest()).digest()[::-1].hex()


def check_tx_hex(s):
    txid = demo_txid() if s.demo else PIZZA_TXID
    resp = s.fetch("tx hex", tx_path(txid, "/hex"))
    need(resp.status == 200, f"HTTP {resp.status}")
    need(resp.headers.get("content-type", "").startswith("text/plain"), "hex is not text/plain")
    text = resp.body.decode().strip()
    raw = bytes.fromhex(text)
    if not s.demo:
        need(double_sha256_txid(raw) == PIZZA_TXID, "sha256d(hex) != pizza txid")


def pick_latest_tx(s):
    """A non-coinbase tx of the latest block and an address it pays."""
    block = s.ctx["tip_block"]
    page = s.http.get(f"/api/block/{block['hash']}/txs?page=0&per_page=25").json()
    for row in page["txs"]:
        if not row["coinbase"]:
            tx = s.http.get(tx_path(row["txid"])).json()
            for out in tx["outputs"]:
                if "address" in out:
                    return tx, out["address"], block
    raise AssertionError("no non-coinbase tx with an address in the latest block")


def check_latest_block_tx(s):
    tx, address, block = pick_latest_tx(s)
    s.ctx["latest_tx"], s.ctx["address"] = tx, address
    detail = s.ok_json("tx (latest)", tx_path(tx["txid"]))
    shape(detail, TXD, "tx")
    if not s.demo:
        need(detail["status"].get("block_hash") == block["hash"], "status.block_hash != latest block")
    if s.core and not s.demo:
        compare_tx_with_core(s, detail)


def check_address_normal(s):
    address = s.ctx.get("address")
    need(address, "no address from the latest block tx")
    info = s.ok_json("address", f"/api/address/{address}")
    shape(info, ADDR, "address")
    shape(info["confirmed"], ASTATS, "address.confirmed")
    shape(info["mempool"], ASTATS, "address.mempool")
    shape(info["scan"], SCAN, "address.scan")
    txs = s.ok_json("address txs", f"/api/address/{address}/txs?limit=25")
    shape(txs, {"txs": list, "?next_before": int, "scan": dict}, "address txs")
    utxos = s.ok_json("address utxos", f"/api/address/{address}/utxos")
    need(isinstance(utxos, list), "utxos is not a list")
    for row in utxos:
        shape(row, {"txid": str, "vout": int, "value": int, "?height": int}, "utxo")
    need(s.http.get("/api/address/notanaddress").status == 400, "bad address not 400")


def check_address_stream(s):
    address = s.ctx.get("address")
    need(address, "no address")
    events, first, ended = s.http.sse(f"/api/address/{address}/stream",
                                      lambda ev: ev and ev[-1][0] == "done", STREAM_WAIT_SECS)
    need(events and events[-1][0] == "done", f"stream did not end with done: {[e[0] for e in events]}")
    allowed = {"progress", "txs", "summary", "done"}
    need({n for n, _ in events} <= allowed, f"unexpected events {[e[0] for e in events]}")
    for name, payload in events:
        if name == "progress":
            shape(payload, SCAN, "stream progress")
        if name == "summary":
            shape(payload, ADDR, "stream summary")
    s.latency["address stream (1st event)"] = (first * 1000, None)


def check_genesis_address(s):
    s.need_live()
    info = s.ok_json("address (1A1z)", f"/api/address/{GENESIS_ADDRESS}", warm=1)
    shape(info, ADDR, "address")
    shape(info["scan"], SCAN, "address.scan")
    events, first, _ = s.http.sse(f"/api/address/{GENESIS_ADDRESS}/stream",
                                  lambda ev: ev and ev[-1][0] == "done", PARTIAL_STREAM_SECS)
    names = {n for n, _ in events}
    need(names & {"progress", "summary", "txs", "done"}, "stream produced no events (partial is fine)")
    s.latency["1A1z stream (1st event)"] = (first * 1000 if first else float("nan"), None)


def check_mempool(s):
    pool = s.ok_json("mempool", "/api/mempool")
    shape(pool, MEMPOOL, "mempool")
    rates = [bucket[0] for bucket in pool["fee_histogram"]]
    need(rates == sorted(rates, reverse=True), "fee_histogram not descending by fee rate")
    recent = s.ok_json("mempool recent", "/api/mempool/recent?limit=20")
    need(isinstance(recent, list), "recent is not a list")
    for row in recent:
        shape(row, RECENT, "mempool tx")
    times = [row["time"] for row in recent]
    need(s.demo or times == sorted(times, reverse=True), "recent not newest first")
    need(s.http.get("/api/mempool/recent?limit=201").status == 400, "limit=201 not 400")


def check_fees(s):
    fees = s.ok_json("fees", "/api/fees")
    shape(fees, FEES, "fees")
    ladder = [fees[k] for k in ("fastest", "half_hour", "hour", "economy", "minimum")]
    need(ladder == sorted(ladder, reverse=True), f"fee ladder not monotone: {ladder}")


def search(s, query):
    path = "/api/search?q=" + urllib.parse.quote(query)
    return s.ok_json("search", path, warm=1)


def check_search(s):
    if s.demo:
        found = search(s, "900")
        need(found["kind"] == "block", f"height search gave {found}")
        return
    block = s.ctx["block"]
    need(search(s, str(BLOCK_HEIGHT)) == {"kind": "block", "id": str(BLOCK_HEIGHT)}
         or search(s, str(BLOCK_HEIGHT))["kind"] == "block", "height not found as block")
    need(search(s, block["hash"])["kind"] == "block", "block hash not classified as block")
    need(search(s, PIZZA_TXID)["kind"] == "tx", "txid not classified as tx")
    need(search(s, s.ctx["address"])["kind"] == "address", "address not classified as address")
    need(search(s, "this is not anything")["kind"] == "none", "garbage not classified as none")
    need(s.http.get("/api/search").status == 400, "empty search not 400")


def check_events(s):
    wanted = "mempool"
    events, first, _ = s.http.sse("/api/events", lambda ev: any(n == wanted for n, _ in ev),
                                  EVENTS_WAIT_SECS)
    if s.demo:
        return
    mempool = [p for n, p in events if n == wanted]
    need(mempool, f"no mempool event within {EVENTS_WAIT_SECS}s: {[e[0] for e in events]}")
    shape(mempool[0], {"count": int, "vsize": int, "total_fee": int, "min_fee_rate": NUM}, "mempool event")
    s.latency["events (1st mempool event)"] = (first * 1000, None)


def trace_root(s):
    return demo_txid() if s.demo else PIZZA_TXID


def check_trace(s):
    root = trace_root(s)
    path = f"/api/trace?txid={root}&dir=both&depth=2&max_nodes=200"
    events, first, _ = s.http.sse(path, lambda ev: ev and ev[-1][0] == "done", TRACE_WAIT_SECS)
    names = [n for n, _ in events]
    need(names and names[-1] == "done", f"trace did not end with done: {names[-5:]}")
    need(set(names) <= {"graph", "progress", "done"}, f"unexpected events {set(names)}")
    nodes, edges = {}, []
    for name, payload in events:
        if name == "progress":
            shape(payload, PROGRESS, "trace progress")
        if name == "graph":
            shape(payload, {"nodes": list, "edges": list}, "fragment")
            nodes.update({n["id"]: n for n in payload["nodes"]})
            edges.extend(payload["edges"])
    check_graph(nodes, edges, root)
    s.latency["trace (1st event)"] = (first * 1000, None)
    s.ctx["trace_nodes"] = len(nodes)


def check_graph(nodes, edges, root):
    need(nodes, "trace drew no nodes")
    need(len(nodes) <= 200, f"{len(nodes)} nodes exceed max_nodes=200")
    for node in nodes.values():
        shape(node, NODE, "node")
    for edge in edges:
        shape(edge, EDGE, "edge")
        need(edge["source"] in nodes and edge["target"] in nodes, f"edge {edge} references a missing node")
    need(any(n.get("txid") == root for n in nodes.values()), "root tx is not among the nodes")


def missing_txid(s):
    return "f0" + "00" * 31 if s.demo else "ab" * 32


def check_trace_errors(s):
    root = trace_root(s)
    cases = {"/api/trace": 400, f"/api/trace?txid={root}&depth=9": 400,
             f"/api/trace?txid={root}&dir=up": 400, "/api/trace?txid=" + missing_txid(s): 404}
    for path, status in cases.items():
        resp = s.http.get(path)
        need(resp.status == status, f"{path}: HTTP {resp.status}, want {status}")
        shape(resp.json(), {"error": dict}, path)


def check_http_semantics(s):
    path = f"/api/block/{900 if s.demo else BLOCK_HEIGHT}/txs?page=0&per_page=100"
    resp = s.http.get(path)
    need(resp.status == 200 and "etag" in resp.headers, "no ETag on a block page")
    cond = s.http.get(path, {"If-None-Match": resp.headers["etag"], "Accept-Encoding": "identity"})
    need(cond.status == 304 and cond.body == b"", f"If-None-Match gave HTTP {cond.status}")
    gz = s.http.get(path, {"Accept-Encoding": "gzip"})
    need(gz.headers.get("content-encoding") == "gzip", "no gzip for a large body")
    need(gzip.decompress(gz.body) == resp.body, "gzip body differs from identity")
    br = s.http.get(path, {"Accept-Encoding": "br"})
    need(br.headers.get("content-encoding") == "br", "no brotli for a large body")
    need(len(br.body) < len(resp.body), "brotli body is not smaller")
    need(br.headers.get("vary") == "Accept-Encoding", "missing Vary: Accept-Encoding")


def check_errors(s):
    need(s.http.get("/api/tx/zzzz").status == 400, "bad txid not 400")
    missing = s.http.get("/api/block/99999999")
    need(missing.status == 404, f"unknown block HTTP {missing.status}")
    shape(missing.json(), {"error": dict}, "error body")
    shape(missing.json()["error"], {"code": str, "message": str}, "error")
    unknown = s.http.get("/api/nope")
    need(unknown.status == 404 and unknown.headers["content-type"].startswith("application/json"),
         "unknown /api path is not a JSON 404")


def check_health_and_stats(s):
    health = s.ok_json("health", "/api/health")
    shape(health, HEALTH, "health")
    for part in ("electrs_db", "p2p", "rpc"):
        shape(health[part], COMPONENT, f"health.{part}")
        need(s.demo or health[part]["ok"], f"health.{part} is not ok: {health[part]}")
    stats = s.ok_json("stats", "/api/stats", warm=1)
    need(isinstance(stats, dict) and stats.get("requests", 0) > 0, "stats has no requests counter")


def demo_txid():
    return "01" + "01" + "00" * 30


CHECKS = [check_tip, check_recent_blocks, check_block, check_block_vs_core, check_block_txs,
          check_pizza_tx, check_pizza_outspends, check_tx_hex, check_latest_block_tx,
          check_address_normal, check_address_stream, check_genesis_address, check_mempool,
          check_fees, check_search, check_events, check_trace, check_trace_errors,
          check_http_semantics, check_errors, check_health_and_stats]


def print_report(suite):
    print(f"{'check':<28}{'result':<7}detail")
    for name, status, detail in suite.results:
        print(f"{name:<28}{status:<7}{detail}")
    print(f"\n{'endpoint':<30}{'cold ms':>10}{'warm ms':>10}")
    for label, (cold, warm) in suite.latency.items():
        warm_text = f"{warm:10.1f}" if warm is not None else f"{'-':>10}"
        print(f"{label:<30}{cold:10.1f}{warm_text}")
    counts = {k: sum(1 for r in suite.results if r[1] == k) for k in ("PASS", "FAIL", "SKIP")}
    print(f"\n{counts['PASS']} passed, {counts['FAIL']} failed, {counts['SKIP']} skipped")
    return counts["FAIL"]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", default=DEFAULT_BASE)
    parser.add_argument("--no-core", action="store_true", help="skip the Bitcoin Core comparison")
    parser.add_argument("--demo", action="store_true", help="target `abyss --demo`")
    args = parser.parse_args()
    core = None if (args.no_core or args.demo) else core_from_env()
    if core is None and not (args.no_core or args.demo):
        print("note: no Core credentials in the environment; Core comparison skipped", file=sys.stderr)
    suite = Suite(Http(args.base), core, args.demo)
    for check in CHECKS:
        suite.check(check)
    return 1 if print_report(suite) else 0


if __name__ == "__main__":
    sys.exit(main())
