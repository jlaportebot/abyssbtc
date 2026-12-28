#!/usr/bin/env python3
"""Mock Abyss HTTP API + static server (stdlib only). See docs/API.md.

  python3 scripts/mock-api.py [--port 8787] [--dev] [--latency-ms 0]
"""
import argparse
import hashlib
import json
import mimetypes
import queue
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlparse

ROOT = Path(__file__).resolve().parent.parent / "frontend"
sys.path.insert(0, str(ROOT / "mock"))
import fixtures as fx  # noqa: E402
import analysis as fx_analysis  # noqa: E402
import csvexport as cx  # noqa: E402
import blockstats as bs  # noqa: E402
import audit as au  # noqa: E402
import labels as L  # noqa: E402
from abtx import projected_block_pack, encode, rates_only  # noqa: E402
import pools as fx_pools  # noqa: E402
import history as hx  # noqa: E402
import balances as fx_balances  # noqa: E402
import entity as fx_entity  # noqa: E402
import status as fx_status  # noqa: E402
import profile as fx_profile  # noqa: E402
import rbf as fx_rbf  # noqa: E402
import wallet as fx_wallet  # noqa: E402

MP_EVERY_S, BLOCK_EVERY_S = 2, 30
TRACE_FRAGMENT_PAUSE_S = 0.03
HASHED = re.compile(r"\.[0-9a-f]{8}\.\w+$")
SUBS = set()
SUBS_LOCK = threading.Lock()
# Block heights whose txs.bin payload has already been served: the first request
# for a height answers 202 pending (the request starts the resolution), later ones 200.
RESOLVED_HEIGHTS = set()
RESOLVED_LOCK = threading.Lock()
OPTS = {"latency": 0.0, "static": ROOT / "dist", "dev": False}


WALLET_POSTS = {"/api/wallet": fx_wallet.wallet, "/api/wallet.csv": fx_wallet.addresses_csv,
                "/api/wallet/transactions.csv": fx_wallet.transactions_csv}


class ApiError(Exception):
    def __init__(self, status, code, message):
        self.status, self.code, self.message = status, code, message


def broadcast(event, data):
    msg = f"event: {event}\ndata: {json.dumps(data, separators=(',', ':'))}\n\n".encode()
    with SUBS_LOCK:
        for q in SUBS:
            q.put(msg)


def producer():
    n = 0
    while True:
        time.sleep(MP_EVERY_S)
        n += MP_EVERY_S
        broadcast("mempool", fx.mempool_stats())
        if n % BLOCK_EVERY_S == 0:
            h = fx.add_block()
            broadcast("block", fx.block_summary(h))


def resolve_block(ident):
    if ident.isdigit():
        h = int(ident)
        if h > fx.tip_height():
            raise ApiError(404, "not_found", f"block {h} not found")
        return h
    h = fx.hash_to_height(ident) if fx.HEX64.match(ident) else None
    if h is None:
        raise ApiError(404, "not_found", "block not found")
    return h


def mempool_pack(body, q):
    """A projected block's pack, whole or (`only=rates`) without its txids."""
    only = q.get("only", [None])[0]
    if only is None:
        return body
    if only != "rates" or "with" in q:
        raise ApiError(400, "bad_request", "only= takes rates, without with=")
    return rates_only(body)


def block_txs_bin(ident, wanted=""):
    """ABTX v1 payload of every tx in block `ident` (block order, flags 0).

    The first request for a height answers 202 pending (it starts the
    resolution); later requests for the same height answer 200. Unknown block
    -> 404, bad id -> 400.
    """
    if ident.isdigit():
        h = int(ident)
        if h > fx.tip_height():
            raise ApiError(404, "not_found", f"block {h} not found")
    elif fx.HEX64.match(ident):
        h = fx.hash_to_height(ident)
        if h is None:
            raise ApiError(404, "not_found", "block not found")
    else:
        raise ApiError(400, "bad_request", "bad block id")
    with RESOLVED_LOCK:
        resolved = h in RESOLVED_HEIGHTS
        RESOLVED_HEIGHTS.add(h)
    if not resolved:
        raise ApiError(202, "pending", f"block {h} transactions are being resolved; retry shortly")
    rows = []
    page = 0
    while True:
        j = fx.block_txs(h, page, 1000)
        rows.extend(j["txs"])
        if len(rows) >= j["total"] or not j["txs"]:
            break
        page += 1
    vsizes = [t["vsize"] for t in rows]
    rates = [0 if t["coinbase"] else (t["fee"] / t["vsize"]) for t in rows]
    txids = [bytes.fromhex(t["txid"]) for t in rows]
    names = set(filter(None, wanted.split(",")))
    if names - {"values", "links"}:
        raise ApiError(400, "bad_request", "with= takes values and links")
    values = [t["value_out"] for t in rows] if "values" in names else None
    links = fx_entity.block_links(h, len(rows)) if "links" in names else None
    body = encode(vsizes, rates, txids, 0, values, links)
    return ("bin", body)


