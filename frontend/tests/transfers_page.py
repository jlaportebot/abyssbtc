#!/usr/bin/env python3
"""/transfers: the controls and their address, upper limits for unconfirmed rows, sorting, exports,
new rows that wait while the list is being read, the bubbles, and the palette and phone navigation.

  python3 frontend/tests/transfers_page.py --base http://127.0.0.1:8787
"""
import json
import re

from marketkit import DESK, FAKE_EVENTS, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

ROWS = "#tr-table tbody tr"
BTC = 100_000_000


def listed_count(page):
    """Total matching transfers reported in the caption (the table itself is paged)."""
    return int(re.search(r"([\d,]+) listed", page.inner_text("#tr-cap")).group(1).replace(",", ""))


def opened(browser, base, path="/transfers", state="visible", **kw):
    page = open_page(browser, base, path, **kw)
    page.wait_for_selector(ROWS, state=state, timeout=WAIT_MS)
    return page


def wait_text(page, selector, text):
    page.wait_for_function("([s, t]) => document.querySelector(s)?.textContent.includes(t)", arg=[selector, text], timeout=WAIT_MS)


def figure(cell):
    """The number of a cell such as `≤ 1,234`."""
    return int(cell.replace("≤", "").replace(",", "").strip())


def column(page, nth):
    return page.eval_on_selector_all(f"{ROWS} td:nth-child({nth})", "els => els.map(e => e.innerText)")


def rows_and_words(browser, base):
    page = opened(browser, base)
    check("still includes the change" in page.inner_text(".tr-meaning"), "says what moved means")
    check("100 BTC" in page.inner_text("#tr-min") and "10,000 BTC" in page.inner_text("#tr-min"), "buttons carry the unit")
    moved, states = column(page, 2), column(page, 6)
    for text, state in zip(moved, states):
        check(text.startswith("≤") == ("unconfirmed" in state), f"upper limit only while unconfirmed: {text} / {state}")
    check(all(figure(m) >= 100 * BTC for m in moved), "all at least 100 BTC")
    title = page.get_attribute(f"{ROWS} td:nth-child(2) span[title]", "title")
    check(title.startswith("includes change"), f"title: {title}")
    wait_text(page, "#tr-cap", "of 144 read, at most 20 per block")
    finish(page, "rows")


def controls_and_address(browser, base):
    page = opened(browser, base)
    page.click("#tr-min button[data-v='1000']")
    page.click("#tr-scope button[data-v='blocks']")
    page.wait_for_function("!document.querySelector('#tr-table .badge.warn') && location.search === '?min=1000&scope=blocks'", timeout=WAIT_MS)
    page.wait_for_function(f"[...document.querySelectorAll('{ROWS} td:nth-child(2)')].every(c => Number(c.innerText.replace(/,/g, '')) >= 1000e8)", timeout=WAIT_MS)
    page.fill("#tr-typed", "0.5")
    page.press("#tr-typed", "Enter")
    wait_text(page, "#tr-error", "1 BTC or more")
    page.fill("#tr-typed", "250")
    page.press("#tr-typed", "Enter")
    page.wait_for_function("location.search.startsWith('?min=250')", timeout=WAIT_MS)
    check(page.locator("#tr-min [aria-pressed=true]").count() == 0, "a typed minimum presses no preset")
    page.reload()
    page.wait_for_selector(ROWS, timeout=WAIT_MS)
    check(page.input_value("#tr-typed") == "250", "the address restores the choice")
    finish(page, "controls")


def sorting_and_exports(browser, base):
    page = opened(browser, base, "/transfers?scope=blocks")
    check("Sorted by" not in page.inner_text("#tr-cap"), "newest first needs no note")
    page.focus("#tr-table button[data-sort=moved]")
    page.keyboard.press("Enter")
    n = listed_count(page)
    wait_text(page, "#tr-cap", f"Sorted by moved among the {n:,} listed")
    values = [figure(v) for v in column(page, 2)]
    check(values == sorted(values, reverse=True), "largest first")
    lines = saved(page, "[data-export=csv]").splitlines()
    head = lines[0].split(",")
    check("moved_is_upper_limit" in head, f"csv head: {head}")
    check(len(lines) == n + 1 and int(lines[1].split(",")[1]) == values[0], "csv holds the rows as sorted")
    doc = json.loads(saved(page, "[data-export=json]"))
    check(abs(len(doc) - n) <= 20 and doc[0]["moved_is_upper_limit"] is False, f"json says whether moved is a limit: {len(doc)} of {n}, {doc[0]}")
    page.click("#tr-min button[data-v='500']")
    page.wait_for_function("location.search.includes('min=500')", timeout=WAIT_MS)
    wait_text(page, "#tr-cap", "Sorted by moved")
    finish(page, "sorting")


