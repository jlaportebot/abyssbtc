#!/usr/bin/env python3
"""/mempool: figures, history notes, live updates, pause, mined removal, filters, exports.

  python3 frontend/tests/market_mempool.py --base http://127.0.0.1:8787
"""
import json
import sys

from marketkit import FAKE_EVENTS, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

HISTORY = "**/api/mempool/history*"
RECENT = "/api/mempool/recent"
COUNT = "Number(document.getElementById('m-bubbles').dataset.count)"


def rate(value):
    """A fee rate as the pages print it."""
    return f"{value:#.3g}" if 0 < value < 1 else f"{value:,.2f}"


def band_names(bounds):
    """The history CSV's band columns, lowest first: MvB, named by the fee rates in sat/vB."""
    edges = [f"{b:g}" for b in bounds]
    between = [f"vsize_mvb_{a}_to_{b}_sat_vb" for a, b in zip(edges, edges[1:])]
    return [f"vsize_mvb_below_{edges[0]}_sat_vb", *between, f"vsize_mvb_{edges[-1]}_sat_vb_up"]


def figures_and_charts(browser, base):
    # A floor and a lowest rate that differ, so that the tile cannot show one for the other.
    mp = fetch(base, "/api/mempool") | {"purge_fee_rate": 0.205, "min_fee_rate": 0.0123}
    bands = fetch(base, "/api/mempool/history?range=24h")["bands"]
    # No live events: they would replace the lowest rate with the mock's own.
    page = open_page(browser, base, "/mempool", init=FAKE_EVENTS, routes=[("**/api/mempool", answer(json=mp))])
    page.wait_for_selector("#m-hist[data-series]", timeout=WAIT_MS)
    page.wait_for_selector("#m-depth[data-series]", timeout=WAIT_MS)
    check(page.inner_text("#m-count") == f"{mp['count']:,}", "count differs from the API")
    check(page.inner_text("#m-clear") == f"{mp['vsize'] / 1e6:.1f}", "blocks to clear is not vsize in MvB")
    check(page.inner_text("#m-min") == rate(mp["purge_fee_rate"]), f"floor tile: {page.inner_text('#m-min')!r}")
    lowest = page.inner_text("#m-lowest")
    check(lowest == f"lowest in pool: {rate(mp['min_fee_rate'])}", f"lowest rate: {lowest!r}")
    check(page.get_attribute("#m-hist", "data-runs") == "2", "the recording gap was not kept as a gap")
    check(page.get_attribute("#m-est", "data-series").count('"line"') == 3, "three fee estimate lines")
    rows = saved(page, "#m-hist-box [data-export=csv]").split()
    header = rows[0].split(",")
    check(header == ["time_utc", *band_names(bands)] and len(rows) > 100, f"history CSV: {rows[:2]}")
    check(saved(page, "#m-depth-box [data-export=csv]").startswith("blocks_ahead,fee_rate_sat_vb"), "depth CSV header")
    page.focus("#m-hist")
    page.keyboard.press("End")
    page.wait_for_function("document.getElementById('m-est').dataset.hover !== undefined", timeout=WAIT_MS)
    with page.expect_request(lambda r: "range=7d" in r.url, timeout=WAIT_MS):
        page.click("#m-range [data-v='7d']")
    finish(page, "mempool overview")


def recording_since(browser, base):
    """A series shorter than the range says when it began; an empty one and a 404 say why."""
    data = fetch(base, "/api/mempool/history?range=2h")
    short = dict(data, points=data["points"][-20:])
    short["from"] = short["points"][0][0]
    for body, want in ((short, "Recording since"), (dict(data, points=[]), "Nothing recorded yet")):
        page = open_page(browser, base, "/mempool", routes=[(HISTORY, answer(json=body))])
        page.wait_for_function(f"document.getElementById('m-hist-src')?.textContent.includes('{want}')", timeout=WAIT_MS)
        finish(page, want)
    missing = answer(status=404, json={"error": {"code": "not_found", "message": "no"}})
    page = open_page(browser, base, "/mempool", routes=[(HISTORY, missing)])
    page.wait_for_function("document.getElementById('m-hist-src')?.textContent.includes('does not record')", timeout=WAIT_MS)
    finish(page, "history 404", allowed=("404",))


def filters_and_exports(browser, base):
    page = open_page(browser, base, "/mempool?tab=data", init=FAKE_EVENTS)
    page.wait_for_selector("#m-recent tbody tr", timeout=WAIT_MS)
    page.fill("#m-f-rate", "20")
    rows = page.locator("#m-recent tbody tr")
    shown = rows.count()
    rates = [float(t) for t in page.locator("#m-recent tbody td:nth-child(2)").all_inner_texts()]
    check(0 < shown < 100 and min(rates) >= 20, f"rate filter: {shown} rows, lowest {min(rates, default=None)}")
    lines = saved(page, "#m-data-box [data-export=csv]").split()
    check(len(lines) == shown + 1, f"CSV has {len(lines) - 1} rows, table {shown}")
    items = json.loads(saved(page, "#m-data-box [data-export=json]"))
    check(len(items) == shown and all(t["fee_rate"] >= 20 for t in items), "JSON export differs")
    check(len(saved(page, "#m-data-box [data-export=ndjson]").split("\n")) == shown + 1, "NDJSON lines")
    page.fill("#m-f-value", "100000000000")
    check("No transaction matches" in page.inner_text("#m-recent"), "no empty state")
    finish(page, "mempool data")


