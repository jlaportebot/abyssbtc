#!/usr/bin/env python3
"""Playwright check of the trace graph (WebGL2 in a worker) against scripts/mock-api.py.

  python3 frontend/tests/graph.py [--base http://127.0.0.1:8787]

Needs `pip install playwright pillow` and a Chromium at /usr/bin/chromium. Software GL
(SwiftShader) is used, so the 5000-node frame rates are only reported, never asserted.
"""
import argparse
import io
import json
import statistics
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixtures as fx  # noqa: E402
import flows_demo  # noqa: E402
from PIL import Image, ImageChops  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

SHOTS = Path(__file__).resolve().parent.parent / "screenshots"
SEG = fx.txid_of(*fx.SPECIAL["segwit"])
ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
STATUS_BAR_PX = 28
MIN_DRAWN_FRACTION = 0.01
COLOR_TOLERANCE = 12
SETTLE_ALPHA = 0.0011
SETTLE_TIMEOUT_MS = 120_000
FPS_SAMPLE_S = 6
PROBE_NODE = 7
IDLE_WINDOW_MS = 1500
DEMO_SETTLE_MS = 6000
DRAG_PX = 60
DIRECTION_GAP_PX = 40
EARLY_TXS = 60
MAX_MEAN_DRIFT_PX = 60
MAX_STAYED_DRIFT_PX = 110
HUB_RADIUS_LIMIT = 1.3


def drawn_fraction(png):
    img = Image.open(io.BytesIO(png)).convert("RGB")
    img = img.crop((0, 0, img.width, img.height - STATUS_BAR_PX))
    background = Image.new("RGB", img.size, img.getpixel((2, 2)))
    diff = ImageChops.difference(img, background).convert("L").point(lambda v: 255 if v > COLOR_TOLERANCE else 0)
    return sum(1 for v in diff.tobytes() if v) / (img.width * img.height)


def differs(a, b):
    ia, ib = Image.open(io.BytesIO(a)).convert("RGB"), Image.open(io.BytesIO(b)).convert("RGB")
    return ImageChops.difference(ia, ib).getbbox() is not None


def open_trace(page, base, max_nodes):
    page.goto(f"{base}/trace/{SEG}?max={max_nodes}&depth=3&dir=both")
    page.wait_for_selector("#graph canvas, #graph .gmsg", timeout=15_000)
    if page.query_selector("#graph .gmsg"):
        raise SystemExit("graph unavailable: " + page.inner_text("#graph .gmsg"))
    page.wait_for_selector('#graph[data-state="done"]', timeout=60_000)


def wait_settled(page):
    page.wait_for_function(f"Number(document.querySelector('#graph').dataset.alpha) <= {SETTLE_ALPHA}", timeout=SETTLE_TIMEOUT_MS)
    page.wait_for_timeout(300)


def canvas_png(page):
    return page.locator("#graph canvas.gcanvas").screenshot()


DEMO = """async (opts) => {
  const { createBubbleMap } = await import('/assets/graph/bubblemap.js');
  // Mounted beside the app, whose live views keep updating their own elements.
  document.querySelector('#app').hidden = true;
  document.body.insertAdjacentHTML('beforeend', '<div id="demo" class="panel flush" style="height:520px"></div>');
  const nodes = [{ id: 'root', label: '<img src=x onerror="window.pwned=1">', sub: '<b>1 BTC</b>', value: 9e8, group: 'a' }];
  const links = [];
  if (opts.directed) {
    // A counterparty map: odd peers paid the focus node, even ones were paid by it.
    const me = { id: 'me', label: 'bc1qmexq2n0yrf2493p83kkfjhx0wlh7x3k', value: 9e8, sub: '9 BTC', focus: true };
    const peers = Array.from({ length: 40 }, (_, i) => ({ id: 'p' + i, value: (i + 1) * 2e6, sub: '1.78 BTC',
      label: i % 2 ? 'Coinbase ' + i : '1BoatSLRHtKNngkdXEeobR76b53LETtpy' + (i % 10) + 'T' }));
    window.demo = createBubbleMap(document.querySelector('#demo'), { nodes: [me, ...peers],
      links: peers.map((p, i) => i % 2 ? { source: p.id, target: 'me', value: p.value } : { source: 'me', target: p.id, value: p.value }) });
    await window.demo.ready;
    return;
  }
  for (let i = 1; i < 30; i++) {
    nodes.push({ id: 'n' + i, label: 'peer ' + i, value: i * 1e6, group: i % 2 ? 'a' : 'b',
      href: i === 29 ? '/mempool' : 'javascript:window.pwned=2' });
    links.push({ source: 'root', target: 'n' + i, value: i * 1e6 });
  }
  window.selected = [];
  window.demo = createBubbleMap(document.querySelector('#demo'), { nodes, links, mode: opts.mode,
    onSelect: (n) => window.selected.push(n && n.id) });
  await window.demo.ready;
}"""


