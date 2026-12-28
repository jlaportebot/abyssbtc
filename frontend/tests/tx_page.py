#!/usr/bin/env python3
"""Playwright check of the transaction page: figures, value-true flow ribbons, live confirmation,
exports, merkle proof, keyboard path, states and markup safety, against scripts/mock-api.py.

  python3 frontend/tests/tx_page.py --base http://127.0.0.1:8787
"""
import argparse
import copy
import csv
import io
import json
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox"]
DESK, PHONE = (1440, 900), (390, 844)
CLS_MAX = 0.02
WAIT = 60_000
EVIL = '<img src=x onerror="window.pwned=1">'
SEG = fx.txid_of(*fx.SPECIAL["segwit"])
CB = fx.txid_of(*fx.SPECIAL["coinbase"])
CLS_SCRIPT = ("window.__cls=0;new PerformanceObserver(l=>{for(const e of l.getEntries())"
              "if(!e.hadRecentInput)window.__cls+=e.value}).observe({type:'layout-shift',buffered:true});")
NEW_BLOCK = ("async () => { const e = await import('/assets/lib/events.js');"
             " e.setTip({ ...e.getTip(), height: e.getTip().height + 1 }); }")
failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def close(page):
    """Closes a page; a routed request still in flight then is dropped, not reported as an error."""
    page.unroute_all(behavior="ignoreErrors")
    page.close()


def get(base, path):
    with urllib.request.urlopen(base + path, timeout=30) as r:
        return json.loads(r.read())


def open_tx(browser, base, txid, size=DESK, query="", routes=()):
    page = browser.new_page(viewport={"width": size[0], "height": size[1]}, color_scheme="dark")
    page.errors = []
    page.on("pageerror", lambda e: page.errors.append(str(e)))
    page.on("console", lambda m: m.type == "error" and page.errors.append(m.text))
    for pattern, handler in routes:
        page.route(pattern, handler)
    page.goto(f"{base}/tx/{txid}{query}")
    page.wait_for_selector("#t-kpi .v", timeout=WAIT)
    return page


def number(text):
    return int(text.replace(",", "").replace("\u2212", "-").strip() or 0)


def saved(page, menu, button):
    page.click(f"{menu} .menu summary")
    with page.expect_download(timeout=WAIT) as info:
        page.click(f"{menu} [data-export={button}]")
    return list(csv.DictReader(io.StringIO(Path(info.value.path()).read_text())))


def figures(browser, base):
    page = open_tx(browser, base, SEG)
    t = get(base, f"/api/tx/{SEG}")
    shown = [number(page.inner_text(f"#k-{k}")) for k in ("value", "fee", "ins", "outs")]
    check(shown == [t["value_out"], t["fee"], len(t["inputs"]), len(t["outputs"])], f"KPIs {shown}")
    check(page.locator("#ins li.io").count() == len(t["inputs"]), "input rows")
    check(page.locator("#outs li.io").count() == len(t["outputs"]), "output rows")
    page.wait_for_selector("#t-analysis .kind-badge", timeout=WAIT)
    signals = get(base, f"/api/tx/{SEG}/analysis")["signals"]
    check(page.locator("#t-analysis .findings .chip[data-signal]").count() == len(signals), "findings")
    rows = saved(page, ".eh", "outs")
    check([int(r["value_sats"]) for r in rows] == [o["value"] for o in t["outputs"]], "outputs CSV")
    rows = saved(page, ".eh", "ins")
    check(sum(int(r["value_sats"]) for r in rows) == t["value_in"], "inputs CSV")
    check(not page.errors, f"figures: {page.errors[:3]}")
    close(page)


def ribbons(page):
    return page.eval_on_selector_all(".sk-flow", "els => els.map(e => ({ value: +e.dataset.value, size: +e.dataset.size,"
                                     " cls: e.getAttribute('class'), label: e.getAttribute('aria-label') }))")


