#!/usr/bin/env python3
"""Playwright check of the page frame and shared components on Home and Block.

  python3 frontend/tests/design_ui.py --base http://127.0.0.1:8787
"""
import argparse
import json
import sys
import time
import urllib.request
from pathlib import Path

from playwright.sync_api import sync_playwright

# No software-GL flags: nothing here uses WebGL, and emulating a GPU on a loaded Pi
# stalls animation frames for seconds at a time.
ARGS = ["--no-sandbox"]
DESK, PHONE = (1440, 900), (390, 844)
CLS_MAX = 0.02
FONT_DELAY_S = 0.3
SETTLE_MS = 6000
MIN_HIT = 44
CLS_SCRIPT = ("window.__cls=0;new PerformanceObserver(l=>{for(const e of l.getEntries())"
              "if(!e.hadRecentInput)window.__cls+=e.value}).observe({type:'layout-shift',buffered:true});")
failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def open_page(browser, size, **kw):
    page = browser.new_page(viewport={"width": size[0], "height": size[1]}, color_scheme="dark", **kw)
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: m.type == "error" and errors.append(m.text))
    return page, errors


def overflow(page):
    return page.evaluate("document.documentElement.scrollWidth - innerWidth")


def slow_font(route):
    time.sleep(FONT_DELAY_S)
    route.continue_()


def layout_shift(browser, base, path, size):
    page, errors = open_page(browser, size)
    page.add_init_script(CLS_SCRIPT)
    page.route("**/*.woff2", slow_font)
    page.goto(base + path)
    page.wait_for_timeout(SETTLE_MS)
    cls = page.evaluate("window.__cls")
    check(cls < CLS_MAX, f"{path} @{size[0]}: CLS {cls:.4f}")
    check(overflow(page) <= 0, f"{path} @{size[0]}: horizontal overflow {overflow(page)}px")
    check(not errors, f"{path} @{size[0]}: {errors[:3]}")
    page.close()
    return round(cls, 4)


def home(browser, base):
    page, errors = open_page(browser, DESK)
    page.goto(base + "/")
    page.wait_for_selector(".blk.mined", timeout=20000)
    fold = page.evaluate("() => document.querySelector('#app .cells').getBoundingClientRect().bottom")
    check(fold <= DESK[1], f"ribbon and KPIs end below the fold: {fold}")
    check(page.locator(".blk.next").count() >= 1, "no projected blocks in the ribbon")
    page.wait_for_function("document.querySelector('#h-blocks .share-cell')", timeout=30000)
    page.wait_for_selector("#h-trend[data-empty], #h-trend[data-series]", timeout=20000)
    first = "#h-blocks tbody tr:first-child td:nth-child(3)"
    page.click("#h-blocks button[data-sort=txs]")
    values = [int(t.replace(",", "")) for t in page.locator("#h-blocks tbody tr td:nth-child(3)").all_inner_texts()]
    check(values == sorted(values, reverse=True), f"sort by txs: {values}")
    check(page.locator("#h-blocks th[aria-sort=descending]").count() == 1, "aria-sort not set")
    page.click("#h-blocks button[data-sort=txs]")
    check(int(page.inner_text(first).replace(",", "")) == min(values), "second click does not reverse")
    check(not errors, f"home: {errors[:3]}")
    page.close()


