#!/usr/bin/env python3
"""/blocks: figures, paging, jumps, columns, live block, audit matches, strip, exports, keyboard, phone.

  python3 frontend/tests/blocks.py --base http://127.0.0.1:8787
"""
import csv
import io
import json
import re
import sys

from marketkit import DESK, FAKE_EVENTS, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

ROW = "#bl-table tbody tr"
HEIGHTS = "#bl-table tbody a[data-h]"
# A local mock answers at once: a page that has not moved by then never will.
PAGING_WAIT_MS = 5000


def ready(page):
    page.wait_for_selector(ROW, timeout=WAIT_MS)


def heights(page):
    return [int(h) for h in page.eval_on_selector_all(HEIGHTS, "a => a.map(x => x.dataset.h)")]


def arrives(page, height, timeout=WAIT_MS):
    page.wait_for_function(f"document.querySelector('{HEIGHTS}')?.dataset.h === '{height}'", timeout=timeout)


def newest(listed):
    """Routes that answer the newest page of blocks with `listed`: the mock mines while a check runs."""
    return [(re.compile(r"/api/blocks\?limit=50$"), answer(json=listed))]


def figures(browser, base):
    listed = fetch(base, "/api/blocks?limit=50")
    page = open_page(browser, base, "/blocks", init=FAKE_EVENTS)
    ready(page)
    check(heights(page) == [b["height"] for b in listed], "rows are not the newest 50")
    fees = sum(b["stats"]["fees"] for b in listed if "stats" in b)
    text = page.inner_text("#bl-kpis")
    check(f"{fees:,}" in text and "50" in text, f"KPIs: {text}")
    last = listed[1]["height"]
    audit = fetch(base, f"/api/block/{last}/audit")
    want = f"{audit['match_rate']:.1f} %" if audit else "–"
    page.wait_for_function(f"document.querySelector('{ROW}:nth-child(2) td:last-child').innerText === '{want}'", timeout=WAIT_MS)
    page.wait_for_selector("#bl-fees[data-series]", timeout=WAIT_MS)
    page.hover(f"{ROW}:nth-child(3)")
    page.wait_for_function("document.getElementById('bl-fees').dataset.hover === '47'", timeout=WAIT_MS)
    page.locator("#bl-full").focus()
    page.keyboard.press("Home")
    page.wait_for_function(f"document.querySelector('#bl-table tr.hot a[data-h]')?.dataset.h === '{listed[-1]['height']}'", timeout=WAIT_MS)
    finish(page, "figures")


def paging(browser, base):
    at, listed = fetch(base, "/api/tip"), fetch(base, "/api/blocks?limit=50")
    tip = listed[0]["height"]
    at["height"] = tip
    routes = newest(listed) + [("**/api/tip", answer(json=at))]
    page = open_page(browser, base, "/blocks", init=FAKE_EVENTS, routes=routes)
    ready(page)
    page.click("#bl-older")
    arrives(page, tip - 50, PAGING_WAIT_MS)
    check(f"from={tip - 50}" in page.url, f"URL: {page.url}")
    page.reload()
    arrives(page, tip - 50, PAGING_WAIT_MS)
    page.go_back()
    arrives(page, tip, PAGING_WAIT_MS)
    page.fill("#bl-to", "1000")
    page.press("#bl-to", "Enter")
    arrives(page, 1000, PAGING_WAIT_MS)
    page.fill("#bl-to", str(tip + 10))
    page.press("#bl-to", "Enter")
    check("chain ends" in page.inner_text("#bl-note"), "no message for a height above the tip")
    day = fetch(base, "/api/network/days")[-2]
    date = page.evaluate(f"new Date({day['day']} * 86400000).toISOString().slice(0, 10)")
    page.fill("#bl-to", date)
    page.press("#bl-to", "Enter")
    arrives(page, day["first_height"] + day["blocks"] - 1, PAGING_WAIT_MS)
    check(date in page.inner_text("#bl-note"), "note does not say which block and why")
    page.fill("#bl-to", "2001-01-01")
    page.press("#bl-to", "Enter")
    arrives(page, 0, PAGING_WAIT_MS)
    check("chain starts after" in page.inner_text("#bl-note"), page.inner_text("#bl-note"))
    page.click("#bl-newest")
    arrives(page, tip, PAGING_WAIT_MS)
    page.locator(f"{ROW}:nth-child(2) td:nth-child(4)").click()
    page.wait_for_function(f"location.pathname === '/block/{tip - 1}'", timeout=PAGING_WAIT_MS)
    finish(page, "paging")