def flow_widths(browser, base):
    """Ribbons are true to value and each side adds up; keyboard reaches them."""
    page = open_tx(browser, base, SEG, query="?tab=visualize")
    page.wait_for_selector(".sk-flow", timeout=WAIT)
    t = get(base, f"/api/tx/{SEG}")
    flows = ribbons(page)
    check(len(flows) == len(t["inputs"]) + len(t["outputs"]) + 1, f"ribbons {len(flows)}")
    scale = flows[0]["size"] / flows[0]["value"]
    check(all(abs(f["size"] - f["value"] * scale) < 0.01 for f in flows), "width is not true to value")
    check(sum(f["value"] for f in flows) == 2 * t["value_in"], "sides do not add up")
    check(sum("sk-fee" in f["cls"] for f in flows) == 1, "no fee ribbon")
    rows = saved(page, "#sk-panel", "csv")
    check(len(rows) == len(flows), "flows CSV")
    page.focus(".sk-flow")
    check(page.inner_text("#sk-ro").startswith("Input 0"), page.inner_text("#sk-ro"))
    page.keyboard.press("Enter")
    page.wait_for_url(f"**/address/{t['inputs'][0]['address']}", timeout=WAIT)
    check(not page.errors, f"flow: {page.errors[:3]}")
    close(page)


def many_inputs(t, count):
    big = copy.deepcopy(t)
    big["inputs"] = [{**t["inputs"][0], "vout": n, "value": 1000 + n} for n in range(count)]
    big["value_in"] = sum(i["value"] for i in big["inputs"])
    big["fee"] = big["value_in"] - big["value_out"]
    return big


def bundled(browser, base):
    t = get(base, f"/api/tx/{SEG}")
    big = many_inputs(t, 130)
    big["value_out"], big["fee"] = 50_000, big["value_in"] - 50_000
    big["outputs"] = [{**t["outputs"][0], "value": 50_000}]
    page = open_tx(browser, base, SEG, query="?tab=visualize",
                   routes=[(f"**/api/tx/{SEG}", lambda r: r.fulfill(json=big))])
    page.wait_for_selector(".sk-bundle", timeout=WAIT)
    ins = [f for f in ribbons(page) if f["label"].startswith("Input") or "smaller inputs" in f["label"]]
    rest = [f for f in ins if "sk-bundle" in f["cls"]][0]
    check(len(ins) == 40 and rest["label"].startswith("91 smaller inputs"), f"{len(ins)} {rest['label']}")
    check(rest["value"] == sum(1000 + n for n in range(91)), "bundle sum")
    page.click("#tab-overview")
    check(page.locator("#ins li.io").count() == 101, "long list is not cut at 100")
    page.click("[data-more=ins]")
    check(page.locator("#ins li.io").count() == 130, "show all")
    close(page)


def confirms_live(browser, base):
    """An unconfirmed transaction shows its place in the queue and turns confirmed in place."""
    txid = get(base, "/api/mempool/recent?limit=1")[0]["txid"]
    t = get(base, f"/api/tx/{txid}")
    mined = {**t, "status": {"confirmed": True, "height": get(base, "/api/tip")["height"],
                             "block_hash": "0" * 64, "block_time": t["status"]["first_seen"] + 60}}
    state = {"mined": False}
    handler = lambda r: r.fulfill(json=mined if state["mined"] else t)  # noqa: E731
    page = open_tx(browser, base, txid, routes=[(f"**/api/tx/{txid}", handler)])
    page.wait_for_selector("#t-position", timeout=WAIT)
    blocks = get(base, "/api/mempool")["projected_blocks"]
    want = next((i + 1 for i, b in enumerate(blocks) if t["fee_rate"] >= b["fee_range"][0]), "")
    check(page.get_attribute("#t-position", "data-block") == str(want), "projected block")
    check(page.inner_text("#t-conf") == "Unconfirmed", "status")
    page.evaluate("window.__same = true")
    state["mined"] = True
    page.evaluate(NEW_BLOCK)
    page.wait_for_function("document.querySelector('#t-conf').textContent.includes('confirmation')", timeout=WAIT)
    check(page.inner_text("#t-pending").startswith("Confirmed in block"), "pending line after confirming")
    check(page.evaluate("window.__same") is True, "the page was reloaded")
    close(page)


