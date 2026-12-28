#!/usr/bin/env python3
"""/network: figures, shared range, sortable epochs, exports, live block, phone.

  python3 frontend/tests/market_network.py --base http://127.0.0.1:8787
"""
import sys

from marketkit import FAKE_EVENTS, PHONE, WAIT_MS, check, fetch, finish, main, open_page, saved

READY = "#nb-rates[data-series]"
XSPAN = "(id) => { const [a, b] = document.getElementById(id).dataset.xrange.split(',').map(Number); return b - a; }"
YEAR_S = 365 * 86400


def figures_and_range(browser, base):
    net = fetch(base, "/api/network")
    page = open_page(browser, base, "/network")
    page.wait_for_selector(READY, timeout=WAIT_MS)
    check(page.inner_text("#n-diff").endswith("T"), "difficulty is not shown in T")
    check(f"in {net['halving']['blocks_left']:,} blocks" in page.inner_text("#n-kpi"), "halving countdown")
    spans = [page.evaluate(XSPAN, c) for c in ("n-c-hash", "n-c-diff", "n-c-adj", "n-c-btime")]
    check(all(abs(s - YEAR_S) < 30 * 86400 for s in spans), f"one year by default: {spans}")
    plots = [page.get_attribute(c, "data-plot").split(",")[0] for c in ("#n-c-diff", "#n-c-adj")]
    check(plots[0] == plots[1], f"difficulty and adjustment axes do not line up: {plots}")
    page.focus("#n-c-diff")
    page.keyboard.press("End")
    page.wait_for_function("document.getElementById('n-c-adj').dataset.hover !== undefined", timeout=WAIT_MS)
    page.click("#n-range [data-v='all']")
    page.wait_for_function(f"({XSPAN})('n-c-hash') > {10 * YEAR_S}", timeout=WAIT_MS)
    finish(page, "network")


def epochs_and_exports(browser, base):
    epochs = fetch(base, "/api/network/epochs")
    page = open_page(browser, base, "/network")
    page.wait_for_selector("#n-epochs tbody tr", timeout=WAIT_MS)
    check(page.locator("#n-epochs tbody tr").count() == 12, "newest 12 epochs")
    page.click("#n-epochs button[data-sort=epoch]")
    first = page.inner_text("#n-epochs tbody tr:first-child td:first-child")
    check(first == str(epochs[-12]["epoch"]), f"ascending sort starts at {first}")
    check(len(saved(page, "#n-epochs-box [data-export=csv]").split()) == 13, "epoch CSV rows")
    diff = saved(page, "#n-c-diff-box [data-export=csv]").split()
    check(diff[0] == "epoch,start_time_utc,difficulty,change_fraction" and len(diff) == len(epochs) + 1, f"{diff[:2]}")
    page.wait_for_selector("#nb-share[data-series]", timeout=WAIT_MS)
    check(saved(page, "#nb-share-box [data-export=csv]").startswith("height,time_utc,fee_share_pct"), "share CSV header")
    pools = saved(page, "#nb-pools-box [data-export=csv]").splitlines()
    check(pools[0] == "pool,blocks,share_pct" and len(pools) > 3, f"pools CSV {pools[:2]}")
    finish(page, "network exports")


def live_block(browser, base):
    page = open_page(browser, base, "/network", init=FAKE_EVENTS)
    page.wait_for_selector(READY, timeout=WAIT_MS)
    page.wait_for_timeout(4500)  # the refresh throttle
    with page.expect_request(lambda r: "/api/blocks/stats" in r.url, timeout=WAIT_MS):
        page.evaluate("window.__emit('block', {height: 1, hash: 'a'.repeat(64)})")
    page.wait_for_selector("#n-kpi .cell", timeout=WAIT_MS)
    finish(page, "network live")


# Saturated pixels (series ink, never the grid or the hatch) in the canvas column at block `h`.
INK = """([id, h, half]) => {
  const c = document.getElementById(id);
  const [lo, hi] = c.dataset.xrange.split(',').map(Number);
  const [left, top, width, height] = c.dataset.plot.split(',').map(Number);
  const x = left + (h - lo + half) / (hi - lo + 2 * half) * width;
  const dpr = c.width / c.clientWidth;
  const data = c.getContext('2d').getImageData(Math.round(x * dpr), Math.round(top * dpr), 1, Math.floor(height * dpr) - 2).data;
  let n = 0;
  for (let i = 0; i < data.length; i += 4) {
    const rgb = [data[i], data[i + 1], data[i + 2]];
    if (data[i + 3] > 20 && Math.max(...rgb) - Math.min(...rgb) > 50) n++;
  }
  return n;
}"""
HOLE_MIN = 20