def columns_and_exports(browser, base):
    page = open_page(browser, base, "/blocks", init=FAKE_EVENTS)
    ready(page)
    page.click("#bl-cols summary")
    page.click("#bl-cols input[value=size]")
    check("Size" not in page.inner_text("#bl-table thead"), "column not hidden")
    page.reload()
    ready(page)
    check("Size" not in page.inner_text("#bl-table thead"), "choice not kept")
    shown = heights(page)
    lines = list(csv.DictReader(io.StringIO(saved(page, "#bl-export [data-export=csv]"))))
    check([int(r["height"]) for r in lines] == shown, "CSV is not the shown range")
    listed = fetch(base, "/api/blocks?limit=50")
    row = next(r for r in lines if int(r["height"]) == listed[1]["height"])
    check(int(row["fees_sats"] or 0) == listed[1].get("stats", {}).get("fees", 0), f"CSV fees differ: {row}")
    low = shown[0] - 199
    page.click("#bl-export summary")
    page.fill("#bl-x-from", str(low))
    with page.expect_download() as got:
        page.click("#bl-export [data-export=json]")
    rows = json.loads(open(got.value.path()).read())
    series = fetch(base, f"/api/blocks/stats?from={low}&to={shown[0]}")
    check([r["height"] for r in rows] == series["height"][::-1], "JSON range differs")
    # A block mined seconds ago has no statistics yet: the name gives the heights the file holds.
    named = f"blocks-{series['height'][0]}-{series['height'][-1]}.json"
    check(got.value.suggested_filename == named, f"{got.value.suggested_filename}, not {named}")
    page.click("#bl-export summary")
    page.fill("#bl-x-from", "0")
    page.click("#bl-export [data-export=ndjson]")
    check("At most 4032" in page.inner_text("#bl-note"), "oversized range not refused")
    finish(page, "exports")


def live(browser, base):
    listed = fetch(base, "/api/blocks?limit=50")
    block = {**listed[0], "height": listed[0]["height"] + 1, "hash": "ab" * 32, "pool": "<b>x</b>"}
    page = open_page(browser, base, "/blocks", init=FAKE_EVENTS)
    ready(page)
    page.evaluate("window.scrollTo(0, 900)")
    spot = f"document.querySelector('a[data-h=\"{listed[25]['height']}\"]').getBoundingClientRect().top"
    before = page.evaluate(spot)
    page.evaluate("b => __emit('block', b)", block)
    arrives(page, block["height"])
    check(abs(page.evaluate(spot) - before) < 2, f"the row moved by {page.evaluate(spot) - before}px")
    check(len(heights(page)) == 50, "page grew")
    check(page.locator("#bl-table td b").count() == 0, "pool name was not escaped")
    page.close()


def strip_window(base):
    """A week of strip whose newest block has no statistics yet; the mock gives some heights none.
    Returns the block list from there, the statistics served, and its newest height with them."""
    listed = fetch(base, "/api/blocks?limit=50")
    while "stats" in listed[0]:
        listed.pop(0)
    top = listed[0]["height"]
    series = fetch(base, f"/api/blocks/stats?from={top - 1007}&to={top}")
    return listed, series, max(series["height"])


