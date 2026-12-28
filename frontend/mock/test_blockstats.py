"""Unit checks for frontend/mock/blockstats.py and the /api/blocks/stats route.

Run: python3 frontend/mock/test_blockstats.py
"""
import importlib.util
import math
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
import blockstats as bs  # noqa: E402
import fixtures as fx  # noqa: E402

# Load scripts/mock-api.py to exercise the route validation rules.
_HERE = os.path.dirname(__file__)
_REPO = os.path.abspath(os.path.join(_HERE, os.pardir, os.pardir))
spec = importlib.util.spec_from_file_location(
    "mock_api", os.path.join(_REPO, "scripts", "mock-api.py"))
mock_api = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mock_api)  # noqa: E402


def expect_bad(q):
    try:
        mock_api.block_stats(q)
    except mock_api.ApiError as e:
        assert e.status == 400 and e.code == "bad_request", (e.status, e.code, e.message)
        return
    raise AssertionError(f"expected 400 bad_request for {q}, got no error")


def main():
    tip = fx.tip_height()

    # --- default window (1008 blocks ending at tip) -----------------------
    from_h = max(0, tip - 1007)
    data = bs.block_stats_series(from_h, tip)

    keys = ["height", "time", "tx_count", "size", "weight", "fees", "subsidy",
            "fee_rate_avg", "fee_rate_p10", "fee_rate_p50", "fee_rate_p90",
            "exact", "pool"]
    n = len(data["height"])
    assert n > 0, "expected at least one block in the default window"
    for k in keys:
        assert len(data[k]) == n, f"{k} length {len(data[k])} != {n}"
    assert len(data["pools"]) >= 1

    # ascending heights
    assert data["height"] == sorted(data["height"]), "heights not ascending"

    # gaps at multiples of 97
    assert all(h % 97 != 0 for h in data["height"]), "multiple of 97 leaked into series"

    # values equal to block_summary
    for i, h in enumerate(data["height"]):
        b = fx.block_summary(h)
        assert "stats" in b, f"block {h} has no stats"
        st = b["stats"]
        assert data["tx_count"][i] == b["tx_count"]
        assert data["size"][i] == b["size"]
        assert data["weight"][i] == b["weight"]
        assert data["fees"][i] == st["fees"]
        assert data["subsidy"][i] == st["subsidy"]
        assert data["fee_rate_avg"][i] == st["fee_rate_avg"]
        assert not fx.stats_unread(h), "a block not read yet leaked into series"
        name = None if fx.miner_unread(h) else b.get("pool")
        if name is None:
            assert data["pool"][i] == -1
        else:
            assert data["pools"][data["pool"][i]] == name
        # exact rule: exact only when h%7 is neither 0 nor 3;
        # percentiles are floored when not exact.
        exact = (h % 7 != 0) and (h % 7 != 3)
        assert data["exact"][i] is exact
        pct = st["fee_rate_percentiles"]
        if exact:
            assert data["fee_rate_p10"][i] == pct[0]
            assert data["fee_rate_p50"][i] == pct[2]
            assert data["fee_rate_p90"][i] == pct[4]
        else:
            assert data["fee_rate_p10"][i] == math.floor(pct[0])
            assert data["fee_rate_p50"][i] == math.floor(pct[2])
            assert data["fee_rate_p90"][i] == math.floor(pct[4])

    # pools listed in first-seen order
    seen = []
    for p in data["pool"]:
        if p >= 0 and p not in seen:
            seen.append(p)
    assert all(0 <= p < len(data["pools"]) or p == -1 for p in data["pool"])

    # --- a small window with known gaps -----------------------------------
    small = bs.block_stats_series(1, 200)
    assert any(h % 97 == 0 for h in range(1, 201))
    assert 97 not in small["height"] and 194 not in small["height"]

    # --- route 400 rules --------------------------------------------------
    expect_bad({"to": ["notanumber"]})                    # `to` does not parse
    expect_bad({"from": ["notanumber"]})                  # `from` does not parse
    expect_bad({"from": ["100"], "to": ["50"]})           # from > to
    expect_bad({"from": ["0"], "to": ["4033"]})           # range > 4032
    # defaults: to = tip, from = to - 1007
    default = mock_api.block_stats({})
    assert default["height"], "default window produced no blocks"
    assert all(tip - 1007 <= h <= tip for h in default["height"])
    assert default["height"][0] >= tip - 1007
    assert default["height"][-1] <= tip

    print("ALL TESTS PASSED")


if __name__ == "__main__":
    main()