def holes(browser, base):
    """Nothing is drawn across blocks that are not read, and the chart says so."""
    page = open_page(browser, base, "/network")
    page.wait_for_selector(READY, timeout=WAIT_MS)
    page.wait_for_selector("#nb-share[data-series]", timeout=WAIT_MS)
    page.wait_for_timeout(300)
    lo, hi = (int(v) for v in page.get_attribute("#nb-rates", "data-xrange").split(","))
    heights = fetch(base, f"/api/blocks/stats?from={lo}&to={hi}")["height"]
    a, b = max(zip(heights, heights[1:]), key=lambda p: p[1] - p[0])
    check(b - a > HOLE_MIN, f"the mock has no long unread stretch: {a}..{b}")
    for chart in ("nb-rates", "nb-fees", "nb-share"):
        half = 0.5 if chart == "nb-fees" else 0
        ink = page.evaluate(INK, [chart, (a + b) / 2, half])
        check(ink == 0, f"{chart}: {ink} series pixels inside the hole {a}..{b}")
        check(page.evaluate(INK, [chart, a - HOLE_MIN, half]) > 0, f"{chart}: nothing drawn beside the hole")
        check(int(page.get_attribute(f"#{chart}", "data-holes") or 0) >= 1, f"{chart}: hole not marked")
    check("not read yet" in page.inner_text("#nb-cap"), f"caption: {page.inner_text('#nb-cap')!r}")
    for chart in ("n-c-adj", "nb-fees", "nb-share", "nb-rates"):
        ticks = page.get_attribute(f"#{chart}", "data-ticks")
        check("+0.00" not in ticks and "-0.00" not in ticks and "\u22120.00" not in ticks, f"{chart}: signed zero in {ticks}")
    finish(page, "network holes")


def pools_match(browser, base):
    """The window's pool table has the blocks and shares of /api/pools, as /pools shows them."""
    page = open_page(browser, base, "/network", init=FAKE_EVENTS)
    page.wait_for_selector("#nb-pools tbody tr", timeout=WAIT_MS)
    for window in ("1008", "4032"):
        api = fetch(base, f"/api/pools?blocks={window}")
        if window != "1008":
            page.click(f"#nb-win [data-v='{window}']")
        counted = f"{api['blocks']:,} of {int(window):,} blocks counted"
        page.wait_for_function("t => document.getElementById('nb-pools-src').textContent.includes(t)", arg=counted, timeout=WAIT_MS)
        shown = page.eval_on_selector_all("#nb-pools tbody tr", "rs => rs.map(r => [...r.cells].slice(0, 3).map(c => c.textContent.trim()))")
        table = {name: (blocks, share) for name, blocks, share in shown}
        by_name = {p["name"]: (f"{p['blocks']:,}", f"{p['blocks'] / api['blocks'] * 100:.1f} %") for p in api["pools"]}
        wrong = {n: (v, by_name.get(n)) for n, v in table.items() if n != "Other" and by_name.get(n) != v}
        check(not wrong, f"{window}: table differs from /api/pools: {wrong}")
        check(sum(int(b.replace(",", "")) for b, _ in table.values()) == api["blocks"], f"{window}: {table}")
        check(("Unknown" in table) == ("Unknown" in by_name), f"{window}: Unknown row {table.get('Unknown')}")
    finish(page, "network pools")


def phone(browser, base):
    page = open_page(browser, base, "/network", PHONE)
    page.wait_for_selector(READY, timeout=WAIT_MS)
    cut = page.eval_on_selector_all(".netkpi .sub", "els => els.filter(e => e.scrollWidth > e.clientWidth + 1).map(e => e.textContent)")
    check(not cut, f"phone KPI sublines cut: {cut}")
    finish(page, "network phone")


if __name__ == "__main__":
    sys.exit(main("market network", plain=[figures_and_range, epochs_and_exports, live_block, holes, pools_match, phone], flag="--base"))
