#!/usr/bin/env python3
"""No figure of a KPI row is cut, at four widths, with the largest values the chain has.

  python3 frontend/tests/kpi_fit.py --base http://127.0.0.1:8787
"""
import json
import re
import sys

from marketkit import WAIT_MS, check, finish, main, open_page

import fixtures as fx

OUTPUT, SUPPLY = 2_988_079_679_104, 2_012_898_800_000_000
# JSON field -> the value it takes wherever it is a number.
LARGEST = {"total_out": OUTPUT, "value_out": OUTPUT, "value_in": OUTPUT, "total_fee": 298_807_967_910,
           "total_fees": 29_880_796_791, "fees": 29_880_796_791, "balance": SUPPLY, "funded_sum": SUPPLY,
           "spent_sum": SUPPLY, "total": SUPPLY}
WIDTHS = (1024, 1200, 1440, 390)
PAGES = ["/", "/mempool", "/blocks", "/block/977390", f"/address/{fx.BUSY}",
         f"/tx/{fx.txid_of(*fx.SPECIAL['segwit'])}", "/network", "/pools", "/status"]
CUT = """() => [...document.querySelectorAll('.cells .v, .cells .sub, .fee-row .v')]
  .filter((e) => e.clientWidth && (e.scrollWidth > e.clientWidth + 1
    || [...e.children].some((c) => c.getBoundingClientRect().right > e.getBoundingClientRect().right + 1)))
  .map((e) => e.textContent.trim())"""


def grow(node):
    if isinstance(node, list):
        return [grow(v) for v in node]
    if not isinstance(node, dict):
        return node
    return {k: LARGEST[k] if k in LARGEST and isinstance(v, int) else grow(v) for k, v in node.items()}


def largest(route):
    response = route.fetch()
    if "json" not in response.headers.get("content-type", ""):
        return route.fulfill(response=response)
    return route.fulfill(response=response, body=json.dumps(grow(response.json())))


API = (re.compile(r".*/api/(?!events|.*\.bin).*"), largest)


def fits(browser, base):
    for path in PAGES:
        for width in WIDTHS:
            page = open_page(browser, base, path, (width, 900), routes=[API])
            page.wait_for_selector(".cells .v", timeout=WAIT_MS)
            page.wait_for_timeout(600)
            cut = page.evaluate(CUT)
            check(not cut, f"{path} at {width}: cut {cut}")
            page.unroute_all(behavior="ignoreErrors")
            finish(page, f"{path} at {width}")


if __name__ == "__main__":
    sys.exit(main("kpi fit", plain=[fits]))
