#!/usr/bin/env python3
"""A coinbase pays no fee: it is in no fee band, and only a real 0 sat/vB transaction is.

  python3 frontend/tests/coinbase_band.py [--base http://127.0.0.1:8787]
"""
import argparse
import csv
import struct
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
NEUTRAL = (0x8A, 0x93, 0xA6)
OVER_NARROW_LIMIT = 2600
failures = []


def check(ok, what):
    if not ok:
        failures.append(what)
        print("FAIL:", what)


def pack(rates, extras):
    """ABTX v1 of transactions with these rates; the coinbase (first) has the smallest output."""
    n = len(rates)
    body = b"ABTX" + struct.pack("<III", 1, n, 2 | 4 if extras else 0)
    body += struct.pack(f"<{n}I", *[200] * n) + struct.pack(f"<{n}f", *rates)
    body += b"".join(i.to_bytes(32, "big") for i in range(n))
    if extras:
        values = [1] + [1000 + i for i in range(1, n)]
        body += struct.pack(f"<{n}I", *values) + struct.pack(f"<{n}I", *[0] * n) + struct.pack("<I", 0)
    return body


def open_block(browser, base, height, rates, width):
    page = browser.new_page(viewport={"width": width, "height": 900}, color_scheme="dark")
    page.on("pageerror", lambda e: check(False, f"page error: {e}"))
    page.route(f"**/api/block/{height}/txs.bin**", lambda route: route.fulfill(
        status=200, content_type="application/octet-stream", body=pack(rates, "with=" in route.request.url)))
    page.goto(f"{base}/block/{height}?tab=visualize")
    page.wait_for_selector("#b-grid-canvas[data-n]", timeout=30000)
    return page


def neutral_pixels(page):
    return page.evaluate("""(rgb) => {
      const c = document.getElementById('b-grid-canvas');
      const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      let n = 0;
      for (let i = 0; i < d.length; i += 4) if (rgb.every((v, k) => d[i + k] === v)) n++;
      return n;
    }""", list(NEUTRAL))


def grid(browser, base, height, rates, lowest_listed):
    page = open_block(browser, base, height, rates, 1440)
    legend = page.locator("#b-grid-legend .legend-label").all_inner_texts()
    check("coinbase" in legend, f"grid legend has no coinbase entry: {legend}")
    check(("< 0.1" in legend) == lowest_listed, f"lowest band listed={not lowest_listed}: {legend}")
    check(neutral_pixels(page) > 0, "coinbase is not drawn in the neutral colour")
    page.click("#b-grid-order [data-order=block]")
    page.focus("#b-grid-canvas")
    page.keyboard.press("ArrowRight")
    tip = page.inner_text("#b-grid-tip")
    check("coinbase" in tip and "sat/vB" not in tip, f"coinbase readout: {tip!r}")
    page.keyboard.press("ArrowRight")
    tip = page.inner_text("#b-grid-tip")
    check("sat/vB" in tip and "coinbase" not in tip, f"second transaction readout: {tip!r}")
    page.close()


def bubbles(browser, base, height):
    """Beyond the bubble limit the smallest are summed per band; the coinbase must not be."""
    rates = [0.0, 0.0] + [5.0] * (OVER_NARROW_LIMIT - 2)
    page = open_block(browser, base, height, rates, 390)
    page.wait_for_selector("#bb-canvas[data-bubbles]", timeout=60000)
    with page.expect_download() as dl:
        page.click("#bb .menu summary")
        page.click("#bb [data-export=csv]")
    rows = list(csv.DictReader(Path(dl.value.path()).read_text().splitlines()))
    first, second = rows[0], rows[1]
    check(first["summed_into_band"] == "0", "coinbase is summed into a fee band")
    check(first["fee_rate_sat_vb"] == "coinbase" and first["fee_sats"] == "", f"coinbase row: {first}")
    check(second["fee_rate_sat_vb"] == "0" and second["summed_into_band"] == "1", f"real 0 sat/vB row: {second}")
    page.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            grid(browser, base, 977100, [0.0, 3.0, 12.0], lowest_listed=False)
            grid(browser, base, 977101, [0.0, 0.0, 12.0], lowest_listed=True)
            bubbles(browser, base, 977102)
        finally:
            browser.close()
    print(f"coinbase_band: {len(failures)} failures")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
