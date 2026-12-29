#!/usr/bin/env python3
"""Playwright check of the trace page's summary: every figure against the exported CSV files, plain
wording, export menu and the phone controls, against scripts/mock-api.py (needs WebGL).

  python3 frontend/tests/trace_page.py --base http://127.0.0.1:8787
"""
import argparse
import csv
import io
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
from PIL import Image  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
WAIT = 90_000
TXID = fx.txid_of(*fx.SPECIAL["segwit"])
failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def exported(page, key):
    page.click(".eh .menu summary")
    with page.expect_download(timeout=WAIT) as info:
        page.click(f".eh [data-export={key}]")
    return list(csv.DictReader(io.StringIO(Path(info.value.path()).read_text())))


def open_trace(browser, base, size):
    page = browser.new_page(viewport={"width": size[0], "height": size[1]}, color_scheme="dark")
    page.errors = []
    page.on("pageerror", lambda e: page.errors.append(str(e)))
    page.goto(f"{base}/trace/{TXID}")
    page.wait_for_selector("#graph[data-state=done]", timeout=WAIT)
    page.wait_for_selector("#g-side [data-figure]", timeout=WAIT)
    return page


def figure(page, key):
    return int(page.get_attribute(f"#g-side [data-figure={key}]", "data-sats") or 0)


def figures(browser, base):
    page = open_trace(browser, base, (1440, 900))
    nodes, edges = exported(page, "nodes"), exported(page, "edges")
    by_id = {n["id"]: n for n in nodes}
    into = lambda flag: sum(int(e["value_sats"]) for e in edges if flag in by_id[e["target"]]["flags"].split())  # noqa: E731
    source = [n for n in nodes if "source" in n["flags"].split()][0]
    want = {"traced": int(source["value_sats"] or 0), "unspent": sum(int(n["value_sats"] or 0) for n in nodes if n["kind"] == "utxo"),
            "coinjoin": into("coinjoin"), "exchange": into("exchange_like")}
    got = {k: figure(page, k) for k in want}
    check(got == want, f"figures {got} != {want}")
    summary = {r["figure"]: int(r["value"] or 0) for r in exported(page, "summary")}
    check(summary["Reached, still unspent"] == want["unspent"] and summary["Flows"] == len(edges), f"summary CSV {summary}")
    text = page.inner_text(".tracepage")
    check("Total moved" not in text and "frontier" not in text.lower(), "old wording still shown")
    check("sats" in page.inner_text("#g-side [data-figure=unspent]"), "no unit on the figure")
    check(not page.errors, f"errors: {page.errors[:3]}")
    page.close()


# A trace stream the test feeds; the page's other stream (live blocks) is left silent.
STREAM = """window.EventSource = class {
  constructor(url) { this.h = {}; if (String(url).includes('/api/trace')) window.__es = this; }
  addEventListener(type, fn) { this.h[type] = fn; }
  close() {}
};"""
SEND = "([type, data]) => window.__es.h[type]({ data: JSON.stringify(data) })"
AT_REST = """() => { const d = document.querySelector('#graph').dataset;
  return d.moving === '0' && Number(d.frames) > 1 && Number(d.alpha) < 0.001; }"""
PLACES = """async () => { const map = document.querySelector('#graph').__client;
  return Promise.all(map.model.nodes.map((n) => map.locate(n.id))); }"""
CHUNK = 11
SETTLE_WAIT = 90_000
ABOVE_LEGEND = 0.6
MIN_PAINTED = 0.002


def fragments():
    nodes, edges, truncated = fx.trace_graph(TXID, 4 * CHUNK, 3, "both")
    size, fx.TRACE_FRAGMENT_NODES = fx.TRACE_FRAGMENT_NODES, CHUNK
    try:
        return list(fx.trace_fragments(nodes, edges, truncated))
    finally:
        fx.TRACE_FRAGMENT_NODES = size


def rest(page, nodes):
    page.wait_for_function("n => document.querySelector('#graph').__client.model.nodes.length === n", arg=nodes, timeout=WAIT)
    page.wait_for_timeout(1500)
    page.wait_for_function(AT_REST, timeout=WAIT)


def streaming(browser, base):
    """A trace page fed up to its first fragment; returns the page and the other fragments."""
    page = browser.new_page(viewport={"width": 1440, "height": 1000})
    page.errors = []
    page.on("pageerror", lambda e: page.errors.append(str(e)))
    page.add_init_script(STREAM)
    page.goto(f"{base}/trace/{TXID}")
    page.wait_for_function("window.__es", timeout=WAIT)
    first, *others = fragments()
    page.evaluate(SEND, ["graph", first[0]])
    rest(page, len(first[0]["nodes"]))
    return page, others


def finish_stream(page, others):
    for frag, _ in others:
        page.evaluate(SEND, ["graph", frag])
    page.evaluate(SEND, ["done", {}])
    page.wait_for_selector("#graph[data-state=done]", timeout=WAIT)
    rest(page, 4 * CHUNK)


def outside(page):
    w, h = page.evaluate("[document.querySelector('#graph').clientWidth, document.querySelector('#graph').clientHeight]")
    return sum(not (0 <= at[0] <= w and 0 <= at[1] <= h) for at in page.evaluate(PLACES))


