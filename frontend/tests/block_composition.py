#!/usr/bin/env python3
"""The Composition tab of the block page: figures, script types, coin ages, largest transfers and
their exports, a block the server still has to read, and the printed report.

  python3 frontend/tests/block_composition.py --base http://127.0.0.1:8787
"""
import json

from marketkit import DESK, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

FAKE_PRINT = "window.print = () => { dispatchEvent(new Event('beforeprint')); window.__printed = true; };"


def known_height(base):
    return fetch(base, "/api/tip")["height"] - 5


def opened(browser, base, height, size=DESK, **kw):
    page = open_page(browser, base, f"/block/{height}?tab=composition", size=size, **kw)
    page.wait_for_selector("#b-large-table table", timeout=WAIT_MS)
    return page


def figures_and_tables(browser, base):
    height = known_height(base)
    p = fetch(base, f"/api/block/{height}/profile")
    page = opened(browser, base, height)
    tiles = page.inner_text("#b-comp-kpi")
    plain = p["tx_count"] - 1
    for text in (f"{round(p['coin_days_destroyed']):,}", f"{p['segwit_txs'] / plain * 100:.1f}",
                 f"{p['rbf_txs'] / plain * 100:.1f}", f"{p['op_return_bytes']:,}"):
        check(text in tiles, f"tiles lack {text}: {tiles}")
    types = {r["script_type"] for r in p["outputs"] + p["inputs"]}
    check(page.locator("#b-type-table tbody tr").count() == len(types), "one row per script type")
    check(page.locator("#b-age-table tbody tr").count() == 8, "eight age bands")
    check(page.locator("#b-age-chart .cols8 span").count() == 8, "a group per band")
    check(page.locator("#b-age-chart .cols8 i").count() == 16, "value and coins side by side")
    check("include the coinbase" in page.inner_text("#b-stacks"), "outputs say they include the coinbase")
    visible = "[...document.querySelectorAll('#b-large-table tbody tr')].filter(r => r.offsetParent).length"
    check(page.evaluate(visible) == min(10, len(p["largest"])), "ten transfers at first")
    page.click("#b-more")
    check(page.evaluate(visible) == len(p["largest"]), "all after asking")
    page.click("#b-more")
    check(page.evaluate(visible) == min(10, len(p["largest"])), "ten again")
    check("under 1 day" in page.inner_text("#b-age-table"), "bands are named in words")
    top = p["largest"][0]
    first = page.inner_text("#b-large-table tbody tr:first-child")
    check(f"{top['value_out'] - top['to_self']:,}" in first, f"largest first: {first}")
    check(page.get_attribute("#b-large-table tbody tr:first-child a", "href") == f"/tx/{top['txid']}", "link")
    stack = page.get_attribute(".stk >> nth=0", "aria-label")
    check("by count" in stack, f"stack label: {stack}")
    page.focus("#b-measure button[data-v=value]")
    page.keyboard.press("Enter")
    check("by value" in page.get_attribute(".stk >> nth=0", "aria-label"), "the switch changes the bars")
    check("share" in page.inner_text("#b-type-table thead").lower(), "the table keeps its shares")
    finish(page, "figures")


def exports(browser, base):
    height = known_height(base)
    p = fetch(base, f"/api/block/{height}/profile")
    page = opened(browser, base, height)
    for box, rows in (("b-types", len(p["outputs"]) + len(p["inputs"])), ("b-ages", 8), ("b-largest", len(p["largest"]))):
        text = saved(page, f"#{box} [data-export=csv]")
        check(len(text.strip().split("\n")) == rows + 1, f"{box} csv rows: {text[:200]}")
        doc = json.loads(saved(page, f"#{box} [data-export=json]"))
        check(doc["height"] == height, f"{box} json: {str(doc)[:100]}")
    finish(page, "exports")


def new_script_type(browser, base):
    """p2a and a type this page has never heard of are listed under their names, in every part."""
    height = known_height(base)
    p = fetch(base, f"/api/block/{height}/profile")
    p["outputs"] += [{"script_type": "p2new", "count": 7, "value": 1000}]
    page = opened(browser, base, height, routes=[("**/profile", answer(body=json.dumps(p), content_type="application/json"))])
    for name in ("p2a", "p2new"):
        for part in ("#b-type-table", "#b-stacks .band-legend"):
            check(name in page.inner_text(part), f"{name} missing in {part}")
        check(name in page.get_attribute(".stk >> nth=0", "aria-label"), f"{name} missing in the bar")
        check(name in saved(page, "#b-types [data-export=csv]"), f"{name} missing in the CSV")
    colours = page.eval_on_selector_all("#b-type-table tbody td:first-child i", "els => els.map(e => getComputedStyle(e).backgroundColor)")
    check(len(set(colours)) == len(colours) and "rgba(0, 0, 0, 0)" not in colours, f"one colour each: {colours}")
    finish(page, "new type")


def pending_then_ready(browser, base):
    """A block the server has not read answers 202 first; the tab waits and then fills."""
    height = fetch(base, "/api/tip")["height"] - 2500
    page = opened(browser, base, height, size=PHONE)
    check(page.locator("#b-age-table tbody tr").count() == 8, "filled after the wait")
    finish(page, "pending")


def unsupported(browser, base):
    body = json.dumps({"error": {"code": "not_found", "message": "no such endpoint"}})
    page = open_page(browser, base, f"/block/{known_height(base)}?tab=composition",
                     routes=[("**/profile", answer(status=404, body=body, content_type="application/json"))])
    page.wait_for_selector("#b-comp .state", timeout=WAIT_MS)
    check("does not serve block profiles" in page.inner_text("#b-comp"), "says why")
    finish(page, "unsupported", allowed=("404",))


def printed(browser, base):
    """The report has the composition although another tab is open."""
    page = open_page(browser, base, f"/block/{known_height(base)}", init=FAKE_PRINT)
    page.wait_for_selector("#b-sum", timeout=WAIT_MS)
    page.locator("[data-print]").locator("xpath=ancestor::details/summary").click()
    page.click("[data-print]")
    page.wait_for_function("window.__printed", timeout=WAIT_MS)
    page.emulate_media(media="print")
    check(page.is_visible("#b-age-table"), "composition is printed")
    check(page.is_visible("#b-large-table tbody tr:last-child"), "the report has every transfer")
    finish(page, "printed")


if __name__ == "__main__":
    raise SystemExit(main("block_composition", plain=[figures_and_tables, exports, new_script_type, pending_then_ready, unsupported, printed]))
