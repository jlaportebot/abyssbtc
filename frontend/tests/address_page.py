#!/usr/bin/env python3
"""Playwright check of the address page: bubble map and table, exposure, data, exports, keyboard,
states and markup safety, against scripts/mock-api.py serving frontend/dist.

  python3 frontend/tests/address_page.py --base http://127.0.0.1:8787
"""
import argparse
import csv
import io
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import entity  # noqa: E402
import fixtures as fx  # noqa: E402
from playwright.sync_api import TimeoutError as PlaywrightTimeout, sync_playwright  # noqa: E402

# The bubble map draws with WebGL2 in a worker; headless needs the software renderer for it.
ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
DESK, PHONE = (1440, 900), (390, 844)
CLS_MAX = 0.02
WAIT = 60_000
EVIL = '<img src=x onerror="window.pwned=1">'
CLS_SCRIPT = ("window.__cls=0;new PerformanceObserver(l=>{for(const e of l.getEntries())"
              "if(!e.hadRecentInput)window.__cls+=e.value}).observe({type:'layout-shift',buffered:true});")
MAP_DONE = "document.querySelector('#m-cover')?.dataset.complete === 'true' && !!document.querySelector('#m-map').__map"
# A bubble is at rest when the first frame has drawn and two readings half a second apart agree.
AT_REST = ("async (id) => { if (document.querySelector('#m-map .bm-wait')) return false;"
           " const now = String(await document.querySelector('#m-map').__map.locate(id));"
           " const same = now !== '' && now === window.__at; window.__at = now; return same; }")
failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def close(page):
    """Closes a page; a routed request still in flight then is dropped, not reported as an error."""
    page.unroute_all(behavior="ignoreErrors")
    page.close()


def open_page(browser, size=DESK):
    page = browser.new_page(viewport={"width": size[0], "height": size[1]}, color_scheme="dark")
    page.errors = []
    page.on("pageerror", lambda e: page.errors.append(str(e)))
    page.on("console", lambda m: m.type == "error" and page.errors.append(m.text))
    return page


def number(text):
    return int(text.replace(",", "").replace("\u2212", "-").strip() or 0)


def open_map(browser, base, size=DESK, addr=fx.BUSY):
    page = open_page(browser, size)
    page.goto(f"{base}/address/{addr}?tab=visualize")
    page.wait_for_function(MAP_DONE, timeout=WAIT)
    page.evaluate("() => document.querySelector('#m-map').__map.ready")
    return page


def saved(page, menu, button):
    page.click(f"{menu} .menu summary")
    with page.expect_download(timeout=WAIT) as info:
        page.click(f"{menu} [data-export={button}]")
    return info.value.suggested_filename, Path(info.value.path()).read_bytes()


def table_ids(page):
    return page.eval_on_selector_all("#m-peers [data-peer]", "els => els.map(e => e.dataset.peer)")


def recon(page):
    rows = page.eval_on_selector_all(".recon tbody tr:not(.sum)", "els => els.map(r => [...r.cells].map(c => c.textContent))")
    totals = [number(page.inner_text("#m-received")), number(page.inner_text("#m-sent"))]
    return [sum(number(r[i]) for r in rows) for i in (1, 2)], totals


def map_figures(browser, base):
    """The picture, the table and the side panel show the flows answer and add up to it."""
    page = open_map(browser, base)
    truth = entity.flows(fx.BUSY, 100, 60, 100)
    parts, totals = recon(page)
    check(totals == [truth["received"], truth["sent"]], f"totals {totals} != {truth['received']}, {truth['sent']}")
    check(parts == totals, f"reconciliation {parts} does not add up to {totals}")
    check(len(table_ids(page)) == len(truth["counterparties"]), "table rows != counterparties")
    check("newest 100 of 601" in page.inner_text("#m-cover"), page.inner_text("#m-cover"))
    check("net per transaction" in page.inner_text("#m-cover"), "net figures are not explained")
    page.click("#m-peers button[data-sort=received]")
    top = max(truth["counterparties"], key=lambda c: c["received_from"])
    check(table_ids(page)[0] == top["address"], "sort by received")
    name, body = saved(page, ".mapcard", "csv")
    rows = list(csv.DictReader(io.StringIO(body.decode())))
    check([r["address"] for r in rows] == table_ids(page), "CSV rows differ from the table")
    check(name == f"{fx.BUSY}-counterparties.csv", name)
    _, body = saved(page, ".mapcard", "json")
    check(json.loads(body)["flows"]["received"] == totals[0], "JSON export total")
    _, body = saved(page, ".mapcard", "png")
    check(body[:4] == b"\x89PNG", "map PNG export")
    check(not page.errors, f"map: {page.errors[:3]}")
    close(page)


