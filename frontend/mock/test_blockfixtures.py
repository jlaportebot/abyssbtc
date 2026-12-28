"""The mock's blocks add up: transactions against the block totals.

Run: python3 frontend/mock/test_blockfixtures.py
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
import audit  # noqa: E402
import fixtures as fx  # noqa: E402

WEIGHT_PER_VB = 4
MAX_WEIGHT = 4_000_000
MAX_VSIZE = 1_000_000
MEDIAN_TOLERANCE = 0.1
# Recent blocks, the special-transaction block, a block without statistics
# (h % 9 == 0) and a whole-number one (h % 7 == 3).
HEIGHTS = [fx.TIP0 - k for k in range(14)] + [fx.TIP0 - 500]


def all_txs(h):
    first = fx.block_txs(h, 0, fx.tx_count(h))
    assert len(first["txs"]) == first["total"] == fx.tx_count(h)
    return first["txs"]


def check_block(h):
    b, txs = fx.block_summary(h), all_txs(h)
    assert sum(t["vsize"] for t in txs) * WEIGHT_PER_VB == b["weight"] <= MAX_WEIGHT, h
    assert all(t["vsize"] > 0 and (t["coinbase"] or t["fee"] > 0) for t in txs), h
    if "stats" not in b:
        return
    stats, paying = b["stats"], txs[1:]
    assert sum(t["fee"] for t in paying) == stats["fees"], h
    average = stats["fees"] * WEIGHT_PER_VB / (b["weight"] - txs[0]["vsize"] * WEIGHT_PER_VB)
    assert abs(stats["fee_rate_avg"] - average) <= 0.01, (h, stats["fee_rate_avg"], average)
    if stats.get("exact"):
        rates = sorted(t["fee_rate"] for t in paying)
        median = rates[len(rates) // 2]
        assert abs(stats["fee_rate_percentiles"][2] / median - 1) < MEDIAN_TOLERANCE, (h, median)


def check_detail_matches_list(h):
    for row in all_txs(h)[1:6]:
        detail = fx.tx_detail(row["txid"])
        assert (detail["vsize"], detail["fee"]) == (row["vsize"], row["fee"]), row["txid"]


def check_projected():
    for p in fx.mempool()["projected_blocks"]:
        assert p["vsize"] <= MAX_VSIZE, p
    a = audit.block_audit(fx.TIP0 - 5)
    assert a["projected_vsize"] <= MAX_VSIZE, a["projected_vsize"]


def main():
    for h in HEIGHTS:
        check_block(h)
    check_detail_matches_list(fx.TIP0 - 1)
    check_projected()
    print("ALL TESTS PASSED")


if __name__ == "__main__":
    main()