def at_rest(page, selector="#graph"):
    page.wait_for_function(f"document.querySelector('{selector}').dataset.moving === '0'", timeout=SETTLE_TIMEOUT_MS)


def check_idle(page, results):
    """A settled graph must not draw any further frame."""
    at_rest(page)
    before = page.get_attribute("#graph", "data-frames")
    page.wait_for_timeout(IDLE_WINDOW_MS)
    results["idle_frames"] = int(page.get_attribute("#graph", "data-frames")) - int(before)
    assert results["idle_frames"] == 0, "frames drawn while idle"


def check_layouts(page, results):
    for layout in ("organic", "bubble", "flow"):
        page.click(f'[data-layout="{layout}"]')
        assert f"layout={layout}" in page.url, page.url
        assert page.get_attribute(f'[data-layout="{layout}"]', "aria-pressed") == "true"
        page.wait_for_timeout(700)
        assert drawn_fraction(canvas_png(page)) > MIN_DRAWN_FRACTION, layout
        outlined = page.evaluate("document.querySelector('#graph').__client.labelReport()")["outlined"]
        assert not outlined, f"trace clusters are not spent-together groups: {len(outlined)} outlined"
    page.reload()
    page.wait_for_selector('#graph[data-state="done"]', timeout=60_000)
    assert page.get_attribute('[data-layout="flow"]', "aria-pressed") == "true"
    results["layouts"] = "ok"


def saved(page, selector):
    with page.expect_download(timeout=60_000) as info:
        page.click(selector)
    return Path(info.value.path()).read_bytes()


def menu_saved(page, button):
    page.click(".eh .menu summary")
    return saved(page, button)


def check_exports(page, results):
    png = menu_saved(page, '[data-export="png"]')
    assert png.startswith(b"\x89PNG"), "not a PNG"
    assert drawn_fraction(png) > MIN_DRAWN_FRACTION, "exported picture is empty"
    nodes = menu_saved(page, '[data-export="nodes"]').decode().strip().split("\r\n")
    edges = menu_saved(page, '[data-export="edges"]').decode().strip().split("\r\n")
    assert nodes[0].startswith("id,kind,txid") and len(nodes) == 301, len(nodes)
    assert edges[0].startswith("source,target,value_sats") and len(edges) > 290, len(edges)
    results["exports"] = {"png_bytes": len(png), "node_rows": len(nodes) - 1, "edge_rows": len(edges) - 1}


def open_demo(page, base, mode="bubble"):
    page.goto(f"{base}/")
    page.wait_for_selector("#app h2")
    page.evaluate(DEMO, {"mode": mode})
    at_rest_demo(page)


def at_rest_demo(page):
    page.wait_for_timeout(DEMO_SETTLE_MS)


def locate(page, node):
    xy = page.evaluate("(id) => window.demo.locate(id)", node)
    box = page.locator("#demo canvas.gcanvas").bounding_box()
    return box["x"] + xy[0], box["y"] + xy[1]