def strip(browser, base):
    listed, series, full = strip_window(base)
    top = listed[0]["height"]
    routes = newest(listed) + [("**/api/blocks/stats?*", answer(json=series))]
    page = open_page(browser, base, "/blocks?tab=visualize", init=FAKE_EVENTS, routes=routes)
    page.wait_for_selector(".bt", timeout=WAIT_MS)
    check(page.locator(".bt").count() == 1008, f"{page.locator('.bt').count()} tiles")
    bare = page.locator(f".bt[data-h='{top}']")
    check("none" in bare.get_attribute("class") and bare.locator("i").count() == 0, "a block without statistics is not an outline")
    outlines = page.locator(".bt.none").count()
    check(outlines == 1008 - len(series["height"]), f"{outlines} outlines for {len(series['height'])} blocks with statistics")
    weight = fetch(base, f"/api/block/{full}")["weight"]
    height = page.eval_on_selector(f".bt[data-h='{full}'] i", "i => parseFloat(i.style.height)")
    check(abs(height - weight / 4e4) < 0.1, f"fill {height} for weight {weight}")
    bare.focus()
    check("not read yet" in page.inner_text("#bs-read"), page.inner_text("#bs-read"))
    page.keyboard.press("ArrowRight")
    check(f"Block {top - 1:,}" in page.inner_text("#bs-read"), page.inner_text("#bs-read"))
    page.keyboard.press("Enter")
    page.wait_for_function(f"location.pathname === '/block/{top - 1}'", timeout=WAIT_MS)
    finish(page, "strip")


def states(browser, base):
    empty = [("**/api/blocks?*", answer(json=[]))]
    page = open_page(browser, base, "/blocks", routes=empty)
    page.wait_for_selector(".state", timeout=WAIT_MS)
    finish(page, "empty")
    broken = [("**/api/blocks?*", answer(status=502, json={"error": {"code": "upstream", "message": "node down"}}))]
    page = open_page(browser, base, "/blocks", routes=broken)
    page.wait_for_selector(".panel.err", timeout=WAIT_MS)
    finish(page, "error", allowed=("502",))


def sizes(browser, base):
    for size in ((1024, DESK[1]), DESK, PHONE):
        page = open_page(browser, base, "/blocks", size, init=FAKE_EVENTS)
        ready(page)
        wide, scrolls = page.eval_on_selector("#bl-table", "e => [e.scrollWidth - e.clientWidth, getComputedStyle(e).overflowX]")
        # Below 1150 px the table itself scrolls sideways; nowhere else may it be wider than its box.
        check(wide <= 0 or (size[0] == 1024 and scrolls == "auto"), f"table overflows by {wide}px at {size[0]}")
        finish(page, f"blocks @{size[0]}")


def shown_rows(page):
    return page.eval_on_selector_all(ROW, "rs => rs.filter(r => r.offsetParent).length")


def phone_show_more(browser, base):
    """A phone starts with 15 blocks; the rest comes on request. A desk shows all."""
    page = open_page(browser, base, "/blocks", PHONE, init=FAKE_EVENTS)
    ready(page)
    total = page.locator(ROW).count()
    check(shown_rows(page) == 15, f"phone shows {shown_rows(page)} of {total} rows")
    page.click("#bl-more")
    check(shown_rows(page) == total, f"after show more: {shown_rows(page)} of {total}")
    check(not page.locator("#bl-more").is_visible(), "show more left when there is no more")
    finish(page, "phone show more")
    desk = open_page(browser, base, "/blocks", init=FAKE_EVENTS)
    ready(desk)
    check(shown_rows(desk) == total and not desk.locator("#bl-more").is_visible(), f"desk: {shown_rows(desk)} rows")
    finish(desk, "desk has no show more")


if __name__ == "__main__":
    sys.exit(main("blocks", plain=(figures, paging, columns_and_exports, live, strip, states, sizes, phone_show_more)))