def map_filters(browser, base):
    page = open_map(browser, base)
    page.click("#m-dir [data-v=received]")
    parts, totals = recon(page)
    listed_sent = page.eval_on_selector(".recon tbody tr:first-child td:last-child", "e => e.textContent")
    check(number(listed_sent) == 0 and "not drawn" in page.inner_text(".recon thead"), f"received only: {listed_sent} listed as sent")
    check(parts == totals, f"received only: {parts} {totals}")
    page.click("#m-dir [data-v=both]")
    before = len(table_ids(page))
    page.fill("#m-min", "100000000")
    values = page.eval_on_selector_all("#m-peers tbody tr", "els => els.map(r => r.cells[4].textContent)")
    check(0 < len(values) < before and all(number(v) >= 100_000_000 for v in values), f"min filter: {values[:3]}")
    parts, totals = recon(page)
    check(parts == totals and "Hidden by filters" in page.inner_text(".recon"), f"filtered sums {parts} {totals}")
    page.fill("#m-min", "")
    page.check("#m-change")
    check(page.locator("#m-peers .tag").count() == 0, "change counterparties still listed")
    check(recon(page)[0] == recon(page)[1], "hide change loses sats")
    page.fill("#m-txs", "200")
    page.locator("#m-txs").dispatch_event("change")
    page.wait_for_function("document.querySelector('#m-cover').textContent.includes('newest 200')", timeout=WAIT)
    page.fill("#m-txs", "0")
    page.locator("#m-txs").dispatch_event("change")
    page.wait_for_function("document.querySelector('#m-cover').textContent.includes('all 601')", timeout=WAIT)
    page.fill("#m-txs", "25")
    page.locator("#m-txs").dispatch_event("change")
    page.wait_for_function("document.querySelector('#m-cover').textContent.includes('newest 25')", timeout=WAIT)
    page.fill("#m-depth", "2")
    page.locator("#m-depth").dispatch_event("change")
    page.wait_for_function("document.querySelector('#m-cover').textContent.includes('Depth 2')", timeout=WAIT)
    page.wait_for_function("document.querySelector('#m-map').__map.model.nodes.length > 62", timeout=WAIT)
    check(not page.errors, f"filters: {page.errors[:3]}")
    close(page)


EXPANDED = ("() => { const m = document.querySelector('#m-cover').textContent.match(/(\\d+) wallets expanded/);"
            " return !!m && Number(m[1]) > 1; }")


def depth_while_scanning(browser, base):
    """Depth expands once the asked-for transactions are read, though the history scan goes on."""
    page = open_page(browser)
    page.goto(f"{base}/address/{fx.PARTIAL}?tab=visualize")
    page.wait_for_selector("#m-depth", timeout=WAIT)
    page.fill("#m-depth", "2")
    page.locator("#m-depth").dispatch_event("change")
    try:
        page.wait_for_function(EXPANDED, timeout=WAIT)
    except PlaywrightTimeout:
        check(False, f"no expansion while scanning: {page.inner_text('#m-cover')[:160]}")
    check(not page.errors, f"depth while scanning: {page.errors[:3]}")
    close(page)


def rate_limited_peers_are_retried(browser, base):
    """A wallet the server throttles is asked for again, not silently left out."""
    page = open_map(browser, base)
    refused = {}

    def throttle(route):
        url = route.request.url
        refused[url] = refused.get(url, 0) + 1
        if fx.BUSY in url or refused[url] > 4:
            return route.continue_()
        return route.fulfill(status=429, content_type="application/json", body="{}")

    page.route("**/flows?*", throttle)
    page.fill("#m-depth", "2")
    page.locator("#m-depth").dispatch_event("change")
    page.wait_for_function("!document.querySelector('#m-cover').textContent.includes('expanding')"
                           " && document.querySelector('#m-cover').textContent.includes('Depth 2')", timeout=6 * WAIT)
    cover = page.inner_text("#m-cover")
    asked = len([u for u in refused if fx.BUSY not in u])
    check(f"{asked + 1} wallets expanded" in cover, f"throttled wallets dropped ({asked} asked): {cover[:160]}")
    close(page)


