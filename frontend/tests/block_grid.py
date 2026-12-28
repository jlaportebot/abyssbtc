#!/usr/bin/env python3
"""Playwright check of the block page transaction grid against scripts/mock-api.py.

  python3 frontend/tests/block_grid.py [--base http://127.0.0.1:8787]
"""
import argparse
import json
import re
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
SHORT_TXID = re.compile(r"^[0-9a-f]{6,}…[0-9a-f]{6,}$")


def rows_of(base, h):
    rows, page = [], 0
    while True:
        with urllib.request.urlopen(base + f"/api/block/{h}/txs?page={page}&per_page=100", timeout=30) as r:
            j = json.loads(r.read())
        rows += j["txs"]
        if len(rows) >= j["total"] or not j["txs"]:
            return rows
        page += 1


def hover_cell(page, frac_x, frac_y):
    # page.hover() dispatches real pointer events; page.mouse.move does not
    # reliably deliver them as a first action in this headless environment.
    page.hover("#b-grid-canvas", position={"x": frac_x, "y": frac_y})
    # Waits for the hover itself: a fixed pause is too short on a loaded machine.
    page.wait_for_function("document.getElementById('b-grid-canvas').dataset.hover", timeout=10000)
    return page.evaluate("document.getElementById('b-grid-canvas').dataset.hover")


