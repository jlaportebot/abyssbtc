"""Fixture for GET /api/mempool/history: a plausible, deterministic day (or month)."""
import bisect
import math

import fixtures as fx

# range -> (step seconds, span seconds)
RANGES = {"2h": (10, 7200), "24h": (60, 86400), "7d": (600, 604800), "30d": (3600, 2592000)}
BANDS = [0.1, 0.2, 0.5, 1, 2, 3, 5, 8, 12, 20, 35, 60, 100, 200]
DAY_S = 86400
GAP = (0.55, 0.60)  # share of the range during which nothing was recorded


def _day(t):
    return 1 + 0.35 * math.sin(2 * math.pi * t / DAY_S) + 0.08 * math.sin(t / 700)


def _point(t, end, mp, fees):
    # Relative to the newest point, so that it equals the current figures.
    day = _day(t) / _day(end)
    vsize = int(mp["vsize"] * day)
    weights = [0] * (len(BANDS) + 1)
    for rate, size in mp["fee_histogram"]:
        weights[bisect.bisect_right(BANDS, rate)] += size
    bands = [int(vsize * w / sum(weights)) for w in weights]
    bands[weights.index(max(weights))] += vsize - sum(bands)
    rates = [round(fees[k] * day, 3) for k in ("fastest", "half_hour", "hour")]
    return [t, int(mp["count"] * day), vsize, int(mp["total_fee"] * day), mp["min_fee_rate"], *rates, bands]


def history(name, now):
    step, span = RANGES[name]
    mp, fees = fx.mempool(), fx.fees()
    end = int(now) // step * step
    start = end - span
    times = [t for t in range(start, end + step, step) if not GAP[0] <= (t - start) / span < GAP[1]]
    points = [_point(t, times[-1], mp, fees) for t in times]
    return {"range": name, "step": step, "from": times[0], "to": times[-1], "bands": BANDS, "points": points}
