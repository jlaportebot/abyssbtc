"""Packages and replacements of the mock (contracts 3 and 4).

Run: python3 frontend/mock/test_rbf.py
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
import rbf  # noqa: E402


def main():
    parent = rbf.tx_detail(rbf.PACKAGE["parent"])["mempool"]
    assert parent["effective_fee_rate"] > rbf.tx_detail(rbf.PACKAGE["parent"])["fee_rate"]
    assert parent["ancestors"]["count"] == 0 and parent["descendants"]["count"] == 3
    grand = rbf.tx_detail(rbf.PACKAGE["grandchild"])
    assert [r["relation"] for r in grand["mempool"]["package"]] == ["ancestor", "ancestor"]
    assert grand["inputs"][0]["txid"] == rbf.PACKAGE["child"]
    assert "block" not in rbf.tx_detail(rbf.PACKAGE["sibling"])["mempool"]

    for name, txid in rbf.PACKAGE.items():
        d, spends = rbf.tx_detail(txid), rbf.outspends(txid)
        for row in [r for r in d["mempool"]["package"] if r["relation"] == "descendant"]:
            source = rbf.tx_detail(row["txid"])["inputs"][0]
            if source["txid"] != txid:
                continue
            out = d["outputs"][source["vout"]]
            assert out["spent"] == "spent" and out["spent_by"]["txid"] == row["txid"], (name, out)
            assert spends[source["vout"]]["spent"] and out["value"] == source["value"]
        assert d["value_in"] - d["fee"] == d["value_out"] == sum(o["value"] for o in d["outputs"]), name
    assert all(o["spent"] == "spent" for o in rbf.tx_detail(rbf.PACKAGE["parent"])["outputs"])
    assert rbf.tx_detail(rbf.PACKAGE["child"])["mempool"]["effective_fee_rate"] == 0.926

    before = {name: rbf.tx_detail(txid) for name, txid in rbf.PACKAGE.items()}
    rbf.fx.STATE["tip"] += 1
    for name, txid in rbf.PACKAGE.items():
        now = rbf.tx_detail(txid)
        assert (now["inputs"], now["value_out"]) == (before[name]["inputs"], before[name]["value_out"]), name
    rbf.fx.STATE["tip"] -= 1

    a, b, c = rbf.RBF
    assert rbf.tx_detail(a) is None and rbf.tx_detail(c)["fee"] == 1692
    seen = rbf.replacements(a)
    assert seen["replaced_by"] == b and seen["current"] == c and [v["txid"] for v in seen["versions"]] == [c, b, a]
    assert "replaced_by" not in rbf.replacements(c)
    assert rbf.replacements(rbf.EVICTED)["versions"][0]["evicted_with"] == rbf.MINED[0]
    assert rbf.EVICTED not in [v["txid"] for v in rbf.replacements(rbf.MINED[1])["versions"]]
    assert rbf.replacements("0" * 64) == {"current": "0" * 64, "versions": []}

    newest = rbf.newest(5)
    ats = [p["at"] for p in newest["replacements"]]
    assert len(ats) == 5 and ats == sorted(ats, reverse=True) and newest["since"] < ats[-1]
    print("ok")


if __name__ == "__main__":
    main()