def palette(browser, base):
    page, errors = open_page(browser, DESK)
    page.goto(base + "/")
    page.wait_for_selector(".blk.mined", timeout=20000)
    page.keyboard.press("Control+k")
    page.wait_for_selector("dialog.cmdk[open]", timeout=5000)
    page.keyboard.type("pools")
    page.keyboard.press("Enter")
    page.wait_for_function("location.pathname === '/pools'", timeout=10000)
    page.keyboard.press("/")
    page.wait_for_selector("dialog.cmdk[open]", timeout=5000)
    page.keyboard.type("977000")
    page.keyboard.press("Enter")
    page.wait_for_function("location.pathname === '/block/977000'", timeout=10000)
    page.wait_for_selector("#b-sum", timeout=20000)
    page.keyboard.press("Control+k")
    page.wait_for_selector("dialog.cmdk[open]", timeout=5000)
    check("Block 977,000" in page.inner_text("dialog.cmdk ul"), "visited block is not listed as recent")
    page.keyboard.press("Escape")
    check(page.locator("dialog.cmdk[open]").count() == 0, "Escape does not close the palette")
    check(not errors, f"palette: {errors[:3]}")
    page.close()


def block(browser, base, height):
    page, errors = open_page(browser, DESK)
    page.goto(base + f"/block/{height}")
    page.wait_for_selector("#b-sum", timeout=20000)
    check(page.locator("[data-slot=bubbles]").is_hidden(), "empty bubbles slot is visible")
    page.click("#tab-visualize")
    check(page.url.endswith("?tab=visualize"), f"tab not in URL: {page.url}")
    page.wait_for_selector("#b-fee[data-series]", timeout=30000)
    fits = page.evaluate("() => { const c = document.getElementById('b-grid-canvas'); return c.height > 0 && c.getBoundingClientRect().width <= c.closest('.panel').clientWidth; }")
    check(fits, "transaction map wider than its panel")
    page.focus("#b-grid-canvas")
    page.keyboard.press("ArrowRight")
    page.wait_for_function("!document.getElementById('b-grid-tip').hidden && document.getElementById('b-grid-canvas').dataset.hover !== undefined", timeout=5000)
    with page.expect_download() as dl:
        page.click("#b-curve .menu summary")
        page.click("#b-curve [data-export=csv]")
    check(dl.value.suggested_filename == "fee-curve.csv", dl.value.suggested_filename)
    page.focus("#tab-visualize")
    page.keyboard.press("ArrowRight")
    check(page.url.endswith("?tab=composition"), f"arrow key does not open Composition: {page.url}")
    page.keyboard.press("ArrowRight")
    check(page.url.endswith("?tab=data") and page.locator("#b-list .vr").first.is_visible(), "arrow key does not open Data")
    page.reload()
    page.wait_for_selector("#b-list .vr", timeout=20000)
    check(page.get_attribute("#tab-data", "aria-selected") == "true", "tab lost on reload")
    page.click(".eh .menu summary")
    kinds = page.eval_on_selector_all(".eh .menu-list > *", "els => els.map(e => e.textContent)")
    check(kinds == ["CSV", "JSON", "PNG", "Print / save as PDF"], f"export entries: {kinds}")
    with page.expect_download() as dl:
        page.click(".eh [data-export=png]")
    check(Path(dl.value.path()).read_bytes()[:4] == b"\x89PNG", "PNG export is not a PNG")
    check(page.locator(".menu[open]").count() == 0, "menu stays open after a choice")
    check(not errors, f"block: {errors[:3]}")
    page.close()


CHART_PAGE = """async () => {
  const { createChart } = await import('/assets/lib/chart.js');
  document.getElementById('app').innerHTML = '<canvas id="c1" class="chart"></canvas><canvas id="c2" class="chart"></canvas>';
  const xs = Array.from({ length: 3000 }, (_, i) => 1700000000 + i * 600);
  const opts = { series: [{ label: 'a', color: '--accent', kind: 'bar' }] };
  window.__c = ['c1', 'c2'].map((id) => createChart(document.getElementById(id), opts));
  window.__c.forEach((c) => c.setData(xs, [xs.map((_, i) => i % 97)]));
}"""


