#!/usr/bin/env python3
"""The fee market below 1 sat/vB: figures, the floor, legends, the depth curve, the phone search box.

  python3 frontend/tests/low_fees.py --base http://127.0.0.1:8787
"""
import json
import struct
import sys

from marketkit import FAKE_EVENTS, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

EDGES = [0.1, 0.2, 0.5, 1, 2, 3, 5, 8, 12, 20, 35, 60, 100, 200]
TINY, FLOOR = 0.00412, 0.205
# The colours of a legend's swatches, in order.
# A coinbase and three transactions, for the mined block grid.
BLOCK_RATES = [0, 0.15, 0.7, 3]
SWATCHES = """(sel) => [...document.querySelectorAll(sel)].map((e) => getComputedStyle(e).backgroundColor)"""


def bucket(rate):
    return sum(rate >= edge for edge in EDGES)


def figure(rate):
    return f"{rate:#.3g}" if 0 < rate < 1 else f"{rate:,.2f}"


def pack(rates):
    """ABTX v1 of transactions of 200 vB with these fee rates."""
    n = len(rates)
    head = b"ABTX" + struct.pack("<III", 1, n, 0) + struct.pack(f"<{n}I", *[200] * n)
    return head + struct.pack(f"<{n}f", *rates) + b"".join(i.to_bytes(32, "big") for i in range(n))


def answer_with(mempool):
    return lambda route: route.fulfill(content_type="application/json", body=json.dumps(mempool))


def legend(page, selector, occurring, name):
    page.wait_for_function("(s) => document.querySelectorAll(s).length > 0", arg=selector, timeout=WAIT_MS)
    colours = page.evaluate(SWATCHES, selector)
    check(len(colours) == len(occurring), f"{name}: {len(colours)} legend entries for bands {occurring}")
    check(len(set(colours)) == len(colours), f"{name}: two bands share a colour: {colours}")


def floor_and_figures(browser, base):
    """The floor to enter is the purge rate; the lowest transaction is beside it; nothing reads 0.00."""
    mempool = fetch(base, "/api/mempool") | {"purge_fee_rate": FLOOR, "min_fee_rate": TINY}
    routes = [("**/api/mempool", answer_with(mempool))]
    for path, tile, sub in (("/", "#h-min", "#h-min-sub"), ("/mempool", "#m-min", "#m-lowest")):
        page = open_page(browser, base, path, init=FAKE_EVENTS, routes=routes)
        page.wait_for_selector(tile, timeout=WAIT_MS)
        check(page.inner_text(tile) == figure(FLOOR), f"{path}: floor reads {page.inner_text(tile)!r}")
        check(figure(TINY) in page.inner_text(sub), f"{path}: sub line {page.inner_text(sub)!r}")
        # A live event has only the totals: the floor stays, the lowest rate follows.
        page.evaluate("window.__emit('mempool', {count: 9, vsize: 2000, total_fee: 400, min_fee_rate: 0.15})")
        page.wait_for_function("(s) => document.querySelector(s).textContent.includes('0.150')", arg=sub, timeout=WAIT_MS)
        check(page.inner_text(tile) == figure(FLOOR), f"{path}: floor after an event {page.inner_text(tile)!r}")
        finish(page, f"{path} floor")


def history_legends(browser, base):
    data = fetch(base, "/api/mempool/history?range=24h")
    used = [i for i in range(len(EDGES) + 1) if any(p[8][i] for p in data["points"])]
    check(used[:3] != [] and used[0] < 3, f"the mock has no sub-1 market: {used}")
    for path, selector in (("/", "#h-trend-leg i"), ("/mempool", "#m-hist-leg i")):
        for theme in ("dark", "light"):
            page = open_page(browser, base, path)
            page.emulate_media(color_scheme=theme)
            legend(page, selector, used, f"{path} {theme}")
            finish(page, f"{path} legend")


def block_and_strip_legends(browser, base):
    # The mock's blocks have no transaction under 1 sat/vB, so this one is served some.
    routes = [("**/api/block/977390/txs.bin", answer(content_type="application/octet-stream", body=pack(BLOCK_RATES)))]
    page = open_page(browser, base, "/block/977390?tab=visualize", routes=routes)
    page.wait_for_selector("#b-grid-canvas[data-n]", timeout=WAIT_MS)
    height = page.locator("#b-grid-legend .legend-row")
    height.first.wait_for(timeout=WAIT_MS)
    check(0 < height.count() <= len(EDGES) + 1, f"grid legend rows: {height.count()}")
    labels = height.all_inner_texts()
    bands = [t.strip() for t in labels]
    check(bands == ["0.1 – 0.2", "0.5 – 1", "3 – 5", "coinbase", "unused block space"], f"grid bands: {bands}")
    ticks = json.loads(page.get_attribute("#b-fee", "data-ticks"))
    check("0" not in ticks, f"fee curve has a zero tick: {ticks}")
    finish(page, "block legend")
    page = open_page(browser, base, "/blocks?tab=visualize")
    page.wait_for_selector(".bt i", state="attached", timeout=WAIT_MS)
    fills = page.eval_on_selector_all(".bt i", "els => [...new Set(els.map(e => getComputedStyle(e).backgroundColor))]")
    legend(page, "#bs-legend i:not(.hatch)", fills, "block strip")
    finish(page, "strip legend")


def bubble_legend(browser, base):
    """The legend lists the bands of the transactions held, which grow while the page is open."""
    page = open_page(browser, base, "/mempool?tab=visualize", init=FAKE_EVENTS)
    page.wait_for_selector("#m-bub-leg i", timeout=WAIT_MS)
    held = saved(page, "#m-bub-box [data-export=csv]").split()[1:]
    used = sorted({bucket(float(line.split(",")[1])) for line in held})
    legend(page, "#m-bub-leg i", used, "mempool bubbles")
    finish(page, "bubble legend")


def depth_curve(browser, base):
    mempool = fetch(base, "/api/mempool")
    lowest = min(rate for rate, _ in mempool["fee_histogram"] if rate)
    page = open_page(browser, base, "/mempool")
    page.wait_for_selector("#m-depth[data-yrange]", timeout=WAIT_MS)
    low = float(page.get_attribute("#m-depth", "data-yrange").split(",")[0])
    check(low <= lowest, f"depth axis starts at {low}, data at {lowest}")
    ticks = json.loads(page.get_attribute("#m-depth", "data-ticks"))
    check("0" not in ticks and any(float(t) < 1 for t in ticks), f"depth ticks: {ticks}")
    finish(page, "depth")


def phone_search(browser, base):
    page = open_page(browser, base, "/", PHONE)
    page.wait_for_selector("#q", timeout=WAIT_MS)
    over = page.evaluate("""() => document.fonts.ready.then(() => {
      const q = document.getElementById('q'), style = getComputedStyle(q);
      const g = document.createElement('canvas').getContext('2d');
      g.font = style.font;
      return g.measureText(q.placeholder).width + parseFloat(style.paddingLeft) + parseFloat(style.paddingRight) - q.clientWidth;
    })""")
    check(over <= 0, f"placeholder cut by {over}px")
    finish(page, "phone search")


if __name__ == "__main__":
    sys.exit(main("low fees", plain=[floor_and_figures, history_legends, block_and_strip_legends, bubble_legend, depth_curve, phone_search]))
