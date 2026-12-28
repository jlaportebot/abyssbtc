"""Unconfirmed transactions in their packages, and replacements (/api/tx/:txid `mempool`,
/api/tx/:txid/replacements, /api/mempool/replacements).

The demo ids: PACKAGE has a parent that a child pays for, a grandchild and a cheap sibling beyond
the projected blocks. RBF is a payment replaced twice; MINED was replaced by a transaction that is
in a block, taking the child EVICTED with it; the rest fill the table of the newest replacements.
"""
import copy
import time

import fixtures as fx

FLOOR = 0.1
BLOCK_VSIZE = 1_000_000
MAX_PROJECTED = 8
KEPT_S = 7 * 86400
PACKAGE_ROWS = 50
FILLER = 12
FILLER_EVERY_S = 137
START = int(time.time())

PACKAGE = {name: fx.sha("pkg", name) for name in ("parent", "child", "grandchild", "sibling")}
# The parent and the child that pays for it are picked together, at the rate of both.
PAIR_RATE = round((24 + 300) / (200 + 150), 3)
# name: (fee, vsize, effective rate, parent)
MEMBERS = {
    "parent": (24, 200, PAIR_RATE, None),
    "child": (300, 150, PAIR_RATE, "parent"),
    "grandchild": (45, 300, 0.15, "child"),
    "sibling": (7, 140, 0.05, "parent"),
}
RBF = [fx.sha("rbf", k) for k in range(3)]
MINED = [fx.sha("rbf-mined", 0), fx.txid_of(fx.TIP0 - 3, 9)]
EVICTED = fx.sha("rbf-evicted", 0)


# The parent's output each member spends.
SPENT_VOUT = {"child": 0, "grandchild": 0, "sibling": 1}


def _register():
    for name, (fee, vsize, _, _) in MEMBERS.items():
        fx.MP_TX[PACKAGE[name]] = {"n_in": 1, "n_out": 2, "vsize": vsize, "rate": round(fee / vsize, 2), "fee": fee, "kind": "std"}


_register()


def _version(txid, fee, vsize, value_out, first_seen, state, **extra):
    return {"txid": txid, "fee": fee, "vsize": vsize, "fee_rate": round(fee / vsize, 2), "value_out": value_out,
            "first_seen": first_seen, "signalled": True, "state": state, **extra}


def _replaced(txid, fee, vsize, value_out, first_seen, by, at, **extra):
    return _version(txid, fee, vsize, value_out, first_seen, "replaced", replaced_at=at, replaced_by=by, **extra)


def _rbf_chain():
    a, b, c = RBF
    fx.MP_TX[c] = {"n_in": 1, "n_out": 2, "vsize": 141, "rate": 12.0, "fee": 1692, "value": 4_998_308, "kind": "std"}
    return [_version(c, 1692, 141, 4_998_308, START - 240, "pool"),
            _replaced(b, 564, 141, 4_999_436, START - 900, c, START - 240),
            _replaced(a, 212, 141, 4_999_788, START - 2400, b, START - 900)]