def live_event(browser, base):
    page = open_page(browser, base, "/mempool", init=FAKE_EVENTS)
    page.wait_for_selector("#m-hist[data-series]", timeout=WAIT_MS)
    page.evaluate("window.__emit('mempool', {count: 1234, vsize: 2500000, total_fee: 5000, min_fee_rate: 3})")
    page.wait_for_function("document.getElementById('m-count').textContent === '1,234'", timeout=WAIT_MS)
    check(page.inner_text("#m-clear") == "2.5", "blocks to clear did not follow the event")
    finish(page, "mempool live")


def pack_only_when_shown(browser, base):
    """The next-block pack is fetched when the tab that draws it opens, not before."""
    page = open_page(browser, base, "/mempool", init=FAKE_EVENTS)
    packs = []
    page.on("request", lambda r: "/api/mempool/blocks/" in r.url and packs.append(r.url))
    page.wait_for_selector("#m-hist[data-series]", timeout=WAIT_MS)
    page.wait_for_timeout(1500)
    check(not packs, f"the first tab fetched {packs}")
    page.click("[role=tab]:has-text('Visualize')")
    page.wait_for_function("document.getElementById('m-grid-cap').textContent.includes('Projected block 1')", timeout=WAIT_MS)
    check(len(packs) == 1, f"opening the tab fetched {packs}")
    with page.expect_response(lambda r: "/api/mempool/blocks/1/" in r.url, timeout=WAIT_MS):
        page.click("#m-proj .pb[data-index='1']")
    finish(page, "mempool pack")


def shown_ids(page):
    return [line.split(",")[0] for line in saved(page, "#m-bub-box [data-export=csv]").split()[1:]]


def mined_leave(page, base, tick):
    """After a block the newest 200 say who left, asked again on the next mempool event because
    the pool may still name the mined ones; the block's own list is not fetched."""
    check(len(fetch(base, RECENT + "?limit=200")) == 200, "the recent route stops short of 200")
    gone = set(shown_ids(page)[:30])
    asks, lists, mined = [], [], []

    def pool(route):
        newest = route.fetch().json()
        if route.request.url.endswith("limit=200"):
            asks.append(len(newest))
        still_named = len(asks) == 1 and route.request.url.endswith("limit=200")
        route.fulfill(json=newest if still_named else [t for t in newest if t["txid"] not in mined])

    page.route(f"**{RECENT}*", pool)
    page.on("request", lambda r: "/api/block/" in r.url and lists.append(r.url))
    mined.extend(gone)
    page.evaluate("window.__emit('block', {height: 999999, hash: 'a'.repeat(64)})")
    page.wait_for_timeout(1500)
    check(asks == [200] and gone <= set(shown_ids(page)), f"at the block: asked {asks}")
    page.evaluate(tick)
    page.wait_for_timeout(1500)
    left = gone & set(shown_ids(page))
    check(not left, f"{len(left)} mined transactions are still shown")
    page.evaluate(tick)
    page.wait_for_timeout(500)
    check(asks == [200, 200] and not lists, f"asked the pool {asks}, block lists {lists}")


def bubbles_live_pause_mined(browser, base):
    page = open_page(browser, base, "/mempool?tab=visualize", init=FAKE_EVENTS)
    page.wait_for_selector("#m-bubbles canvas", timeout=WAIT_MS)
    page.wait_for_function(f"{COUNT} === 100", timeout=WAIT_MS)
    tick = "window.__emit('mempool', {count: 1, vsize: 1, total_fee: 1, min_fee_rate: 1})"
    # New transactions drift in: the mock mints one every two seconds.
    page.wait_for_function(f"() => {{ {tick}; return {COUNT} > 100; }}", polling=1000, timeout=WAIT_MS)
    page.click("#m-pause")
    before = page.evaluate(COUNT)
    page.wait_for_timeout(4500)  # the refresh throttle: only a later event fetches again
    with page.expect_response(lambda r: RECENT in r.url, timeout=WAIT_MS):
        page.evaluate(tick)
    check(page.evaluate(COUNT) == before, "paused bubbles changed")
    page.click("#m-pause")
    mined_leave(page, base, tick)
    page.click("#m-size [data-v='fee']")
    check("area = fee" in page.inner_text("#m-bub-leg"), "size switch not named")
    finish(page, "mempool bubbles")


def phone(browser, base):
    for tab, ready in (("overview", "#m-hist[data-series]"), ("data", "#m-recent tbody tr")):
        page = open_page(browser, base, f"/mempool?tab={tab}", PHONE)
        page.wait_for_selector(ready, timeout=WAIT_MS)
        finish(page, f"mempool phone {tab}")


if __name__ == "__main__":
    sys.exit(main("market mempool", plain=[figures_and_charts, recording_since, filters_and_exports, live_event, pack_only_when_shown, phone],
                  gl=[bubbles_live_pause_mined], flag="--base"))