def need_txid(t):
    if not fx.HEX64.match(t):
        raise ApiError(400, "bad_request", "invalid txid")
    return t.lower()


def need_addr(a):
    if not (fx.BASE58_RE.match(a) or fx.BECH_RE.match(a)):
        raise ApiError(400, "bad_request", "invalid address")
    return a


def block_stats(q):
    tip = fx.tip_height()
    to = qint(q, "to", tip)
    from_h = qint(q, "from", max(0, to - 1007))
    if from_h > to:
        raise ApiError(400, "bad_request", "from > to")
    if to - from_h + 1 > 4032:
        raise ApiError(400, "bad_request", "range exceeds 4032 blocks")
    return bs.block_stats_series(from_h, to)


def block_stats_counts():
    """What /api/stats reports about the newest 4 032 blocks' statistics."""
    tip = fx.tip_height()
    d = bs.block_stats_series(max(0, tip - 4031), tip)
    return {"from": max(0, tip - 4031), "to": tip, "known": len(d["height"]), "exact": sum(map(bool, d["exact"]))}


def qint(q, key, default, hi=None):
    try:
        v = int(q.get(key, [default])[0])
    except ValueError:
        raise ApiError(400, "bad_request", f"bad {key}")
    return min(v, hi) if hi else v


def entity_route(addr, name, q):
    """The address page's routes (mock/entity.py)."""
    if name == "flows":
        txs, top = qint(q, "txs", 100), qint(q, "top", 60)
        if not (1 <= txs <= 200 and 1 <= top <= 200):
            raise ApiError(400, "bad_request", "txs and top must be 1..200")
        return fx_entity.flows(addr, txs, top)
    if name == "balance":
        height, when = qint(q, "height", None) if "height" in q else None, qint(q, "time", None) if "time" in q else None
        if (height is not None and when is not None) or (height or 0) > fx.tip_height():
            raise ApiError(400, "bad_request", "bad height or time")
        return fx_entity.balance(addr, height, when)
    answer = fx_entity.exposure(addr, q.get("dir", ["both"])[0], qint(q, "depth", 3), qint(q, "txs", 25))
    if answer is None:
        raise ApiError(202, "pending", "exposure is being computed; retry shortly")
    return answer


def block_profile(ident):
    h = resolve_block(ident)
    if not fx_profile.ready(h):
        raise ApiError(202, "pending", f"block {h} is being resolved; retry shortly")
    return fx_profile.profile(h)


def profile_series(q):
    tip = fx.tip_height()
    to = qint(q, "to", tip)
    from_h = qint(q, "from", max(0, to - 1007))
    if from_h > to:
        raise ApiError(400, "bad_request", "from > to")
    if to - from_h + 1 > fx_profile.MAX_RANGE:
        raise ApiError(400, "bad_request", "range exceeds 4032 blocks")
    return fx_profile.series(from_h, to)


def large_transfers(q):
    min_value, limit = qint(q, "min_value", 10_000_000_000), qint(q, "limit", 50)
    scope = q.get("scope", ["all"])[0]
    if min_value < 100_000_000 or not 1 <= limit <= 200 or scope not in ("all", "mempool", "blocks"):
        raise ApiError(400, "bad_request", "bad min_value, scope or limit")
    return fx_profile.transfers(min_value, scope, limit)


def newest_replacements(q):
    limit = qint(q, "limit", 25)
    if not 1 <= limit <= 100:
        raise ApiError(400, "bad_request", "limit must be 1..100")
    return fx_rbf.newest(limit)


def csv_file(body, filename):
    return ("csv", body, filename, False)