def check_component(page, base, results):
    open_demo(page, base)
    assert page.evaluate("window.pwned") is None, "label was parsed as HTML"
    rows = page.locator("#demo table tbody tr")
    assert rows.count() == 20 and "<img" in rows.first.inner_text(), "accessible table"
    assert page.locator("#demo table a[href^='javascript']").count() == 0, "unsafe href kept"
    check_keyboard(page)
    check_drag(page)
    check_context_loss(page)
    check_update(page)
    page.evaluate("window.demo.destroy()")
    assert page.locator("#demo canvas").count() == 0
    results["component"] = "ok"


def check_keyboard(page):
    page.focus("#demo")
    page.keyboard.press("n")
    assert page.evaluate("window.selected.at(-1)") == "root"
    page.keyboard.press("n")
    assert page.evaluate("window.selected.at(-1)") == "n29"
    for key in ("+", "-", "ArrowLeft", "0"):
        page.keyboard.press(key)
    page.keyboard.press("Enter")
    page.wait_for_url("**/mempool", timeout=5000)


def check_drag(page):
    base = page.url.rsplit("/", 1)[0]
    open_demo(page, base)
    x, y = locate(page, "n29")
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x + DRAG_PX, y + DRAG_PX, steps=5)
    page.mouse.up()
    at_rest_demo(page)
    nx, ny = locate(page, "n29")
    assert abs(nx - x - DRAG_PX) < 4 and abs(ny - y - DRAG_PX) < 4, f"not pinned at the pointer: {nx - x}, {ny - y}"
    page.mouse.dblclick(nx, ny)
    at_rest_demo(page)
    ux, uy = locate(page, "n29")
    assert (ux - nx) ** 2 + (uy - ny) ** 2 > 16, "double click did not release the node"


def check_context_loss(page):
    page.evaluate("window.demo.client.worker.postMessage({type: 'lose'})")
    page.wait_for_function("document.querySelector('#demo').dataset.context === 'lost'", timeout=5000)
    page.wait_for_function("document.querySelector('#demo').dataset.context === 'ok'", timeout=10_000)
    page.wait_for_timeout(500)
    assert drawn_fraction(page.locator("#demo canvas.gcanvas").screenshot()) > MIN_DRAWN_FRACTION, "not redrawn"


def check_update(page):
    worker = "window.demo.client"
    page.evaluate(f"window.before = {worker}")
    page.evaluate("window.demo.update({nodes: [...window.demo.model.nodes, {id: 'extra', value: 5}], links: "
                  "window.demo.model.links.map((l) => ({source: l.source, target: l.target, value: l.value}))})")
    assert page.evaluate(f"window.before === {worker}"), "pure additions must keep the running layout"
    page.evaluate("window.demo.update({nodes: [{id: 'a', value: 1}], links: []})")
    page.evaluate("window.demo.ready")
    assert page.evaluate(f"window.before !== {worker} && window.demo.model.nodes.length === 1"), "removal restarts"


def check_labels(page, results):
    """Every bubble big enough for text shows its label."""
    report = page.evaluate("window.demo.labelReport()")
    missing = set(report["eligible"]) - set(report["drawn"])
    assert report["eligible"] and not missing, f"bubbles without a label: {missing}"
    results["labelled_bubbles"] = len(report["eligible"])


def mean_position(page, ids, axis):
    return statistics.mean(locate(page, i)[axis] for i in ids)


def check_clear_of_legend(page, ids):
    """On a phone the legend sits at the bottom: no bubble centre may hide behind it."""
    legend = page.locator("#demo .bm-legend").bounding_box()
    hidden = [i for i in ids if locate(page, i)[1] > legend["y"]]
    assert not hidden, f"under the legend: {hidden}"


VALUE_FORMS = """async () => {
  const { shortValues } = await import('/assets/lib/fmt.js');
  return [shortValues('0.823 BTC'), shortValues('10.4 BTC'), shortValues('965K sats')];
}"""


