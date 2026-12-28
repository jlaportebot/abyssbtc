#!/usr/bin/env python3
"""The mock flows, balance, exposure and unspent outputs keep the contract's sums.

  python3 frontend/mock/test_entity.py
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import entity  # noqa: E402
import fixtures as fx  # noqa: E402
import labels as L  # noqa: E402

ADDRESSES = [fx.BUSY, fx.PARTIAL, fx.make_address("addr-insights-random", "p2tr")]


def check_flows(addr, txs, top, resolved=None):
    a = entity.flows(addr, txs, top, resolved if resolved is not None else txs)
    peers = a["counterparties"]
    received = sum(p["received_from"] for p in peers) + a["others"]["received_from"] + a["coinbase"] + a["unattributed"]["received"]
    sent = sum(p["sent_to"] for p in peers) + a["others"]["sent_to"] + a["unattributed"]["sent"]
    assert (received, sent) == (a["received"], a["sent"]), (addr, received, a["received"], sent, a["sent"])
    assert len(peers) <= top and a["resolved"] <= a["txs"]
    order = [(-(p["received_from"] + p["sent_to"]), p["address"]) for p in peers]
    assert order == sorted(order), "counterparty order"
    listed = {p["address"] for p in peers}
    assert all(link["a"] in listed and link["b"] in listed for link in a["links"])
    return a


def test_flows_add_up_and_equal_the_balance_over_the_whole_history():
    for addr in ADDRESSES:
        for txs, top in ((100, 60), (200, 5)):
            check_flows(addr, txs, top)
        whole = check_flows(addr, 10_000, 200, 10_000)
        info = fx.address_info(addr)
        balance = info["confirmed"]["balance"] + info["mempool"]["balance"]
        assert whole["received"] - whole["sent"] - whole["fees"] == balance, addr


def test_balance_at_the_tip_is_the_summary_balance():
    for addr in ADDRESSES:
        info = fx.address_info(addr)["confirmed"]
        at = entity.balance(addr)
        assert (at["balance"], at["tx_count"]) == (info["balance"], info["tx_count"]), addr
        assert entity.balance(addr, when=at["time"])["height"] == at["height"]
        assert entity.balance(addr, height=0)["balance"] == 0


def test_unspent_outputs_match_the_summary():
    for addr in ADDRESSES:
        c = fx.address_info(addr)["confirmed"]
        utxos = fx.utxos(addr)
        assert len(utxos) == c["funded_count"] - c["spent_count"], addr
        assert sum(u["value"] for u in utxos) == c["balance"], addr


def test_every_exposure_side_adds_up():
    for addr in ADDRESSES:
        for depth in (1, 2, 3, 4):
            answers = [entity.exposure(addr, "both", depth, 25) for _ in range(3)]
            for side in (answers[-1]["incoming"], answers[-1]["outgoing"]):
                named = sum(c["direct"] + c["indirect"] for c in side["categories"])
                assert named + sum(side["other"].values()) == side["total"], (addr, depth)
                assert named == sum(e["direct"] + e["indirect"] for e in side["entities"])
                assert all(e["hops"] <= depth and len(e["path"]) == e["hops"] for e in side["entities"])


def test_an_address_is_never_its_own_counterparty_or_entity():
    """The contract leaves self-payments out, and an address's own labels play no part."""
    labelled = [fx.make_address(seed) for seed, _, _ in entity._ENTITIES] + [fx.make_address("note-scam")]
    for addr in ADDRESSES + labelled + list(L._BY_ADDR):
        flows = check_flows(addr, 200, 60)
        assert addr not in {p["address"] for p in flows["counterparties"]}, addr
        assert all(addr not in (link["a"], link["b"]) for link in flows["links"]), addr
        answers = [entity.exposure(addr, "both", 4, 25) for _ in range(3)]
        for side in (answers[-1]["incoming"], answers[-1]["outgoing"]):
            assert addr not in {e["address"] for e in side["entities"]}, addr
            named = sum(c["direct"] + c["indirect"] for c in side["categories"])
            assert named + sum(side["other"].values()) == side["total"], addr


if __name__ == "__main__":
    for name, test in list(globals().items()):
        if name.startswith("test_"):
            test()
    print("test_entity OK")
