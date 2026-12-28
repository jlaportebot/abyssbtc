#!/usr/bin/env python3
"""The mempool position of an unconfirmed transaction, its versions, the page of a replaced one,
the live switch on `tx_replaced`, and the replacements on /mempool.

  python3 frontend/tests/tx_replacements.py --base http://127.0.0.1:8787
"""
import json
import sys
import time
from collections import Counter
from pathlib import Path

from marketkit import DESK, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "mock"))
import rbf  # noqa: E402

# Every source of events is kept: the transaction page opens its own, filtered one.
ALL_EVENTS = """window.__sources = [];
window.EventSource = class {
  constructor(url) { this.url = url; this.handlers = {}; this.closed = false; window.__sources.push(this); }
  addEventListener(type, fn) { this.handlers[type] = fn; }
  close() { this.closed = true; }
};
window.__watching = () => window.__sources.filter((s) => s.url.includes('watch_tx=') && !s.closed);"""
NOT_FOUND = ("Failed to load resource",)


def opened(browser, base, path, selector, **kw):
    page = open_page(browser, base, path, **kw)
    page.wait_for_selector(selector, timeout=WAIT_MS)
    return page


def package_is_explained(browser, base):
    child = rbf.PACKAGE["child"]
    t = fetch(base, f"/api/tx/{child}")
    m = t["mempool"]
    page = opened(browser, base, f"/tx/{child}", "#t-position")
    text = page.inner_text("#t-position-panel")
    for part in ("Own fee rate", "Effective fee rate", "Picked before it", "in the next block", "sat/vB", "vB", "not a time"):
        check(part in text, f"panel lacks {part!r}")
    check("pays for" in text, "says why the rates differ")
    check("minutes" not in text, "promises no time")
    check(page.locator(".pkg-table tbody tr").count() == len(m["package"]), "one row per package member")
    check(page.locator(".pkg-node").count() == len(m["package"]) + 1, "a box each and one for itself")
    order = page.eval_on_selector_all(".pkg-col h3", "els => els.map(e => e.textContent)")
    check(order == ["Ancestors", "This one", "Descendants"], f"drawing order: {order}")
    page.click(".pkg-table tbody a")
    page.wait_for_url(f"**/tx/{m['package'][0]['txid']}", timeout=WAIT_MS)
    finish(page, "package")
    parent = opened(browser, base, f"/tx/{rbf.PACKAGE['parent']}", "#t-position", size=PHONE)
    check("a child pays for it" in parent.inner_text("#t-position"), "the parent is paid for by its child")
    finish(parent, "parent")


def beyond_and_without(browser, base):
    child = rbf.PACKAGE["child"]
    t = fetch(base, f"/api/tx/{child}")
    far = {**t, "mempool": {k: v for k, v in t["mempool"].items() if k not in ("block", "vsize_ahead")}}
    page = opened(browser, base, f"/tx/{child}", "#t-position", routes=[(f"**/api/tx/{child}", answer(body=json.dumps(far), content_type="application/json"))])
    text = page.inner_text("#t-position")
    check("beyond the projected blocks" in text, "no projected block")
    check(page.inner_text(".pos-fact:nth-child(4) .v").strip() == "–", "unknown is a dash")
    finish(page, "beyond")
    older = {k: v for k, v in t.items() if k != "mempool"}
    page = opened(browser, base, f"/tx/{child}", "#t-position", routes=[(f"**/api/tx/{child}", answer(body=json.dumps(older), content_type="application/json"))])
    check(page.locator("#t-position-panel .panel").count() == 0, "a server without the field has the line only")
    finish(page, "older server")


def spent_in_the_pool(browser, base):
    for name in ("child", "parent"):
        txid = rbf.PACKAGE[name]
        spends = fetch(base, f"/api/tx/{txid}/outspends")
        check([s["spent"] for s in spends] == [o["spent"] == "spent" for o in fetch(base, f"/api/tx/{txid}")["outputs"]], f"{name}: outspends")
        t = fetch(base, f"/api/tx/{txid}")
        types = fetch(base, f"/api/tx/{txid}/analysis")["input_types"]
        counted = {c["type"]: c["count"] for c in types}
        check(counted == Counter(i["script_type"] for i in t["inputs"]), f"{name}: analysis says {types}")
        spent = [o for o in t["outputs"] if o["spent"] == "spent"]
        page = opened(browser, base, f"/tx/{txid}", "#outs .sp.spent")
        check(page.locator("#outs .sp.spent").count() == len(spent) > 0, f"{name}: spent outputs")
        sub = page.inner_text(".cell:has(#k-outs) .sub")
        check(sub == f"{2 - len(spent)} unspent", f"{name}: card says {sub}")
        finish(page, f"spent {name}")


