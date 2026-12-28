#!/usr/bin/env python3
"""The bubble maps, the address map, the trace and the block's transaction map explain themselves.

  python3 frontend/tests/maps.py [--base http://127.0.0.1:8787]
"""
import json
import re
import struct
import sys

from marketkit import FAKE_EVENTS, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page

sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402

BLOCK = 977100
TRACE = "/trace/" + "ab" * 32
UNDER_A_MINUTE = 1000
MAP_NODES = "document.querySelector('#m-map').__map.model.nodes"
SKEW = "const real = Date.now; window.__skew = 0; Date.now = () => real() + window.__skew;"
NO_WEBGL = "OffscreenCanvas.prototype.getContext = () => null;"


def pack(vsizes, rates, values, links):
    """ABTX v1 with values and in-block spends [(parent, child), …]."""
    n = len(vsizes)
    body = b"ABTX" + struct.pack("<III", 1, n, 6) + struct.pack(f"<{n}I", *vsizes) + struct.pack(f"<{n}f", *rates)
    body += b"".join((i + 1).to_bytes(32, "big") for i in range(n))
    body += struct.pack(f"<{n}I", *values) + struct.pack(f"<{n}I", *[0] * n)
    return body + struct.pack("<I", len(links)) + b"".join(struct.pack("<II", *pair) for pair in links)


def block_route(vsizes):
    n = len(vsizes)
    values = [320_000_000, 900_000_000, 400_000_000] + [1_000_000] * (n - 3)
    body = pack(vsizes, [0] + [4.0] * (n - 1), values, [(1, 2), (1, 3), (4, 5)])
    return [(f"**/api/block/{BLOCK}/txs.bin**", answer(content_type="application/octet-stream", body=body))]


def open_block(browser, base, vsizes, **kw):
    page = open_page(browser, base, f"/block/{BLOCK}?tab=visualize", routes=block_route(vsizes), **kw)
    page.wait_for_selector("#bb-canvas[data-n]", timeout=WAIT_MS)
    return page


# The commonest colour on a circle inside the largest bubble, clear of its label and its lines.
BUBBLE_COLOUR = """() => {
  const c = document.getElementById('bb-canvas');
  const [x, y, r] = c.dataset.largest.split(',').map(Number);
  const g = c.getContext('2d');
  const seen = {};
  for (let a = 0; a < 32; a++) {
    const d = g.getImageData(x + r * 0.75 * Math.cos(a / 5), y + r * 0.75 * Math.sin(a / 5), 1, 1).data;
    const key = `rgb(${d[0]}, ${d[1]}, ${d[2]})`;
    seen[key] = (seen[key] || 0) + 1;
  }
  return Object.keys(seen).sort((a, b) => seen[b] - seen[a])[0];
}"""
# Pixels of the transaction map in the first legend swatch's colour.
GRID_MATCH = """() => {
  const want = getComputedStyle(document.querySelector('#b-grid-legend .grid-swatch')).backgroundColor.match(/\\d+/g).map(Number);
  const c = document.getElementById('b-grid-canvas');
  const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  let n = 0;
  for (let i = 0; i < d.length; i += 4) if (want.every((v, k) => d[i + k] === v)) n++;
  return n;
}"""
SWATCH = "getComputedStyle(document.querySelector('#bb-leg .grid-swatch')).backgroundColor"


