#!/usr/bin/env python3
"""Playwright verification of the labels UI (chips, sanctions banner, /labels page)."""
import argparse
import json
import re
import sys
import urllib.request
from urllib.parse import urlparse, parse_qs, unquote
from pathlib import Path

from playwright.sync_api import sync_playwright  # noqa: E402
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader",
        "--ignore-gpu-blocklist"]
CB, OP, SEG = (fx.txid_of(*fx.SPECIAL[k]) for k in ("coinbase", "opreturn", "segwit"))
BUSY, PARTIAL = fx.BUSY, fx.PARTIAL
_h, _i = fx.SPECIAL["segwit"]
_s = fx.shape(_h, _i)
_vout = fx.rng("val", _h, _i, SEG).randint(5_000, 900_000_000)
_fee = int(_s["rate"] * _s["vsize"])
SEG_INS = [x["address"] for x in fx._inputs(_h, _i, _s, _vout + _fee, SEG)]
SEG_OUTS = [x["address"] for x in fx._outputs(_h, _i, _s, _vout + _fee, SEG)]
SEG_ADDRESSES = SEG_INS + SEG_OUTS


def check(cond, msg, failures):
    if not cond:
        failures.append(msg)


def digits(s):
    return re.sub(r"\D", "", s or "")


def call(path, base, data=None):
    if data is None:
        with urllib.request.urlopen(base + path, timeout=20) as r:
            return json.loads(r.read())
    req = urllib.request.Request(base + path, data=json.dumps(data).encode(),
                                 headers={"content-type": "application/json"})
    with urllib.request.urlopen(req, timeout=20) as r:
        return json.loads(r.read())


def add_recorders(page):
    page.posts, page.errors = [], []
    page.on("request", lambda r: page.posts.append(r) if r.method == "POST" else None)
    page.on("console", lambda m: m.type == "error" and page.errors.append(m.text))
    page.on("pageerror", lambda e: page.errors.append(str(e)))


def flow_boxes(page):
    """(top, height) of every tx row: a banner or chip must move neither."""
    return page.evaluate("() => [...document.querySelectorAll('.flow li.io')]"
                         ".map((r) => { const b = r.getBoundingClientRect(); return [b.top, b.height]; })")


def check_address_chips(page, base, addr, sanctioned_name, failures):
    page.goto(base + f"/address/{addr}")
    chips = page.locator("#a-labels .lchip")
    if sanctioned_name:
        page.wait_for_selector("#a-labels .lchip", timeout=15000)
        check(chips.count() == 1, f"address chips count: {chips.count()}", failures)
        check(sanctioned_name in chips.first.text_content(), f"address chip: {chips.first.text_content()!r}", failures)
        banner = page.locator("#label-banner")
        check(banner.count() == 1, f"address banner count: {banner.count()}", failures)
        check(sanctioned_name in banner.first.text_content(), f"address banner: {banner.first.text_content()!r}", failures)
        check(not page.errors, f"console errors address: {page.errors[:4]}", failures)
    else:
        check(page.locator("#a-labels").count() == 0, "unlabelled shows #a-labels", failures)
        check(page.locator("#label-banner").count() == 0, "unlabelled shows banner", failures)


def check_lookup_post(page, addresses, failures):
    posts = [r for r in page.posts if "/api/labels/lookup" in r.url]
    check(len(posts) == 1, f"lookup POSTs: {len(posts)}", failures)
    if not posts:
        return
    body = json.loads(posts[0].post_data or "{}").get("addresses", [])
    check(len(body) == len(set(body)), "lookup not distinct", failures)
    check(set(body) <= set(addresses), "lookup not subset", failures)
    check(set(addresses) <= set(body), "lookup missing addrs", failures)


def check_input_chips(page, seg_in0, failures):
    row = page.locator(f".flow li.io a[href='/address/{seg_in0}']").locator("xpath=..")
    row_chips = row.locator(".lchip")
    check(row_chips.count() == 1, f"input0 chips: {row_chips.count()}", failures)
    if row_chips.count():
        check("\u26a0 Hydra Market" in row_chips.first.text_content(),
              f"input chip: {row_chips.first.text_content()!r}", failures)


def check_tx_banner(page, failures):
    banner = page.locator("#label-banner")
    check(banner.count() == 1, f"tx banner count: {banner.count()}", failures)
    for width in (390, 1440):
        page.set_viewport_size({"width": width, "height": 900})
        cut = banner.first.evaluate("(e) => e.scrollWidth > e.clientWidth || e.scrollHeight > e.clientHeight")
        check(banner.first.is_visible() and not cut, f"tx banner cut off at {width} px", failures)
    labelled = page.locator("#tx-labelled")
    check(labelled.count() == 1, "#tx-labelled missing", failures)
    if labelled.count():
        check(labelled.first.is_visible(), "#tx-labelled hidden", failures)
        check(labelled.first.text_content() == "Labelled addresses: 1 input, 0 outputs",
              f"tx-labelled: {labelled.first.text_content()!r}", failures)


