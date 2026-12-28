#!/usr/bin/env python3
"""Tables and exports say what is final, invent nothing, and keep what the page shows.

  python3 frontend/tests/table_fixes.py --base http://127.0.0.1:8787
"""
import csv
import io
import json
import sys
import urllib.request
from datetime import datetime, timezone

from marketkit import FAKE_EVENTS, WAIT_MS, check, fetch, finish, main, open_page, saved

import fixtures as fx

EPOCH_BLOCKS = 2016


def rows_of(text):
    return list(csv.DictReader(io.StringIO(text)))


def running_epoch(browser, base):
    """The epoch that holds the tip is marked, on screen and in its CSV."""
    epochs = fetch(base, "/api/network/epochs")
    last = epochs[-1]
    check(last["end_height"] - last["start_height"] + 1 < EPOCH_BLOCKS, "the mock has no running epoch")
    page = open_page(browser, base, "/network", init=FAKE_EVENTS)
    page.wait_for_selector("#n-epochs tbody tr", timeout=WAIT_MS)
    cells = page.eval_on_selector_all("#n-epochs tbody tr td:first-child", "c => c.map(x => x.textContent.trim())")
    check(cells[0] == f"{last['epoch']} in progress", f"newest epoch reads {cells[0]!r}")
    check(not any("progress" in c for c in cells[1:]), f"a finished epoch is marked: {cells}")
    rows = rows_of(saved(page, "#n-epochs-box [data-export=csv]"))
    flags = [r.get("in_progress") for r in rows]
    check(flags == ["true"] + ["false"] * (len(rows) - 1), f"in_progress column: {flags}")
    finish(page, "epochs")


def history_times(base, address):
    """The block times of the address's whole confirmed history, as the CSV writes them."""
    times, path = set(), f"/api/address/{address}/txs?limit=100"
    while path:
        answer = fetch(base, path)
        times |= {datetime.fromtimestamp(t["time"], timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
                  for t in answer["txs"] if t.get("height") is not None}
        before = answer.get("next_before")
        path = None if before is None else f"/api/address/{address}/txs?limit=100&before={before}"
    return times


def balance_rows(browser, base):
    """The balance CSV has one row per transaction: no point that only draws the step."""
    page = open_page(browser, base, f"/address/{fx.BUSY}", init=FAKE_EVENTS)
    page.wait_for_selector("#a-bal[data-n]", timeout=WAIT_MS)
    page.wait_for_timeout(1500)
    points = int(page.get_attribute("#a-bal", "data-n"))
    rows = rows_of(saved(page, "#a-bal-panel [data-export=bal-csv]"))
    times = history_times(base, fx.BUSY)
    invented = [r["time_utc"] for r in rows if r["time_utc"] not in times]
    check(not invented, f"rows at times no transaction has: {invented[:3]}")
    check(len(rows) == points - 2, f"{len(rows)} rows for {points - 2} transactions drawn")
    finish(page, "balance CSV")


def abtx_txids(base, height):
    url = f"{base}/api/block/{height}/txs.bin"
    with urllib.request.urlopen(url, timeout=60) as r:
        status, data = r.status, r.read()
    # 202: that request only started the resolution. Whether a page had asked before is chance.
    if status == 202:
        with urllib.request.urlopen(url, timeout=60) as r:
            status, data = r.status, r.read()
    assert status == 200, f"txs.bin answered {status}"
    n = int.from_bytes(data[8:12], "little")
    at = 16 + 8 * n
    return [data[at + 32 * i:at + 32 * (i + 1)].hex() for i in range(n)]


def audit_export(browser, base):
    """The audit saves what was projected and not mined, and mined and not projected."""
    height = fetch(base, "/api/tip")["height"] - 3
    audit = fetch(base, f"/api/block/{height}/audit")
    txids = abtx_txids(base, height)
    page = open_page(browser, base, f"/block/{height}?tab=visualize", init=FAKE_EVENTS)
    page.wait_for_selector("#b-fee[data-series]", timeout=WAIT_MS)
    page.wait_for_selector("#b-audit-h:not([hidden])", timeout=WAIT_MS)
    rows = rows_of(saved(page, "#b-audit-h [data-export=csv]"))
    check(list(rows[0]) == ["list", "position", "txid", "fee_rate_sat_vb", "vsize_vb", "unseen"], f"columns {list(rows[0])}")
    missed = [r["txid"] for r in rows if r["list"] == "projected_not_mined"]
    extra = [r for r in rows if r["list"] == "mined_not_projected"]
    check(missed == [m["txid"] for m in audit["missing"]], f"projected, not mined: {len(missed)}")
    check([r["txid"] for r in extra] == [txids[p] for p in audit["not_projected"]], f"mined, not projected: {len(extra)}")
    check([int(r["position"]) for r in extra if r["unseen"] == "true"] == audit["unseen"], "unseen flags")
    whole = json.loads(saved(page, "#b-audit-h [data-export=json]"))
    check(whole["match_rate"] == audit["match_rate"] and whole["missing"] == audit["missing"], "JSON lacks the audit")
    check([t["txid"] for t in whole["not_projected_txs"]] == [txids[p] for p in audit["not_projected"]], "JSON txids")
    finish(page, "audit export")


def without_stats(times):
    """A route that leaves the statistics out of the first `times` answers for a block."""
    left = [times]

    def handle(route):
        response = route.fetch()
        block = response.json()
        if left[0] > 0:
            left[0] -= 1
            block.pop("stats", None)
        route.fulfill(response=response, json=block)

    return handle


FEES = "document.querySelector('#b-kpi').textContent.includes('resolving')"


def stats_arrive(browser, base):
    """A block without statistics asks again by itself: after 2 s, then on the next tip."""
    tip = fetch(base, "/api/tip")["height"]
    height = tip - 3 if (tip - 3) % 9 else tip - 4
    for unanswered in (1, 2):
        page = open_page(browser, base, f"/block/{height}", init=FAKE_EVENTS,
                         routes=[(f"**/api/block/{height}", without_stats(unanswered))])
        page.wait_for_selector("#b-kpi", timeout=WAIT_MS)
        check(page.evaluate(FEES), "the block was not shown as resolving")
        if unanswered == 2:
            page.wait_for_timeout(3500)
            check(page.evaluate(FEES), "statistics came before the next tip")
            page.evaluate(f"window.__emit('block', {{height: {tip + 1}, hash: 'a'.repeat(64), time: 1}})")
        page.wait_for_function(f"!({FEES})", timeout=8000)
        check("resolving" not in page.text_content("#b-sum"), "the overview still says resolving")
        finish(page, f"late statistics {unanswered}")


def block_captions(browser, base):
    """The age stands by the block's time in the title row, not under Total output."""
    height = fetch(base, "/api/tip")["height"] - 3
    block = fetch(base, f"/api/block/{height}")
    page = open_page(browser, base, f"/block/{height}", init=FAKE_EVENTS)
    page.wait_for_selector("#b-kpi", timeout=WAIT_MS)
    cell = page.locator("#b-kpi .cell").nth(5).inner_text()
    check("coinbase excluded" in cell and " ago" not in cell, f"total output cell: {cell!r}")
    title = page.inner_text(".eh-title")
    when = datetime.fromtimestamp(block["time"], timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")
    check(when in title and (" ago" in title or "just now" in title), f"title row: {title!r}")
    finish(page, "block captions")


if __name__ == "__main__":
    sys.exit(main("table fixes", plain=[running_epoch, balance_rows, stats_arrive, block_captions],
                  gl=[audit_export], flag="--base"))