def theme_colours(browser, base):
    """Bubbles, cells and swatches share one colour in both themes, also when the theme changes."""
    page = open_block(browser, base, [2000] * 40)
    page.wait_for_selector("#b-grid-canvas[data-n]", timeout=WAIT_MS)
    seen = set()
    system = lambda scheme: page.emulate_media(color_scheme=scheme)
    chosen = lambda theme: page.evaluate("(t) => { document.documentElement.dataset.theme = t; }", theme)
    for how, switch, theme in (("start", system, "dark"), ("system", system, "light"), ("system", system, "dark"),
                               ("chosen", chosen, "light"), ("chosen", chosen, "dark")):
        switch(theme)
        for _ in range(100):  # the redraw follows the change on a later frame
            page.wait_for_timeout(100)
            if page.evaluate(BUBBLE_COLOUR) == page.evaluate(SWATCH) and page.evaluate(GRID_MATCH):
                break
        swatch = page.evaluate(SWATCH)
        seen.add(swatch)
        check(page.evaluate(BUBBLE_COLOUR) == swatch, f"{how} {theme}: bubble {page.evaluate(BUBBLE_COLOUR)}, swatch {swatch}")
        check(page.evaluate(GRID_MATCH) > 0, f"{how} {theme}: no cell in the swatch's colour")
    check(len(seen) == 2, f"the themes did not change the swatch: {seen}")
    page.close()


def side_by_side(page, map_box, side):
    a, b = page.locator(map_box).bounding_box(), page.locator(side).bounding_box()
    return b["x"] >= a["x"] + a["width"] - 1


def block_map_reads(browser, base):
    """M1: labels, legend, the reading and the ten largest."""
    page = open_block(browser, base, [2000] * 40)
    check(int(page.get_attribute("#bb-canvas", "data-labelled")) >= 3, "large bubbles are not labelled")
    legend = page.locator("#bb-leg .legend-label").all_inner_texts()
    check(legend == ["3 – 5", "coinbase", "area = output value", "lines = spent in the same block"], f"legend: {legend}")
    check("violet" not in page.inner_text("#bb"), "the colour sentence is still there")
    read = page.inner_text("#bb-read")
    check(read == "1 of 40 transactions move 54.3 % of the value; 3 spend an output of the same block.", read)
    rows = page.locator("#bb-side .ms-list button")
    first = rows.first.inner_text().split("\n")
    check(rows.count() == 10 and first[0] == "1" and "900,000,000 sats" in first[2] and first[-1] == "54.3 %", f"list: {first}")
    check(side_by_side(page, "#bb-box", "#bb-side"), "no side panel on a wide screen")
    finish(page, "block map")


def block_map_links(browser, base):
    """M1: list and map select and light each other; a click selects, a double click or Enter opens."""
    page = open_block(browser, base, [2000] * 40)
    row = page.locator("#bb-side .ms-list button").nth(1)
    txid = row.get_attribute("data-id")
    row.click()
    check(page.get_attribute("#bb-canvas", "data-selected") == txid, "a row does not select its bubble")
    check(txid in page.inner_text("#bb-side .ms-detail"), "no details of the selection")
    check(row.get_attribute("aria-pressed") == "true" and page.url.endswith("tab=visualize"), "a click opened it")
    page.focus("#bb-canvas")
    page.mouse.move(0, 0)  # focusing scrolls; the parked pointer must not point at a row
    page.keyboard.press("ArrowRight")
    picked = page.get_attribute("#bb-canvas", "data-selected")
    hot = page.locator("#bb-side .ms-list button.hot").get_attribute("data-id")
    check(picked and hot == picked, f"the map does not light the list: {hot} / {picked}")
    check(" sats \u00b7 " in page.inner_text("#bb-ro").split("fee ", 1)[1], page.inner_text("#bb-ro"))
    page.keyboard.press("Enter")
    page.wait_for_url(f"**/tx/{picked}", timeout=WAIT_MS)
    page.go_back()
    page.wait_for_selector("#bb-side .ms-list button", timeout=WAIT_MS)
    row.dblclick()
    page.wait_for_url(f"**/tx/{txid}", timeout=WAIT_MS)
    page.close()


def block_map_phone(browser, base):
    page = open_page(browser, base, f"/block/{BLOCK}?tab=visualize", PHONE, routes=block_route([2000] * 40))
    page.wait_for_selector("#bb-canvas[data-n]", timeout=WAIT_MS)
    box, side = page.locator("#bb-box").bounding_box(), page.locator("#bb-side").bounding_box()
    check(side["y"] >= box["y"] + box["height"] - 1, "the panel is not under the map on a phone")
    finish(page, "block map on a phone")


