"""Mock answers for the address page's routes (docs/API.md: flows, balance, exposure).

Everything is derived from the same history rows as /api/address, so the figures agree: flows keep
the contract's sums, `received - sent - fees` is the balance when everything is covered, and every
exposure side adds up to its total.
"""
import functools
import hashlib
import time

import fixtures as fx
import labels as L

PEERS = 90
PENDING_POLLS = 2
FLOW_STEP = 0.34
IDLE_RESET_S = 3.0
EXPOSURE_PENDING = 2
LINK_LIMIT = 400
_SEEN = {}


def _progress(key):
    """How many times `key` was asked for in a row; a pause starts over."""
    now = time.time()
    count, last = _SEEN.get(key, (0, 0.0))
    count = count + 1 if now - last < IDLE_RESET_S else 1
    _SEEN[key] = (count, now)
    return count


def _ledger(addr):
    """History rows newest first, unconfirmed first: the same rows /api/address/:addr/txs serves."""
    mem = [{"txid": fx.sha("mem", addr), "delta": -21000, "fee": 1500}] if addr == fx.BUSY else []
    return mem + fx.history(addr)


def _peers(addr):
    """Counterparty pool: a few labelled entities among plain addresses, never `addr` itself."""
    seeds = ["pool-foundry-usa", "sdn-third", "exch-01", "exch-02", "note-scam"]
    named = [a for a in map(fx.make_address, seeds) if a != addr]
    plain = [fx.make_address(f"{addr}:peer{n}", fx.pick_kind(fx.rng(addr, n))) for n in range(PEERS - len(named))]
    return plain[:2] + named[:3] + plain[2:9] + named[3:] + plain[9:]


def _split(total, parts, r):
    """`total` satoshis in `parts` positive integers."""
    weights = [r.random() + 0.2 for _ in range(parts)]
    out = [int(total * w / sum(weights)) for w in weights]
    out[0] += total - sum(out)
    return out


def _pick(r, pool, count):
    """Peers of one side, weighted to the head of the pool."""
    out = []
    while len(out) < count:
        peer = pool[min(len(pool) - 1, int(r.expovariate(1 / 12)))]
        if peer not in out:
            out.append(peer)
    return out


def _attribute(addr, row, acc):
    """Adds one transaction to the running sums, attributed as the contract says."""
    r = fx.rng("flow", addr, row["txid"])
    peers = _peers(addr)
    block_time = row.get("time") or int(time.time()) - 60
    if row["delta"] > 0:
        value, side, pool = row["delta"], "received_from", peers[:60]
        acc["received"] += value
    else:
        fee = min(row.get("fee") or 0, -row["delta"])
        value, side, pool = -row["delta"] - fee, "sent_to", peers[30:]
        acc["fees"] += fee
        acc["sent"] += value
    acc["times"].append(block_time)
    roll = r.random()
    if addr == fx.BUSY and roll < 0.04 and side == "received_from":
        acc["coinbase"] += value
        return
    if roll > 0.94:
        acc["unattributed"]["received" if side == "received_from" else "sent"] += value
        return
    chosen = _pick(r, pool, r.choice([1, 1, 2, 3]))
    for peer, amount in zip(chosen, _split(value, len(chosen), r)):
        _add_peer(acc, peer, side, amount, block_time)
    # Only a few owners spend from several addresses at once.
    together = [a for a in chosen if a in peers[:12]]
    if side == "received_from" and len(together) > 1:
        for a, b in zip(together, together[1:]):
            if peers.index(a) % 3 == peers.index(b) % 3:
                acc["pairs"][tuple(sorted((a, b)))] = acc["pairs"].get(tuple(sorted((a, b))), 0) + 1


def _add_peer(acc, address, side, amount, when):
    p = acc["peers"].setdefault(address, {"address": address, "received_from": 0, "sent_to": 0, "txs": 0,
                                          "first_time": when, "last_time": when})
    p[side] += amount
    p["txs"] += 1
    p["first_time"] = min(p["first_time"], when)
    p["last_time"] = max(p["last_time"], when)


def _groups(listed, pairs):
    """Dense group id per listed address: co-spent ones share it, directly or through others."""
    parent = {}

    def find(x):
        while parent.setdefault(x, x) != x:
            x = parent[x]
        return x

    for a, b in pairs:
        parent[find(a)] = find(b)
    ids = {}
    return {a: ids.setdefault(find(a), len(ids)) for a in listed}


