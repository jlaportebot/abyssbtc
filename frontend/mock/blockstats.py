"""Block statistics series for the mock API (/api/blocks/stats).

Builds the BlockStatsSeries JSON from :func:`fixtures.block_summary` so that
/api/block/:h and the series agree (same tx_count, size, weight, fees,
fee_rate_avg, percentiles and pool). Exercises edge cases: heights divisible by
7 are not exact with whole-number (floored) percentiles, heights divisible by 97
are absent (a gap), as is a longer stretch not read yet, and some blocks have no pool (-1).
"""
import math

import fixtures as fx


def block_stats_series(from_h: int, to_h: int) -> dict:
    """Return the BlockStatsSeries payload for heights from_h..to_h inclusive.

    Heights ascend and may have gaps; every array has the same length. `pool`
    indexes `pools` (-1 = unknown).
    """
    heights, times, tx_count, size, weight = [], [], [], [], []
    fees, subsidy, fee_rate_avg = [], [], []
    fee_rate_p10, fee_rate_p50, fee_rate_p90 = [], [], []
    exact, pool = [], []
    pools = []
    pool_index = {}

    for h in range(from_h, to_h + 1):
        if h % 97 == 0 or fx.stats_unread(h):
            continue  # absent: a gap in the series
        b = fx.block_summary(h)
        if "stats" not in b:
            continue  # no statistics available for this height
        st = b["stats"]
        pct = list(st["fee_rate_percentiles"])
        # A block is exact only when block_summary marks it exact and it is not
        # one of the whole-number (h % 7 == 0) Core-style truncation blocks.
        is_exact = st.get("exact") is True and h % 7 != 0
        if not is_exact:
            pct = [math.floor(p) for p in pct]
        name = None if fx.miner_unread(h) else b.get("pool")
        if name is None:
            p = -1
        elif name not in pool_index:
            pool_index[name] = len(pools)
            pools.append(name)
            p = pool_index[name]
        else:
            p = pool_index[name]
        heights.append(h)
        times.append(b["time"])
        tx_count.append(b["tx_count"])
        size.append(b["size"])
        weight.append(b["weight"])
        fees.append(st["fees"])
        subsidy.append(st["subsidy"])
        fee_rate_avg.append(st["fee_rate_avg"])
        fee_rate_p10.append(pct[0])
        fee_rate_p50.append(pct[2])
        fee_rate_p90.append(pct[4])
        exact.append(is_exact)
        pool.append(p)

    return {
        "height": heights, "time": times, "tx_count": tx_count, "size": size,
        "weight": weight, "fees": fees, "subsidy": subsidy,
        "fee_rate_avg": fee_rate_avg,
        "fee_rate_p10": fee_rate_p10, "fee_rate_p50": fee_rate_p50,
        "fee_rate_p90": fee_rate_p90, "exact": exact, "pool": pool,
        "pools": pools,
    }