def map_keyboard_and_links(browser, base):
    """Table and map select each other; Enter and double click open the counterparty."""
    page = open_map(browser, base)
    first = table_ids(page)[0]
    page.focus(f"#m-peers [data-peer='{first}']")
    page.keyboard.press("Enter")
    check(first in page.inner_text("#m-detail"), "row does not select")
    check(page.locator("#m-peers tr.sel").count() == 1, "selected row is not marked")
    page.focus("#m-map")
    page.keyboard.press("n")
    page.keyboard.press("n")
    page.wait_for_function(f"document.querySelector('#m-detail').textContent.indexOf('{first}') < 0", timeout=WAIT)
    peer = table_ids(page)[1]
    page.click(f"#m-peers [data-peer='{peer}']")
    page.focus("#m-map")
    page.keyboard.press("Enter")
    page.wait_for_url(f"**/address/{peer}", timeout=WAIT)
    check(not page.errors, f"keyboard: {page.errors[:3]}")
    close(page)
    page = open_map(browser, base)
    page.locator("#m-map").evaluate("el => el.scrollIntoView({block: 'center'})")
    page.wait_for_function(AT_REST, arg=first, polling=500, timeout=WAIT)
    x, y = page.evaluate("(id) => document.querySelector('#m-map').__map.locate(id)", first)[:2]
    box = page.locator("#m-map canvas.gcanvas").bounding_box()
    page.mouse.dblclick(box["x"] + x, box["y"] + y)
    page.wait_for_url(f"**/address/{first}", timeout=WAIT)
    check(not page.errors, f"keyboard: {page.errors[:3]}")
    close(page)


def map_grows(browser, base):
    """A cold address shows bubbles before the answer is complete and keeps the selection."""
    page = open_page(browser)
    addr = fx.BUSY
    page.goto(f"{base}/address/{addr}")
    page.wait_for_selector("#a-newest li")
    page.wait_for_timeout(3500)  # the mock starts a progressive answer over after a pause
    page.click("#tab-visualize")
    page.wait_for_function("document.querySelector('#m-cover')?.dataset.complete === 'false' && !!document.querySelector('#m-map').__map", timeout=WAIT)
    early = int(page.get_attribute("#m-cover", "data-resolved"))
    first = table_ids(page)[0]
    page.click(f"#m-peers [data-peer='{first}']")
    page.wait_for_function(MAP_DONE, timeout=WAIT)
    check(0 < early < 100, f"no partial picture: {early}")
    check(first in page.inner_text("#m-detail"), "selection lost while the map grew")
    check(not page.errors, f"grows: {page.errors[:3]}")
    close(page)


# The scan stream under the test's control; the live block stream is left silent.
SCAN_STREAM = """window.EventSource = class {
  constructor(url) { this.h = {}; if (String(url).includes('/stream')) window.__scan = this; }
  addEventListener(type, fn) { this.h[type] = fn; }
  close() {}
};"""
SEND = "([type, data]) => window.__scan.h[type]({ data: JSON.stringify(data) })"
FIGURES = """() => [document.querySelector('#k-txs').innerText, document.querySelector('#k-balance').innerText,
  document.querySelector('#a-newest').innerText, document.querySelector('#a-bal').dataset.n]"""


def scan_one_state(browser, base):
    """Rows from the scan stream reach the page only with the summary that counts them."""
    page = open_page(browser)
    page.add_init_script(SCAN_STREAM)
    page.goto(f"{base}/address/{fx.PARTIAL}")
    page.wait_for_function("window.__scan && Number(document.querySelector('#a-bal')?.dataset.n) > 0", timeout=WAIT)
    before = page.evaluate(FIGURES)
    info = page.evaluate("a => fetch('/api/address/' + a).then((r) => r.json())", fx.PARTIAL)
    newest = fx.tip_height()
    row = {"txid": "ab" * 32, "height": newest, "time": 1_790_000_000, "delta": 123_456_789}
    page.evaluate(SEND, ["txs", {"txs": [row]}])
    page.wait_for_timeout(600)
    check(page.evaluate(FIGURES) == before, "a streamed row showed before the figures that count it")
    info["confirmed"]["tx_count"] += 1
    info["confirmed"]["balance"] += row["delta"]
    page.evaluate(SEND, ["summary", info])
    page.wait_for_function("t => document.querySelector('#a-newest').innerText.includes(t)", arg="abababab", timeout=WAIT)
    after = page.evaluate(FIGURES)
    check(all(a != b for a, b in zip(after, before)), f"figures and lists moved apart: {before} -> {after}")
    check(not page.errors, f"one state: {page.errors[:3]}")
    close(page)


