"""Deterministic label sets for the Abyss mock API (see docs/API.md "Labels").

Sets:
  - mock-sdn: 3 sanctioned addresses. BUSY is the address the address page opens;
    segwit input 0 is an input of the segwit tx the tx page opens.
  - exchanges: 40 exchange addresses.
  - mining-pools: the built-in set, one payout address per mock pool.
  - notes: 5 operator notes (personal / service / other / scam).
"""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixtures as fx  # noqa: E402
from pools import pool_slug  # noqa: E402

CATS = ["sanctioned", "scam", "darknet", "mixer", "gambling",
        "exchange", "mining_pool", "service", "personal", "other"]

# Deterministic addresses from the fixtures.
_BUSY = fx.BUSY
_h, _i = fx.SPECIAL["segwit"]
_txid = fx.txid_of(_h, _i)
_s = fx.shape(_h, _i)
_vout = fx.rng("val", _h, _i, _txid).randint(5_000, 900_000_000)
_fee = int(_s["rate"] * _s["vsize"])
_SEG_IN0 = fx._inputs(_h, _i, _s, _vout + _fee, _txid)[0]["address"]
_ADDR_MINING = fx.make_address("pool-foundry-usa", "p2wpkh")

_SETS = {
    "mock-sdn": [
        (_BUSY, "Garantex", "sanctioned"),
        (_SEG_IN0, "Hydra Market", "sanctioned"),
        (fx.make_address("sdn-third", "p2wpkh"), "DarkSide", "sanctioned"),
    ],
    "exchanges": [
        (fx.make_address(f"exch-{n:02d}", "p2wpkh"), f"Exchange {n}", "exchange")
        for n in range(1, 41)
    ],
    # Built in: every payout address of the pool table.
    "mining-pools": [
        (fx.make_address(f"pool-{pool_slug(name)}", "p2wpkh"), name, "mining_pool")
        for name in fx.POOLS if name
    ],
    "notes": [
        (fx.make_address("note-personal", "p2wpkh"), "My cold wallet", "personal"),
        (fx.make_address("note-service", "p2sh"), "Payment processor", "service"),
        (fx.make_address("note-other-1", "p2tr"), "Unknown counterparty", "other"),
        (fx.make_address("note-other-2", "p2wpkh"), "Old exchange deposit", "other"),
        (fx.make_address("note-scam", "p2wpkh"), "Phishing site", "scam"),
    ],
}

# address -> list of {name, category, source}
_BY_ADDR = {}
for source, entries in _SETS.items():
    for addr, name, cat in entries:
        _BY_ADDR.setdefault(addr, []).append({"name": name, "category": cat, "source": source})


def _rank(label):
    """sort_labels order: category (most severe first), source, name."""
    return (CATS.index(label["category"]), label["source"], label["name"])


for labels in _BY_ADDR.values():
    labels.sort(key=_rank)


def lookup(addresses):
    """Return {address: [Label]} for the labelled addresses in `addresses`."""
    out = {}
    for a in addresses:
        if a in _BY_ADDR:
            out[a] = _BY_ADDR[a]
    return out


def labels_for(address):
    """Labels for a single address (list, possibly empty)."""
    return list(_BY_ADDR.get(address, []))


def _matches(entry, q, category, source):
    labels = entry["labels"]
    if category is not None and category != "All" and \
            not any(l["category"] == category for l in labels):
        return False
    if source is not None and source != "All" and \
            not any(l["source"] == source for l in labels):
        return False
    if q:
        ql = q.lower()
        addr = entry["address"]
        if len(q) >= 4 and addr.lower().startswith(ql):
            return True
        return any(ql in l["name"].lower() for l in labels)
    return True


def search(q, category, source, page, per_page):
    """Paged label search. Returns {total, page, per_page, items}."""
    items = [{"address": a, "labels": ls} for a, ls in _BY_ADDR.items()]
    items.sort(key=lambda it: (_rank(it["labels"][0]), it["address"]))
    filtered = [it for it in items if _matches(it, q, category, source)]
    total = len(filtered)
    start = page * per_page
    return {"total": total, "page": page, "per_page": per_page,
            "items": filtered[start:start + per_page]}


def sources():
    """[LabelSource]: built-in sets first, then files by name."""
    import time
    now = int(time.time())
    titles = {
        "mock-sdn": "OFAC SDN list (mock), published 2026-11-26",
        "exchanges": "Exchange deposit addresses (own research)",
        "mining-pools": "Mining pool payout addresses",
        "notes": "Operator's own address notes",
    }
    out = []
    # Built-in sets first, then files by name.
    for source in ["mining-pools", "exchanges", "mock-sdn", "notes"]:
        cats = {}
        for _addr, _name, cat in _SETS[source]:
            cats[cat] = cats.get(cat, 0) + 1
        entry = {
            "name": source,
            "title": titles[source],
            "addresses": len(_SETS[source]),
            "categories": cats,
            "loaded_at": now,
            "skipped": 0,
        }
        if source != "mining-pools":
            entry["file"] = f"{source}.csv"
        out.append(entry)
    return out
