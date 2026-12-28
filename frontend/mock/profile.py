"""Block profiles, their series and the large transfers (/api/block/:id/profile, /api/blocks/profile,
/api/transfers).

A profile is split from the block's statistics, so the two agree: the output values add up to
total_out plus the coinbase, the input values to total_out plus the fees, and the age bands to the
inputs. The largest transfers are the block's own transactions.
"""
import functools
import math
import time

import fixtures as fx

SATS_PER_BTC = 100_000_000
BANDS = 8
# A typical age in days of a coin of each band, for coin days destroyed.
BAND_DAYS = (0.2, 3, 17, 90, 260, 500, 1200, 2400)
BAND_COUNT_WEIGHTS = (38, 24, 15, 11, 6, 3, 2, 1)
BAND_VALUE_WEIGHTS = (44, 21, 12, 10, 6, 4, 2, 1)
OUTPUT_TYPES = (("p2wpkh", 45), ("p2tr", 23), ("p2sh", 12), ("p2pkh", 11), ("p2wsh", 5), ("op_return", 2), ("p2a", 3))
INPUT_TYPES = (("p2wpkh", 49), ("p2tr", 21), ("p2sh", 13), ("p2pkh", 9), ("p2wsh", 6), ("p2a", 2))
# Types only some blocks have, each in about one block of RARE_ONE_IN.
RARE_TYPES = ("p2pk", "multisig", "unknown")
RARE_ONE_IN = 4
RARE_WEIGHT = 0.3
# Now and then a block is full of anchor outputs.
ANCHOR_BURST_ONE_IN = 150
ANCHOR_BURST = 60
# An anchor carries next to nothing.
ANCHOR_SATS = 240
OP_RETURN_BYTES = (22, 70)
BACKFILL_BLOCKS = 1008
TRANSFER_BLOCKS = 144
LARGEST = 20
CANDIDATES = 60
MAX_RANGE = 4032
PENDING = set()
MEMPOOL_ROWS = 8
MEMPOOL_EVERY_S = 4


def known(h):
    """Whether the backfill has read block `h` by itself (newest blocks, with a hole)."""
    return fx.tip_height() - BACKFILL_BLOCKS < h <= fx.tip_height() and not fx.stats_unread(h)


def ready(h):
    """True when `h` can be answered now; the first request for an unread block only starts it."""
    if known(h) or h in PENDING:
        return True
    PENDING.add(h)
    return False


def _weights(h, r, base):
    """`base` weights that drift over the chain and jitter from block to block."""
    return [w * (1 + 0.3 * math.sin(h / 113 + k * 1.7)) * r.uniform(0.8, 1.2) for k, w in enumerate(base)]


def _mix(h, base):
    """The type weights of one block: the usual ones, the rare ones now and then."""
    r = fx.rng("mix", h)
    burst = ANCHOR_BURST if r.randrange(ANCHOR_BURST_ONE_IN) == 0 else 1
    usual = tuple((name, weight * (burst if name == "p2a" else 1)) for name, weight in base)
    return usual + tuple((name, RARE_WEIGHT) for name in RARE_TYPES if r.randrange(RARE_ONE_IN) == 0)


def _scripts(h, r, mix, count, value):
    counts = fx._apportion(count, _weights(h, r, [w for _, w in mix]))
    paying = [k for k, (name, _) in enumerate(mix) if name not in ("op_return", "p2a")]
    anchors = {k: counts[k] * ANCHOR_SATS for k, (name, _) in enumerate(mix) if name == "p2a"}
    split = fx._apportion(value - sum(anchors.values()), _weights(h, r, [mix[k][1] for k in paying]))
    values = dict(zip(paying, split)) | anchors
    rows = [{"script_type": name, "count": counts[k], "value": values.get(k, 0)} for k, (name, _) in enumerate(mix)]
    return sorted((row for row in rows if row["count"] or row["value"]), key=lambda row: -row["count"])


@functools.lru_cache(maxsize=8192)
def totals(h):
    """Everything of a profile except the largest transfers."""
    st, r = fx.stats_of(h), fx.rng("profile", h)
    n = fx.tx_count(h)
    outputs = _scripts(h, r, _mix(h, OUTPUT_TYPES), st["outputs"], st["total_out"] + fx.coinbase_value(h))
    inputs = _scripts(h, r, _mix(h, INPUT_TYPES), st["inputs"], st["total_out"] + st["fees"])
    counts = fx._apportion(st["inputs"], _weights(h, r, BAND_COUNT_WEIGHTS))
    # Now and then old coins wake up.
    boost = 25 if r.random() < 0.03 else 1
    values = fx._apportion(st["total_out"] + st["fees"], _weights(h, r, BAND_VALUE_WEIGHTS[:-1] + (BAND_VALUE_WEIGHTS[-1] * boost,)))
    carriers = sum(row["count"] for row in outputs if row["script_type"] == "op_return")
    return {
        "outputs": outputs, "inputs": inputs, "op_return_bytes": carriers * r.randint(*OP_RETURN_BYTES),
        "segwit_txs": int((n - 1) * r.uniform(0.82, 0.93)), "rbf_txs": int((n - 1) * r.uniform(0.55, 0.75)), "tx_count": n,
        "coin_days_destroyed": round(sum(v / SATS_PER_BTC * d for v, d in zip(values, BAND_DAYS)), 2),
        "age_bands": [{"count": c, "value": v} for c, v in zip(counts, values)],
    }


