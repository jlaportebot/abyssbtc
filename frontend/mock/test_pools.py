"""Unit checks for frontend/mock/pools.py on the mock chain.

Run: python3 frontend/mock/test_pools.py
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import fixtures as fx  # noqa: E402
import pools  # noqa: E402

EXPECTED_POOL_KEYS = {"name", "slug", "blocks", "share", "empty_blocks", "fees",
                      "avg_fee_rate", "last_height"}


def check_slugs():
    cases = {
        "Foundry USA": "foundry-usa",
        "BTC.com": "btc-com",
        "MARA Pool": "mara-pool",
        "a--b  c": "a-b-c",
        "  leading": "leading",
        "trailing  ": "trailing",
        "---": "",
        "Unknown": "unknown",
    }
    for name, want in cases.items():
        assert pools.pool_slug(name) == want, (name, pools.pool_slug(name))


def check_window(n):
    tip = fx.tip_height()
    w = pools.pools_window(n)
    assert set(w) == {"from", "to", "blocks", "pools"}
    assert w["to"] == tip
    assert w["from"] == max(0, tip - n + 1)
    assert 0 < w["blocks"] <= n
    assert abs(sum(p["share"] for p in w["pools"]) - 100) <= 0.1
    assert sum(p["blocks"] for p in w["pools"]) == w["blocks"]
    keys = [(p["slug"] == "unknown", -p["blocks"], p["name"]) for p in w["pools"]]
    assert keys == sorted(keys), "pool order must be blocks desc, name asc, unknown last"
    for p in w["pools"]:
        assert p["slug"] == pools.pool_slug(p["name"])
        assert p["last_height"] <= tip
        assert set(p) == EXPECTED_POOL_KEYS
    return w


def check_detail(slug):
    d = pools.pool_detail(slug, 25)
    assert d["slug"] == slug
    assert d["link"] == f"https://example.com/{slug}"
    assert d["tags"] == [f"/{d['name']}/"]
    assert d["addresses"] == [fx.make_address(f"pool-{slug}", "p2wpkh")]
    assert [x["window"] for x in d["windows"]] == [144, 1008, 4032]
    assert sum(xy["blocks"] for xy in d["days"]) == d["windows"][2]["blocks"]
    days = [xy["day"] for xy in d["days"]]
    assert days == sorted(days), "days must be oldest first"
    assert days == list(range(days[0], days[-1] + 1)), "days must cover the window"
    assert len(d["blocks"]) <= 25
    assert d["blocks"][0]["height"] >= d["blocks"][-1]["height"], "blocks newest first"
    for b in d["blocks"]:
        assert set(b) - {"match_rate"} == {"height", "time", "tx_count", "fees", "avg_fee_rate"}


def check_detail_reads_each_block_once(slug):
    """Building a summary is the slow part: one detail request must not repeat any."""
    calls = []
    build = fx.block_summary
    fx.block_summary = lambda h: calls.append(h) or build(h)
    try:
        pools.pool_detail(slug, 100)
    finally:
        fx.block_summary = build
    assert len(calls) == len(set(calls)), f"{len(calls)} summaries for {len(set(calls))} blocks"


def check_audits(slug):
    d = pools.pool_detail(slug, 100)
    rated = [b for b in d["blocks"] if "match_rate" in b]
    assert 0 < len(rated) < len(d["blocks"]), f"{len(rated)} of {len(d['blocks'])} blocks audited"
    assert d["audited_blocks"] > 0 and 90 <= d["avg_match_rate"] <= 100


def main():
    check_slugs()
    w = check_window(1008)
    top = w["pools"][0]
    check_detail(top["slug"])
    check_audits(top["slug"])
    check_detail_reads_each_block_once(top["slug"])
    try:
        pools.pool_detail("unknown", 25)
    except KeyError:
        pass
    else:
        raise AssertionError("unknown slug did not raise")
    assert len(pools.pool_detail(top["slug"], 100)["blocks"]) <= 100
    assert len(pools.pool_detail(top["slug"], 1)["blocks"]) <= 1
    check_window(144)
    check_window(4032)
    print("ALL TESTS PASSED")


if __name__ == "__main__":
    main()
