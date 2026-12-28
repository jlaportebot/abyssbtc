"""Invariants of the mock's block profiles and large transfers (contracts 1 and 2).

Run: python3 frontend/mock/test_profile.py
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
import fixtures as fx  # noqa: E402
import profile as pf  # noqa: E402

BTC = 100_000_000


def check_block(h):
    p, st = pf.profile(h), fx.block_summary(h).get("stats") or fx.stats_of(h)
    coinbase = fx.block_txs(h, 0, 1)["txs"][0]["value_out"]
    assert coinbase == st["subsidy"] + st["fees"]
    assert sum(x["value"] for x in p["outputs"]) == st["total_out"] + st["subsidy"] + st["fees"]
    assert sum(x["count"] for x in p["outputs"]) == st["outputs"]
    assert sum(x["count"] for x in p["inputs"]) == st["inputs"] == sum(b["count"] for b in p["age_bands"])
    assert sum(x["value"] for x in p["inputs"]) == sum(b["value"] for b in p["age_bands"])
    assert len(p["age_bands"]) == 8
    assert sum(fx.block_values(h)[1:]) == st["total_out"]
    moved = [t["value_out"] - t["to_self"] for t in p["largest"]]
    assert moved == sorted(moved, reverse=True) and len(moved) <= 20
    for t in p["largest"][:4]:
        d = fx.tx_detail(t["txid"])
        assert (d["value_out"], d["fee"], d["vsize"]) == (t["value_out"], t["fee"], t["vsize"]), t
        assert len(d["outputs"]) == t["n_out"] and sum(o["value"] for o in d["outputs"]) == t["value_out"]
        inputs = {i["address"] for i in d["inputs"]}
        assert sum(o["value"] for o in d["outputs"] if o.get("address") in inputs) == t["to_self"]


def special_transactions_send_nothing_back():
    """The page tests count on their shape: an input's address is on no output."""
    for name, (h, i) in fx.SPECIAL.items():
        d = fx.tx_detail(fx.txid_of(h, i))
        spent_from = {x.get("address") for x in d["inputs"]} - {None}
        assert not spent_from & {o.get("address") for o in d["outputs"]}, name


def main():
    special_transactions_send_nothing_back()
    tip = fx.tip_height()
    for h in range(tip, tip - 12, -1):
        check_block(h)

    s = pf.series(tip - 4031, tip)
    assert set(s["script_types"]) == {"p2pk", "p2pkh", "p2sh", "p2wpkh", "p2wsh", "p2tr", "p2a", "op_return", "multisig", "unknown"}
    assert 900 < len(s["height"]) < 1008 and s["height"] == sorted(s["height"])
    for key in ("outputs_count", "outputs_value", "inputs_count", "inputs_value"):
        assert len(s[key]) == len(s["script_types"]) and all(len(c) == len(s["height"]) for c in s[key])
    assert len(s["age_value"]) == len(s["age_count"]) == 8
    one = s["height"].index(tip - 1)
    assert s["coin_days_destroyed"][one] == pf.profile(tip - 1)["coin_days_destroyed"]

    for scope, low in (("all", 100 * BTC), ("blocks", BTC), ("mempool", 1000 * BTC)):
        t = pf.transfers(low, scope, 50)
        assert all(r["moved"] >= low for r in t["transfers"]), scope
        assert all(("height" in r) == (scope == "blocks") or scope == "all" for r in t["transfers"])
        heights = [r.get("height", tip + 1) for r in t["transfers"]]
        assert heights == sorted(heights, reverse=True)
    assert len(pf.transfers(BTC, "blocks", 200)["transfers"]) == 200
    big = pf.transfers(100 * BTC, "blocks", 50)["transfers"]
    assert big and fx.tx_detail(big[0]["txid"])["value_out"] == big[0]["value_out"]
    old = tip - 3000
    assert not pf.ready(old) and pf.ready(old)
    print("ok")


if __name__ == "__main__":
    main()