def versions_of_a_replacement(browser, base):
    cur = rbf.RBF[2]
    r = fetch(base, f"/api/tx/{cur}/replacements")
    page = opened(browser, base, f"/tx/{cur}", "#t-versions-panel")
    check(page.locator(".versions li").count() == len(r["versions"]), "one entry per version")
    check(page.locator(".versions li[aria-current]").count() == 1, "marks the open one")
    first, last = page.inner_text(".versions li:first-child"), page.inner_text(".versions li:last-child")
    check("fee +" in first and "rate +" in first and "sat/vB" in first, f"says what changed: {first}")
    check("first version seen" in last, "the first has nothing to compare")
    finish(page, "versions")
    alone = fetch(base, "/api/mempool/recent?limit=1")[0]["txid"]
    page = opened(browser, base, f"/tx/{alone}", "#t-position")
    page.wait_for_load_state("load")
    page.wait_for_timeout(800)
    check(page.locator("#t-versions-panel").count() == 0, "no panel for a single version")
    finish(page, "no versions")


def replaced_opened_later(browser, base):
    old = rbf.RBF[0]
    r = fetch(base, f"/api/tx/{old}/replacements")
    page = opened(browser, base, f"/tx/{old}", "#t-replaced")
    check(r["replaced_by"] in page.inner_text("#t-replaced"), "names the replacement")
    check(page.locator(".versions li").count() == len(r["versions"]), "with the versions")
    check(page.inner_text(".chips").strip() == "replaced", "chip")
    page.click("#t-replaced a")
    page.wait_for_url(f"**/tx/{r['replaced_by']}", timeout=WAIT_MS)
    finish(page, "replaced later", allowed=NOT_FOUND)
    page = opened(browser, base, f"/tx/{rbf.EVICTED}", "#t-replaced")
    check("dropped together with its parent" in page.inner_text("#t-replaced"), "evicted with its parent")
    finish(page, "evicted", allowed=NOT_FOUND)
    # The mock makes up a transaction for any txid, so the answer "not found" is given here.
    unknown = "ab" * 32
    body = json.dumps({"error": {"code": "not_found", "message": "no such transaction"}})
    gone = answer(status=404, body=body, content_type="application/json")
    page = opened(browser, base, f"/tx/{unknown}", "#app .panel.err", routes=[(f"**/api/tx/{unknown}", gone)])
    page.wait_for_timeout(800)
    check(page.locator("#t-replaced").count() == 0, "an unknown txid stays not found")
    finish(page, "unknown", allowed=NOT_FOUND)


def replaced_while_open(browser, base):
    old = rbf.RBF[0]
    pooled = fetch(base, f"/api/tx/{rbf.RBF[2]}")
    then = {**pooled, "txid": old}
    gone = {"on": False}
    held = []  # answers that are still on their way when it is replaced
    hold = lambda route: held.append(route)
    answer_now = fetch(base, f"/api/tx/{old}/replacements")

    def versions(route):
        body = answer_now if gone["on"] else {"current": old, "versions": []}
        route.fulfill(body=json.dumps(body), content_type="application/json")

    routes = [(f"**/api/tx/{old}", answer(body=json.dumps(then), content_type="application/json")),
              (f"**/api/tx/{old}/replacements", versions),
              (f"**/api/tx/{old}/analysis", hold), ("**/api/labels/lookup", hold)]
    page = opened(browser, base, f"/tx/{old}", "#t-position", init=ALL_EVENTS, routes=routes)
    page.wait_for_function("__watching().length === 1", timeout=WAIT_MS)
    page.evaluate("window.__same = true")
    gone["on"] = True
    page.evaluate("t => __watching()[0].handlers.tx_replaced({ data: JSON.stringify({ txid: t, by: 'x' }) })", old)
    page.wait_for_selector("#t-replaced", timeout=WAIT_MS)
    check(page.evaluate("window.__same") is True, "no reload")
    check(page.evaluate("__watching().length") == 0, "the filtered stream is closed")
    check(len(held) == 2, f"held answers: {len(held)}")
    for route in held:
        route.continue_()
    page.wait_for_timeout(800)
    finish(page, "replaced live")