def unused_space(browser, base):
    """M7: a block that is not full shows its unused space; a full one does not claim any."""
    for vsizes, unused in (([2000] * 40, True), ([25000] * 40, False)):
        page = open_block(browser, base, vsizes)
        page.wait_for_selector("#b-grid-canvas[data-n]", timeout=WAIT_MS)
        legend = page.inner_text("#b-grid-legend")
        check(page.get_attribute("#b-grid-canvas", "data-unused") == str(unused).lower(), f"unused={unused} not marked")
        check(("unused block space" in legend) == unused, f"legend with unused={unused}: {legend!r}")
        finish(page, f"transaction map unused={unused}")


def mempool_map(browser, base):
    """M1 and M6: the newest transactions read the same way, in the page's unit."""
    page = open_page(browser, base, "/mempool?tab=visualize", init=FAKE_EVENTS)
    page.wait_for_selector("#m-side .ms-list button", timeout=WAIT_MS)
    check("newest transactions move" in page.inner_text("#m-read"), page.inner_text("#m-read"))
    check("area = output value" in page.inner_text("#m-bub-leg"), "no area entry")
    row = page.locator("#m-side .ms-list button").first
    txid = row.get_attribute("data-id")
    row.click()
    check(txid in page.inner_text("#m-side .ms-detail") and row.get_attribute("aria-pressed") == "true", "row does not select")
    check(side_by_side(page, "#m-bubbles", "#m-side"), "no side panel")
    row.press("Enter")
    page.wait_for_url(f"**/tx/{txid}", timeout=WAIT_MS)
    page.close()


def open_address(browser, base, size=(1440, 900), routes=()):
    page = open_page(browser, base, f"/address/{fx.BUSY}?tab=visualize", size, routes=routes)
    page.wait_for_function("!!document.querySelector('#m-map')?.__map", timeout=WAIT_MS)
    page.wait_for_selector("#m-peers tbody tr", timeout=WAIT_MS)
    if not routes:
        page.wait_for_selector("#m-cover[data-complete='true']", timeout=WAIT_MS)
    return page


def address_map(browser, base):
    """M2, M3, M6: a centre without an amount, what area means, change marks, one unit."""
    page = open_address(browser, base)
    page.wait_for_selector("#m-map .bm-legend li", state="attached", timeout=WAIT_MS)
    centre = page.evaluate(f"{MAP_NODES}.find((n) => n.focus)")
    check(centre["inside"] == "" and centre["sub"].startswith("moved "), f"centre: {centre['inside']!r} {centre['sub']!r}")
    units = page.evaluate(f"{MAP_NODES}.filter((n) => !n.focus).map((n) => n.inside)")
    check(units and all(u.endswith(" sats") for u in units), f"amounts without the page's unit: {units[:5]}")
    legend = page.inner_text("#m-map .bm-legend")
    change = page.evaluate(f"{MAP_NODES}.some((n) => n.change)")
    check("area = amount moved" in legend and ("c = change" in legend) == change, f"legend: {legend!r}")
    finish(page, "address map")


def address_numbers(browser, base):
    """M3: a phone's bubbles carry the numbers of the table's rows."""
    page = open_address(browser, base, PHONE)
    labels = page.evaluate(f"{MAP_NODES}.filter((n) => n.address && !n.focus).map((n) => [n.label, n.address])")
    cells = dict(page.eval_on_selector_all("#m-peers tbody tr", """(rows) => rows.map((r) =>
        [r.querySelector('[data-peer]').dataset.peer, r.cells[0].innerText.trim().split(/\\s+/).pop()])"""))
    wrong = [(n, a) for n, a in labels if cells.get(a) != n]
    check(labels and not wrong, f"bubble numbers differ from the table's: {wrong[:3]}")
    finish(page, "address map on a phone")


