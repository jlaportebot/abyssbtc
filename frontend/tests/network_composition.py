#!/usr/bin/env python3
"""The network page's charts over blocks: script types, coin ages, coin days destroyed and
OP_RETURN data, with unread blocks drawn as holes and never as zero.

  python3 frontend/tests/network_composition.py --base http://127.0.0.1:8787
"""
import json

from marketkit import PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

CHARTS = ("np-types", "np-ages", "np-cdd", "np-opr")
DRAWN = "ids => ids.every(id => document.getElementById(id)?.dataset.series)"


def opened(browser, base, **kw):
    page = open_page(browser, base, "/network", **kw)
    page.wait_for_function(DRAWN, arg=list(CHARTS), timeout=WAIT_MS)
    return page


def charts_and_holes(browser, base):
    page = opened(browser, base)
    caption = page.inner_text("#np-cap")
    check("of 1,008 blocks read so far" in caption, f"partial read is said: {caption}")
    check("mean per block over 7 blocks" in caption, f"the span of a point is said: {caption}")
    for chart in CHARTS:
        holes = page.get_attribute(f"#{chart}", "data-holes")
        check(int(holes or 0) >= 1, f"{chart}: the unread blocks are a hole, got {holes}")
    finish(page, "network")


def readout_at_the_hole(browser, base):
    """Walking over the hole, the readout says so instead of a zero."""
    page = opened(browser, base)
    page.focus("#np-types")
    seen = []
    page.keyboard.press("Home")
    for _ in range(144):
        page.keyboard.press("ArrowRight")
        page.wait_for_function("!!document.querySelector('#np-types').dataset.hover")
        seen.append(page.evaluate("new Promise(r => requestAnimationFrame(() => r(document.querySelector('#np-types + .readout').textContent)))"))
    check(any("not read yet" in text for text in seen), "no readout names the hole")
    check(not any("total 0" in text for text in seen), "a hole reads as zero")
    finish(page, "readout")


def window_and_exports(browser, base):
    page = opened(browser, base)
    page.click("#nb-win button[data-v='4032']")
    page.wait_for_function("document.querySelector('#np-cap').textContent.includes('4,032 blocks read')", timeout=WAIT_MS)
    check("over 28 blocks" in page.inner_text("#np-cap"), "four weeks span 28 blocks a point")
    known = fetch(base, "/api/stats")["block_profiles"]["known"]
    for chart in CHARTS:
        lines = saved(page, f"#{chart}-box [data-export=csv]").strip().splitlines()
        check(lines[0].startswith("height_from,height_to,blocks_read,"), f"{chart} csv head: {lines[0]}")
        read = sum(int(line.split(",")[2]) for line in lines[1:])
        check(abs(read - known) <= 30, f"{chart} csv holds {read} blocks, the server {known}")
    finish(page, "window")


def every_script_type(browser, base):
    """All ten types of the server and one this page does not know: legend, chart and CSV."""
    types = ["p2pk", "p2pkh", "p2sh", "p2wpkh", "p2wsh", "p2tr", "p2a", "op_return", "multisig", "unknown", "p2new"]
    d = fetch(base, "/api/blocks/profile")
    rows = len(d["height"])
    for key in ("outputs_count", "outputs_value", "inputs_count", "inputs_value"):
        d[key] = [[k + 1] * rows for k in range(len(types))]
    d["script_types"] = types[::-1]
    route = ("**/api/blocks/profile?*", answer(body=json.dumps(d), content_type="application/json"))
    page = opened(browser, base, routes=[route])
    page.wait_for_function("document.querySelectorAll('#np-types-key span').length === 11", timeout=WAIT_MS)
    check(page.inner_text("#np-types-key").split() == types, f"legend: {page.inner_text('#np-types-key')}")
    drawn = [s["label"] for s in json.loads(page.get_attribute("#np-types", "data-series"))]
    check(drawn == types, f"layers: {drawn}")
    head = saved(page, "#np-types-box [data-export=csv]").splitlines()[0]
    check(all(f"outputs_share_pct_{t}" in head for t in types), f"csv head: {head}")
    finish(page, "types")


def older_server(browser, base):
    body = json.dumps({"error": {"code": "not_found", "message": "no such endpoint"}})
    page = open_page(browser, base, "/network", size=PHONE,
                     routes=[("**/api/blocks/profile?*", answer(status=404, body=body, content_type="application/json"))])
    page.wait_for_function("document.querySelector('#np-cap')?.textContent.includes('does not serve')", timeout=WAIT_MS)
    finish(page, "older server", allowed=("404",))


if __name__ == "__main__":
    raise SystemExit(main("network_composition", plain=[charts_and_holes, readout_at_the_hole, window_and_exports, every_script_type, older_server]))
