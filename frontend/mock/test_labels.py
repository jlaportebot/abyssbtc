"""Unit tests for frontend/mock/labels.py.

  python3 frontend/mock/test_labels.py
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixtures as fx  # noqa: E402
import labels as lb  # noqa: E402

failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


# ---------------------------------------------------------------- labels_for
check(lb.labels_for(fx.BUSY) == [
    {"name": "Garantex", "category": "sanctioned", "source": "mock-sdn"},
], f"BUSY labels: {lb.labels_for(fx.BUSY)!r}")
check(lb.labels_for(fx.make_address("sdn-third", "p2wpkh")) == [
    {"name": "DarkSide", "category": "sanctioned", "source": "mock-sdn"},
], "sdn-third labels")
check(lb.labels_for(fx.make_address("nope", "p2wpkh")) == [], "unknown address has no labels")

# sanctioned address is an input of the segwit tx the e2e opens
h, i = fx.SPECIAL["segwit"]
txid = fx.txid_of(h, i)
s = fx.shape(h, i)
vout = fx.rng("val", h, i, txid).randint(5_000, 900_000_000)
fee = int(s["rate"] * s["vsize"])
seg_in = fx._inputs(h, i, s, vout + fee, txid)[0]["address"]
check(any(l["category"] == "sanctioned" for l in lb.labels_for(seg_in)),
      f"segwit input {seg_in} not sanctioned: {lb.labels_for(seg_in)!r}")

# ---------------------------------------------------------------- lookup
marks = lb.lookup([fx.BUSY, fx.PARTIAL, fx.make_address("nope", "p2wpkh")])
check(set(marks) == {fx.BUSY}, f"lookup ignores unlabelled: {marks!r}")
check(marks[fx.BUSY][0]["category"] == "sanctioned", "BUSY is sanctioned")

addr = fx.make_address("exch-01", "p2wpkh")
marks = lb.lookup([addr])
check(marks[addr][0]["category"] == "exchange", "exchange label")

# at most distinct; duplicates collapse
marks = lb.lookup([fx.BUSY, fx.BUSY, fx.BUSY])
check(list(marks) == [fx.BUSY], f"lookup dedupes: {list(marks)!r}")

# ---------------------------------------------------------------- search
# paging: 57 labelled > 50 per page, so page 0 is partial and page 1 has the rest
all_ = lb.search("", None, None, 0, 50)
check(all_["total"] == 3 + 40 + 8 + 5, f"total labelled: {all_['total']}")
check(len(all_["items"]) == 50, "page 0 capped at per_page")
order = [(lb.CATS.index(l["category"]), l["source"], l["name"], it["address"])
         for it in all_["items"] for l in it["labels"][:1]]
check(order == sorted(order), "page 0 ordered by first label, then address")

all100 = lb.search("", None, None, 0, 100)
check(len(all100["items"]) == all100["total"], "large page returns everything")
check(all100["items"][0]["labels"][0]["category"] == "sanctioned", "most severe first")

p1 = lb.search("", None, None, 1, 50)
check(p1["total"] == all_["total"], "paging keeps total")
check(len(p1["items"]) == all_["total"] - 50, "page 1 has the remainder")

p = lb.search("", None, None, 0, 2)
check(p["total"] == all_["total"], "per_page keeps total")
check(len(p["items"]) == 2, "first page has per_page items")
check(p["page"] == 0, "page echoes")

# category filter
exch = lb.search("", "exchange", None, 0, 100)
check(exch["total"] == 40, f"exchange filter total: {exch['total']}")
check(all(l["category"] == "exchange" for it in exch["items"] for l in it["labels"]),
      "every exchange item is exchange-labelled")

san = lb.search("", "sanctioned", None, 0, 100)
check(san["total"] == 3, f"sanctioned filter total: {san['total']}")

# source filter
src = lb.search(None, None, "mock-sdn", 0, 100)
check(src["total"] == 3, f"source filter total: {src['total']}")

# q filter (label name substring)
q = lb.search("gar", None, None, 0, 100)
check(q["total"] == 1 and q["items"][0]["address"] == fx.BUSY, f"q=gar: {q['items']!r}")

# address prefix filter (>= 4 chars)
pref = lb.search(fx.BUSY[:6], None, None, 0, 100)
check(pref["total"] == 1, f"address prefix filter: {pref['total']}")

# short address prefix (< 4) matches nothing by the q rule (not an address prefix)
short = lb.search("bc1", None, None, 0, 100)
check(short["total"] == 0, f"short prefix matches nothing: {short['total']}")

# category + source combined
comb = lb.search(None, "exchange", "exchanges", 0, 100)
check(comb["total"] == 40, f"combined filter total: {comb['total']}")

# unknown category -> 400 equivalent: search returns empty (server raises 400)
check(lb.search("", "nope", None, 0, 50)["total"] == 0, "unknown category yields nothing")

# ---------------------------------------------------------------- sources
srcs = lb.sources()
check([s["name"] for s in srcs] == ["mining-pools", "exchanges", "mock-sdn", "notes"],
      f"sources order: {[s['name'] for s in srcs]}")
check(srcs[2]["categories"] == {"sanctioned": 3}, f"mock-sdn cats: {srcs[2]['categories']}")
check(srcs[1]["categories"] == {"exchange": 40}, f"exchanges cats: {srcs[1]['categories']}")
check(srcs[0]["categories"] == {"mining_pool": 8}, f"mining-pools cats: {srcs[0]['categories']}")
check(srcs[3]["categories"] == {"personal": 1, "service": 1, "other": 2, "scam": 1},
      f"notes cats: {srcs[3]['categories']}")
keys = {"name", "title", "addresses", "categories", "loaded_at", "skipped"}
for s in srcs:
    want = keys if s["name"] == "mining-pools" else keys | {"file"}
    check(set(s) == want, f"source keys: {sorted(s)}")
    check(isinstance(s["loaded_at"], int), "loaded_at is an int")

if failures:
    for m in failures:
        print("FAIL:", m)
    sys.exit(1)
print("labels OK")
sys.exit(0)
