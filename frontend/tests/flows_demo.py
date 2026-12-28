"""Demo answers of `/api/address/:addr/flows` (docs/API.md, "Address flows") for the graph tests.

`flows(resolved)` is the answer after `resolved` of the newest TXS transactions were analysed, so
a growing `resolved` plays a progressive poll. Every amount adds up as the contract says.
"""
import random

ABC = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
TXS = 100
TOP = 18
PEERS = 44
SEED = 7
BASE_TIME = 1_700_000_000
NAMED = {1: ("Kraken", "exchange"), 3: ("Garantex", "sanctioned"), 6: ("F2Pool", "mining_pool")}


def _address(rng):
    return "bc1q" + "".join(rng.choice(ABC) for _ in range(38))


def _history():
    rng = random.Random(SEED)
    focus = _address(rng)
    peers = [_address(rng) for _ in range(PEERS)]
    weights = [1 / (i + 1) for i in range(PEERS)]
    txs = []
    for i in range(TXS):
        who = rng.choices(range(PEERS), weights)[0]
        # Each peer mostly moves sats one way; a few do both.
        incoming = who % 2 == 1 if who % 7 else rng.random() < 0.5
        sats = int(rng.paretovariate(1.1) * 30_000_000)
        txs.append((who, incoming, sats, BASE_TIME + i * 3600))
    return focus, peers, txs


FOCUS, ADDRESSES, HISTORY = _history()


def _group(who):
    """Peers 2, 4 and 8 were spent together, as were 5 and 9."""
    if who in (2, 4, 8):
        return 1000
    return 1001 if who in (5, 9) else who


def _labels(who):
    if who not in NAMED:
        return []
    name, category = NAMED[who]
    return [{"name": name, "category": category, "source": "demo"}]


def _counterparty(who, rows):
    return {
        "address": ADDRESSES[who], "script_type": "p2wpkh",
        "received_from": sum(s for _, inc, s, _ in rows if inc),
        "sent_to": sum(s for _, inc, s, _ in rows if not inc),
        "txs": len(rows), "first_time": rows[0][3], "last_time": rows[-1][3],
        "group": _group(who), "change": False, "labels": _labels(who),
    }


def flows(resolved=TXS):
    seen = HISTORY[:resolved]
    by_peer = {}
    for row in seen:
        by_peer.setdefault(row[0], []).append(row)
    listed = sorted((_counterparty(w, rows) for w, rows in by_peer.items()),
                    key=lambda c: (-(c["received_from"] + c["sent_to"]), c["address"]))
    top, rest = listed[:TOP], listed[TOP:]
    ids = {}
    for c in top:
        c["group"] = ids.setdefault(c["group"], len(ids))
    others = {"count": len(rest), "received_from": sum(c["received_from"] for c in rest),
              "sent_to": sum(c["sent_to"] for c in rest)}
    coinbase, unattributed = 312_500_000, {"received": 90_000_000, "sent": 140_000_000}
    received = sum(c["received_from"] for c in listed) + coinbase + unattributed["received"]
    sent = sum(c["sent_to"] for c in listed) + unattributed["sent"]
    links = [{"a": a["address"], "b": b["address"], "txs": 1}
             for i, a in enumerate(top) for b in top[i + 1:] if a["group"] == b["group"]]
    return {
        "address": FOCUS, "txs": TXS, "resolved": len(seen), "complete": len(seen) == TXS,
        "scan": {"complete": True}, "received": received, "sent": sent, "fees": 1_200 * len(seen),
        "first_time": seen[0][3], "last_time": seen[-1][3], "counterparties": top,
        "others": others, "coinbase": coinbase, "unattributed": unattributed,
        "links": links, "links_total": len(links),
    }