def overview_map(browser, base, height, n_tx):
    """The Overview shows the map beside the fee rates: one download, no jump, one click to the tab."""
    page = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
    reqs = []
    page.on("request", lambda r: reqs.append(r.url))
    page.goto(base + f"/block/{height}")
    page.wait_for_selector("#b-thumb", timeout=45000)
    before = page.locator("#b-sum").bounding_box()["height"]
    page.wait_for_function("document.getElementById('b-thumb').dataset.n", timeout=45000)
    after = page.locator("#b-sum").bounding_box()["height"]
    assert int(page.get_attribute("#b-thumb", "data-n")) == n_tx, "map does not hold every transaction"
    assert before == after, f"overview jumped: {before} -> {after}"
    box = page.locator("#b-thumb").bounding_box()
    assert box["height"] >= 150 and box["width"] >= 250, f"map too small: {box}"
    assert len([u for u in reqs if "/txs.bin" in u]) <= 2, "more than the one download (and its 202 retry)"
    fees = page.locator("#b-sum > .panel").nth(1).bounding_box()
    assert abs(fees["y"] - box["y"]) < 80 and fees["x"] < box["x"], f"map is not beside the fee rates: {fees} {box}"
    page.set_viewport_size({"width": 1100, "height": 900})
    assert page.evaluate("document.documentElement.scrollWidth - innerWidth") <= 0, "overflow at 1100"
    page.click("#b-thumb")
    assert page.get_attribute("#tab-visualize", "aria-selected") == "true", "map does not lead to Visualize"
    page.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base

    tip = json.loads(urllib.request.urlopen(base + "/api/tip", timeout=30).read())["height"]
    # Use a height well behind the tip: the mock caches resolved heights per
    # process, so this run leaves tip-12/tip-20 unresolved for any checker
    # that runs afterwards against the same mock process.
    height = max(0, tip - 300)
    rows = rows_of(base, height)
    n_tx = len(rows)

    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            overview_map(browser, base, height, n_tx)
            for vp, (w, hh) in (("desktop", (1440, 900)), ("mobile", (390, 844))):
                blk = json.loads(urllib.request.urlopen(base + f"/api/block/{height}", timeout=30).read())
                page = browser.new_page(viewport={"width": w, "height": hh}, color_scheme="dark")
                errors, reqs = [], []
                page.on("console", lambda m: m.type == "error" and errors.append(m.text))
                page.on("pageerror", lambda e: errors.append(str(e)))
                page.on("request", lambda r: reqs.append(r.url))

                page.goto(base + f"/block/{height}?tab=visualize")
                page.wait_for_selector("#b-grid-status", state="attached", timeout=10000)
                # The mock answers 202 the first time a block's txs.bin is
                # requested (the request starts the resolution) and 200 after;
                # either way the grid ends up drawn. Wait for either signal,
                # then for the grid itself.
                page.wait_for_function(
                    "() => { const c = document.getElementById('b-grid-canvas'); const s = document.getElementById('b-grid-status'); "
                    "return !!(c && c.dataset.n) || (s && s.textContent.includes('Resolving')); }",
                    timeout=15000,
                )
                page.wait_for_function(
                    "document.getElementById('b-grid-canvas') && document.getElementById('b-grid-canvas').dataset.n",
                    timeout=45000,
                )
                n = int(page.evaluate("document.getElementById('b-grid-canvas').dataset.n"))
                assert n == n_tx == blk["tx_count"], f"{vp}: grid n={n}, tx_count={blk['tx_count']}, rows={len(rows)}"
                bins = [u for u in reqs if u.endswith(f"/api/block/{height}/txs.bin")]
                assert len(bins) >= 1, f"{vp}: no txs.bin request at all"
                colours = page.evaluate(
                    "() => { const c = document.getElementById('b-grid-canvas'); "
                    "const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; "
                    "const s = new Set(); for (let i = 0; i < d.length; i += 4 * 37) s.add(d[i] << 16 | d[i + 1] << 8 | d[i + 2]); return s.size; }"
                )
                assert colours >= 4, f"{vp}: grid looks blank ({colours} colours)"
                cap = page.inner_text("#b-grid-cap").replace(",", "")
                stats = blk.get("stats")
                if stats:
                    assert f"{stats['fee_rate_percentiles'][2]:.2f}" in cap, f"{vp}: caption {cap!r} lacks the summary median"
                assert str(blk["tx_count"]) in cap, f"{vp}: caption {cap!r} lacks tx count"

                # Switch to block order: re-lays out the cached payload, no new request.
                n_bins = len([u for u in reqs if "/txs.bin" in u])
                page.click("#b-grid-order button[data-order='block']")
                page.wait_for_timeout(400)
                assert len([u for u in reqs if "/txs.bin" in u]) == n_bins, f"{vp}: switching order refetched"
                assert page.get_attribute("#b-grid-order button[data-order='block']", "aria-pressed") == "true", f"{vp}: order button not pressed"
                idx = hover_cell(page, 0.004, 0.004)
                assert idx == "0", f"{vp}: in block order the top-left cell should be index 0, got {idx}"
                assert page.evaluate("document.documentElement.scrollWidth - innerWidth") <= 0, f"{vp}: horizontal overflow"

                if vp == "desktop":
                    # Back to fee-rate order: hover a filled cell, tooltip names that tx.
                    page.click("#b-grid-order button[data-order='rate']")
                    page.wait_for_timeout(300)
                    idx = hover_cell(page, 0.37, 0.21)
                    assert idx is not None, f"{vp}: hovering the grid sets no data-hover"
                    want = rows[int(idx)]["txid"]
                    tip_txt = page.evaluate(
                        "(() => { const t = document.getElementById('b-grid-tip'); return t && !t.hidden ? t.innerText : ''; })()"
                    )
                    short = re.search(r"[0-9a-f]{6,}…[0-9a-f]{6,}", tip_txt)
                    assert short is not None and SHORT_TXID.match(short.group(0)), f"{vp}: tooltip txid not short-hex: {tip_txt!r}"
                    assert want[:10] in tip_txt and want[-10:] in tip_txt, f"{vp}: tooltip {tip_txt!r} does not name tx {idx} = {want}"
                    # Click the cell -> /tx/<txid> through the app router.
                    page.click("#b-grid-canvas", position={"x": 0.37, "y": 0.21})
                    page.wait_for_timeout(800)
                    assert page.url.endswith(f"/tx/{want}"), f"{vp}: click went to {page.url}, want /tx/{want}"
                    page.go_back()
                    page.wait_for_function(
                        "document.getElementById('b-grid-canvas') && document.getElementById('b-grid-canvas').dataset.n",
                        timeout=15000,
                    )

                assert not errors, f"{vp}: console errors {errors[:3]}"
                page.close()
        finally:
            browser.close()
    print("BLOCK_GRID OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