def activity_route(p, q):
    """The routes of block profiles, transfers, packages and replacements; None = not one."""
    if p == ["blocks", "profile"]:
        return profile_series(q)
    if p == ["blocks", "profile.csv"]:
        return csv_file(cx.profile_csv(profile_series(q)), "block-profiles.csv")
    if p[:1] == ["block"] and len(p) == 3 and p[2] == "profile":
        return block_profile(p[1])
    if p == ["transfers"]:
        return large_transfers(q)
    if p == ["transfers.csv"]:
        return csv_file(cx.transfers_csv(large_transfers(q)), "transfers.csv")
    if p == ["mempool", "replacements"]:
        return newest_replacements(q)
    if p == ["mempool", "replacements.csv"]:
        return csv_file(cx.replacements_csv(newest_replacements(q)), "replacements.csv")
    if p[:1] == ["tx"] and len(p) == 3 and p[2] == "replacements":
        return fx_rbf.replacements(need_txid(p[1]))
    if p[:1] == ["tx"] and len(p) == 2:
        detail = fx_wallet.tx_detail(p[1]) or fx_rbf.tx_detail(need_txid(p[1]))
        if detail is None:
            raise ApiError(404, "not_found", "no such transaction")
        return detail
    return None


def route(path, q):
    p = path.split("/")[2:]
    n = len(p)
    answer = activity_route(p, q)
    if answer is not None:
        return answer
    if p == ["tip"]:
        h = fx.tip_height()
        b = fx.block_summary(h)
        return {k: b[k] for k in ("height", "hash", "time", "median_time", "difficulty")}
    if p == ["openapi.json"]:
        return json.loads((ROOT.parent / "docs" / "openapi.json").read_text())
    if p == ["blocks"]:
        return fx.blocks_list(qint(q, "start", None) if "start" in q else None, qint(q, "limit", 10, 50))
    if p == ["blocks", "stats"]:
        return block_stats(q)
    if p[:1] == ["block"] and n == 2:
        h = resolve_block(p[1])
        return {**fx.block_summary(h), "merkle_root": fx_entity.merkle_root(h)}
    if p[:1] == ["block"] and n == 3 and p[2] == "txs":
        return fx.block_txs(resolve_block(p[1]), qint(q, "page", 0), qint(q, "per_page", 25, 100))
    if p[:1] == ["block"] and n == 3 and p[2] == "txs.bin":
        if "only" in q:
            raise ApiError(400, "bad_request", "block lists do not take only=")
        return block_txs_bin(p[1], q.get("with", [""])[0])
    if p[:1] == ["block"] and n == 3 and p[2] == "txs.csv":
        h = resolve_block(p[1])
        rows, page = [], 0
        while True:
            j = fx.block_txs(h, page, 1000)
            rows.extend(j["txs"])
            if len(rows) >= j["total"] or not j["txs"]:
                break
            page += 1
        return ("csv", cx.block_txs_csv(rows), f"block-{h}-txs.csv", False)
    if p[:1] == ["block"] and n == 3 and p[2] == "audit":
        h = resolve_block(p[1])  # 400 / 404 for bad / unknown ids
        return au.block_audit(h)  # None -> JSON null body
    if p[:1] == ["tx"] and n >= 2:
        txid = need_txid(p[1])
        if p[2] == "proof":
            answer = fx_entity.proof(txid)
            if answer is None:
                raise ApiError(404, "not_found", "no proof for this transaction")
            return answer
        if p[2] == "outspends":
            return fx_rbf.outspends(txid)
        if p[2] == "hex":
            return ("text", fx.tx_hex(txid))
        if p[2] == "analysis":
            detail = fx_rbf.tx_detail(txid) or fx.tx_detail(txid)
            height = detail["status"].get("height")
            ref = height if height is not None else fx.tip_height() + 1
            return fx_analysis.analyze(detail, ref)
    if p[:1] == ["address"] and n >= 2:
        addr = need_addr(p[1])
        if n == 2:
            info = fx.address_info(addr)
            labels = L.labels_for(addr)
            if labels:  # omitted when the address has none
                info["labels"] = labels
            return info
        if p[2] in ("flows", "balance", "exposure"):
            return entity_route(addr, p[2], q)
        if p[2] == "txs":
            return fx.address_txs(addr, qint(q, "before", None) if "before" in q else None, qint(q, "limit", 25, 100))
        if p[2] == "utxos":
            return fx.utxos(addr)
        if p[2] == "txs.csv":
            rows, before = [], None
            while True:
                j = fx.address_txs(addr, before, 100)
                rows.extend(j["txs"])
                before = j.get("next_before")
                if before is None:
                    break
            return ("csv", cx.address_txs_csv(rows), f"{addr}-txs.csv", True)
        if p[2] == "utxos.csv":
            return ("csv", cx.utxos_csv(fx.utxos(addr)), f"{addr}-utxos.csv", True)
    if p == ["mempool"]:
        return fx.mempool()
    if p == ["mempool", "history"]:
        name = q.get("range", ["24h"])[0]
        if name not in hx.RANGES:
            raise ApiError(400, "bad_request", "bad range")
        return hx.history(name, time.time())
    if p == ["mempool", "recent"]:
        return fx.mempool_recent(qint(q, "limit", 10, 200))
    if p[:2] == ["mempool", "blocks"] and len(p) == 4 and p[3] == "txs.bin":
        try:
            n = int(p[2])
        except ValueError:
            raise ApiError(400, "bad_request", "bad block index")
        mp = fx.mempool()
        blocks = mp["projected_blocks"]
        if n < 0 or n >= len(blocks):
            raise ApiError(404, "not_found", f"block {n} not found")
        return ("bin", mempool_pack(projected_block_pack(n, mp), q))
    if p == ["fees"]:
        return fx.fees()
    if p == ["search"]:
        return fx.search(q.get("q", [""])[0])
    if p == ["health"]:
        return fx_status.health()
    if p == ["stats"]:
        return fx_status.stats() | {"block_stats": block_stats_counts(), "block_profiles": fx_profile.counts()}
    if p == ["network"]:
        return fx.network_info()
    if p[:1] == ["network"] and len(p) == 2 and p[1] == "epochs":
        return fx.network_epochs()
    if p[:1] == ["network"] and len(p) == 2 and p[1] == "days":
        return fx.network_days()
    if p == ["pools"]:
        n = qint(q, "blocks", 1008)
        if not 1 <= n <= 4032:
            raise ApiError(400, "bad_request", "blocks must be 1..4032")
        return fx_pools.pools_window(n)
    if p[:1] == ["pool"] and n == 2:
        limit = qint(q, "limit", 25)
        if not 1 <= limit <= 100:
            raise ApiError(400, "bad_request", "limit must be 1..100")
        try:
            return fx_pools.pool_detail(p[1], limit)
        except KeyError:
            raise ApiError(404, "not_found", f"pool {p[1]} not found")
    if p == ["labels"]:
        category = q.get("category", ["All"])[0]
        if category and category != "All" and category not in L.CATS:
            raise ApiError(400, "bad_request", f"unknown category: {category}")
        return L.search(q.get("q", [""])[0], category, q.get("source", ["All"])[0],
                        max(0, qint(q, "page", 0)), min(100, qint(q, "per_page", 50, 100)))
    if p == ["labels", "sources"]:
        return L.sources()
    raise ApiError(404, "not_found", "no such endpoint")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "abyss-mock"

    def log_message(self, *a):
        pass

    def send(self, status, body, ctype, cache="no-cache", extra=None):
        etag = '"' + hashlib.md5(body).hexdigest() + '"'
        if self.headers.get("If-None-Match") == etag and status == 200:
            self.send_response(304)
            self.send_header("ETag", etag)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", cache)
        self.send_header("ETag", etag)
        for name, value in (extra or {}).items():
            self.send_header(name, value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        u = urlparse(self.path)
        path = unquote(u.path)
        if path.startswith("/api/"):
            return self.api(path, parse_qs(u.query))
        self.static(path)

    def do_POST(self):
        u = urlparse(self.path)
        path = unquote(u.path)
        if path in ("/api/balances", "/api/balances.csv"):
            return self.balances(path.endswith(".csv"))
        if path in WALLET_POSTS:
            return self.wallet(WALLET_POSTS[path])
        if path != "/api/labels/lookup":
            return self.send(404, json.dumps({"error": {"code": "not_found", "message": "no such endpoint"}}).encode(), "application/json")
        try:
            length = int(self.headers.get("Content-Length", "0") or "0")
            body = self.rfile.read(length) if length else b""
            data = json.loads(body) if body else {}
        except (ValueError, json.JSONDecodeError):
            return self.send(400, json.dumps({"error": {"code": "bad_request", "message": "malformed body"}}).encode(), "application/json")
        addresses = data.get("addresses") if isinstance(data, dict) else None
        if not isinstance(addresses, list) or not all(isinstance(a, str) for a in addresses):
            return self.send(400, json.dumps({"error": {"code": "bad_request", "message": "invalid addresses list"}}).encode(), "application/json")
        if len(addresses) > 1000:
            return self.send(400, json.dumps({"error": {"code": "bad_request", "message": "at most 1000 addresses"}}).encode(), "application/json")
        res = L.lookup(addresses)
        return self.send(200, json.dumps(res, separators=(",", ":")).encode(), "application/json")

    def balances(self, as_csv):
        try:
            length = int(self.headers.get("Content-Length", "0") or "0")
            res = fx_balances.batch(json.loads(self.rfile.read(length)))
        except ValueError as e:
            return self.send(400, json.dumps({"error": {"code": "bad_request", "message": str(e)}}).encode(), "application/json")
        if as_csv:
            name = f'attachment; filename="balances-h{res["height"]}.csv"'
            return self.send(200, cx.balances_csv(res).encode(), "text/csv; charset=utf-8", extra={"Content-Disposition": name})
        return self.send(200, json.dumps(res, separators=(",", ":")).encode(), "application/json")

    def wallet(self, render):
        """A route of the wallet: nothing of the body is logged or echoed."""
        try:
            length = int(self.headers.get("Content-Length", "0") or "0")
            res = render(json.loads(self.rfile.read(length)))
        except (fx_wallet.WalletError, ValueError) as e:
            code = getattr(e, "code", "bad_request")
            message = getattr(e, "message", "malformed body")
            retry = getattr(e, "retry", 0)
            extra = {"Retry-After": str(retry)} if retry else None
            return self.send(503 if retry else 400, json.dumps({"error": {"code": code, "message": message}}).encode(), "application/json", "no-store", extra)
        if isinstance(res, tuple):
            name = f'attachment; filename="{res[1]}"'
            return self.send(200, res[0].encode(), "text/csv; charset=utf-8", "no-store", {"Content-Disposition": name})
        self.send(200, json.dumps(res, separators=(",", ":")).encode(), "application/json", "no-store")

    def api(self, path, q):
        if path == "/api/events":
            return self.sse_events()
        if OPTS["latency"]:
            time.sleep(OPTS["latency"])
        try:
            if re.match(r"^/api/address/[^/]+/stream$", path):
                return self.sse_address(path.split("/")[3])
            if path == "/api/trace":
                return self.sse_trace(q)
            res = route(path, q)
        except ApiError as e:
            return self.send(e.status, json.dumps({"error": {"code": e.code, "message": e.message}}).encode(), "application/json", extra={"Retry-After": "2"} if e.status == 202 else None)
        except Exception as e:  # noqa: BLE001 - mock server must always answer
            return self.send(500, json.dumps({"error": {"code": "upstream", "message": str(e)}}).encode(), "application/json")
        if isinstance(res, tuple):
            if res[0] == "bin":
                body = res[1]
                return self.send(200, body, "application/octet-stream")
            if res[0] == "csv":
                _, body, filename, complete = res
                extra = {"Content-Disposition": f'attachment; filename="{filename}"'}
                if complete:
                    extra["X-Abyss-Scan-Complete"] = "true"
                return self.send(200, body.encode("utf-8"), "text/csv; charset=utf-8", extra=extra)
            return self.send(200, res[1].encode(), "text/plain; charset=utf-8")
        self.send(200, json.dumps(res, separators=(",", ":")).encode(), "application/json")

    def sse_head(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True

    def sse_events(self):
        q = queue.Queue()
        with SUBS_LOCK:
            SUBS.add(q)
        try:
            self.sse_head()
            self.wfile.write(b": open\n\n")
            self.wfile.flush()
            for txid in filter(None, parse_qs(urlparse(self.path).query).get("watch_tx", [""])[0].split(",")):
                by = fx_rbf.replaced_by(txid)
                if by:
                    self.emit("tx_replaced", {"txid": txid, "by": by})
            while True:
                try:
                    msg = q.get(timeout=15)
                except queue.Empty:
                    msg = b": keepalive\n\n"
                self.wfile.write(msg)
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        finally:
            with SUBS_LOCK:
                SUBS.discard(q)

    def emit(self, event, data):
        self.wfile.write(f"event: {event}\ndata: {json.dumps(data, separators=(',', ':'))}\n\n".encode())
        self.wfile.flush()

    def sse_address(self, addr):
        try:
            need_addr(addr)
        except ApiError as e:
            return self.send(e.status, json.dumps({"error": {"code": e.code, "message": e.message}}).encode(), "application/json")
        rows = fx.history(addr)
        full = fx.address_info(addr)
        try:
            self.sse_head()
            steps = 6
            total = full["scan"]["total_heights"]
            chunk = max(1, len(rows) // steps)
            for s in range(steps):
                time.sleep(0.25)
                scan = {"complete": False, "scanned_heights": min(total, int(total * (s + 1) / steps)), "total_heights": total, "as_of_height": fx.tip_height()}
                self.emit("progress", scan)
                if addr == fx.PARTIAL:
                    found = len(rows) if s == steps - 1 else 10 + (s + 1) * chunk
                    self.emit("txs", {"txs": rows[10 + s * chunk: found]})
                    # As the engine does: after rows, a summary of the same state.
                    self.emit("summary", dict(fx.address_info(addr, rows=rows[:found]), scan=scan))
            full["scan"] = {"complete": True, "scanned_heights": total, "total_heights": total, "as_of_height": fx.tip_height()}
            self.emit("summary", full)
            self.emit("done", {})
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass

    def sse_trace(self, q):
        try:
            txid = need_txid(q.get("txid", [""])[0])
            direction = q.get("dir", ["both"])[0]
            if direction not in ("forward", "backward", "both"):
                raise ApiError(400, "bad_request", "invalid dir")
            depth = qint(q, "depth", 3)
            max_nodes = qint(q, "max_nodes", 300)
            if not 1 <= depth <= 8 or not 1 <= max_nodes <= fx.TRACE_MAX_NODES:
                raise ApiError(400, "bad_request", "depth must be 1..8 and max_nodes 1..5000")
        except ApiError as e:
            return self.send(e.status, json.dumps({"error": {"code": e.code, "message": e.message}}).encode(), "application/json")
        nodes, edges, truncated = fx.trace_graph(txid, max_nodes, depth, direction)
        try:
            self.sse_head()
            for frag, progress in fx.trace_fragments(nodes, edges, truncated):
                self.emit("graph", frag)
                self.emit("progress", progress)
                time.sleep(TRACE_FRAGMENT_PAUSE_S)
            self.emit("done", {})
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass

    def static(self, path):
        base = OPTS["static"]
        rel = path.lstrip("/")
        f = (base / rel).resolve()
        inside = base.resolve() in f.parents
        if rel and inside and f.is_file():
            ctype = mimetypes.guess_type(f.name)[0] or "application/octet-stream"
            if f.suffix == ".js":
                ctype = "text/javascript"
            cache = "public, max-age=31536000, immutable" if HASHED.search(f.name) and not OPTS["dev"] else "no-cache"
            return self.send(200, f.read_bytes(), ctype + ("; charset=utf-8" if ctype.startswith("text/") else ""), cache)
        if "." in path.rsplit("/", 1)[-1]:
            return self.send(404, b"not found", "text/plain")
        index = base / "index.html"
        if not index.is_file():
            return self.send(503, b"frontend not built: run scripts/build-frontend.py", "text/plain")
        self.send(200, index.read_bytes(), "text/html; charset=utf-8")


class Server(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 64


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=8787)
    ap.add_argument("--dev", action="store_true", help="serve frontend/src instead of frontend/dist")
    ap.add_argument("--latency-ms", type=int, default=0, help="delay every /api response")
    a = ap.parse_args()
    OPTS.update(latency=a.latency_ms / 1000, dev=a.dev, static=ROOT / ("src" if a.dev else "dist"))
    threading.Thread(target=producer, daemon=True).start()
    print(f"abyss mock on http://{a.host}:{a.port} serving {OPTS['static']}", flush=True)
    Server((a.host, a.port), Handler).serve_forever()


if __name__ == "__main__":
    main()
