"""Deterministic fixture data for the Abyss mock API (shapes follow docs/API.md)."""
import functools
import hashlib
import math
import random
import re
import threading
import time

import network as _net

TIP0 = 977400
BLOCK_SECS = 600
SUBSIDY = 312_500_000
POOLS = ["Foundry USA", "AntPool", "F2Pool", "ViaBTC", "MARA Pool", "Binance Pool", "SpiderPool", "Luxor", None]
LOCK = threading.RLock()
START = int(time.time())
STATE = {"tip": TIP0, "times": {TIP0: START - 170}, "mp_seq": 5000}

HEX64 = re.compile(r"^[0-9a-fA-F]{64}$")
BECH = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
B58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"


def sha(*parts):
    return hashlib.sha256(":".join(map(str, parts)).encode()).hexdigest()


def rng(*parts):
    return random.Random(int(sha(*parts)[:16], 16))


def _polymod(values):
    gen = [0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3]
    chk = 1
    for v in values:
        top = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ v
        for i in range(5):
            chk ^= gen[i] if (top >> i) & 1 else 0
    return chk


def bech32(witver, prog):
    data = [witver]
    acc, bits = 0, 0
    for b in prog:
        acc, bits = (acc << 8) | b, bits + 8
        while bits >= 5:
            bits -= 5
            data.append((acc >> bits) & 31)
    if bits:
        data.append((acc << (5 - bits)) & 31)
    const = 1 if witver == 0 else 0x2BC830A3
    hrp = [3, 3, 0, 2, 3]
    pm = _polymod(hrp + data + [0] * 6) ^ const
    data += [(pm >> 5 * (5 - i)) & 31 for i in range(6)]
    return "bc1" + "".join(BECH[d] for d in data)


def base58check(payload):
    full = payload + hashlib.sha256(hashlib.sha256(payload).digest()).digest()[:4]
    n = int.from_bytes(full, "big")
    out = ""
    while n:
        n, r = divmod(n, 58)
        out = B58[r] + out
    return "1" * (len(full) - len(full.lstrip(b"\0"))) + out


def make_address(seed, kind="p2wpkh"):
    raw = hashlib.sha256(f"addr:{seed}".encode()).digest()
    if kind == "p2wpkh":
        return bech32(0, raw[:20])
    if kind == "p2wsh":
        return bech32(0, raw)
    if kind == "p2tr":
        return bech32(1, raw)
    if kind == "p2sh":
        return base58check(b"\x05" + raw[:20])
    return base58check(b"\x00" + raw[:20])


def pick_kind(r):
    return r.choices(["p2wpkh", "p2tr", "p2pkh", "p2sh", "p2wsh"], [46, 22, 14, 12, 6])[0]


def block_hash(h):
    return "0" * 18 + sha("block", h)[:46]


def block_time(h):
    with LOCK:
        t = STATE["times"].get(h)
    return t if t else STATE["times"][TIP0] - (TIP0 - h) * BLOCK_SECS


def tip_height():
    return STATE["tip"]


# Heights below the tip that the statistics backfill has not reached yet: a hole in the series.
NOT_READ = (700, 630)
# Heights below the tip with statistics but no coinbase data yet: the miner is not known yet.
NOT_NAMED = (400, 360)


def _behind_tip(h, span):
    first, last = span
    return STATE["tip"] - first <= h < STATE["tip"] - last


def stats_unread(h):
    return _behind_tip(h, NOT_READ)


def miner_unread(h):
    return _behind_tip(h, NOT_NAMED)


def add_block():
    with LOCK:
        STATE["tip"] += 1
        STATE["times"][STATE["tip"]] = int(time.time())
        return STATE["tip"]


def hash_to_height(hs):
    hs = hs.lower()
    if not re.match(r"^0{8}", hs):
        return None
    for h in range(STATE["tip"] + 1, STATE["tip"] - 4000, -1):
        if block_hash(h) == hs:
            return h
    return None


def tx_count(h):
    return 2800 + rng("txc", h).randint(0, 1800)