def new_rows_wait_while_read(browser, base):
    answer_now = fetch(base, "/api/transfers?scope=all&limit=200&min_value=10000000000")
    calls = []

    def serve(route):
        calls.append(1)
        body = json.loads(json.dumps(answer_now))
        for k in range(1, len(calls)):
            body["transfers"].insert(0, {**answer_now["transfers"][0], "txid": f"{k:064x}"})
        route.fulfill(body=json.dumps(body), content_type="application/json")

    page = opened(browser, base, init=FAKE_EVENTS, routes=[("**/api/transfers?*", serve)])
    total = listed_count(page)
    block = {"height": answer_now["blocks_to"] + 1, "hash": "0" * 64, "time": 1}
    page.hover(f"{ROWS}:nth-child(3)")
    page.evaluate("b => __emit('block', b)", block)
    page.wait_for_selector("#tr-new:not([hidden])", timeout=WAIT_MS)
    check(listed_count(page) == total, "the list did not move under the pointer")
    check(page.inner_text("#tr-new") == "Show 1 new", page.inner_text("#tr-new"))
    page.click("#tr-new")
    check(listed_count(page) == total + 1, "shown on request")
    page.mouse.move(5, 5)
    page.evaluate("document.activeElement.blur(); scrollTo(0, 0)")
    page.evaluate("b => __emit('block', b)", block)
    wait_text(page, "#tr-cap", f"{total + 2:,} listed")
    finish(page, "live")


def empty_and_error(browser, base):
    body = json.dumps({"min_value": 10000000000, "scope": "all", "blocks_from": 1, "blocks_to": 144, "blocks_known": 0, "transfers": []})
    page = open_page(browser, base, "/transfers", routes=[("**/api/transfers?*", answer(body=body, content_type="application/json"))])
    page.wait_for_selector("#tr-table .state", timeout=WAIT_MS)
    check("No transfer of at least 100 BTC" in page.inner_text("#tr-table"), "empty state")
    check("0 of 144 read" in page.inner_text("#tr-cap"), "says how little is read")
    finish(page, "empty")


def navigation(browser, base):
    page = opened(browser, base, size=PHONE)
    check(page.is_visible("nav a[href='/transfers']"), "in the phone navigation")
    page.click("nav .more summary")
    check(page.is_visible("nav .more a[href='/labels']"), "labels moved under More")
    finish(page, "phone")
    page = opened(browser, base, "/transfers?min=500", size=DESK)
    page.keyboard.press("Control+k")
    page.fill("dialog.cmdk input", "transfers")
    wait_text(page, "#cmdk-list", "Large transfers")
    finish(page, "palette")


def bubbles(browser, base):
    page = opened(browser, base, "/transfers?tab=visual&scope=blocks&min=500", state="attached")
    page.wait_for_function("document.querySelector('#tr-map').transferMap", timeout=WAIT_MS)
    # A message sent before the worker is up is dropped, and `locate` would never answer.
    page.evaluate("() => document.querySelector('#tr-map').transferMap.ready")
    n = len(fetch(base, "/api/transfers?scope=blocks&limit=200&min_value=50000000000")["transfers"])
    drawn = page.evaluate("document.querySelector('#tr-map').transferMap.model.visible().length")
    check(abs(drawn - n) <= 2, f"one bubble per transfer: {drawn} of {n}")
    check("In a block" in page.inner_text("#tr-map"), "grouped by state")
    first = page.evaluate("document.querySelector('#tr-map').transferMap.model.nodes[0].id")
    page.wait_for_function("id => document.querySelector('#tr-map').transferMap.locate(id).then(p => p.length >= 2)", arg=first, timeout=WAIT_MS)
    page.focus("#tr-map")
    page.keyboard.press("n")
    check("/transfers" in page.url, "stepping selects without leaving")
    page.wait_for_timeout(1500)
    at = page.evaluate("id => document.querySelector('#tr-map').transferMap.locate(id)", first)
    box = page.locator("#tr-map canvas.gcanvas").bounding_box()
    page.mouse.click(box["x"] + at[0], box["y"] + at[1])
    page.wait_for_url("**/tx/*", timeout=WAIT_MS)
    finish(page, "bubbles")