def check_tx(page, base, SEG, SEG_ADDRESSES, failures):
    held = []
    page.route("**/api/labels/lookup", lambda route: held.append(route))
    page.goto(base + f"/tx/{SEG}")
    page.wait_for_selector(".flow .io", timeout=15000)
    page.wait_for_selector("#t-analysis .kvgrid", timeout=15000)
    page.wait_for_timeout(500)
    before = flow_boxes(page)
    check(len(held) == 1, f"held lookups: {len(held)}", failures)
    for route in held:
        route.continue_()
    page.wait_for_selector(".flow .lchip", timeout=15000)
    after = flow_boxes(page)
    check(before == after, f"tx rows moved when chips appeared: {before} -> {after}", failures)
    check_lookup_post(page, SEG_ADDRESSES, failures)
    check_input_chips(page, SEG_INS[0], failures)
    check_tx_banner(page, failures)
    check(not page.errors, f"console errors tx: {page.errors[:4]}", failures)


def check_failed_lookup(browser, base, txid, failures):
    """A check that failed must never read like "nothing found"."""
    page = browser.new_page()
    page.route("**/api/labels/lookup", lambda route: route.fulfill(status=503, json={"error": {"code": "upstream", "message": "x"}}))
    page.goto(base + f"/tx/{txid}")
    page.wait_for_selector("#tx-labelled.bad", timeout=15000)
    check("could not be checked" in page.inner_text("#tx-labelled"), page.inner_text("#tx-labelled"), failures)
    page.close()


def check_lookup_batches(browser, base, failures):
    """A payout with more addresses than one request takes is checked in full."""
    page = browser.new_page()
    sizes = []

    def answer(route):
        addresses = json.loads(route.request.post_data)["addresses"]
        sizes.append(len(addresses))
        route.fulfill(json={addresses[-1]: []})

    page.route("**/api/labels/lookup", answer)
    page.goto(base + "/labels")
    found = page.evaluate("""async () => {
      const { checkLabels } = await import('/assets/lib/labels.js');
      return (await checkLabels(Array.from({ length: 2300 }, (_, i) => `a${i}`))).size;
    }""")
    check(sizes == [1000, 1000, 300] and found == 3, f"batches {sizes}, found {found}", failures)
    page.close()


def check_labels_paging(page, base, labels_total, failures):
    page.goto(base + "/labels")
    page.wait_for_selector("#l-results tbody tr", timeout=15000)
    check(digits(page.locator("#l-total").text_content()) == str(labels_total),
          f"#l-total: {page.locator('#l-total').text_content()!r} want {labels_total}", failures)
    check(len(page.locator("#l-results tbody tr a[href^='/address/']").all()) == 50, "page 0 rows", failures)
    page.locator("#l-next").click()
    page.wait_for_url(re.compile(r"[?&]page=1"), timeout=10000)
    page.wait_for_timeout(400)
    page1 = call("/api/labels?page=1", base)
    got = [unquote(a.get_attribute("href").split("/address/")[-1])
           for a in page.locator("#l-results tbody tr a[href^='/address/']").all()]
    check(got == [i["address"] for i in page1["items"]], "page 1 rows != API", failures)
    check(page.locator("#l-prev").is_enabled(), "#l-prev enabled", failures)
    check(page.locator("#l-next").is_disabled(), "#l-next disabled", failures)
    page.go_back()
    page.wait_for_url(re.compile(r"/labels$"), timeout=10000)
    page.wait_for_timeout(400)
    check("page=1" not in page.url, f"back not page 0: {page.url}", failures)
    got0 = [unquote(a.get_attribute("href").split("/address/")[-1])
            for a in page.locator("#l-results tbody tr a[href^='/address/']").all()]
    check(got0 == [i["address"] for i in call("/api/labels", base)["items"]], "back page 0 rows", failures)


def check_typing_keeps_focus(page, base, failures):
    page.goto(base + "/labels")
    page.wait_for_selector("#l-results tbody tr", timeout=15000)
    page.locator("#l-q").press_sequentially("exch", delay=400)
    page.wait_for_url(re.compile(r"[?&]q=exch"), timeout=10000)
    check(page.evaluate("document.activeElement.id") == "l-q", "search box lost focus", failures)
    check(page.locator("#l-q").input_value() == "exch", "typed text was lost", failures)


