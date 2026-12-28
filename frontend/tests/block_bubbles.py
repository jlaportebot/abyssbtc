#!/usr/bin/env python3
"""Playwright check of the block page's transaction bubbles: figures, aggregation, lines, metric
switch, export, keyboard path and the error state, against scripts/mock-api.py.

  python3 frontend/tests/block_bubbles.py --base http://127.0.0.1:8787
"""
import argparse
import csv
import io
import json
import re
import struct
import sys
import urllib.error
import urllib.request
from pathlib import Path

from playwright.sync_api import sync_playwright

ARGS = ["--no-sandbox"]
WAIT = 60_000
BANDS = 15
THROTTLE, DOUBLE_CLICKS, SETTLE_MS = 6, 8, 1500
failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def close(page):
    """Closes a page; a routed request still in flight then is dropped, not reported as an error."""
    page.unroute_all(behavior="ignoreErrors")
    page.close()


def fetch(base, path):
    try:
        with urllib.request.urlopen(base + path, timeout=30) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def truth(base, height):
    """The block's transactions and in-block spends, decoded from the binary payload."""
    path = f"/api/block/{height}/txs.bin?with=values,links"
    status, body = fetch(base, path)
    while status == 202:
        status, body = fetch(base, path)
    n = struct.unpack_from("<I", body, 8)[0]
    at = 16 + 40 * n
    lo = struct.unpack_from(f"<{n}I", body, at)
    hi = struct.unpack_from(f"<{n}I", body, at + 4 * n)
    return n, [h * 2**32 + v for h, v in zip(hi, lo)], struct.unpack_from("<I", body, at + 8 * n)[0]


def open_bubbles(browser, base, height, size=(1440, 900)):
    page = browser.new_page(viewport={"width": size[0], "height": size[1]}, color_scheme="dark")
    page.errors = []
    page.on("pageerror", lambda e: page.errors.append(str(e)))
    page.goto(f"{base}/block/{height}?tab=visualize")
    page.wait_for_selector("#bb-canvas[data-n]", timeout=WAIT)
    return page


def data(page, name):
    return int(page.get_attribute("#bb-canvas", f"data-{name}"))


def figures_and_export(browser, base):
    height = json.loads(fetch(base, "/api/tip")[1])["height"] - 3
    n, values, spends = truth(base, height)
    page = open_bubbles(browser, base, height)
    check(data(page, "n") == n, f"transactions {data(page, 'n')} != {n}")
    merged = data(page, "aggregated")
    check(data(page, "bubbles") <= 5000 and data(page, "bubbles") >= n - merged, "bubble count")
    check((merged > 0) == (n > 5000), f"aggregated {merged} of {n}")
    check(0 < data(page, "lines") <= spends, "lines")
    check(f"{data(page, 'lines'):,} of {spends:,}" in page.inner_text("#bb-cap"), page.inner_text("#bb-cap"))
    page.click("#bb .menu summary")
    with page.expect_download(timeout=WAIT) as info:
        page.click("#bb [data-export=csv]")
    rows = list(csv.DictReader(io.StringIO(Path(info.value.path()).read_text())))
    check([int(r["output_value_sats"]) for r in rows] == values, "CSV values")
    check(sum(int(r["summed_into_band"]) for r in rows) == merged, "CSV aggregation flags")
    page.click("#bb-metric [data-v=vsize]")
    page.wait_for_selector("#bb-canvas[data-metric=vsize]", timeout=WAIT)
    check("virtual size" in page.inner_text("#bb-cap"), "metric caption")
    check("area = virtual size" in page.inner_text("#bb .ph"), "subtitle follows the switch")
    page.focus("#bb-canvas")
    for _ in range(BANDS + 1):
        page.keyboard.press("ArrowRight")
        txid = page.get_attribute("#bb-canvas", "data-hover")
        if txid:
            break
    check(len(txid) == 64 and txid[:8] in page.inner_text("#bb-ro"), page.inner_text("#bb-ro"))
    page.keyboard.press("Enter")
    page.wait_for_url(f"**/tx/{txid}", timeout=WAIT)
    check(not page.errors, f"figures: {page.errors[:3]}")
    close(page)


def phone(browser, base):
    height = json.loads(fetch(base, "/api/tip")[1])["height"] - 3
    page = open_bubbles(browser, base, height, (390, 844))
    check(data(page, "bubbles") <= 2500, "phone bubble limit")
    check(page.evaluate("document.documentElement.scrollWidth - innerWidth") <= 0, "phone overflow")
    close(page)