def charts(browser, base):
    """Binning, shared crosshair, keyboard readout, exports, and hover on a high-DPI screen."""
    page, errors = open_page(browser, DESK, device_scale_factor=2)
    page.goto(base + "/labels")
    page.wait_for_selector("#l-results", timeout=20000)
    page.evaluate(CHART_PAGE)
    page.wait_for_selector("#c2[data-binned]", timeout=10000)
    plot = [float(v) for v in page.get_attribute("#c1", "data-plot").split(",")]
    page.locator("#c1").hover(position={"x": plot[0] + plot[2] * 0.75, "y": 50})
    page.wait_for_timeout(200)
    at = int(page.get_attribute("#c1", "data-hover") or -1)
    check(abs(at - 2250) < 30, f"hover at 75 % of the plot on a 2x screen gives index {at}")
    check(page.get_attribute("#c2", "data-hover") == str(at), "crosshair is not shared")
    page.focus("#c1")
    page.keyboard.press("End")
    page.keyboard.press("ArrowLeft")
    page.wait_for_timeout(200)
    check(page.get_attribute("#c1", "data-hover") == "2998", "arrow keys do not move the cursor")
    page.wait_for_function("document.querySelector('#c1 + .sr').textContent.includes('a: 88')", timeout=5000)
    with page.expect_download() as dl:
        page.evaluate("window.__c[0].exportCsv('a.csv')")
    rows = Path(dl.value.path()).read_text().split()
    check(rows[0] == "time_utc,a" and len(rows) == 3001, f"CSV export: {rows[:2]} ({len(rows)} lines)")
    with page.expect_download() as dl:
        page.evaluate("window.__c[0].exportPng('a.png')")
    check(Path(dl.value.path()).read_bytes()[:4] == b"\x89PNG", "chart PNG export")
    check(not errors, f"charts: {errors[:3]}")
    page.close()


# A link the phone layout takes out of the bar (`.hide-sm`, listed under More instead) is no target.
SHOWN_HEIGHTS = ("els => els.filter(e => getComputedStyle(e).display !== 'none')"
                 ".map(e => e.getBoundingClientRect().height)")


def phone(browser, base, height):
    page, errors = open_page(browser, PHONE)
    for path in ("/", f"/block/{height}"):
        page.goto(base + path)
        page.wait_for_selector(".cells .v", timeout=20000)
        nav = page.locator("body > header nav").bounding_box()
        check(nav["y"] + nav["height"] >= PHONE[1] - 1, f"nav is not at the bottom: {nav}")
        page.eval_on_selector_all("details.menu", "els => els.forEach(e => e.open = true)")  # measured as tapped
        sizes = page.eval_on_selector_all("nav a, .tab, .eh .btn, #unit, #theme, #cmdk-open", SHOWN_HEIGHTS)
        page.eval_on_selector_all("details.menu", "els => els.forEach(e => e.open = false)")
        check(min(sizes) >= MIN_HIT, f"{path}: target smaller than {MIN_HIT}px: {min(sizes)}")
        check(overflow(page) <= 0, f"{path} phone: overflow {overflow(page)}px")
    check(not errors, f"phone: {errors[:3]}")
    page.close()


CLIPPED = "els => els.filter(e => e.scrollWidth > e.clientWidth).map(e => e.textContent.trim())"
DESK_WIDTHS = (1440, 1280, 1024)
LONGEST_AGE = "23 h 59 min ago"
ELLIPSIZED = ("els => els.filter(e => e.offsetParent && e.clientWidth > 1 && getComputedStyle(e).overflowX === 'hidden'"
              " && e.scrollWidth > e.clientWidth + 1).map(e => e.innerText.slice(0, 30))")
SPILLS = ("els => els.filter(e => e.scrollWidth > e.clientWidth || e.getBoundingClientRect().right > "
          "e.parentElement.getBoundingClientRect().right).map(e => e.textContent.trim())")
ROWS = "els => [...new Set(els.map(e => Math.round(e.getBoundingClientRect().top)))].length"