def proof_and_hex(browser, base):
    page = open_tx(browser, base, SEG, query="?tab=data")
    page.wait_for_selector("#t-proof [data-verified]", timeout=WAIT)
    check(page.get_attribute("#t-proof [data-verified]", "data-verified") == "true", "proof does not verify")
    page.click("#t-hex-btn")
    page.wait_for_selector("#t-hex .hex", timeout=WAIT)
    with page.expect_download() as info:
        page.click("#t-hex-dl")
    check(Path(info.value.path()).read_text() == page.inner_text("#t-hex .hex"), "hex download differs")
    check(not page.errors, f"data: {page.errors[:3]}")
    close(page)
    proof = get(base, f"/api/tx/{SEG}/proof")
    proof["merkle"][0] = "11" * 32
    page = open_tx(browser, base, SEG, query="?tab=data", routes=[("**/proof", lambda r: r.fulfill(json=proof))])
    page.wait_for_selector("#t-proof [data-verified=false]", timeout=WAIT)
    close(page)
    page = open_tx(browser, base, SEG, query="?tab=data",
                   routes=[("**/proof", lambda r: r.fulfill(status=404, body="{}"))])
    page.wait_for_function("document.querySelector('#t-proof').textContent.includes('Not available')", timeout=WAIT)
    close(page)


def coinbase_and_errors(browser, base):
    page = open_tx(browser, base, CB, query="?tab=visualize")
    page.wait_for_selector(".sk-coinbase", timeout=WAIT)
    check(page.inner_text("#k-fee") == "–", "coinbase fee")
    close(page)
    page = browser.new_page()
    page.route(f"**/api/tx/{SEG}", lambda r: r.fulfill(status=404, body='{"error":{"code":"not_found","message":"no"}}'))
    page.goto(f"{base}/tx/{SEG}")
    page.wait_for_selector(".panel.err", timeout=WAIT)
    check("Not found" in page.inner_text(".panel.err"), "404")
    close(page)


def no_markup(browser, base):
    def labels(route):
        asked = json.loads(route.request.post_data)["addresses"]
        route.fulfill(json={a: [{"name": EVIL, "category": "sanctioned", "source": EVIL}] for a in asked})

    page = open_tx(browser, base, SEG, routes=[("**/api/labels/lookup", labels)])
    page.wait_for_selector("#label-banner", timeout=WAIT)
    check(page.evaluate("window.pwned") is None, "label parsed as HTML")
    check(EVIL in page.inner_text("#outs"), "label not shown as text")
    close(page)


def layout(browser, base):
    for size in (DESK, PHONE):
        for query, ready in (("", "#t-analysis .kind-badge"), ("?tab=visualize", ".sk-flow"), ("?tab=data", "#t-proof [data-verified]")):
            page = browser.new_page(viewport={"width": size[0], "height": size[1]})
            page.add_init_script(CLS_SCRIPT)
            page.goto(f"{base}/tx/{SEG}{query}")
            page.wait_for_selector(ready, timeout=WAIT)
            page.wait_for_timeout(1500)
            cls = page.evaluate("window.__cls")
            check(cls < CLS_MAX, f"tx{query} @{size[0]}: CLS {cls:.4f}")
            over = page.evaluate("document.documentElement.scrollWidth - innerWidth")
            check(over <= 0, f"tx{query} @{size[0]}: overflow {over}px")
            close(page)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            for step in (figures, flow_widths, bundled, confirms_live, proof_and_hex, coinbase_and_errors, no_markup, layout):
                before = len(failures)
                step(browser, base)
                print(f"{step.__name__}: {failures[before:] or 'ok'}", flush=True)
        finally:
            browser.close()
    for m in failures[:15]:
        print("FAIL:", m)
    print("tx_page OK" if not failures else "tx_page FAILED")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