def check_labels_filters(page, base, exch_total, exch_search, failures):
    page.locator("#l-q").fill("exch")
    page.wait_for_url(re.compile(r"[?&]q=exch"), timeout=10000)
    check(int(digits(page.locator("#l-total").text_content())) == exch_search,
          f"search total: {page.locator('#l-total').text_content()!r} want {exch_search}", failures)
    page.locator('.seg button[data-cat="exchange"]').click()
    page.wait_for_url(re.compile(r"[?&]category=exchange"), timeout=10000)
    check(int(digits(page.locator("#l-total").text_content())) == exch_total,
          f"category total: {page.locator('#l-total').text_content()!r} want {exch_total}", failures)
    check(not page.errors, f"console errors labels: {page.errors[:4]}", failures)


def check_labels_sources(page, sources, src_names, failures):
    page.wait_for_selector("#l-sources .l-source", timeout=10000)
    src_els = page.locator("#l-sources .l-source")
    check(src_els.count() == len(sources), f"sources count: {src_els.count()} want {len(sources)}", failures)
    got_names = [el.get_attribute("data-source") for el in src_els.all()]
    check(got_names == src_names, f"sources names: {got_names} want {src_names}", failures)
    opts = [o.get_attribute("value") for o in page.locator("#l-src option").all()]
    check(set(src_names) <= set(opts), f"select options: {opts}", failures)


def check_header_search(page, base, name, item, failures):
    page.goto(base + "/")
    page.wait_for_selector("#sf input", timeout=10000)
    page.locator("#sf input").fill(name)
    page.locator("#sf input").press("Enter")
    page.wait_for_url(re.compile(r"/search\?q="), timeout=15000)
    q = parse_qs(urlparse(page.url).query).get("q", [""])[0]
    check(unquote(q) == name, f"header search q: {page.url}", failures)
    page.wait_for_selector("#s-out a[data-result]", timeout=10000)
    got = [unquote(a.get_attribute("href").split("/address/")[-1])
           for a in page.locator("#s-out a[href^='/address/']").all()]
    check(item["address"] in got, f"header search missing {item['address']}", failures)
    check(not page.errors, f"console errors header search: {page.errors[:4]}", failures)


def phase_address(page, base, failures):
    check_address_chips(page, base, BUSY, "Garantex", failures)
    check_address_chips(page, base, PARTIAL, None, failures)


def phase_tx(page, base, SEG, SEG_ADDRESSES, failures):
    check_tx(page, base, SEG, SEG_ADDRESSES, failures)


def phase_mobile(page, base, SEG, failures):
    for path, ready in ((f"/tx/{SEG}", ".flow .lchip"), ("/labels", "#l-results"), (f"/address/{BUSY}", "#a-labels")):
        page.goto(base + path)
        page.wait_for_selector(ready, timeout=15000)
        overflow = page.evaluate("document.documentElement.scrollWidth - innerWidth")
        check(overflow <= 0, f"{path}@mobile overflow {overflow}px", failures)


def phase_labels(page, base, labels_total, exch_total, exch_search, sources, src_names, failures):
    check_labels_paging(page, base, labels_total, failures)
    check_typing_keeps_focus(page, base, failures)
    check_labels_filters(page, base, exch_total, exch_search, failures)
    check_labels_sources(page, sources, src_names, failures)
    check(not page.errors, f"console errors labels page: {page.errors[:4]}", failures)


def phase_header(page, base, name, item, failures):
    check_header_search(page, base, name, item, failures)


def with_ctx(browser, base, vp, fn, failures):
    ctx = browser.new_context(viewport={"width": vp[0], "height": vp[1]}, color_scheme="dark")
    page = ctx.new_page()
    add_recorders(page)
    fn(page)
    ctx.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base.rstrip("/")
    failures = []
    expected = call("/api/labels", base)
    labels_total = expected["total"]
    exch_page = call("/api/labels?category=exchange", base)
    exch_total = exch_page["total"]
    exch_search = call("/api/labels?q=exch", base)["total"]
    sources = call("/api/labels/sources", base)
    src_names = [s["name"] for s in sources]
    item = call("/api/labels?category=exchange", base)["items"][0]
    name = item["labels"][0]["name"]
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        with_ctx(browser, base, (1280, 900), lambda pg: phase_address(pg, base, failures), failures)
        with_ctx(browser, base, (1280, 900), lambda pg: phase_tx(pg, base, SEG, SEG_ADDRESSES, failures), failures)
        with_ctx(browser, base, (390, 844), lambda pg: phase_mobile(pg, base, SEG, failures), failures)
        with_ctx(browser, base, (1280, 900),
                 lambda pg: phase_labels(pg, base, labels_total, exch_total, exch_search, sources, src_names, failures),
                 failures)
        with_ctx(browser, base, (1280, 900), lambda pg: phase_header(pg, base, name, item, failures), failures)
        check_failed_lookup(browser, base, SEG, failures)
        check_lookup_batches(browser, base, failures)
        browser.close()
    if failures:
        print("LABELS UI FAIL:")
        for m in failures:
            print("  -", m)
        return 1
    print(json.dumps({"labels_ui": "ok"}, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