def partial_address(browser, base):
    """M4: totals still being read say so, in the table and at the centre."""
    flows = fetch(base, f"/api/address/{fx.BUSY}/flows?txs=100&top=60")
    flows |= {"complete": False, "resolved": 14, "txs": 100}
    page = open_address(browser, base, routes=[("**/flows?*", answer(json=flows))])
    check(page.inner_text("#m-sofar") == "so far, 14 of 100 transactions", page.inner_text("#m-sofar"))
    centre = page.evaluate(f"{MAP_NODES}.find((n) => n.focus).inside")
    check(centre == "so far, 14 of 100", f"centre: {centre!r}")
    page.close()


def no_webgl(browser, base):
    """M4: without WebGL a sentence and the table stand where the map would be."""
    page = open_page(browser, base, f"/address/{fx.BUSY}?tab=visualize", init=NO_WEBGL)
    page.wait_for_selector("#m-map .gmsg", timeout=WAIT_MS)
    check("cannot be drawn" in page.inner_text("#m-map .gmsg"), page.inner_text("#m-map .gmsg"))
    # The table has no size until its rows arrive, a moment after the message.
    page.wait_for_selector("#m-map table", state="visible", timeout=WAIT_MS)
    page.close()


def stream(done, **progress):
    """A whole trace answer: two nodes, a progress report, then `done` or nothing."""
    frag = {"nodes": [{"id": 0, "kind": "tx", "txid": "ab" * 32, "value": 5000, "flags": ["source"]},
                      {"id": 1, "kind": "utxo", "txid": "cd" * 32, "value": 4000, "flags": []}],
            "edges": [{"source": 0, "target": 1, "value": 4000, "kind": "output", "vout": 0}]}
    counts = {"nodes": 2, "edges": 1, "frontier": 0, "errors": 0} | progress
    body = f"retry: 100\nevent: graph\ndata: {json.dumps(frag)}\n\nevent: progress\ndata: {json.dumps(counts)}\n\n"
    return body + ("event: done\ndata: {}\n\n" if done else "")


def open_trace(browser, base, query, done, asked, init=None, **progress):
    def serve(route):
        asked.append(route.request.url)
        route.fulfill(content_type="text/event-stream", body=stream(done, **progress))
    page = open_page(browser, base, TRACE + query, init=init, routes=[(re.compile(r"/api/trace\?"), serve)])
    page.wait_for_selector("#graph[data-nodes='2']", timeout=WAIT_MS)
    return page


def requests_reach(page, asked, n):
    for _ in range(100):
        if len(asked) >= n:
            break
        page.wait_for_timeout(100)
    page.wait_for_selector("#graph[data-nodes='2']", timeout=WAIT_MS)


def summary_csv(page):
    page.click(".eh .menu summary")
    with page.expect_download() as dl:
        page.click(".eh [data-export=summary]")
    return dl.value.suggested_filename, open(dl.value.path()).read()


def trace_limit(browser, base):
    """M5: a trace cut by the node limit says so at the graph and in its export, and can go further."""
    asked = []
    page = open_trace(browser, base, "?max=2", True, asked, frontier=1)  # one node not followed
    page.wait_for_selector("#g-limit:not([hidden])", timeout=WAIT_MS)
    note = page.inner_text("#g-limit")
    check("stopped at the limit of 2 nodes; totals are partial" in note, note)
    status = page.inner_text("#graph .gtext")
    check("stopped at the limit" in status and "done" not in status, status)
    check(status.startswith("2 nodes · 1 edge · "), f"counts: {status!r}")
    marks = page.eval_on_selector_all("#graph .bm-legend li", "(rows) => rows.map((r) => [r.innerText.trim(), r.querySelector('i').className])")
    want = {"Traced transaction (ring)": "ring", "stopped at the limit of 2 nodes; totals are partial": "note", "Transaction": ""}
    check(all(dict(marks).get(k) == v for k, v in want.items()), f"legend symbols: {marks}")
    name, text = summary_csv(page)
    check("-partial" in name and "stopped at the limit of 2 nodes" in text, f"export: {name} {text!r}")
    page.click("#g-limit [data-max='4']")
    requests_reach(page, asked, 2)
    check(page.locator("#g-limit").is_hidden(), "still marked partial under the limit")
    check(len(asked) == 2 and "max_nodes=4" in asked[-1], f"raised trace: {asked}")
    finish(page, "trace at the node limit")


