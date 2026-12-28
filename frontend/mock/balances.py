"""Fixture for POST /api/balances, following docs/API.md "Point-in-time balances"."""
import fixtures as fx

MAX_ADDRESSES = 100
# PARTIAL answers incomplete this many times before its scan finishes.
PARTIAL_ROUNDS = 2
_asked = {"partial": 0}


def block_at_time(t):
    """The last block before the first one whose time is after `t`; the tip for a later `t`."""
    lo, hi = 0, fx.tip_height()
    while lo < hi:
        mid = (lo + hi + 1) // 2
        if fx.block_time(mid) <= t:
            lo = mid
        else:
            hi = mid - 1
    return lo


def _height_of(body):
    height, when = body.get("height"), body.get("time")
    if height is not None and when is not None:
        raise ValueError("give height or time, not both")
    if when is not None:
        if when < fx.block_time(0):
            raise ValueError("time is before the genesis block")
        return block_at_time(when)
    if height is None:
        return fx.tip_height()
    if height > fx.tip_height():
        raise ValueError("height is above the tip")
    return height


def _check(addresses):
    if not isinstance(addresses, list) or not 1 <= len(addresses) <= MAX_ADDRESSES:
        raise ValueError(f"give 1 to {MAX_ADDRESSES} addresses")
    seen = set()
    for a in addresses:
        if not isinstance(a, str) or not (fx.BASE58_RE.match(a) or fx.BECH_RE.match(a)):
            raise ValueError("invalid address")
        if a in seen:
            raise ValueError(f"repeated address {a}")
        seen.add(a)


def _scan(addr, rows):
    total = len(rows)
    if addr != fx.PARTIAL:
        return rows, total, total
    _asked["partial"] += 1
    done = _asked["partial"] > PARTIAL_ROUNDS
    if done:
        _asked["partial"] = 0
    read = total if done else total * _asked["partial"] // (PARTIAL_ROUNDS + 1)
    # history() is newest first: an unfinished scan has read the oldest rows only.
    return rows[total - read:], read, total


def balance_at(addr, height):
    rows, read, total = _scan(addr, fx.history(addr))
    upto = [r for r in rows if r["height"] <= height]
    funded = sum(r["delta"] for r in upto if r["delta"] > 0)
    spent = -sum(r["delta"] for r in upto if r["delta"] < 0)
    return {"address": addr, "height": height, "hash": fx.block_hash(height), "time": fx.block_time(height),
            "balance": funded - spent, "funded_sum": funded, "spent_sum": spent, "tx_count": len(upto),
            "scan": {"complete": read == total, "scanned_heights": read, "total_heights": total,
                     "as_of_height": fx.tip_height()}}


def batch(body):
    """BalancesAt for a BalancesQuery; ValueError is a 400."""
    _check(body.get("addresses"))
    height = _height_of(body)
    items = [balance_at(a, height) for a in body["addresses"]]
    return {"height": height, "hash": fx.block_hash(height), "time": fx.block_time(height),
            "total": sum(i["balance"] for i in items),
            "complete": all(i["scan"]["complete"] for i in items), "items": items}
