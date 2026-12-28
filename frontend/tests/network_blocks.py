#!/usr/bin/env python3
"""Playwright check of the Blocks section on /network against scripts/mock-api.py.

  python3 frontend/tests/network_blocks.py --base http://127.0.0.1:8787
"""
import argparse
import json
import sys
import time
import urllib.request
from urllib.parse import parse_qs, urlparse
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]


def fetch_json(base, path):
    with urllib.request.urlopen(urllib.request.Request(base + path), timeout=20) as r:
        return json.loads(r.read())


def series_of(page, canvas_id):
    return json.loads(page.evaluate(
        f"document.getElementById({canvas_id!r}).dataset.series || '[]'"))


def check_stats_error(browser, base):
    """A failing /api/blocks/stats is reported in the Blocks caption instead of leaving the section blank."""
    page = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
    body = json.dumps({"error": {"code": "not_found", "message": "no block statistics"}})  # docs/API.md error shape
    page.route("**/api/blocks/stats*", lambda route: route.fulfill(status=404, content_type="application/json", body=body))
    page.goto(base + "/network")
    page.wait_for_selector("#nb-win", timeout=30000)
    page.wait_for_function("document.getElementById('nb-cap').textContent.includes('unavailable')", timeout=15000)
    cap = page.inner_text("#nb-cap")
    assert "no block statistics" in cap, f"Blocks caption {cap!r} does not carry the API error"
    page.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base

    net = fetch_json(base, "/api/network")

    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        page = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
        errors = []
        page.on("console", lambda m: m.type == "error" and errors.append(m.text))
        page.on("pageerror", lambda e: errors.append(str(e)))

        page.goto(base + "/network")
        page.wait_for_load_state("networkidle")
        page.wait_for_selector("#nb-win", timeout=30000)

        # --- default window: data-series counts match the API ---------------
        page.wait_for_function(
            "document.getElementById('nb-rates').dataset.series && "
            "JSON.parse(document.getElementById('nb-rates').dataset.series).length > 0",
            timeout=30000)

        # The charts' x-range hi bound is the tip height they fetched. Read it,
        # then fetch the matching stats. A block event can retrigger showWindow
        # between the two reads; if the counts drift by one, retry.
        page_tip = None
        band = p50 = avg = None
        stats = None
        n = 0
        exact_blocks = 0
        # Read x-range and series in one snapshot (atomic), then fetch the
        # stats for exactly that rendered block range. The x-range lo/hi are
        # the first/last block the chart actually drew, so this always matches
        # the series even when the live tip lands on a gap block.
        for _ in range(25):
            snap = page.evaluate(
                "(() => { const c = document.getElementById('nb-rates'); "
                "const x = c.dataset.xrange || ''; "
                "const s = JSON.parse(c.dataset.series || '[]'); "
                "return { x, band: s.find((z) => z.kind === 'band')?.n, "
                "p50: s.find((z) => z.label === 'p50')?.n, "
                "avg: s.find((z) => z.label === 'avg')?.n }; })()")
            lo, hi = (int(v) for v in snap["x"].split(","))
            stats = fetch_json(base, f"/api/blocks/stats?from={lo}&to={hi}")
            n = len(stats["height"])
            exact_blocks = sum(1 for e in stats["exact"] if e)
            if (snap["band"] == exact_blocks and snap["p50"] == exact_blocks
                    and snap["avg"] == n):
                band = {"n": snap["band"]}
                p50 = {"n": snap["p50"]}
                avg = {"n": snap["avg"]}
                page_tip = hi
                break
            page.wait_for_timeout(400)
        assert band is not None, "could not align chart series with API stats"
        # The pool table is the server's pool window, not a count of the series.
        window = fetch_json(base, "/api/pools?blocks=1008")
        has_unknown = any(p["slug"] == "unknown" for p in window["pools"])

        stats_4032 = fetch_json(base, f"/api/blocks/stats?from={max(0, page_tip - 4032 + 1)}&to={page_tip}")
        exact_4032 = sum(1 for e in stats_4032["exact"] if e)

        assert band["n"] == exact_blocks, f"band n {band['n']} != exact {exact_blocks}"
        assert p50["n"] == exact_blocks, f"p50 n {p50['n']} != exact {exact_blocks}"
        assert avg["n"] == n, f"avg n {avg['n']} != total {n}"

        fees_series = series_of(page, "nb-fees")
        assert len(fees_series) == 2, f"fees series count {len(fees_series)}"
        full_series = series_of(page, "nb-full")
        assert len(full_series) == 1, f"fullness series count {len(full_series)}"

        # --- pool table sums ----------------------------------------------
        page.wait_for_selector("#nb-pools tbody tr", timeout=10000)
        rows = page.locator("#nb-pools tbody tr").all()
        assert 1 <= len(rows) <= 14, f"pool row count {len(rows)}"
        total_blocks = 0
        total_share = 0.0
        pool_cells = []
        for row in rows:
            cells = row.locator("td").all()
            pool_cells.append(cells[0].inner_text())
            total_blocks += int(cells[1].inner_text())
            total_share += float(cells[2].inner_text().replace("%", ""))
        assert total_blocks == window["blocks"], f"pool blocks sum {total_blocks} != {window['blocks']}"
        assert abs(total_share - 100.0) < 1.0, f"pool shares sum {total_share}"
        if has_unknown:
            assert "Unknown" in pool_cells, "missing Unknown row for pool -1"

        # --- switch to "4 weeks" requests a 4032-height range -------------
        stats_requests = []
        page.on("request", lambda req: stats_requests.append(req.url)
                if "/api/blocks/stats" in req.url else None)
        page.click("#nb-win button[data-v='4032']")
        deadline = time.time() + 10
        got_4032 = False
        while time.time() < deadline:
            for u in stats_requests:
                qs = parse_qs(urlparse(u).query)
                try:
                    f_ = int(qs.get("from", ["-1"])[0]); t_ = int(qs.get("to", ["-1"])[0])
                except ValueError:
                    continue
                if t_ - f_ + 1 == 4032:
                    got_4032 = True
                    break
            if got_4032:
                break
            page.wait_for_timeout(100)
        assert got_4032, f"4032 range not requested: {stats_requests}"
        page.wait_for_function(
            "document.getElementById('nb-rates').dataset.series && "
            "JSON.parse(document.getElementById('nb-rates').dataset.series)[0].n > 0",
            timeout=30000)
        series4 = series_of(page, "nb-rates")
        band4 = [s for s in series4 if s["kind"] == "band"][0]
        # Re-read the tip the 4032 render used (a block may have advanced it).
        # Fetch stats for the exact rendered x-range so gaps don't shift it.
        for _ in range(10):
            xr4 = page.evaluate("document.getElementById('nb-rates').dataset.xrange")
            lo4, hi4 = (int(v) for v in xr4.split(","))
            st4 = fetch_json(base, f"/api/blocks/stats?from={lo4}&to={hi4}")
            exact4 = sum(1 for e in st4["exact"] if e)
            if band4["n"] == exact4:
                break
            page.wait_for_timeout(400)
            series4 = series_of(page, "nb-rates")
            band4 = [s for s in series4 if s["kind"] == "band"][0]
        assert band4["n"] == exact4, f"4032 band n {band4['n']} != exact {exact4}"

        assert not errors, f"console errors: {errors[:3]}"
        page.close()

        # --- no horizontal overflow at 390 px ------------------------------
        narrow = browser.new_page(viewport={"width": 390, "height": 900}, color_scheme="dark")
        narrow_errors = []
        narrow.on("console", lambda m: m.type == "error" and narrow_errors.append(m.text))
        narrow.goto(base + "/network")
        narrow.wait_for_load_state("networkidle")
        narrow.wait_for_selector("#nb-win", timeout=30000)
        overflow = narrow.evaluate(
            "() => document.documentElement.scrollWidth > document.documentElement.clientWidth")
        assert not overflow, f"horizontal overflow at 390 px: {overflow}"
        assert not narrow_errors, f"narrow console errors: {narrow_errors[:3]}"
        narrow.close()
        check_stats_error(browser, base)
        browser.close()

    print(json.dumps({
        "blocks": n, "exact": exact_blocks, "pool_rows": len(rows),
        "pool_share_sum": round(total_share, 2), "overflow_390": False,
    }, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