def scripted_scan(browser, base):
    """The partial address with the scan stream in the test's hands, its clock too."""
    page = open_page(browser)
    page.clock.install()
    page.add_init_script(SCAN_STREAM)
    page.goto(f"{base}/address/{fx.PARTIAL}")
    page.wait_for_function("window.__scan && Number(document.querySelector('#a-bal')?.dataset.n) > 0", timeout=WAIT)
    row = {"txid": "cd" * 32, "height": fx.tip_height(), "time": 1_790_000_000, "delta": 5_000}
    page.evaluate(SEND, ["txs", {"txs": [row]}])
    return page


def has_row(page):
    return "cdcdcdcd" in page.inner_text("#a-newest")


def rows_wait_ten_seconds(browser, base):
    """A summary that never comes does not hide found rows: after 10 s they show, marked."""
    page = scripted_scan(browser, base)
    page.clock.fast_forward(9_000)
    check(not has_row(page), "rows shown before their summary had a chance")
    page.clock.fast_forward(2_000)
    page.wait_for_function("document.querySelector('#a-newest').innerText.includes('cdcdcdcd')", timeout=WAIT)
    check("behind the list" in page.inner_text("#a-kpi") and page.locator("#a-behind").count() == 1, "figures not marked")
    info = page.evaluate("a => fetch('/api/address/' + a).then((r) => r.json())", fx.PARTIAL)
    page.evaluate(SEND, ["summary", dict(info, scan={"complete": False, "scanned_heights": 80, "total_heights": 120})])
    page.wait_for_function("!document.querySelector('#a-behind')", timeout=WAIT)
    check("behind the list" not in page.inner_text("#a-kpi"), "mark stays after the summary")
    close(page)


def done_without_summary(browser, base):
    """`done` alone still shows the waiting rows, also when nothing can be asked again."""
    page = scripted_scan(browser, base)
    page.route("**/api/address/**", lambda r: r.abort())
    page.evaluate(SEND, ["done", {}])
    page.wait_for_function("document.querySelector('#a-newest').innerText.includes('cdcdcdcd')", timeout=WAIT)
    check(page.locator("#a-behind").count() == 1, "unrecounted figures are not marked")
    check(not page.errors or all("Failed to load" in e for e in page.errors), f"done: {page.errors[:3]}")
    close(page)


def scan_progress(browser, base):
    page = open_page(browser)
    page.goto(f"{base}/address/{fx.PARTIAL}")
    page.wait_for_selector("#a-status[data-complete=false]", timeout=WAIT)
    check("so far" in page.inner_text("#a-kpi"), "partial figures are not marked")
    check("Scanning history:" in page.inner_text("#a-status"), "no scan progress")
    page.wait_for_selector("#a-status[data-complete=true]", timeout=WAIT)
    check("so far" not in page.inner_text("#a-kpi"), "figures still marked after the scan")
    check(not page.errors, f"scan: {page.errors[:3]}")
    close(page)


def exposure_tab(browser, base):
    page = open_page(browser)
    page.wait_for_timeout(100)
    page.goto(f"{base}/address/{fx.BUSY}?tab=exposure")
    page.wait_for_selector("#x-out[data-state=done]", timeout=WAIT)
    for direction in ("incoming", "outgoing"):
        page.click(f"#x-dir [data-v={direction}]")
        shares = page.eval_on_selector_all(".xp-parts tbody tr td:last-child", "els => els.map(e => parseFloat(e.textContent))")
        sats = page.eval_on_selector_all(".xp-parts tbody tr td:nth-child(3)", "els => els.map(e => e.textContent)")
        total = number(page.inner_text("#x-total"))
        plain = [abs(share - number(s) * 100 / total) <= 0.05 + 1e-9 for share, s in zip(shares, sats)]
        check(all(plain), f"{direction}: shares are not plain roundings: {shares} {sats}")
        check("shares are rounded" in page.inner_text("#x-out"), "rounding is not stated")
        check(sum(map(number, sats)) == number(page.inner_text("#x-total")), f"{direction}: parts != total")
    check("Method:" in page.inner_text("#x-out") and "score" not in page.inner_text("#x-out"), "method statement")
    check(page.locator(".xp-entities a[href^='/tx/']").count() > 0, "no example path links")
    _, body = saved(page, "#x-card", "csv")
    rows = list(csv.DictReader(io.StringIO(body.decode())))
    check({r["direction"] for r in rows} == {"incoming", "outgoing"}, "exposure CSV directions")
    check(not page.errors, f"exposure: {page.errors[:3]}")
    close(page)