def _script_type(address):
    if address.startswith("bc1q"):
        return "p2wpkh" if len(address) == 42 else "p2wsh"
    return "p2tr" if address.startswith("bc1p") else "p2sh" if address.startswith("3") else "p2pkh"


def _listing(acc, top):
    ranked = sorted(acc["peers"].values(), key=lambda p: (-(p["received_from"] + p["sent_to"]), p["address"]))
    listed, rest = ranked[:top], ranked[top:]
    groups = _groups([p["address"] for p in listed], acc["pairs"])
    for p in listed:
        r = fx.rng("peer", p["address"])
        p.update(script_type=_script_type(p["address"]), group=groups[p["address"]],
                 change=p["received_from"] == 0 and r.random() < 0.15, labels=L.labels_for(p["address"]))
    others = {"count": len(rest), "received_from": sum(p["received_from"] for p in rest),
              "sent_to": sum(p["sent_to"] for p in rest)}
    return listed, others


def flows(addr, txs=100, top=60, resolved=None):
    """AddressFlows over the newest `txs` transactions (`0` = all), `resolved` of them analysed."""
    ledger = _ledger(addr)
    rows = ledger if txs == 0 else ledger[:txs]
    total = len(rows)
    if resolved is None:
        polls = _progress(("flows", addr, txs, top))
        resolved = total if total <= 10 else int(total * FLOW_STEP * polls) + 1
    resolved = min(total, resolved)
    acc = {"received": 0, "sent": 0, "fees": 0, "coinbase": 0, "unattributed": {"received": 0, "sent": 0},
           "peers": {}, "pairs": {}, "times": []}
    for row in rows[:resolved]:
        _attribute(addr, row, acc)
    listed, others = _listing(acc, top)
    shown = {p["address"] for p in listed}
    links = [{"a": a, "b": b, "txs": n} for (a, b), n in sorted(acc["pairs"].items(), key=lambda kv: -kv[1])
             if a in shown and b in shown]
    scan = fx.address_info(addr, complete=addr != fx.PARTIAL)["scan"]
    out = {"address": addr, "txs": total, "resolved": resolved, "complete": resolved == total and scan["complete"],
           "scan": scan, "received": acc["received"], "sent": acc["sent"], "fees": acc["fees"],
           "counterparties": listed, "others": others, "coinbase": acc["coinbase"],
           "unattributed": acc["unattributed"], "links": links[:LINK_LIMIT], "links_total": len(links)}
    if acc["times"]:
        out["first_time"], out["last_time"] = min(acc["times"]), max(acc["times"])
    return out


def _height_at(when):
    """The last block with time <= `when` (mock block times only rise)."""
    lo, hi = 0, fx.tip_height()
    while lo < hi:
        mid = (lo + hi + 1) // 2
        lo, hi = (mid, hi) if fx.block_time(mid) <= when else (lo, mid - 1)
    return lo


def balance(addr, height=None, when=None):
    """BalanceAt after the block at `height`, or the last block not after `when`."""
    if height is None:
        height = fx.tip_height() if when is None else _height_at(when)
    rows = [x for x in fx.history(addr) if x["height"] <= height]
    funded = sum(x["delta"] for x in rows if x["delta"] > 0)
    spent = -sum(x["delta"] for x in rows if x["delta"] < 0)
    return {"address": addr, "height": height, "hash": fx.block_hash(height), "time": fx.block_time(height),
            "balance": funded - spent, "funded_sum": funded, "spent_sum": spent, "tx_count": len(rows),
            "scan": fx.address_info(addr, complete=addr != fx.PARTIAL)["scan"]}


_ENTITIES = [("exch-01", "exchange", 1), ("exch-02", "exchange", 2), ("sdn-third", "sanctioned", 2),
             ("pool-foundry-usa", "mining_pool", 3), ("note-scam", "scam", 3)]
_OTHER_KEYS = ["self", "coinbase", "coinjoin", "exchange_like", "unspent", "fees", "frontier", "errors", "burned"]