def kpi_rows(browser, base):
    """Home KPIs: one row on a desk, two tiles a row on a phone, fee estimates above the blocks."""
    for size, want in ((DESK, 2), (PHONE, 4)):
        page, _ = open_page(browser, size)
        page.goto(base + "/")
        page.wait_for_selector("#h-net .cell", timeout=20000)
        # One evaluate: the network tiles are replaced when /api/network answers, and a replaced
        # element measured between Playwright's query and read reports top 0, a row of its own.
        rows = page.evaluate(f"() => ({ROWS})([...document.querySelectorAll('.home-kpis > .cell, #h-net .cell')])")
        tiles = page.locator(".home-kpis .cell").count()
        check(tiles == rows * (8 // want), f"home KPIs @{size[0]}: {tiles} tiles leave a hole in {rows} rows")
        check(rows == want, f"home KPIs @{size[0]}: {rows} rows, want {want}")
        if size == PHONE:
            tops = page.evaluate("() => ['.fee-row', '#h-blocks'].map(s => document.querySelector(s).getBoundingClientRect().top)")
            check(tops[0] < tops[1], f"fee estimates sit below the latest blocks on a phone: {tops}")
        page.close()


def readable_numbers(browser, base, height):
    """No share or audit figure is cut off, and a share bar runs 0-100 %."""
    page, _ = open_page(browser, DESK)
    page.goto(base + "/pools")
    page.wait_for_selector("#pools-table tbody td", timeout=30000)
    clipped = page.eval_on_selector_all("#pools-table tbody td:nth-child(4)", CLIPPED)
    check(not clipped, f"pool shares cut off: {clipped[:3]}")
    page.goto(base + "/network")
    page.wait_for_selector("#nb-pools tbody .bar", timeout=60000)
    share, width = page.evaluate("() => { const r = document.querySelector('#nb-pools tbody tr'); return [parseFloat(r.cells[2].textContent), parseFloat(r.querySelector('.bar i').style.width)]; }")
    check(abs(share - width) <= 0.1, f"network share bar {width} % for a {share} % share")
    page.goto(base + "/")
    page.wait_for_selector("#h-blocks .share-cell", timeout=30000)
    clipped = page.eval_on_selector_all("#h-blocks td.c-age", CLIPPED)
    check(not clipped, f"block ages cut off: {clipped[:3]}")
    page.close()
    page, _ = open_page(browser, PHONE)
    page.goto(base + "/pools")
    page.wait_for_selector("#pools-table tbody a", timeout=30000)
    clipped = page.eval_on_selector_all("#pools-table td:not(:first-child)", CLIPPED)
    check(not clipped, f"phone pool figures cut off: {clipped[:3]}")
    page.click("#pools-table tbody a")
    page.wait_for_selector("#pool-blocks tbody td", timeout=30000)
    clipped = page.eval_on_selector_all("#pool-blocks td", CLIPPED)
    check(not clipped, f"phone pool block figures cut off: {clipped[:3]}")
    check(overflow(page) <= 0, f"pool page phone: overflow {overflow(page)}px")
    page.goto(base + f"/block/{height}?tab=visualize")
    page.wait_for_selector(".audit-tiles dd", timeout=30000)
    clipped = page.eval_on_selector_all(".audit-tiles dd", SPILLS)
    check(not clipped, f"audit figures cut off on a phone: {clipped}")
    page.close()


def desk_widths(browser, base):
    """Nothing on Home is cut to an ellipsis at any desk width, the longest age included."""
    for width in DESK_WIDTHS:
        page, _ = open_page(browser, (width, DESK[1]))
        page.goto(base + "/")
        page.wait_for_selector("#h-blocks .share-cell", state="attached", timeout=30000)
        page.wait_for_selector(".fee-row .v", timeout=30000)
        page.eval_on_selector_all("#h-blocks td.c-age", f"els => els.forEach(e => e.textContent = '{LONGEST_AGE}')")
        clipped = page.eval_on_selector_all("#app *", ELLIPSIZED)
        check(not clipped, f"home @{width}: cut off {sorted(set(clipped))[:6]}")
        page.close()


def touch_phone(browser, base, height):
    """No keyboard hints on a touch screen, and the bottom bar covers nothing."""
    page, _ = open_page(browser, PHONE, has_touch=True, is_mobile=True)
    for path in ("/", f"/block/{height}"):
        page.goto(base + path)
        page.wait_for_selector(".cells .v", timeout=20000)
        key, name = page.inner_text("#cmdk-open").strip(), page.get_attribute("#cmdk-open", "aria-label")
        check(not key and name and page.locator("#cmdk-open svg").is_visible(), f"{path}: a key name on a touch screen: {key!r}")
        check("( / )" not in page.get_attribute("#q", "placeholder"), f"{path}: key hint on a touch screen")
        page.wait_for_timeout(1000)
        page.evaluate("window.scrollTo(0, document.body.scrollHeight)")
        last = page.evaluate("Math.max(...[...document.querySelectorAll('#app .panel')].map(e => e.getBoundingClientRect().bottom))")
        nav = page.locator("body > header nav").bounding_box()
        check(last <= nav["y"], f"{path}: the bottom bar covers content ({last} > {nav['y']})")
    page.close()


def late_statistics(browser, base):
    """A block without statistics says so and fills in when they arrive."""
    calls = []

    def blocks(route):
        body = route.fetch().json()
        calls.append(1)
        # Not every block of the mock has statistics: borrow those of one that does.
        body[0]["stats"] = next(b["stats"] for b in body[1:] if "stats" in b)
        if len(calls) == 1:
            del body[0]["stats"]
        route.fulfill(json=body)

    page, errors = open_page(browser, DESK)
    page.route("**/api/blocks?*", blocks)
    page.goto(base + "/")
    cell = "#h-blocks tbody tr:first-child td.c-fee"
    page.wait_for_selector(cell + " [title*='still being computed']", timeout=20000)
    page.wait_for_function(f"!document.querySelector('{cell} [title]')", timeout=30000)
    check("still being" not in (page.inner_text(cell) or ""), "statistics never arrived")
    check(not errors, f"late statistics: {errors[:3]}")
    page.close()


def list_headers(browser, base, height):
    """A page's own styles once hid the column heads of every other page's long list."""
    page, _ = open_page(browser, DESK)
    page.goto(f"{base}/block/{height}?tab=data")
    page.wait_for_selector("#b-list .vr")
    head = page.locator(".vh").first.bounding_box()
    check(head and head["height"] >= 20 and head["width"] > 600, f"list header not shown: {head}")
    page.close()


def ages(browser, base):
    page, _ = open_page(browser, DESK)
    page.goto(base + "/labels")
    got = page.evaluate("async () => { const f = await import('/assets/lib/fmt.js'); return [3599, 3600, 4380, 90000].map(s => f.age(0, s)); }")
    check(got == ["59 min ago", "1 h 0 min ago", "1 h 13 min ago", "1 d ago"], f"ages: {got}")
    page.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with urllib.request.urlopen(base + "/api/tip", timeout=30) as r:
        height = json.loads(r.read())["height"] - 5
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        shifts = {f"{path}@{size[0]}": layout_shift(browser, base, path, size)
                  for path in ("/", f"/block/{height}", f"/block/{height}?tab=visualize") for size in (DESK, PHONE)}
        home(browser, base)
        palette(browser, base)
        block(browser, base, height)
        charts(browser, base)
        phone(browser, base, height)
        kpi_rows(browser, base)
        readable_numbers(browser, base, height)
        touch_phone(browser, base, height)
        late_statistics(browser, base)
        ages(browser, base)
        list_headers(browser, base, height)
        desk_widths(browser, base)
        browser.close()
    print(json.dumps({"cls": shifts}))
    for f in failures:
        print("FAIL:", f)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