def check_direction(browser, base, results):
    senders, receivers = [f"p{i}" for i in range(1, 40, 2)], [f"p{i}" for i in range(0, 40, 2)]
    for width, height, axis in ((1000, 700, 0), (390, 844, 1)):
        page = browser.new_page(viewport={"width": width, "height": height})
        errors = collect_errors(page)
        page.goto(f"{base}/")
        page.wait_for_selector("#app h2")
        page.evaluate(DEMO, {"directed": True})
        at_rest_demo(page)
        centre = locate(page, "me")[axis]
        before, after = mean_position(page, senders, axis), mean_position(page, receivers, axis)
        assert before < centre - DIRECTION_GAP_PX < centre + DIRECTION_GAP_PX < after, (before, centre, after)
        legend = page.inner_text("#demo .bm-legend")
        assert "Received from" in legend and "Sent to" in legend, legend
        check_labels(page, results)
        if width < height:
            check_clear_of_legend(page, senders + receivers)
        forms = page.evaluate(VALUE_FORMS)
        assert forms == [["0.823\nBTC", ".82\nBTC"], ["10.4\nBTC", "10\nBTC"], ["965K"]], forms
        x, y = locate(page, "p39")
        page.mouse.click(x, y)
        page.wait_for_timeout(500)
        check_labels(page, results)
        assert not errors, errors
        page.close()
    results["direction"] = "ok"


FLOW_MAP = """async (flows) => {
  const { createBubbleMap } = await import('/assets/graph/bubblemap.js');
  const { flowsToGraph } = await import('/assets/graph/flows.js');
  document.querySelector('#app').hidden = true;
  document.body.insertAdjacentHTML('beforeend', '<div id="demo" class="panel flush" style="height:600px"></div>');
  window.flowsToGraph = flowsToGraph;
  window.selected = [];
  window.demo = createBubbleMap(document.querySelector('#demo'),
    { ...flowsToGraph(flows), onSelect: (n) => window.selected.push(n && n.id) });
  await window.demo.ready;
}"""


def check_adapter(page, flows):
    """The map adds up to the totals of the answer; placeholders link nowhere."""
    graph = page.evaluate("(f) => window.flowsToGraph(f)", flows)
    focus = flows["address"]
    into = sum(l["value"] for l in graph["links"] if l["target"] == focus)
    out = sum(l["value"] for l in graph["links"] if l["source"] == focus)
    assert (into, out) == (flows["received"], flows["sent"]), (into, out)
    ids = [n["id"] for n in graph["nodes"]]
    assert len(ids) == len(set(ids)), "duplicate node ids"
    quiet = [n for n in graph["nodes"] if n.get("quiet")]
    assert len(quiet) == 4 and not any(n.get("href") for n in quiet), quiet
    shared = [l for l in graph["links"] if l.get("cospend")]
    groups = [c["group"] for c in flows["counterparties"]]
    expected = sum(groups.count(g) - 1 for g in set(groups))
    assert expected and len(shared) == expected, (expected, shared)
    assert [n["risk"] for n in graph["nodes"] if n.get("risk")] == ["sanctioned"]


def peer_ids(flows):
    return [c["address"] for c in flows["counterparties"]]


def screen(page, ids):
    return {i: page.evaluate("(id) => window.demo.locate(id)", i) for i in ids}


def check_hub_and_marks(page, flows):
    at = screen(page, [flows["address"], *peer_ids(flows)])
    hub = at.pop(flows["address"])[2]
    assert hub <= HUB_RADIUS_LIMIT * max(r for _, _, r in at.values()) + 1, "hub too big"
    legend = page.inner_text("#demo .bm-legend")
    assert "Spent together" in legend and "Flagged" in legend, legend
    assert "(flagged: sanctioned)" in page.text_content("#demo table"), "risk missing from the table"
    check_labels(page, {})
    outlined = page.evaluate("window.demo.labelReport()")["outlined"]
    assert len(outlined) >= 2, "co-spent counterparties have no outline"