def _mined_chain():
    old, new = MINED
    d = fx.tx_detail(new)
    first = d["status"]["block_time"] - 300
    fee = max(100, d["fee"] // 3)
    return [_version(new, d["fee"], d["vsize"], d["value_out"], first, "mined"),
            _replaced(old, fee, d["vsize"], d["value_out"] + d["fee"] - fee, first - 600, new, first)]


def _filler():
    """One replacement every FILLER_EVERY_S, newest first."""
    out = []
    for k in range(FILLER):
        r = fx.rng("filler", k)
        old, new = fx.sha("rbf-old", k), fx.sha("rbf-new", k)
        vsize, fee = r.randint(110, 700), r.randint(150, 2000)
        higher, value = fee + r.randint(150, 9000), r.randint(10_000, 900_000_000)
        at = START - 30 - k * FILLER_EVERY_S
        fx.MP_TX[new] = {"n_in": 1, "n_out": 2, "vsize": vsize, "rate": round(higher / vsize, 2), "fee": higher, "value": value, "kind": "std"}
        out.append([_version(new, higher, vsize, value, at, "pool"),
                    {**_replaced(old, fee, vsize, value + higher - fee, at - 400, new, at), "signalled": bool(k % 4)}])
    return out


def chains():
    """Every recorded chain of versions, each newest first."""
    return [_rbf_chain(), _mined_chain(), *_filler()]


def _evicted():
    old, new = MINED
    at = _mined_chain()[1]["replaced_at"]
    return _replaced(EVICTED, 420, 180, 90_000, at - 200, new, at, evicted_with=old)


def replacements(txid):
    """The answer of /api/tx/:txid/replacements."""
    if txid == EVICTED:
        return {"replaced_by": MINED[1], "current": MINED[1], "versions": [_evicted()]}
    for chain in chains():
        asked = next((v for v in chain if v["txid"] == txid), None)
        if asked:
            by = {"replaced_by": asked["replaced_by"]} if "replaced_by" in asked else {}
            return {**by, "current": chain[0]["txid"], "versions": chain}
    return {"current": txid, "versions": []}


def replaced_by(txid):
    """The transaction that pushed `txid` out of the pool, or None."""
    return replacements(txid).get("replaced_by")


def newest(limit):
    pairs = [{"at": old["replaced_at"], "old": old, "new": new} for chain in chains() for new, old in zip(chain, chain[1:])]
    pairs.sort(key=lambda p: -p["at"])
    return {"replacements": pairs[:limit], "since": START - KEPT_S}


# ---------------------------------------------------------------- the pool
def position(rate):
    """(projected block, vsize ahead) of a rate in the mock's market, None beyond the blocks."""
    ahead = sum(vsize for r, vsize in fx.MEMPOOL_MARKET if r > rate)
    block = ahead // BLOCK_VSIZE
    return (block, ahead) if rate >= FLOOR and block < MAX_PROJECTED else None


def _relatives(name):
    """(ancestors, descendants) of a member, each parents before children."""
    ancestors, at = [], MEMBERS[name][3]
    while at:
        ancestors.insert(0, at)
        at = MEMBERS[at][3]
    descendants, frontier = [], [name]
    while frontier:
        frontier = [n for n, m in MEMBERS.items() if m[3] in frontier]
        descendants += frontier
    return ancestors, descendants


def _sum(names):
    return {"count": len(names), "vsize": sum(MEMBERS[n][1] for n in names), "fees": sum(MEMBERS[n][0] for n in names)}


def _row(name, relation):
    fee, vsize, _, _ = MEMBERS[name]
    return {"txid": PACKAGE[name], "relation": relation, "fee": fee, "vsize": vsize, "fee_rate": round(fee / vsize, 2)}


def mempool_info(txid, fee_rate):
    """The `mempool` object of an unconfirmed transaction."""
    name = next((n for n, t in PACKAGE.items() if t == txid), None)
    ancestors, descendants = _relatives(name) if name else ([], [])
    effective = MEMBERS[name][2] if name else fee_rate
    at = position(effective)
    rows = [_row(n, "ancestor") for n in ancestors] + [_row(n, "descendant") for n in descendants]
    where = {"block": at[0], "vsize_ahead": at[1]} if at else {}
    return {"effective_fee_rate": effective, **where, "ancestors": _sum(ancestors), "descendants": _sum(descendants),
            "package": rows[:PACKAGE_ROWS], "package_total": len(rows)}


_FIRST_BUILT = {}


def _base(name):
    """A member's transaction as first built: the mock's pool values would move with the tip."""
    txid = PACKAGE[name]
    if txid not in _FIRST_BUILT:
        _FIRST_BUILT[txid] = fx.tx_detail(txid)
    return copy.deepcopy(_FIRST_BUILT[txid])


def _spend_parent(d, name):
    """Makes the input of a member the parent's output it spends, and its outputs add up again."""
    parent, vout = MEMBERS[name][3], SPENT_VOUT[name]
    source = _linked(_base(parent), parent)["outputs"][vout]
    taken = {k: source[k] for k in ("value", "address", "script_type")}
    d["inputs"][0].update(taken, txid=PACKAGE[parent], vout=vout)
    total = source["value"] - d["fee"]
    first = total // 3
    d["outputs"][0]["value"], d["outputs"][1]["value"] = first, total - first
    d["value_in"], d["value_out"] = source["value"], total


def _linked(d, name):
    """`d` of the member `name` with what it spends and what of it is spent in the pool."""
    if MEMBERS[name][3]:
        _spend_parent(d, name)
    for child, member in MEMBERS.items():
        if member[3] == name:
            d["outputs"][SPENT_VOUT[child]].update(spent="spent", spent_by={"txid": PACKAGE[child], "vin": 0})
    return d


def outspends(txid):
    """/api/tx/:txid/outspends; a spender in the pool has no height."""
    name = next((n for n, t in PACKAGE.items() if t == txid), None)
    if not name:
        return fx.outspends(txid)
    outputs = _linked(_base(name), name)["outputs"]
    return [{"spent": True, **o["spent_by"]} if "spent_by" in o else {"spent": False} for o in outputs]


def tx_detail(txid):
    """/api/tx/:txid: None for a replaced transaction, else with `mempool` while unconfirmed."""
    if replaced_by(txid):
        return None
    chains()  # the pool's versions are registered on the way
    d = fx.tx_detail(txid)
    if d["status"]["confirmed"]:
        return d
    name = next((n for n, t in PACKAGE.items() if t == txid), None)
    if name:
        d = _linked(_base(name), name)
    d["mempool"] = mempool_info(txid, d["fee_rate"])
    return d