def _candidates(h, min_moved):
    """(moved, index, value, to_self) of the transactions of `h` that move at least `min_moved`,
    largest first; at most LARGEST."""
    if min_moved >= fx.BIG_VALUES[0]:
        pool = fx.big_values(h).items()
    else:
        values = fx.block_values(h)
        pool = [(i, values[i]) for i in sorted(range(1, len(values)), key=lambda i: -values[i])[:CANDIDATES]]
    rows = [(value - fx.to_self_of(h, i, value), i, value) for i, value in pool]
    top = sorted((row for row in rows if row[0] >= min_moved), key=lambda row: (-row[0], row[1]))[:LARGEST]
    return [(moved, i, value, value - moved) for moved, i, value in top]


def _facts(h, i):
    """Fee, vsize and input and output counts, as /api/tx says them."""
    big = i in fx.big_values(h)
    s = fx.shape(h, i) if big else fx.block_shapes(h)[i]
    fee = int(s["rate"] * s["vsize"]) if big else s["fee"]
    return {"fee": fee, "vsize": s["vsize"], "n_in": s["n_in"], "n_out": s["n_out"]}


def largest(h, min_moved=0):
    return [{"txid": fx.txid_of(h, i), "value_out": value, "to_self": to_self, **_facts(h, i)}
            for _, i, value, to_self in _candidates(h, min_moved)]


def profile(h):
    """BlockProfile of block `h`."""
    return {"height": h, "hash": fx.block_hash(h), "time": fx.block_time(h), **totals(h), "largest": largest(h)}


def _script_columns(rows, types, side, key):
    table = [{x["script_type"]: x[key] for x in row[side]} for row in rows]
    return [[t.get(name, 0) for t in table] for name in types]


def series(from_h, to_h):
    """The parallel arrays of /api/blocks/profile; unread blocks are absent."""
    heights = [h for h in range(from_h, to_h + 1) if known(h)]
    rows = [totals(h) for h in heights]
    count = {}
    for row in rows:
        for side in ("outputs", "inputs"):
            for x in row[side]:
                count[x["script_type"]] = count.get(x["script_type"], 0) + (x["count"] if side == "outputs" else 0)
    types = sorted(count, key=lambda name: -count[name])
    out = {"height": heights, "time": [fx.block_time(h) for h in heights], "script_types": types}
    for key in ("coin_days_destroyed", "op_return_bytes", "segwit_txs", "rbf_txs", "tx_count"):
        out[key] = [row[key] for row in rows]
    for side in ("outputs", "inputs"):
        for key in ("count", "value"):
            out[f"{side}_{key}"] = _script_columns(rows, types, side, key)
    for key in ("value", "count"):
        out[f"age_{key}"] = [[row["age_bands"][b][key] for row in rows] for b in range(BANDS)]
    return out


def counts():
    """What /api/stats reports about the profiles."""
    tip = fx.tip_height()
    first = max(0, tip - BACKFILL_BLOCKS + 1)
    return {"from": first, "to": tip, "known": sum(map(known, range(first, tip + 1)))}


# ---------------------------------------------------------------- large transfers
def _pool_transfer(seq):
    """One large transaction waiting in the mock's pool; /api/tx knows it."""
    r = fx.rng("mpbig", seq)
    txid = fx.sha("mpbig", seq)
    low, high = fx.BIG_VALUES
    value = int(low * (high / low) ** (r.random() ** 3)) if seq % 3 else int(r.uniform(1.5, 90) * SATS_PER_BTC)
    s = {"n_in": r.randint(1, 4), "n_out": r.randint(1, 3), "vsize": r.randint(140, 900),
         "rate": round(r.uniform(0.3, 25), 2), "kind": "std", "value": value}
    fx.MP_TX[txid] = s
    fee = int(s["rate"] * s["vsize"])
    return {"txid": txid, "value_out": value, "moved": value, "fee": fee, "fee_rate": s["rate"], "vsize": s["vsize"],
            "n_in": s["n_in"], "n_out": s["n_out"], "time": seq * MEMPOOL_EVERY_S}


def _pool_transfers(min_value):
    newest = int(time.time() // MEMPOOL_EVERY_S)
    rows = [_pool_transfer(newest - k) for k in range(MEMPOOL_ROWS)]
    return [row for row in rows if row["moved"] >= min_value]


def _block_rows(h, min_value):
    out = []
    for moved, i, value, to_self in _candidates(h, min_value):
        facts = _facts(h, i)
        out.append({"txid": fx.txid_of(h, i), "value_out": value, "to_self": to_self, "moved": moved,
                    "fee_rate": round(facts["fee"] / facts["vsize"], 2), "time": fx.block_time(h),
                    "height": h, "block_hash": fx.block_hash(h), **facts})
    return out


def transfers(min_value, scope, limit):
    """LargeTransfers: unconfirmed first, then the newest blocks, each by `moved`."""
    tip = fx.tip_height()
    first = max(0, tip - TRANSFER_BLOCKS + 1)
    rows = _pool_transfers(min_value) if scope != "blocks" else []
    heights = [h for h in range(tip, first - 1, -1) if known(h)]
    for h in heights if scope != "mempool" else []:
        if len(rows) >= limit:
            break
        rows += _block_rows(h, min_value)
    return {"min_value": min_value, "scope": scope, "blocks_from": first, "blocks_to": tip,
            "blocks_known": len(heights), "transfers": rows[:limit]}