def direction(flows, address):
    c = next(c for c in flows["counterparties"] if c["address"] == address)
    return (c["received_from"] > 0, c["sent_to"] > 0)


def check_progressive(browser, base, results):
    """A poll that grows the map keeps places, selection, view and worker."""
    early, full = flows_demo.flows(EARLY_TXS), flows_demo.flows()
    page = browser.new_page(viewport={"width": 1000, "height": 700})
    errors = collect_errors(page)
    page.goto(f"{base}/")
    page.wait_for_selector("#app h2")
    page.evaluate(FLOW_MAP, early)
    check_adapter(page, full)
    at_rest_demo(page)
    kept = [i for i in peer_ids(early) if i in peer_ids(full)]
    page.locator("#demo").focus()
    page.keyboard.press("-")
    page.evaluate("(id) => window.demo.select(id, false)", kept[1])
    page.wait_for_timeout(1500)
    before = screen(page, kept)
    page.evaluate("window.before = window.demo.client")
    page.evaluate("(f) => window.demo.update(window.flowsToGraph(f))", full)
    at_rest_demo(page)
    after = screen(page, kept)
    drift = {i: ((after[i][0] - x) ** 2 + (after[i][1] - y) ** 2) ** 0.5 for i, (x, y, _) in before.items()}
    # A counterparty that changed direction belongs elsewhere now and may travel.
    stayed = [d for i, d in drift.items() if direction(early, i) == direction(full, i)]
    drift = list(drift.values())
    results["progressive"] = {"kept": len(kept), "max_same_side_px": round(max(stayed), 1),
                              "mean_drift_px": round(statistics.mean(drift), 1),
                              "max_drift_px": round(max(drift), 1)}
    assert statistics.mean(drift) < MAX_MEAN_DRIFT_PX, results["progressive"]
    assert max(stayed) < MAX_STAYED_DRIFT_PX, results["progressive"]
    assert page.evaluate("window.before === window.demo.client"), "the worker restarted"
    assert page.evaluate("window.selected.at(-1)") == kept[1], "selection lost"
    fresh = [i for i in peer_ids(full) if i not in peer_ids(early)]
    assert fresh and all(r > 0 for _, _, r in screen(page, fresh).values()), "newcomers missing"
    page.click('#demo [data-bm="fit"]')
    page.wait_for_timeout(1500)
    check_hub_and_marks(page, full)
    assert not errors, errors
    page.close()


def check_without_webgl(browser, base, results):
    page = browser.new_page()
    errors = collect_errors(page)
    page.add_init_script("OffscreenCanvas.prototype.getContext = () => null")
    page.goto(f"{base}/trace/{SEG}?max=50")
    page.wait_for_selector("#graph .gmsg", timeout=15_000)
    assert "WebGL2" in page.inner_text("#graph .gmsg")
    assert not errors, errors
    results["no_webgl_message"] = True
    page.close()


def check_small(page, base, results):
    open_trace(page, base, 300)
    results["nodes_small"] = int(page.get_attribute("#graph", "data-nodes"))
    assert results["nodes_small"] == 300, results["nodes_small"]
    wait_settled(page)
    check_idle(page, results)
    shot = canvas_png(page)
    SHOTS.mkdir(exist_ok=True)
    (SHOTS / "trace-300.png").write_bytes(shot)
    results["drawn_fraction"] = round(drawn_fraction(shot), 4)
    assert results["drawn_fraction"] > MIN_DRAWN_FRACTION, "canvas looks empty"
    side = page.inner_text("#g-side")
    assert "Largest flow" in side and "Reached, still unspent" in side and "Total moved" not in side, side
    assert page.locator("#g-side .ghelp ul").is_hidden(), "help must sit behind the ? button"
    assert page.locator("#g-fit").count() == 1
    check_hover_and_select(page, results)
    check_zoom(page, shot, results)
    page.select_option("select[name=color]", "1")
    page.wait_for_timeout(600)
    (SHOTS / "trace-300-taint.png").write_bytes(canvas_png(page))
    page.select_option("select[name=color]", "2")
    page.wait_for_timeout(600)
    (SHOTS / "trace-300-cluster.png").write_bytes(canvas_png(page))
    check_exports(page, results)
    # A selection dims everything else; the layouts are judged without one.
    page.evaluate("document.querySelector('#graph').__client.select(null)")
    check_layouts(page, results)


