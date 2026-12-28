#!/usr/bin/env python3
"""Unit tests for frontend/mock/audit.py.

  python3 frontend/mock/test_audit.py
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit as au  # noqa: E402
import fixtures as fx  # noqa: E402

failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def approx(a, b, msg):
    check(abs(a - b) < 1e-9, f"{msg}: {a!r} != {b!r}")


# ---------------------------------------------------------------- shape rules
tip = fx.tip_height()
for h in (tip, tip - 5, tip - 20):
    a = au.block_audit(h)
    check(a is not None, f"h={h} (>= tip-20) should have an audit")
    if a is None:
        continue
    check(a["height"] == h, f"h={h}: height")
    check(a["hash"] == fx.block_hash(h), f"h={h}: hash")
    check(a["projected_at"] == fx.block_time(h) - 2, f"h={h}: projected_at")
    check(a["audited_at"] == fx.block_time(h) + 1, f"h={h}: audited_at")
    check(a["audited_at"] - a["projected_at"] == 3, f"h={h}: 3 s projection gap")

    n = fx.tx_count(h)
    check(a["mined_txs"] == n - 1, f"h={h}: mined_txs = tx_count - 1")

    np_ = [i for i in range(10, n, 10)]
    check(a["not_projected"] == np_, f"h={h}: not_projected every 10th below tx_count")
    check(a["unseen"] == [i for i in range(50, n, 50)], f"h={h}: unseen every 50th")
    check(set(a["unseen"]).issubset(set(np_)), f"h={h}: unseen subset of not_projected")

    check(a["missing_count"] == 37, f"h={h}: missing_count 37")
    check(len(a["missing"]) == 37, f"h={h}: 37 missing entries")
    rates = [m["fee_rate"] for m in a["missing"]]
    check(rates == sorted(rates, reverse=True), f"h={h}: missing highest fee rate first")
    for k, m in enumerate(a["missing"]):
        check(m["txid"] == fx.sha("missing", h, k), f"h={h}: missing[{k}] txid")
        check(m["vsize"] == 110 + 7 * k, f"h={h}: missing[{k}] vsize")
        check(m["fee_rate"] == round(60.0 - 1.25 * k, 2), f"h={h}: missing[{k}] fee_rate")
    check(a["matched_txs"] == a["mined_txs"] - len(np_), f"h={h}: matched_txs")
    check(a["projected_txs"] == a["matched_txs"] + 37, f"h={h}: projected_txs")

    matched_positions = [i for i in range(1, n) if i not in set(np_)]
    matched_vsize = sum(fx.block_shapes(h)[i]["vsize"] for i in matched_positions)
    missing_vsize = sum(m["vsize"] for m in a["missing"])
    approx(a["projected_vsize"], matched_vsize + missing_vsize, f"h={h}: projected_vsize")
    approx(a["match_rate"],
           round(100.0 * matched_vsize / a["projected_vsize"], 2), f"h={h}: match_rate")
    matched_fees = sum(fx.block_shapes(h)[i]["fee"]
                       for i in matched_positions)
    missing_fees = sum(int(m["fee_rate"] * m["vsize"]) for m in a["missing"])
    approx(a["projected_fees"], matched_fees + missing_fees, f"h={h}: projected_fees")

    # exact key set
    want_keys = {
        "height", "hash", "projected_at", "audited_at", "projected_txs",
        "projected_vsize", "projected_fees", "mined_txs", "matched_txs",
        "match_rate", "missing_count", "missing", "not_projected", "unseen",
    }
    check(set(a.keys()) == want_keys, f"h={h}: key set {sorted(a.keys())}")

# older blocks have no audit
for h in (tip - 21, tip - 40, tip - 200, 0 if tip < 200 else tip - 1000):
    check(au.block_audit(h) is None, f"h={h} (< tip-20) should have no audit")

# key set / ordering on one full example
a = au.block_audit(tip)
check(isinstance(a["match_rate"], float), "match_rate is a float")
check(isinstance(a["projected_fees"], int), "projected_fees is an int")
check(isinstance(a["not_projected"], list) and a["not_projected"] == sorted(a["not_projected"]),
      "not_projected ascending")
check(a["unseen"] == sorted(a["unseen"]), "unseen ascending")

if failures:
    for m in failures:
        print("FAIL:", m)
    sys.exit(1)
print("audit OK")
sys.exit(0)