def stream_closes_on_leaving(browser, base):
    page = opened(browser, base, f"/tx/{rbf.RBF[2]}", "#t-position", init=ALL_EVENTS)
    page.wait_for_function("__watching().length === 1", timeout=WAIT_MS)
    page.click("header nav a[href='/mempool']")
    page.wait_for_selector("#mr-table tbody tr", timeout=WAIT_MS)
    check(page.evaluate("__watching().length") == 0, "leaving closes the stream")
    finish(page, "leaving")


def newest_on_mempool(browser, base):
    rows = fetch(base, "/api/mempool/replacements?limit=25")["replacements"]
    page = opened(browser, base, "/mempool", "#mr-table tbody tr", size=DESK)
    check(page.locator("#mr-table tbody tr").count() == min(10, len(rows)), "ten rows at first")
    check(page.inner_text("#mr-more") == f"Show all {len(rows)}", "offers the rest")
    page.click("#mr-more")
    check(page.locator("#mr-table tbody tr").count() == len(rows), "all rows")
    gap = page.evaluate("""() => { const p = document.querySelector('#mr-panel'); const above = p.previousElementSibling.getBoundingClientRect().bottom;
        return p.getBoundingClientRect().top - above; }""")
    check(gap >= 8, f"gap to the panels above: {gap}")
    head = page.inner_text("#mr-table thead")
    check("Old rate (sat/vB)" in head and "New rate (sat/vB)" in head, head)
    lines = saved(page, "#mr-panel [data-kind=csv]").splitlines()
    check(len(lines) > 1 and "fee_rate" in lines[0], f"csv: {lines[:1]}")
    check(page.inner_text("#mr-since") == "kept for 7 days", "a full record")
    finish(page, "mempool table")
    recent = int(time.time()) - 60
    young = json.dumps({"replacements": [], "since": recent})
    page = opened(browser, base, "/mempool", "#mr-table .state", routes=[("**/api/mempool/replacements*", answer(body=young, content_type="application/json"))])
    stamp = time.gmtime(recent)
    form = "%H:%M" if stamp.tm_yday == time.gmtime().tm_yday else "%Y-%m-%d %H:%M"
    since = f"since {time.strftime(form, stamp)} UTC"
    check(page.inner_text("#mr-since") == f"recorded {since}", page.inner_text("#mr-since"))
    check(f"No replacement seen {since}." in page.inner_text("#mr-table"), "the empty state says the same")
    finish(page, "mempool young record")
    empty = json.dumps({"replacements": [], "since": 1})
    page = opened(browser, base, "/mempool", "#mr-table .state", routes=[("**/api/mempool/replacements*", answer(body=empty, content_type="application/json"))])
    check("No replacement seen" in page.inner_text("#mr-table"), "empty state")
    finish(page, "mempool empty")
    older_row = {
        **rows[0],
        "at": recent - 3600,
        "old": {**rows[0]["old"], "signalled": False, "fee_rate": 2.5},
        "new": {**rows[0]["new"], "state": "mined", "fee_rate": 1.2},
    }
    persisted = json.dumps({"replacements": [older_row], "since": recent})
    page = opened(browser, base, "/mempool", "#mr-table tbody tr", routes=[("**/api/mempool/replacements*", answer(body=persisted, content_type="application/json"))])
    check(page.inner_text("#mr-since") == f"complete {since} (earlier kept across restart)", page.inner_text("#mr-since"))
    row_text = page.inner_text("#mr-table tbody tr:first-child")
    check("mined conflict" in row_text and "non-RBF" in row_text, f"missing badges: {row_text!r}")
    finish(page, "mempool persisted and badges")


if __name__ == "__main__":
    raise SystemExit(main("tx_replacements", plain=[package_is_explained, beyond_and_without, spent_in_the_pool, versions_of_a_replacement,
                                                    replaced_opened_later, replaced_while_open, stream_closes_on_leaving, newest_on_mempool]))