# ---------------------------------------------------------------- block totals
# Every block adds up: its transactions' vsizes are weight / 4 (below 1 MvB) and
# their fees are the block's fees. The totals are cheap (the series spans
# thousands of blocks); the per-transaction split is made only when asked for.
WEIGHT_PER_VB = 4
COINBASE_VSIZE = 210
PERCENTILES = (10, 25, 50, 75, 90)


def _draw_rate(r):
    return round(r.uniform(1, 14) ** r.uniform(1, 1.25), 2)


def _rate_profile(samples=20_000):
    """(mean, percentiles, max) of the fee rate draw, before a block's factor."""
    r = random.Random(1)
    rates = sorted(_draw_rate(r) for _ in range(samples))
    return sum(rates) / samples, [rates[samples * p // 100] for p in PERCENTILES], rates[-1]


RATE_MEAN, RATE_QUANTILES, RATE_MAX = _rate_profile()


def block_vsize(h):
    return int(tx_count(h) * rng("vsize", h).uniform(195, 215))


def fee_factor(h):
    """How expensive block `h` was, relative to the average draw."""
    return rng("factor", h).uniform(0.5, 1.4)


def block_fees(h):
    return round(fee_factor(h) * RATE_MEAN * (block_vsize(h) - COINBASE_VSIZE))


def _apportion(total, weights):
    """Integers proportional to `weights` (all positive) that add up to `total`."""
    scale = total / sum(weights)
    out = [int(w * scale) for w in weights]
    for k in range(total - sum(out)):
        out[k % len(out)] += 1
    return out


@functools.lru_cache(maxsize=64)
def block_shapes(h):
    """shape(h, i) of every transaction, scaled to the block's vsize and fees."""
    shapes = [shape(h, i) for i in range(tx_count(h))]
    fixed = {i for (sh, i) in SPECIAL.values() if sh == h} | set(big_values(h))
    for i in fixed - {0}:
        shapes[i]["fee"] = int(shapes[i]["rate"] * shapes[i]["vsize"])
    free = [s for i, s in enumerate(shapes) if i and i not in fixed]
    taken = sum(s["vsize"] for i, s in enumerate(shapes) if i == 0 or i in fixed)
    for s, vsize in zip(free, _apportion(block_vsize(h) - taken, [s["vsize"] for s in free])):
        s["vsize"] = vsize
    paid = sum(shapes[i]["fee"] for i in fixed - {0})
    for s, fee in zip(free, _apportion(block_fees(h) - paid, [s["rate"] * s["vsize"] for s in free])):
        s["fee"], s["rate"] = fee, round(fee / s["vsize"], 2)
    return shapes


def _block_stats(h, r, n):
    fees, factor = block_fees(h), fee_factor(h)
    pct = [round(q * factor, 2) for q in RATE_QUANTILES]
    # Core-style: whole-number percentiles with p10 = 0 (a sub-1 sat/vB block); no `exact` key.
    core_style = h % 7 == 3
    if core_style:
        pct = [0.0] + [float(int(p)) for p in pct[1:]]
    stats = {
        "fees": fees, "subsidy": SUBSIDY,
        "fee_rate_avg": round(fees / (block_vsize(h) - COINBASE_VSIZE), 2), "fee_rate_percentiles": pct,
        "fee_rate_min": round(factor, 2), "fee_rate_max": round(RATE_MAX * factor, 1),
        "total_out": n * r.randint(2_000_000, 9_000_000) + sum(big_values(h).values()),
        "inputs": int(n * 1.6), "outputs": int(n * 2.1),
    }
    if not core_style:
        stats["exact"] = True
    return stats


def _header_draws(h):
    """The random stream of block `h` and what its header takes from it, in drawing order."""
    r = rng("blk", h)
    return r, r.uniform(2.3, 2.7), r.randint(0, 3), r.randint(0, 2**32 - 1)


def stats_of(h):
    """BlockStats of `h`, also for the blocks whose summary leaves them out."""
    return _block_stats(h, _header_draws(h)[0], tx_count(h))


def block_summary(h):
    r, size_ratio, version, nonce = _header_draws(h)
    n = tx_count(h)
    weight = block_vsize(h) * WEIGHT_PER_VB
    size = int(weight / size_ratio)
    b = {
        "height": h, "hash": block_hash(h), "time": block_time(h), "median_time": block_time(h) - 1400,
        "version": 0x20000000 | (version << 13), "bits": "17023a04", "nonce": nonce,
        "difficulty": 1.4975e14, "merkle_root": sha("merkle", h), "tx_count": n, "size": size, "weight": weight,
    }
    if h > 0:
        b["prev_hash"] = block_hash(h - 1)
    if h < STATE["tip"]:
        b["next_hash"] = block_hash(h + 1)
    if h % 9:
        b["stats"] = _block_stats(h, r, n)
    pool = POOLS[r.randrange(len(POOLS))]
    if pool:
        b["pool"] = pool
    return b


def blocks_list(start, limit):
    start = STATE["tip"] if start is None else min(start, STATE["tip"])
    return [block_summary(h) for h in range(start, max(-1, start - limit), -1)]


# ---------------------------------------------------------------- transactions
TXIDX = {}
SPECIAL = {"coinbase": (TIP0 - 1, 0), "opreturn": (TIP0 - 1, 1), "segwit": (TIP0 - 1, 2)}
MP_TX = {}


def txid_of(h, i):
    t = sha("tx", h, i)
    TXIDX[t] = (h, i)
    return t


def shape(h, i):
    r = rng("shape", h, i)
    if i == 0:
        return {"n_in": 1, "n_out": 2, "vsize": 210, "rate": None, "kind": "coinbase"}
    if (h, i) == SPECIAL["opreturn"]:
        return {"n_in": 1, "n_out": 3, "vsize": 226, "rate": 4.2, "kind": "opreturn"}
    if (h, i) == SPECIAL["segwit"]:
        return {"n_in": 2, "n_out": 2, "vsize": 141, "rate": 16.38, "kind": "segwit"}
    n_in, n_out = r.choices([(1, 2), (1, 1), (2, 2), (1, 3), (3, 2), (2, 1), (5, 2), (1, 40)], [38, 10, 14, 8, 6, 8, 3, 1])[0]
    vsize = int(10.5 + n_in * r.uniform(58, 100) + n_out * r.uniform(31, 43))
    return {"n_in": n_in, "n_out": n_out, "vsize": vsize, "rate": round(r.uniform(1, 14) ** r.uniform(1, 1.25), 2), "kind": "std"}


TYPICAL_VALUE = 1_500_000  # median output value, sats
VALUE_SPREAD = 2.3
LARGE_SHARE = 0.0012
LARGE_VALUES = (10_000_000_000, 60_000_000_000)  # 100 to 600 BTC
MIN_VALUE = 5_000
MAX_VALUE = 200_000_000_000


def value_out_of(txid):
    """The output value of a mock transaction: log-normal with a heavy tail, the same everywhere."""
    r = rng("value", txid)
    if r.random() < LARGE_SHARE:
        low, high = LARGE_VALUES
        return int(low * (high / low) ** r.random())
    return max(MIN_VALUE, min(MAX_VALUE, int(r.lognormvariate(math.log(TYPICAL_VALUE), VALUE_SPREAD))))


# A few transactions of a block move very much; they are chosen without looking at the others.
BIG_VALUES = (10_000_000_000, 2_000_000_000_000)  # 100 to 20 000 BTC
BIG_PER_BLOCK = ((0, 1, 2, 3, 5), (20, 35, 25, 14, 6))
FIRST_PLAIN_INDEX = 3  # below it sit the coinbase and the two special transactions
SELF_SHARE = 0.35


@functools.lru_cache(maxsize=8192)
def big_values(h):
    """{index: output value} of the very large transactions of block `h`."""
    r = rng("big", h)
    low, high = BIG_VALUES
    count = r.choices(*BIG_PER_BLOCK)[0]
    return {i: int(low * (high / low) ** (r.random() ** 4)) for i in r.sample(range(FIRST_PLAIN_INDEX, tx_count(h)), count)}


@functools.lru_cache(maxsize=256)
def block_values(h):
    """Output value of every transaction of `h`; all but the coinbase add up to total_out."""
    big = big_values(h)
    r = random.Random(int(sha("vals", h)[:16], 16))
    plain = [i for i in range(1, tx_count(h)) if i not in big]
    split = _apportion(stats_of(h)["total_out"] - sum(big.values()), [r.lognormvariate(0, VALUE_SPREAD) for _ in plain])
    values = [coinbase_value(h)] * tx_count(h)
    for i, value in list(zip(plain, split)) + list(big.items()):
        values[i] = value
    return values


def value_at(h, i, txid):
    return block_values(h)[i] if i < tx_count(h) else value_out_of(txid)


def to_self_of(h, i, value):
    """What transaction `i` of block `h` sends back to a script it spends from (0 = nothing)."""
    r = rng("self", h, i)
    if i == 0 or (h, i) in SPECIAL.values() or shape(h, i)["n_out"] < 2 or r.random() >= SELF_SHARE:
        return 0
    return int(value * r.uniform(0.05, 0.95))


def coinbase_value(h):
    """What the coinbase of block `h` pays: the subsidy and the block's fees."""
    return SUBSIDY + block_fees(h)


def tx_summary(h, i):
    s = block_shapes(h)[i]
    txid = txid_of(h, i)
    out = {"txid": txid, "vsize": s["vsize"], "value_out": value_at(h, i, txid) if i else coinbase_value(h),
           "n_in": s["n_in"], "n_out": s["n_out"], "coinbase": i == 0}
    if i:
        out["fee"], out["fee_rate"] = s["fee"], s["rate"]
    return out


def block_txs(h, page, per_page):
    total = tx_count(h)
    lo = page * per_page
    return {"total": total, "page": page, "per_page": per_page, "txs": [tx_summary(h, i) for i in range(lo, min(total, lo + per_page))]}


def locate_tx(txid):
    if txid in TXIDX:
        return TXIDX[txid]
    for k, (h, i) in SPECIAL.items():
        txid_of(h, i)
    if txid in TXIDX:
        return TXIDX[txid]
    n = int(txid[:6], 16)
    h, i = TIP0 - 1 - n % 2000, 3 + int(txid[6:10], 16) % 1000
    TXIDX[txid] = (h, i)
    return h, i


def _outputs(h, i, s, value_out, txid):
    r = rng("out", h, i, txid)
    outs, left = [], value_out
    for n in range(s["n_out"]):
        v = left if n == s["n_out"] - 1 else int(left * r.uniform(0.1, 0.9))
        left -= v
        kind = pick_kind(r)
        o = {"n": n, "value": v, "address": make_address(f"{txid}:{n}", kind), "script_type": kind}
        o["spent"] = r.choices(["spent", "unspent"], [55, 45])[0]
        if o["spent"] == "spent":
            o["spent_height"] = min(STATE["tip"], h + r.randint(1, 4000))
        outs.append(o)
    if s["kind"] == "coinbase":
        outs[0].update(address=make_address("pool-payout", "p2wpkh"), script_type="p2wpkh")
        outs[1] = {"n": 1, "value": 0, "script_type": "op_return", "script_hex": "6a24aa21a9ed" + sha("wc", h)[:64], "spent": "unknown"}
    if s["kind"] == "opreturn":
        outs[1] = {"n": 1, "value": 0, "script_type": "op_return", "script_hex": "6a0b" + b"hello abyss".hex(), "spent": "unknown"}
    return outs


def _inputs(h, i, s, value_in, txid):
    if s["kind"] == "coinbase":
        return [{"is_coinbase": True, "coinbase_hex": "03" + format(h, "06x") + "2f466f756e6472792055534120506f6f6c2f" + sha("cb", h)[:24],
                 "script_type": "unknown", "sequence": 4294967295, "witness_items": 1}]
    r = rng("in", h, i, txid)
    ins, left = [], value_in
    for n in range(s["n_in"]):
        v = left if n == s["n_in"] - 1 else int(left * r.uniform(0.2, 0.7))
        left -= v
        kind = "p2wpkh" if s["kind"] == "segwit" else pick_kind(r)
        ins.append({"txid": sha("prev", txid, n), "vout": r.randint(0, 3), "value": v, "address": make_address(f"{txid}:in{n}", kind),
                    "script_type": kind, "sequence": r.choice([4294967293, 4294967295]), "is_coinbase": False,
                    "witness_items": 0 if kind in ("p2pkh", "p2sh") else 2})
    return ins


# The two coinbase ids of mainnet that two blocks hold (docs/API.md, `mined_twice_at`).
MINED_TWICE = {
    "d5d27987d2a3dfc724e359870c6644b40e497bdc0589a033220fe15429d88599": [91812, 91842],
    "e3bf3d07d4b0375638d5f1db5255fe07ba2c4cb067cd81b84ee974b6585fb468": [91722, 91880],
}


def tx_detail(txid):
    if txid in MP_TX:
        return _tx_detail(txid, MP_TX[txid], None)
    h, i = locate_tx(txid)
    d = _tx_detail(txid, block_shapes(h)[i] if i < tx_count(h) else shape(h, i), (h, i))
    if txid in MINED_TWICE:
        d["mined_twice_at"] = MINED_TWICE[txid]
    return d


def _tx_detail(txid, s, loc):
    h, i = loc if loc else (STATE["tip"], 1)
    r = rng("val", h, i, txid)
    cb = s["kind"] == "coinbase"
    value_out = coinbase_value(h) if cb else s.get("value") or (value_at(h, i, txid) if loc else value_out_of(txid))
    fee = 0 if cb else s.get("fee", int(s["rate"] * s["vsize"]))
    d = {"txid": txid, "wtxid": sha("wtx", txid), "version": 2, "locktime": 0 if cb else r.choice([0, 0, h - 1]),
         "size": int(s["vsize"] * 1.45), "vsize": s["vsize"], "weight": s["vsize"] * 4 - r.randint(0, 3),
         "value_in": value_out + fee, "value_out": value_out, "coinbase": cb}
    if not cb:
        d["fee"], d["fee_rate"] = fee, s["rate"]
    d["inputs"] = _inputs(h, i, s, value_out + fee, txid)
    d["rbf"] = any(x.get("sequence", 0) < 4294967294 for x in d["inputs"])
    d["outputs"] = _with_self(h, i, s, value_out, txid, d["inputs"]) if loc else _outputs(h, i, s, value_out, txid)
    if loc:
        d["status"] = {"confirmed": True, "height": h, "block_hash": block_hash(h), "block_time": block_time(h)}
    else:
        d["status"] = {"confirmed": False, "first_seen": int(time.time()) - 45, "replaceable": d["rbf"]}
        for o in d["outputs"]:
            o["spent"] = "unspent"
            o.pop("spent_height", None)
    return d


def _with_self(h, i, s, value_out, txid, inputs):
    """The outputs, the last of which goes back to the first input's address when `to_self_of` says so."""
    back = to_self_of(h, i, value_out) if i < tx_count(h) else 0
    if not back:
        return _outputs(h, i, s, value_out, txid)
    outs = _outputs(h, i, {**s, "n_out": s["n_out"] - 1}, value_out - back, txid)
    last = {"n": len(outs), "value": back, "address": inputs[0]["address"], "script_type": inputs[0]["script_type"], "spent": "unspent"}
    return outs + [last]


def outspends(txid):
    d = tx_detail(txid)
    res = []
    for o in d["outputs"]:
        if o["spent"] != "spent":
            never = {"unspendable": True} if o["script_type"] == "op_return" else {}
            res.append({"spent": False, **never})
            continue
        res.append({"spent": True, "height": o["spent_height"], "txid": sha("spender", txid, o["n"]), "vin": rng(txid, o["n"]).randint(0, 2)})
    return res


def tx_hex(txid):
    d = tx_detail(txid)
    body = (sha("hex", txid) * 8)[: d["size"] * 2]
    return "02000000" + "0001" + body + "00000000"


# ---------------------------------------------------------------- addresses
BUSY = make_address("busy", "p2wpkh")
PARTIAL = make_address("partial", "p2tr")
HIST = {}


def history(addr):
    if addr in HIST:
        return HIST[addr]
    r = rng("hist", addr)
    n = 600 if addr == BUSY else 40 if addr == PARTIAL else 3 + r.randint(0, 30)
    heights = sorted(r.sample(range(TIP0 - 90000, TIP0 - 3), n))
    rows, bal = [], 0
    for k, h in enumerate(heights):
        dep = k == 0 or bal < 50_000 or r.random() < 0.55
        amount = r.randint(20_000, 80_000_000) if dep else -r.randint(10_000, max(10_001, int(bal * 0.9)))
        bal += amount
        rows.append({"txid": sha("ah", addr, k), "height": h, "time": block_time(h), "delta": amount})
    rows.reverse()
    for row in rows:
        TXIDX.setdefault(row["txid"], (row["height"], 3 + int(row["txid"][:3], 16) % 2000))
    HIST[addr] = rows
    return rows


def address_info(addr, complete=True, rows=None):
    """The summary of an address; `rows` limits it to what a scan has found so far."""
    rows = history(addr) if rows is None else rows
    r = rng("ainfo", addr)
    dep = [x for x in rows if x["delta"] > 0]
    wd = [x for x in rows if x["delta"] < 0]
    funded, spent = sum(x["delta"] for x in dep), -sum(x["delta"] for x in wd)
    kind = "p2wpkh" if addr.startswith("bc1q") else "p2tr" if addr.startswith("bc1p") else "p2sh" if addr.startswith("3") else "p2pkh"
    zero = {"tx_count": 0, "funded_count": 0, "funded_sum": 0, "spent_count": 0, "spent_sum": 0, "balance": 0}
    partial = addr == PARTIAL
    scan = {"complete": complete or not partial, "scanned_heights": 120 if (complete or not partial) else 40, "total_heights": 120, "as_of_height": STATE["tip"]}
    if not partial:
        scan.update(scanned_heights=len(rows), total_heights=len(rows))
    unspent = max(1, min(25, len(dep)))
    conf = {"tx_count": len(rows), "funded_count": len(wd) + unspent, "funded_sum": funded,
            "spent_count": len(wd), "spent_sum": spent, "balance": funded - spent}
    mem = dict(zero)
    if addr == BUSY:
        mem.update(tx_count=1, funded_count=0, spent_count=1, spent_sum=21000, balance=-21000)
    return {"address": addr, "script_type": kind, "scripthash": sha("sh", addr), "confirmed": conf, "mempool": dict(mem, complete=True),
            "first_seen_height": rows[-1]["height"], "last_seen_height": rows[0]["height"], "scan": scan}


def address_txs(addr, before, limit):
    rows = history(addr)
    partial = addr == PARTIAL
    if partial and before is None:
        rows = rows[:10]
    sel = [x for x in rows if before is None or x["height"] < before]
    page = sel[:limit]
    mem = []
    if addr == BUSY and before is None:
        mem = [{"txid": sha("mem", addr), "delta": -21000}]
    out = {"txs": mem + page, "scan": address_info(addr, complete=not partial)["scan"]}
    if len(sel) > limit:
        out["next_before"] = page[-1]["height"]
    return out


def utxos(addr):
    rows = history(addr)
    info = address_info(addr)
    k = max(1, min(25, info["confirmed"]["funded_count"] - info["confirmed"]["spent_count"]))
    deps = [x for x in rows if x["delta"] > 0][:k]
    r = rng("utxo", addr)
    w = [r.random() + 0.1 for _ in deps]
    bal = max(info["confirmed"]["balance"], len(deps))
    vals = [max(546, int(bal * x / sum(w))) for x in w]
    vals[vals.index(max(vals))] += bal - sum(vals)
    return [{"txid": d["txid"], "vout": r.randint(0, 2), "value": v, "height": d["height"]} for d, v in zip(deps, vals)]


# ---------------------------------------------------------------- mempool
# (rate, vsize) of the demo pool: a quiet market below 1 sat/vB with a few high payers.
MEMPOOL_MARKET = ((50, 2_000), (20, 5_000), (10, 10_000), (5, 18_000), (3, 25_000), (2, 35_000),
                  (1, 60_000), (0.75, 40_000), (0.5, 70_000), (0.3, 110_000), (0.2, 900_000), (0.1, 2_500_000))
FEE_FLOOR = 0.1


def _median_rate(parts):
    """vsize-weighted median of one block's (rate, vsize) parts, counted from the cheap end."""
    half, seen = sum(v for _, v in parts) / 2, 0
    for rate, vsize in sorted(parts):
        seen += vsize
        if seen >= half:
            return rate
    return FEE_FLOOR


def mempool(now=None):
    now = now or time.time()
    hist = [[float(rate), vsize] for rate, vsize in MEMPOOL_MARKET]
    vsize = sum(v for _, v in hist)
    blocks, cur, left = [], None, 1_000_000
    for rate, vs in hist:
        while vs > 0 and len(blocks) < 8:
            if cur is None:
                cur = {"vsize": 0, "n_tx": 0, "total_fees": 0, "rates": [], "range": [rate, rate]}
            take = min(vs, left)
            cur["vsize"] += take
            cur["n_tx"] += int(take / 226)
            cur["total_fees"] += int(take * rate)
            cur["rates"].append((rate, take))
            cur["range"][0] = min(cur["range"][0], rate)
            vs -= take
            left -= take
            if left == 0:
                blocks.append(cur)
                cur, left = None, 1_000_000
    if cur:
        blocks.append(cur)
    proj = [{"vsize": b["vsize"], "n_tx": b["n_tx"], "total_fees": b["total_fees"], "median_fee_rate": _median_rate(b["rates"]),
             "fee_range": [round(b["range"][0], 2), round(b["range"][1], 2)]} for b in blocks]
    return {"count": int(vsize / 226), "vsize": vsize, "total_fee": sum(int(v * x) for x, v in hist), "min_fee_rate": FEE_FLOOR,
            "purge_fee_rate": FEE_FLOOR, "fee_histogram": hist, "projected_blocks": proj, "updated_at": int(now)}


def mempool_stats():
    m = mempool()
    return {k: m[k] for k in ("count", "vsize", "total_fee", "min_fee_rate")}


def fees():
    p = mempool()["projected_blocks"]
    med = [b["median_fee_rate"] for b in p] + [FEE_FLOOR] * 4
    return {"fastest": med[0], "half_hour": med[1], "hour": med[2], "economy": med[3], "minimum": FEE_FLOOR}


def mempool_recent(limit):
    out = []
    with LOCK:
        top = STATE["mp_seq"] + int(time.time() // 2) % 100000
    for k in range(limit):
        seq = top - k
        r = rng("mpt", seq)
        txid = sha("mp", seq)
        # Many small, few very large: sizes and values spread over orders of magnitude.
        vs = int(110 * 10 ** (r.random() ** 4 * 2.5))
        rate = round(FEE_FLOOR + r.random() ** 6 * 40, 3)
        MP_TX[txid] = {"n_in": r.randint(1, 3), "n_out": r.randint(1, 3), "vsize": vs, "rate": rate, "kind": "std"}
        out.append({"txid": txid, "fee": int(rate * vs), "vsize": vs, "fee_rate": rate, "value_out": value_out_of(txid), "time": int(time.time()) - k * 2 - r.randint(0, 1)})
    return out


# ---------------------------------------------------------------- search
BASE58_RE = re.compile(r"^[13][1-9A-HJ-NP-Za-km-z]{25,34}$")
BECH_RE = re.compile(r"^bc1[0-9a-z]{11,87}$", re.I)


def search(q):
    q = q.strip()
    if q.isdigit() and int(q) <= STATE["tip"]:
        return {"kind": "block", "id": q}
    if HEX64.match(q):
        q = q.lower()
        return {"kind": "block", "id": q} if hash_to_height(q) is not None else {"kind": "tx", "id": q}
    if BASE58_RE.match(q) or BECH_RE.match(q):
        return {"kind": "address", "id": q.lower() if q[:3].lower() == "bc1" else q}
    return {"kind": "none"}


# ---- /api/trace: deterministic synthetic flow graph -------------------------------------------
TRACE_FRAGMENT_NODES = 120
TRACE_MIN_DEPTH_CAP = 12  # the mock lets max_nodes (not depth) bound the size, so big graphs fill up
TRACE_MAX_NODES = 5000


def _trace_node(i, txid, kind, depth, value, flags, taint, cluster):
    return {"id": i, "kind": kind, "label": f"{kind} {i}", "txid": txid, "value": value,
            "height": TIP0 - depth, "flags": flags, "cluster": cluster, "taint": taint}


def trace_graph(txid, max_nodes=300, depth=4, direction="both"):
    """Returns (nodes, edges, truncated) for the synthetic trace of `txid` (same input -> same
    graph); truncated: the node limit left something out."""
    unlimited_nodes = int(max_nodes) == 0
    max_nodes = 500 if unlimited_nodes else max(1, min(int(max_nodes), 20_000))
    cap = TRACE_MIN_DEPTH_CAP if int(depth) == 0 else max(int(depth), TRACE_MIN_DEPTH_CAP)
    r = rng("trace", txid.lower())
    nodes = [_trace_node(0, txid.lower(), "tx", 0, tx_detail(txid.lower())["value_out"], ["source"], 1.0, 0)]
    edges, queue, depths = [], [0], {0: 0}
    qi, truncated = 0, False
    while qi < len(queue) and len(nodes) < max_nodes:
        pid = queue[qi]
        qi += 1
        pd, parent = depths[pid], nodes[pid]
        if pd >= cap or {"coinjoin", "exchange_like"} & set(parent["flags"]):
            continue
        for _ in range(r.choice([1, 2, 2, 3, 3, 4])):
            if len(nodes) >= max_nodes:
                truncated = True
                break
            i = len(nodes)
            leaf = pd + 1 >= cap or (r.random() < 0.25 and len(queue) - qi > 2)
            flags = []
            roll = r.random()
            if not leaf and roll < 0.03:
                flags.append("coinjoin")
            elif not leaf and roll < 0.05:
                flags.append("exchange_like")
            elif roll < 0.12:
                flags.append("peel")
            value = max(1000, int(parent["value"] * r.uniform(0.15, 0.95)))
            share = max(0.0, min(1.0, (parent["taint"] or 0) * r.uniform(0.4, 1.0)))
            cluster = parent["cluster"] if r.random() < 0.7 else r.randrange(40)
            kind = "utxo" if leaf else "tx"
            nodes.append(_trace_node(i, sha("trace-node", txid, i), kind, pd + 1, value, flags, share, cluster))
            depths[i] = pd + 1
            edges.append({"source": pid, "target": i, "value": value, "kind": "output", "vout": r.randrange(3),
                          "address": make_address(("trace", txid, i)), "change": r.random() < 0.2})
            if not leaf:
                queue.append(i)
        if len(nodes) > 8 and r.random() < 0.12:  # an extra funding edge: a merge, as in real flows
            src = r.randrange(len(nodes) - 1)
            if src != pid and nodes[src]["kind"] != "utxo":
                edges.append({"source": src, "target": len(nodes) - 1, "value": 1000 + r.randrange(10**6),
                              "kind": "input", "vout": 0, "address": make_address(("trace-in", txid, src)), "change": False})
    for i in queue[qi:]:
        nodes[i]["flags"] = nodes[i]["flags"] + ["frontier"]
    return nodes, edges, truncated or qi < len(queue)


def trace_fragments(nodes, edges, truncated=False):
    """Yields (graph fragment, progress) pairs: growing chunks, then one re-send with taint/cluster."""
    chunk = TRACE_FRAGMENT_NODES
    pending = {}
    for e in edges:
        pending.setdefault(max(e["source"], e["target"]) // chunk, []).append(e)
    seen_edges = 0
    for start in range(0, len(nodes), chunk):
        part = [dict(n, taint=None, cluster=None) for n in nodes[start:start + chunk]]
        part_edges = pending.get(start // chunk, [])
        seen_edges += len(part_edges)
        frontier = sum("frontier" in n["flags"] for n in nodes[:start + chunk])
        yield {"nodes": part, "edges": part_edges}, {"nodes": start + len(part), "edges": seen_edges, "frontier": frontier, "errors": 0}
    resend = TRACE_FRAGMENT_NODES * 8
    frontier = sum("frontier" in n["flags"] for n in nodes)
    last = {"nodes": len(nodes), "edges": len(edges), "frontier": frontier, "errors": 0}
    if truncated:
        last["truncated"] = True  # omitted when false, as the server does
    for start in range(0, len(nodes), resend):
        yield {"nodes": nodes[start:start + resend], "edges": []}, last


def network_info():
    h = tip_height()
    return _net.get(h, block_time(h))[0]


def network_epochs():
    h = tip_height()
    return _net.get(h, block_time(h))[1]


def network_days():
    h = tip_height()
    return _net.get(h, block_time(h))[2]
