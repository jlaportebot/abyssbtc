#!/usr/bin/env python3
"""Old ages read in years and months; First and Last columns give the date.

  python3 frontend/tests/ages.py --base http://127.0.0.1:8787
"""
import json
import re
import sys
import time

from marketkit import WAIT_MS, check, finish, main, open_page

import fixtures as fx

DAY = 86400
# days old -> what an age column says
CASES = [(4080, "11 y 2 mo ago"), (731, "2 y ago"), (100, "3 mo ago"), (61, "2 mo ago"), (59, "59 d ago")]


def aged_blocks(route):
    blocks = route.fetch().json()
    for block, (days, _) in zip(blocks, CASES):
        block["time"] = int(time.time()) - days * DAY - 3600
    route.fulfill(content_type="application/json", body=json.dumps(blocks))


def old_ages(browser, base):
    page = open_page(browser, base, "/blocks", routes=[("**/api/blocks?*", aged_blocks)])
    page.wait_for_selector("table.bl tbody tr [data-t]", timeout=WAIT_MS)
    ages = page.eval_on_selector_all("table.bl tbody tr [data-t]", "els => els.map(e => [e.textContent, e.title])")[:len(CASES)]
    check([a for a, _ in ages] == [want for _, want in CASES], f"ages: {ages}")
    check(all(t.endswith("UTC") for _, t in ages), f"no date on hover: {ages}")
    page.unroute_all(behavior="ignoreErrors")
    finish(page, "old ages")


def aged_flows(route):
    flows = route.fetch().json()
    now = int(time.time())
    for i, peer in enumerate(flows["counterparties"]):
        peer["first_time"] = now - (4000 + i) * DAY
        peer["last_time"] = now - (i % 3) * DAY
    route.fulfill(content_type="application/json", body=json.dumps(flows))


def first_and_last(browser, base):
    page = open_page(browser, base, f"/address/{fx.BUSY}?tab=visualize", routes=[("**/api/address/*/flows*", aged_flows)])
    page.wait_for_selector("#m-peers tbody tr", timeout=WAIT_MS)
    page.click("#m-peers button[data-sort=first]")
    cells = page.eval_on_selector_all("#m-peers tbody tr", "rs => rs.map(r => [r.cells[6], r.cells[7]].map(c => [c.textContent.trim(), c.firstElementChild?.title]))")
    shown = [cell for row in cells for cell in row]
    check(bool(shown) and all(re.fullmatch(r"\d{4}-\d\d-\d\d", t) for t, _ in shown), f"not dates: {shown[:4]}")
    check(all(title and title.startswith(text) for text, title in shown), f"hover: {shown[:2]}")
    firsts = [row[0][0] for row in cells]
    check(firsts in (sorted(firsts), sorted(firsts, reverse=True)), f"not sorted by time: {firsts[:5]}")
    page.unroute_all(behavior="ignoreErrors")
    finish(page, "first and last")


if __name__ == "__main__":
    sys.exit(main("ages", gl=[old_ages, first_and_last]))
