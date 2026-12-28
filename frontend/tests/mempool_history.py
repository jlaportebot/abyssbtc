#!/usr/bin/env python3
"""Home mempool history: stacked fee-rate bands, gaps left open, fallback on 404.

  python3 frontend/tests/mempool_history.py --base http://127.0.0.1:8787
"""
import argparse
import json
import sys
import time
import urllib.request

from playwright.sync_api import sync_playwright

ARGS = ["--no-sandbox"]
HISTORY = "**/api/mempool/history*"
WAIT_MS = 60000
DAY_S = 86400
STACKED = "() => (document.querySelector('#h-trend')?.dataset.series || '').includes('stack')"
# Alpha of the pixel just above the time axis, at a share of the data's x range.
ALPHA_AT = """(share) => {
  const c = document.getElementById('h-trend');
  const [left, top, width, height] = c.dataset.plot.split(',').map(Number);
  const dpr = window.devicePixelRatio || 1;
  return c.getContext('2d').getImageData((left + share * width) * dpr, (top + height - 6) * dpr, 1, 1).data[3];
}"""
failures = []


def check(ok, message):
    if not ok:
        failures.append(message)


def open_home(browser, base, history=None):
    page = browser.new_page(viewport={"width": 1440, "height": 900})
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    if history:
        page.route(HISTORY, history)
    page.goto(base + "/", wait_until="domcontentloaded")
    return page, errors


def series(page):
    return json.loads(page.get_attribute("#h-trend", "data-series"))


def check_recorded(browser, base):
    with urllib.request.urlopen(base + "/api/mempool/history?range=24h", timeout=30) as r:
        data = json.load(r)
    page, errors = open_home(browser, base)
    page.wait_for_function(STACKED, timeout=WAIT_MS)
    layers = series(page)
    check(len(layers) == len(data["bands"]) + 1, f"{len(layers)} layers for {len(data['bands'])} bounds")
    check(all(s["kind"] == "stack" for s in layers), f"not all layers are stacked: {layers}")
    check(all(abs(s["n"] - len(data["points"])) <= 2 for s in layers), f"point counts: {layers}")
    check(page.get_attribute("#h-trend", "data-runs") == "2", "the recording gap was not kept as a gap")
    # scripts fixture: nothing recorded between 55 % and 60 % of the range.
    check(page.evaluate(ALPHA_AT, 0.575) == 0, "something is painted inside the gap")
    check(page.evaluate(ALPHA_AT, 0.3) > 0, "nothing is painted outside the gap")
    used = sum(1 for i in range(len(layers)) if any(p[8][i] for p in data["points"]))
    check(page.locator("#h-trend-leg span").count() == used, f"legend does not name the {used} bands that occur")
    check_readout_and_csv(page, len(layers))
    check_range(page)
    check(not errors, f"page errors: {errors[:2]}")
    page.close()


def check_readout_and_csv(page, n_layers):
    page.focus("#h-trend")
    page.keyboard.press("End")
    page.wait_for_function("document.getElementById('h-trend-ro').textContent.includes('total')", timeout=WAIT_MS)
    with page.expect_download() as got:
        page.click("#h-history details.menu summary")
        page.click("#h-history [data-export='csv']")
    with open(got.value.path(), encoding="utf-8") as fh:
        header = fh.readline().strip().split(",")
    check(len(header) == n_layers + 1, f"CSV header: {header}")


def check_range(page):
    with page.expect_request(lambda r: "range=7d" in r.url, timeout=WAIT_MS):
        page.click("#h-range [data-v='7d']")
    page.click("#h-metric [data-v='rate']")
    page.wait_for_function("() => document.querySelector('#h-trend').dataset.series.includes('fastest')", timeout=WAIT_MS)
    check(page.locator("#h-trend-leg span").count() == 0, "band legend left on the fee rate chart")


def check_fallback(browser, base):
    missing = lambda route: route.fulfill(status=404, content_type="application/json", body='{"error":{"code":"not_found","message":"no"}}')
    page, errors = open_home(browser, base, missing)
    page.wait_for_function("() => document.querySelector('#h-trend')?.getContext && document.getElementById('h-metric')", timeout=WAIT_MS)
    unit = page.inner_text("#h-trend-unit")
    check("since this page opened" in unit, f"fallback unit: {unit!r}")
    check(page.locator("#h-range").count() == 0, "fallback offers a range it cannot show")
    check(page.locator("#h-metric [data-v='rate']").count() == 0, "fallback offers fee rates it does not have")
    check(page.locator("#h-trend-leg span").count() == 0, "fallback shows a band legend")
    check(not errors, f"page errors: {errors[:2]}")
    page.close()


def recorded_only(data, seconds):
    """The same history, recorded for only the newest `seconds`."""
    points = [p for p in data["points"] if p[0] >= data["to"] - seconds]
    return dict(data, points=points, **{"from": points[0][0]})


def check_zoom(browser, base, path, canvas):
    """Under a quarter of the range: zoomed to the recording. From there on: the whole range."""
    with urllib.request.urlopen(base + "/api/mempool/history?range=24h", timeout=30) as r:
        data = json.load(r)
    for seconds, full in ((1800, False), (43200, True)):
        cut = recorded_only(data, seconds)
        page = browser.new_page(viewport={"width": 1440, "height": 900})
        page.route(HISTORY, lambda route: route.fulfill(content_type="application/json", body=json.dumps(cut)))
        page.goto(base + path, wait_until="domcontentloaded")
        page.wait_for_selector(f"{canvas}[data-xrange]", timeout=WAIT_MS)
        lo, hi = (float(v) for v in page.get_attribute(canvas, "data-xrange").split(","))
        want = DAY_S if full else cut["to"] - cut["from"]
        check(abs((hi - lo) - want) <= data["step"], f"{path} {seconds}s recorded: shows {hi - lo}s, not {want}s")
        since = "recording since " + time.strftime("%H:%M", time.gmtime(cut["from"]))
        text = page.inner_text("main").lower()
        check(since in text, f"{path} {seconds}s recorded: no {since!r}")
        page.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        check_recorded(browser, base)
        check_fallback(browser, base)
        check_zoom(browser, base, "/", "#h-trend")
        check_zoom(browser, base, "/mempool", "#m-hist")
        browser.close()
    for f in failures:
        print("FAIL:", f)
    print(f"mempool history: {len(failures)} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
