#!/usr/bin/env python3
"""/pools and /pool/:slug: ranking, shares, bubbles, comparison, exports, 404, phone.

  python3 frontend/tests/pools.py --base http://127.0.0.1:8787
"""
import csv
import io
import json
import sys

from marketkit import DESK, PHONE, WAIT_MS, check, fetch, finish, main, open_page, saved

ROW = "#pools-table tbody tr"
TOLERANCE = 0.2
CUT = "els => els.filter(e => e.scrollWidth > e.clientWidth + 1).map(e => e.innerText)"


def table_of(page):
    return page.eval_on_selector_all(ROW, "rows => rows.map(r => [...r.cells].map(c => c.innerText))")


def ranking(browser, base):
    window = fetch(base, "/api/pools?blocks=1008")
    page = open_page(browser, base, "/pools")
    page.wait_for_selector(ROW, timeout=WAIT_MS)
    rows = table_of(page)
    check(len(rows) == len(window["pools"]), f"{len(rows)} rows for {len(window['pools'])} pools")
    shares = [float(r[3].split()[0]) for r in rows]
    check(abs(sum(shares) - 100) <= TOLERANCE, f"shares add up to {sum(shares)}")
    widths = page.eval_on_selector_all(f"{ROW} .bar i", "bars => bars.map(b => parseFloat(b.style.width))")
    check(all(abs(w - s) <= 0.1 for w, s in zip(widths, shares)), f"bars are not on a 0-100 % scale: {widths}")
    caption = page.inner_text("#pools-cap")
    asked = window["to"] - window["from"] + 1
    span = f"from {window['from']:,} to {window['to']:,}"
    counted = f"{window['blocks']:,} of the {asked:,} blocks" if window["blocks"] < asked else f"All {asked:,} blocks"
    check(span in caption and counted in caption, f"caption: {caption}")
    check("Unknown miner" in page.inner_text(".cells"), "unknown share not shown")
    page.click("#pools-table button[data-sort=name]")
    names = [r[1] for r in table_of(page)]
    check(names == sorted(names, reverse=True), f"sort by name: {names}")
    lines = list(csv.reader(io.StringIO(saved(page, "#pools-rank [data-export=csv]"))))
    check(lines[0][:3] == ["rank", "pool", "slug"] and len(lines) == len(rows) + 1, f"CSV: {lines[:2]}")
    items = json.loads(saved(page, "#pools-rank [data-export=json]"))
    check([p["blocks"] for p in items["pools"]] == [p["blocks"] for p in window["pools"]], "JSON differs")
    page.click("#pools-win [data-v='144']")
    page.wait_for_function("location.search.includes('blocks=144') && document.getElementById('pools-cap')", timeout=WAIT_MS)
    finish(page, "pools")


def pool_page(browser, base):
    slug = fetch(base, "/api/pools?blocks=1008")["pools"][0]["slug"]
    detail = fetch(base, f"/api/pool/{slug}?limit=25")
    page = open_page(browser, base, f"/pool/{slug}")
    page.wait_for_selector("#pool-days[data-series]", timeout=WAIT_MS)
    check(detail["name"] in page.inner_text("h1"), "heading lacks the pool's name")
    check(page.locator("#pool-blocks tbody tr").count() == len(detail["blocks"]), "block rows")
    check(f"{detail.get('audited_blocks', 0)} audited blocks" in page.inner_text(".cells"), "audit coverage")
    check(page.locator("#pool-compare tbody tr").count() == 3, "comparison rows")
    check(not page.eval_on_selector_all("#pool-compare td", CUT), "comparison cut off")
    check(detail["audited_blocks"] > 0 and page.locator("#pool-blocks .m-good, #pool-blocks .m-mid").count() > 0,
          "no audited blocks to judge the column by")
    check(page.locator(".tag").count() > 0, "coinbase tags missing")
    check(len(saved(page, "#pool-blocks-box [data-export=csv]").split()) == len(detail["blocks"]) + 1, "block CSV")
    check(saved(page, "#pool-days-box [data-export=csv]").startswith("time_utc,blocks"), "days CSV")
    page.click("#pool-blocks-box [data-limit]")
    more = len(fetch(base, f"/api/pool/{slug}?limit=100")["blocks"])
    page.wait_for_function(f"document.querySelectorAll('#pool-blocks tbody tr').length >= {more}", timeout=WAIT_MS)
    finish(page, "pool")


def unknown_slug(browser, base):
    page = open_page(browser, base, "/pool/nope")
    page.wait_for_selector(".panel.err", timeout=WAIT_MS)
    finish(page, "pool 404", allowed=("404",))


def narrow(browser, base):
    """Nothing is cut at 1024 or on a phone."""
    slug = fetch(base, "/api/pools?blocks=1008")["pools"][0]["slug"]
    for size in ((1024, DESK[1]), DESK, PHONE):
        page = open_page(browser, base, f"/pool/{slug}", size)
        page.wait_for_selector("#pool-compare td", timeout=WAIT_MS)
        cut = page.eval_on_selector_all("#pool-compare td", CUT)
        check(not cut, f"comparison @{size[0]} cut: {cut}")
        finish(page, f"pool @{size[0]}")
    for size in ((1024, DESK[1]), PHONE):
        page = open_page(browser, base, "/pools", size)
        page.wait_for_selector(ROW, timeout=WAIT_MS)
        cut = page.eval_on_selector_all("#pools-table tbody td", CUT)
        check(not cut, f"pools @{size[0]} cut: {cut[:4]}")
        finish(page, f"pools @{size[0]}")


def bubbles(browser, base):
    count = len(fetch(base, "/api/pools?blocks=1008")["pools"])
    page = open_page(browser, base, "/pools")
    page.wait_for_selector(f"#pools-bubbles[data-count='{count}'] canvas", timeout=WAIT_MS)
    page.wait_for_function("document.querySelector('#pools-bubbles [data-bm-table] tbody tr')", timeout=WAIT_MS)
    check("Unknown" in page.locator("#pools-bubbles [data-bm-table]").text_content(), "unknown miner has no bubble")
    finish(page, "pool bubbles")


if __name__ == "__main__":
    sys.exit(main("pools", plain=[ranking, pool_page, unknown_slug, narrow], gl=[bubbles]))