def _other_weights(outgoing, depth):
    base = {"self": 4, "coinbase": 0 if outgoing else 6, "coinjoin": 3, "exchange_like": 7,
            "unspent": 9 if outgoing else 0, "fees": 1 if outgoing else 0, "frontier": 120 // depth, "errors": 0, "burned": 0}
    return [base[k] for k in _OTHER_KEYS]


def _entities(addr, outgoing, depth, amounts, r):
    out = []
    for (seed, category, hops), amount in zip(_ENTITIES, amounts):
        address = fx.make_address(seed)
        if hops > depth or not amount or address == addr:
            continue
        out.append({"label": L.labels_for(address)[0], "address": address,
                    "direct": amount if hops == 1 else 0, "indirect": 0 if hops == 1 else amount, "hops": hops,
                    "path": [fx.sha("path", addr, outgoing, seed, n) for n in range(hops)]})
    return sorted(out, key=lambda e: -(e["direct"] + e["indirect"]))


def _categories(entities):
    cats = {}
    for e in entities:
        c = cats.setdefault(e["label"]["category"], {"category": e["label"]["category"], "direct": 0, "indirect": 0})
        c["direct"] += e["direct"]
        c["indirect"] += e["indirect"]
    return sorted(cats.values(), key=lambda c: L.CATS.index(c["category"]))


def _side(addr, rows, outgoing, depth, txs):
    """One ExposureSide: the starting amount split over entities and the unlabelled parts."""
    picked = [x for x in rows if (x["delta"] < 0) == outgoing]
    total = sum(abs(x["delta"]) for x in picked[:txs])
    r = fx.rng("exposure", addr, outgoing)
    reached = [w if hops <= depth and fx.make_address(seed) != addr else 0
               for (seed, _, hops), w in zip(_ENTITIES, [22, 9, 4, 6, 2])]
    weights = reached + _other_weights(outgoing, depth)
    amounts = [total * w // sum(weights) for w in weights]
    amounts[len(_ENTITIES) + _OTHER_KEYS.index("frontier")] += total - sum(amounts)
    entities = _entities(addr, outgoing, depth, amounts, r)
    return {"total": total, "txs": len(picked[:txs]), "all_txs": len(picked) <= txs, "entities": entities,
            "categories": _categories(entities), "other": dict(zip(_OTHER_KEYS, amounts[len(_ENTITIES):]))}


def exposure(addr, direction="both", depth=3, txs=25):
    """Exposure, or None while the first requests are still "computing" (202)."""
    if _progress(("exposure", addr, depth, txs)) <= EXPOSURE_PENDING:
        return None
    rows = fx.history(addr)
    out = {"address": addr, "height": fx.tip_height(), "depth": depth, "txs": txs, "nodes": 40 * depth * depth,
           "complete": depth < 4, "elapsed_ms": 1200 * depth}
    if direction in ("incoming", "both"):
        out["incoming"] = _side(addr, rows, False, depth, txs)
    if direction in ("outgoing", "both"):
        out["outgoing"] = _side(addr, rows, True, depth, txs)
    return out


def _double_sha(data):
    return hashlib.sha256(hashlib.sha256(data).digest()).digest()


@functools.lru_cache(maxsize=16)
def _merkle_levels(height):
    """Every level of block `height`'s merkle tree, leaves first, in internal byte order."""
    level = [bytes.fromhex(fx.txid_of(height, i))[::-1] for i in range(fx.tx_count(height))]
    levels = [level]
    while len(level) > 1:
        level = [_double_sha(level[i] + level[min(i + 1, len(level) - 1)]) for i in range(0, len(level), 2)]
        levels.append(level)
    return levels


def merkle_root(height):
    """The root over the block's mock txids, display order."""
    return _merkle_levels(height)[-1][0][::-1].hex()


def proof(txid):
    """GET /api/tx/:txid/proof for a confirmed mock transaction, else None."""
    height, pos = fx.locate_tx(txid)
    if pos >= fx.tx_count(height) or fx.txid_of(height, pos) != txid:
        return None
    branch = []
    at = pos
    for level in _merkle_levels(height)[:-1]:
        branch.append(level[min(at ^ 1, len(level) - 1)][::-1].hex())
        at //= 2
    return {"height": height, "block_hash": fx.block_hash(height), "merkle_root": merkle_root(height),
            "pos": pos, "merkle": branch}


def block_links(height, n):
    """In-block spends of mock block `height`: ascending unique (parent, child) pairs."""
    r = fx.rng("links", height)
    pairs = set()
    for child in range(2, n):
        if r.random() < 0.12:
            pairs.add((r.randrange(max(1, child - 40), child), child))
    return sorted(pairs)