# Draws bubbles of many sizes and returns every line that comes closer than 2 px to its rim.
OVER_RIM = """async () => {
  const { drawLabels } = await import('/assets/graph/labels.js');
  const ctx = new OffscreenCanvas(2000, 200).getContext('2d');
  const lines = [];
  ctx.fillText = (text, x, y) => lines.push({ text, x, y, w: ctx.measureText(text).width, px: parseFloat(ctx.font.split(' ')[1]) });
  const radii = Array.from({ length: 50 }, (_, i) => 8 + i);
  const bad = [];
  let drawn = 0;
  for (const r of radii) {
    lines.length = 0;
    const text = [{ forms: ['18.6k BTC', '18.6k'], sub: '7491…815c', snug: true, tiny: true }];
    const theme = { font: 'sans-serif', size: 11, bigSize: 13 };
    drawLabels(ctx, { candidates: new Float32Array([0, 100, 100, r, 1]), text, bubbles: true, focus: -1, theme, width: 200, height: 200 });
    drawn += lines.length ? 1 : 0;
    for (const l of lines) if (Math.hypot(l.w / 2, Math.abs(l.y - 100) + l.px * 0.35) > r - 2) bad.push([r, l.text]);
  }
  return { bad, drawn, sizes: radii.length };
}"""


def labels_stay_inside(browser, base):
    page = opened(browser, base)
    got = page.evaluate(OVER_RIM)
    check(not got["bad"], f"lines at or over the rim (radius, text): {got['bad'][:6]}")
    check(got["drawn"] >= got["sizes"] - 12, f"only {got['drawn']} of {got['sizes']} sizes have a label")
    finish(page, "labels")


def phone_buttons_clear_of_bubbles(browser, base):
    page = opened(browser, base, "/transfers?tab=visual&min=500", state="attached", size=PHONE)
    page.wait_for_function("document.querySelector('#tr-map').transferMap", timeout=WAIT_MS)
    page.evaluate("() => document.querySelector('#tr-map').transferMap.ready")
    page.wait_for_timeout(2500)
    hit = page.evaluate("""async () => {
      const map = document.querySelector('#tr-map').transferMap;
      const stage = document.querySelector('#tr-map').getBoundingClientRect();
      const keys = [...document.querySelectorAll('#tr-map .bm-zoom .btn')].map((b) => b.getBoundingClientRect());
      const bad = [];
      for (const [i, n] of map.model.visible().entries()) {
        const [x, y, r] = await map.locate(n.id);
        const [cx, cy] = [stage.left + x, stage.top + y];
        if (keys.some((k) => Math.hypot(cx - Math.max(k.left, Math.min(cx, k.right)), cy - Math.max(k.top, Math.min(cy, k.bottom))) < r)) bad.push(i);
      }
      return bad;
    }""")
    check(not hit, f"{len(hit)} bubbles under the zoom buttons")
    widest = page.evaluate("""async () => { const map = document.querySelector('#tr-map').transferMap;
      return Math.max(...await Promise.all(map.model.visible().map(async (n) => (await map.locate(n.id))[2]))); }""")
    check(widest >= 28, f"the largest bubble has room for its amount: radius {widest}")
    finish(page, "phone bubbles")


if __name__ == "__main__":
    raise SystemExit(main("transfers_page", plain=[rows_and_words, controls_and_address, sorting_and_exports,
                                                   new_rows_wait_while_read, empty_and_error, navigation,
                                                   labels_stay_inside], gl=[bubbles, phone_buttons_clear_of_bubbles]))