def data_tab(browser, base):
    page = open_page(browser)
    page.goto(f"{base}/address/{fx.BUSY}?tab=data")
    page.wait_for_selector("#u-list .vr", timeout=WAIT)
    check(number(page.inner_text("#a-u-n")) == len(fx.utxos(fx.BUSY)), "unspent count")
    height = fx.history(fx.BUSY)[100]["height"]
    page.fill("#a-at input[name=height]", str(height))
    page.press("#a-at input[name=height]", "Enter")
    page.wait_for_selector("#a-at-bal", timeout=WAIT)
    truth = entity.balance(fx.BUSY, height=height)
    check(number(page.inner_text("#a-at-bal")) == truth["balance"], "balance at height")
    _, body = saved(page, "#a-at-out", "at-csv")
    row = next(csv.DictReader(io.StringIO(body.decode())))
    want = (str(height), truth["hash"], str(truth["balance"]))
    check((row["height"], row["block_hash"], row["balance_sats"]) == want, f"balance CSV {row}")
    page.fill("#a-at input[name=date]", "2099-01-01")
    check(page.input_value("#a-at input[name=height]") == "", "height not cleared by a date")
    page.click("#a-at button[type=submit]")
    page.wait_for_selector("#a-at-out .warnline", timeout=WAIT)
    check(not page.errors, f"data: {page.errors[:3]}")
    close(page)


def summary_export(browser, base):
    page = open_page(browser)
    page.goto(f"{base}/address/{fx.BUSY}")
    page.wait_for_selector("#a-newest li")
    _, body = saved(page, ".eh", "summary")
    summary = json.loads(body)
    shown = number(page.inner_text("#k-balance"))
    check(summary["confirmed"]["balance"] == shown, f"summary JSON balance != {shown}")
    check(not page.errors, f"summary: {page.errors[:3]}")
    close(page)


def fail_with(page, pattern, status):
    body = json.dumps({"error": {"code": "not_found", "message": f"mock {status}"}})
    page.route(pattern, lambda r: r.fulfill(status=status, body=body, content_type="application/json"))


def missing_and_failing(browser, base):
    cases = [("visualize", "**/flows?*", 404, "Not available on this server"),
             ("visualize", "**/flows?*", 500, "Could not load"),
             ("exposure", "**/exposure?*", 404, "Not available on this server"),
             ("exposure", "**/exposure?*", 500, "mock 500")]
    for tab, pattern, status, want in cases:
        page = open_page(browser)
        fail_with(page, pattern, status)
        page.goto(f"{base}/address/{fx.BUSY}?tab={tab}")
        page.wait_for_function("(w) => document.querySelector('#app').textContent.includes(w)", arg=want, timeout=WAIT)
        close(page)
    page = open_page(browser)
    fail_with(page, "**/balance?*", 404)
    page.goto(f"{base}/address/{fx.BUSY}?tab=data")
    page.fill("#a-at input[name=height]", "1")
    page.press("#a-at input[name=height]", "Enter")
    page.wait_for_function("document.querySelector('#a-at-out').textContent.includes('Not available')", timeout=WAIT)
    close(page)
    page = open_page(browser)
    fail_with(page, f"**/api/address/{fx.BUSY}", 404)
    page.goto(f"{base}/address/{fx.BUSY}")
    page.wait_for_selector(".panel.err", timeout=WAIT)
    check("Not found" in page.inner_text(".panel.err"), "address 404")
    close(page)


def evil_labels(route):
    answer = route.fetch().json()
    for peer in answer.get("counterparties", [])[:3]:
        peer["labels"] = [{"name": EVIL, "category": "scam", "source": EVIL}]
    for side in ("incoming", "outgoing"):
        for e in answer.get(side, {}).get("entities", []):
            e["label"]["name"] = EVIL
    route.fulfill(json=answer)