def check_hover_and_select(page, results):
    xy = page.evaluate("(id) => document.querySelector('#graph').__client.locate(id)", PROBE_NODE)
    assert len(xy) == 3, f"node {PROBE_NODE} has no screen position"
    box = page.locator("#graph canvas.gcanvas").bounding_box()
    px, py = box["x"] + xy[0], box["y"] + xy[1]
    page.mouse.move(px - 40, py - 40)
    page.mouse.move(px, py, steps=4)
    page.wait_for_selector("#graph .gtip:not([hidden])", timeout=5000)
    results["tooltip"] = page.inner_text("#graph .gtip")
    (SHOTS / "trace-300-hover.png").write_bytes(canvas_png(page))
    page.mouse.click(px, py)
    page.wait_for_function("document.querySelector('#g-side').textContent.includes('Value')", timeout=5000)
    results["side_panel"] = page.inner_text("#g-side")[:80]
    page.mouse.move(box["x"] + 4, box["y"] + 4)


def check_zoom(page, before, results):
    box = page.locator("#graph canvas.gcanvas").bounding_box()
    page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
    page.mouse.wheel(0, -600)
    page.wait_for_timeout(500)
    after = canvas_png(page)
    (SHOTS / "trace-300-zoom.png").write_bytes(after)
    results["zoom_changes_picture"] = differs(before, after)
    assert results["zoom_changes_picture"], "wheel zoom did not change the picture"
    page.click("#g-fit")
    page.wait_for_timeout(500)


def check_large(browser, base, results):
    page = browser.new_page(viewport={"width": 1440, "height": 900})
    errors = collect_errors(page)
    open_trace(page, base, 5000)
    samples = []
    end = time.time() + FPS_SAMPLE_S
    while time.time() < end:
        samples.append(float(page.get_attribute("#graph", "data-fps") or 0))
        page.wait_for_timeout(250)
    live = [s for s in samples if s > 0]
    results["fps_5000"] = {"median": statistics.median(live) if live else 0, "max": max(live, default=0),
                           "nodes": int(page.get_attribute("#graph", "data-nodes"))}
    (SHOTS / "trace-5000.png").write_bytes(canvas_png(page))
    results["drawn_fraction_5000"] = round(drawn_fraction(canvas_png(page)), 4)
    results["console_errors_5000"] = errors
    page.close()


def collect_errors(page):
    errors = []
    page.on("console", lambda m: m.type == "error" and errors.append(m.text))
    page.on("pageerror", lambda e: errors.append(str(e)))
    return errors


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    results = {}
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        page = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark", accept_downloads=True)
        errors = collect_errors(page)
        check_small(page, args.base, results)
        results["console_errors"] = errors
        page.close()
        demo = browser.new_page(viewport={"width": 1000, "height": 700}, accept_downloads=True)
        demo_errors = collect_errors(demo)
        check_component(demo, args.base, results)
        results["console_errors"] += demo_errors
        demo.close()
        check_direction(browser, args.base, results)
        check_progressive(browser, args.base, results)
        check_without_webgl(browser, args.base, results)
        check_large(browser, args.base, results)
        browser.close()
    print(json.dumps(results, indent=1))
    return 1 if results["console_errors"] or results["console_errors_5000"] else 0


if __name__ == "__main__":
    sys.exit(main())