def bands(browser, base):
    """A block over the limit: the rest is summed per fee band and nothing is lost."""
    height = json.loads(fetch(base, "/api/tip")[1])["height"] - 3
    n, _, _ = truth(base, height)
    page = open_bubbles(browser, base, height, (390, 844))
    check((data(page, "aggregated") > 0) == (n > 2500), f"aggregated {data(page, 'aggregated')} of {n}")
    check(data(page, "bubbles") >= n - data(page, "aggregated"), "bubbles lost")
    close(page)


def resting_pointer(browser, base):
    """A list row that scrolls under a pointer at rest is not pointed at: the readout and Enter
    stay with what the keyboard selected."""
    height = json.loads(fetch(base, "/api/tip")[1])["height"] - 3
    page = open_bubbles(browser, base, height)
    page.wait_for_selector("#bb-side .ms-list button", timeout=WAIT)
    page.focus("#bb-canvas")
    row = page.locator("#bb-side .ms-list button").nth(5)
    box = row.bounding_box()
    # Three rows below the sixth: scrolling back by that much brings the sixth under the pointer.
    at = (box["x"] + box["width"] / 2, box["y"] + box["height"] * 3.5)
    page.mouse.move(*at)
    page.keyboard.press("ArrowRight")
    chosen = page.get_attribute("#bb-canvas", "data-selected")
    page.evaluate("(y) => window.scrollBy(0, y)", box["y"] + box["height"] / 2 - at[1])
    page.wait_for_timeout(SETTLE_MS)
    under = page.evaluate("([x, y]) => document.elementFromPoint(x, y).closest('[data-id]')?.dataset.id", list(at))
    check(under == row.get_attribute("data-id") != chosen, f"the row did not scroll under the pointer: {under}")
    shown = page.get_attribute("#bb-canvas", "data-hover")
    check(shown == chosen, f"a resting pointer took the readout: {shown[:8]} != {chosen[:8]}")
    page.mouse.move(at[0] + 2, at[1])
    check(page.get_attribute("#bb-canvas", "data-hover") == under, "moving the pointer does not point")
    close(page)


def double_clicks(browser, base):
    """A double click opens what it was made on, on a slow machine too: rows and a bubble."""
    height = json.loads(fetch(base, "/api/tip")[1])["height"] - 3
    for size in ((1440, 900), (390, 844)):
        page = open_bubbles(browser, base, height, size)
        page.wait_for_selector("#bb-side .ms-list button", timeout=WAIT)
        page.context.new_cdp_session(page).send("Emulation.setCPUThrottlingRate", {"rate": THROTTLE})
        for i in range(DOUBLE_CLICKS):
            page.wait_for_selector("#bb-canvas[data-largest]", timeout=WAIT)
            row = page.locator("#bb-side .ms-list button").nth(i)
            want = row.get_attribute("data-id")
            if i % 2:
                row.dblclick()
            else:
                want = page.locator("#bb-side .ms-list button").first.get_attribute("data-id")
                page.locator("#bb-canvas").scroll_into_view_if_needed()
                x, y, _ = (int(v) for v in page.get_attribute("#bb-canvas", "data-largest").split(","))
                page.locator("#bb-canvas").dblclick(position={"x": x, "y": y})
            page.wait_for_timeout(SETTLE_MS)
            check(page.url.endswith(f"/tx/{want}"), f"{size[0]}px double click {i}: {page.url[-20:]} != {want[:8]}")
            page.go_back()
            page.wait_for_selector("#bb-side .ms-list button", timeout=WAIT)
        close(page)


def only_when_shown(browser, base):
    """The overview tab does not make the server read values and links."""
    page = browser.new_page()
    asked = []
    page.on("request", lambda r: "with=values" in r.url and asked.append(r.url))
    page.goto(f"{base}/block/977000")
    page.wait_for_selector("#tab-visualize", timeout=WAIT)
    page.wait_for_function("performance.getEntriesByType('resource').some((e) => e.name.endsWith('/txs.bin'))", timeout=WAIT)
    check(not asked, "bubble data asked for before the tab was opened")
    page.click("#tab-visualize")
    page.wait_for_selector("#bb-canvas[data-n]", timeout=WAIT)
    check(len(asked) >= 1, "bubble data never asked for")
    close(page)


def missing(browser, base):
    page = browser.new_page()
    page.route(re.compile(r"txs\.bin\?with="), lambda r: r.fulfill(status=404, body="{}"))
    page.goto(f"{base}/block/977000?tab=visualize")
    page.wait_for_selector("#bb-state .state", timeout=WAIT)
    close(page)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            for step in (figures_and_export, phone, bands, resting_pointer, double_clicks, only_when_shown, missing):
                before = len(failures)
                step(browser, base)
                print(f"{step.__name__}: {failures[before:] or 'ok'}", flush=True)
        finally:
            browser.close()
    for m in failures[:15]:
        print("FAIL:", m)
    print("block_bubbles OK" if not failures else "block_bubbles FAILED")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