def trace_cut_by_limit(browser, base):
    """A trace is cut by the limit when the server says it dropped something, or when it is full
    with something left to follow; one that just fits is complete."""
    cases = (("?max=2", {}, False), ("?max=2", {"truncated": True}, True), ("?max=3", {"truncated": True}, True),
             ("?max=3", {"frontier": 1}, False))
    for query, progress, cut in cases:
        page = open_trace(browser, base, query, True, [], **progress)
        page.wait_for_selector("#graph[data-state=done]", timeout=WAIT_MS)
        status = page.inner_text("#graph .gtext")
        check(page.locator("#g-limit").is_visible() == cut, f"{query} {progress}: notice shown is not {cut}")
        check(("stopped at the limit" if cut else "· done") in status, f"{query} {progress}: {status}")
        finish(page, f"trace {query} {progress}")


def trace_cut(browser, base):
    """M5: a stream closed without `done` is not reconnected, not called finished, and can run again."""
    asked = []
    page = open_trace(browser, base, "", False, asked, init=SKEW)
    page.wait_for_selector("#g-limit:not([hidden])", timeout=WAIT_MS)
    check("the stream ended early; totals are partial" in page.inner_text("#g-limit"), page.inner_text("#g-limit"))
    page.wait_for_timeout(UNDER_A_MINUTE)
    status = page.inner_text("#graph .gtext")
    check(len(asked) == 1 and "done" not in status and page.get_attribute("#graph", "data-nodes") == "2", f"{len(asked)} requests, {status!r}")
    page.evaluate("window.__skew = 0")
    page.click("#g-limit [data-again]")
    requests_reach(page, asked, 2)
    check(len(asked) == 2, f"run again asked {len(asked) - 1} times")
    page.close()


def trace_timeout(browser, base):
    """M5: the same, five minutes in, names the server's time limit."""
    held = []
    page = open_page(browser, base, TRACE, init=SKEW, routes=[(re.compile(r"/api/trace\?"), lambda route: held.append(route))])
    for _ in range(100):
        if held:
            break
        page.wait_for_timeout(100)
    page.evaluate("window.__skew = 300000")
    held[0].fulfill(content_type="text/event-stream", body=stream(False))
    page.wait_for_selector("#g-limit:not([hidden])", timeout=WAIT_MS)
    check("stopped after 5 minutes; totals are partial" in page.inner_text("#g-limit"), page.inner_text("#g-limit"))
    check("-partial" in summary_csv(page)[0], "the export of a cut trace is not marked")
    finish(page, "trace after 5 minutes")


def trace_unit(browser, base):
    """M5: the minimum value is in the page's unit and still sent in satoshis."""
    asked = []
    page = open_trace(browser, base, "?min=0.001", True, asked)
    check("Min value (sats)" in page.inner_text("#g-form"), page.inner_text("#g-form"))
    check(page.input_value("#g-form [name=min]") == "100000", page.input_value("#g-form [name=min]"))
    page.fill("#g-form [name=min]", "2500")
    page.click("#g-form [type=submit]")
    page.wait_for_function("location.search.includes('min=0.000025')", timeout=WAIT_MS)
    requests_reach(page, asked, 2)
    check("min_value=2500" in asked[-1], asked[-1])
    page.close()


if __name__ == "__main__":
    sys.exit(main("maps", gl=(theme_colours, block_map_reads, block_map_links, block_map_phone, unused_space, mempool_map,
                             address_map, address_numbers, partial_address, no_webgl,
                             trace_limit, trace_cut_by_limit, trace_cut, trace_timeout, trace_unit)))