def follows(browser, base):
    page, others = streaming(browser, base)
    check(not page.locator("#graph .bm-wait").count(), "'Laying out' stays over a drawn graph")
    finish_stream(page, others)
    check(outside(page) == 0, f"untouched, {outside(page)} nodes left the view")
    tops = page.evaluate("['.bm-legend', '.bm-zoom'].map((s) => document.querySelector('#graph ' + s).offsetTop / document.querySelector('#graph').clientHeight)")
    check(min(tops) > 0.5, f"legend and buttons sit where Fit does not keep clear of them: {tops}")
    check(not page.errors, f"errors: {page.errors[:3]}")
    page.close()


def stays_put(browser, base):
    """Once the reader selects a node, the map never moves by itself again."""
    page, others = streaming(browser, base)
    x, y = page.evaluate(PLACES)[0][:2]
    box = page.locator("#graph canvas.gcanvas").bounding_box()
    page.mouse.click(box["x"] + x, box["y"] + y)
    page.wait_for_function("document.querySelector('#g-side').innerText.includes('Open')", timeout=WAIT)
    finish_stream(page, others)
    check(outside(page) > 0, "the view was fitted again after a selection")
    page.click("#g-fit")
    page.wait_for_timeout(1500)
    page.wait_for_function(AT_REST, timeout=WAIT)
    check(outside(page) == 0, f"Fit: {outside(page)} nodes outside")
    page.close()


def painted(page):
    """Share of the pixels above the legend and buttons that are not the background."""
    box = page.locator("#graph canvas.gcanvas").bounding_box()
    box["height"] *= ABOVE_LEGEND
    image = Image.open(io.BytesIO(page.screenshot(clip=box))).convert("RGB")
    colours = image.getcolors(image.width * image.height)
    return 1 - max(n for n, _ in colours) / (image.width * image.height)


def settled_picture(page, what):
    page.wait_for_timeout(1500)
    page.wait_for_function(AT_REST, timeout=SETTLE_WAIT)
    share = painted(page)
    check(share > MIN_PAINTED, f"{what}: the map is blank ({share:.4f} painted)")
    check(outside(page) == 0, f"{what}: {outside(page)} nodes outside the view")


def drawn_in_every_mode(browser, base):
    """After the stream and the layout: paint on the canvas, every node inside, at both widths."""
    for size in ((1440, 900), (390, 844)):
        page = open_trace(browser, base, size)
        page.locator("#graph").scroll_into_view_if_needed()
        for mode in ("flow", "organic", "bubble"):
            page.click(f".seg button[data-layout={mode}]")
            settled_picture(page, f"{mode} at {size[0]}")
        page.set_viewport_size({"width": size[0], "height": size[1] + 200})
        settled_picture(page, f"after a resize at {size[0]}")
        check(page.locator("#graph .bm-legend li:visible").filter(has_text="stopped at").count() == 0, "limit repeated in the legend")
        check(not page.errors, f"errors: {page.errors[:3]}")
        page.close()


def phone(browser, base):
    """The zoom buttons sit above the drawing, not on it."""
    page = open_trace(browser, base, (390, 844))
    zoom = page.locator(".bm-zoom").bounding_box()
    stage = page.locator("#graph canvas.gcanvas").bounding_box()
    check(zoom["y"] + zoom["height"] <= stage["y"] + 0.5, f"zoom covers the graph: {zoom} {stage}")
    check(page.evaluate("document.documentElement.scrollWidth - innerWidth") <= 0, "overflow")
    page.close()


def unlimited_controls(browser, base):
    """Depth and Max nodes accept arbitrary sizes and blank/0 for unlimited."""
    page = open_trace(browser, base, (1440, 900))
    check(page.get_attribute("#g-form input[name=depth]", "max") is None, "depth still capped")
    check(page.get_attribute("#g-form input[name=max]", "max") is None, "max nodes still capped")
    page.fill("#g-form input[name=depth]", "12")
    page.fill("#g-form input[name=max]", "8000")
    page.click("#g-form button[type=submit]")
    page.wait_for_selector("#graph[data-state=done]", timeout=WAIT)
    check("depth=12" in page.url and "max=8000" in page.url, f"url missing large limits: {page.url}")
    page.fill("#g-form input[name=depth]", "")
    page.fill("#g-form input[name=max]", "")
    page.click("#g-form button[type=submit]")
    page.wait_for_selector("#graph[data-state=done]", timeout=WAIT)
    check("depth=0" in page.url and "max=0" in page.url, f"url missing unlimited 0: {page.url}")
    check(not page.errors, f"unlimited errors: {page.errors[:3]}")
    page.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            for step in (figures, unlimited_controls, follows, stays_put, drawn_in_every_mode, phone):
                before = len(failures)
                step(browser, base)
                print(f"{step.__name__}: {failures[before:] or 'ok'}", flush=True)
        finally:
            browser.close()
    for m in failures[:15]:
        print("FAIL:", m)
    print("trace_page OK" if not failures else "trace_page FAILED")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