def no_markup(browser, base):
    for tab, pattern, ready in (("visualize", "**/flows?*", "#m-peers tbody tr"), ("exposure", "**/exposure?*", ".xp-entities tbody tr")):
        page = open_page(browser)

        def handle(route):
            response = route.fetch()
            if response.status != 200:
                return route.fulfill(response=response)
            return evil_labels(route)

        page.route(pattern, handle)
        page.goto(f"{base}/address/{fx.BUSY}?tab={tab}")
        page.wait_for_selector(ready, timeout=WAIT)
        check(page.evaluate("window.pwned") is None, f"{tab}: a label was parsed as HTML")
        check(EVIL in page.inner_text(f"#a-{tab}"), f"{tab}: the label is not shown as text")
        close(page)


def layout(browser, base):
    """No sideways scroll, no layout shift and reachable targets on both sizes."""
    for size in (DESK, PHONE):
        for tab, ready in (("overview", "#a-newest li"), ("visualize", "#m-peers tbody tr"), ("data", "#u-list .vr")):
            page = open_page(browser, size)
            page.add_init_script(CLS_SCRIPT)
            page.goto(f"{base}/address/{fx.BUSY}?tab={tab}")
            page.wait_for_selector(ready, timeout=WAIT)
            page.wait_for_timeout(2500)
            cls = page.evaluate("window.__cls")
            check(cls < CLS_MAX, f"{tab} @{size[0]}: CLS {cls:.4f}")
            over = page.evaluate("document.documentElement.scrollWidth - innerWidth")
            check(over <= 0, f"{tab} @{size[0]}: overflow {over}px")
            close(page)


ADAPTER = """async (addr) => {
  const { flowsToGraph } = await import('/assets/graph/flows.js');
  const fmt = await import('/assets/lib/fmt.js');
  const flows = await (await fetch(`/api/address/${addr}/flows`)).json();
  flows.counterparties.push({ address: addr, received_from: 5, sent_to: 7, txs: 1, group: 999, labels: [] });
  const g = flowsToGraph(flows);
  return {
    own: g.nodes.filter((n) => n.id === addr).map((n) => Boolean(n.focus)),
    loops: g.links.filter((l) => l.source === addr && l.target === addr).length,
    zeros: [fmt.amount(-0, 'sats'), fmt.amount(-0.0001, 'sats'), fmt.amount(-0, 'btc'), fmt.int(-0), fmt.dec2(-0.001),
      fmt.amount(-1, 'sats')],
  };
}"""


def adapter_and_zero(browser, base):
    """The focus address is never drawn as its own counterparty, and zero has no sign."""
    page = open_page(browser)
    page.goto(f"{base}/")
    got = page.evaluate(ADAPTER, fx.BUSY)
    check(got["own"] == [True] and got["loops"] == 0, f"own address drawn as a peer: {got}")
    check(got["zeros"] == ["0", "0", "0.00000000", "0", "0.00", "\u22121"], f"negative zero: {got['zeros']}")
    close(page)


COVER = """async () => {
  const { coverText } = await import('/assets/views/address-peers.js');
  const text = (txs, total, complete) => coverText({ txs, resolved: txs, complete: true, received: 0, sent: 0, fees: 0, scan: { complete } }, total);
  return [text(50, 40, false), text(50, 50, true), text(100, 2500, true)].map((t) => t.split('. ')[0]);
}"""


def cover_sentence(browser, base):
    """While the history is read its length is not known: the sentence names no total."""
    page = open_page(browser)
    page.goto(f"{base}/")
    got = page.evaluate(COVER)
    check(got == ["Covers the newest 50 transactions; the history is still being read, so there may be more",
                  "Covers all 50 transactions", "Covers the newest 100 of 2,500 transactions"], f"cover sentence: {got}")
    close(page)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            for step in (adapter_and_zero, cover_sentence, map_figures, map_filters, depth_while_scanning, rate_limited_peers_are_retried, map_keyboard_and_links, map_grows, scan_one_state, rows_wait_ten_seconds, done_without_summary, scan_progress, exposure_tab,
                         data_tab, summary_export, missing_and_failing, no_markup, layout):
                before = len(failures)
                step(browser, base)
                print(f"{step.__name__}: {failures[before:] or 'ok'}", flush=True)
        finally:
            browser.close()
    for m in failures[:15]:
        print("FAIL:", m)
    print("address_page OK" if not failures else "address_page FAILED")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
