#!/usr/bin/env python3
"""/search and /labels: direct hits, grouped names, near misses, keyboard, exports, phone.

  python3 frontend/tests/market_search.py --base http://127.0.0.1:8787
"""
import csv
import io
import json
import sys
from pathlib import Path
from urllib.parse import quote

from marketkit import PHONE, WAIT_MS, check, fetch, finish, main, open_page, saved

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402

GOOD = fx.make_address("search-me")
TXID = fx.txid_of(*fx.SPECIAL["segwit"])
OPEN_MS = 4000
TYPO = GOOD[:-1] + ("q" if GOOD[-1] != "q" else "p")
NEAR = [(TYPO, "checksum"), ("tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx", "testnet"), ("bc1qabc", "Too short"),
        ("a" * 63, "this has 63"), ("99999999", "does not exist yet"), ("lnbc1qqqqqqqq", "Lightning")]


def near_misses(browser, base):
    for text, reason in NEAR:
        page = open_page(browser, base, f"/search?q={quote(text)}")
        page.wait_for_selector("#s-why", timeout=WAIT_MS)
        shown = page.inner_text("#s-why")
        check(reason in shown, f"{text}: {shown}")
        finish(page, f"search {reason}")


def header(browser, base):
    page = open_page(browser, base, "/")
    page.wait_for_selector("#sf input", timeout=WAIT_MS)
    page.fill("#q", TYPO)
    page.press("#q", "Enter")
    page.wait_for_selector("#s-why", timeout=WAIT_MS)
    check("checksum" in page.inner_text("#s-why"), "typo in the header not explained")
    page.fill("#q", GOOD)
    page.press("#q", "Enter")
    page.wait_for_url(f"**/address/{GOOD}", timeout=WAIT_MS)
    finish(page, "header search")


def names(browser, base):
    page = open_page(browser, base, "/search?q=pool")
    page.wait_for_selector("#s-pools a[data-result]", timeout=WAIT_MS)
    page.wait_for_selector("#s-labels a[data-result]", timeout=WAIT_MS)
    heads = page.eval_on_selector_all("#s-out h2", "hs => hs.map(h => h.innerText)")
    check(heads == ["Mining pools", "Labelled addresses"], f"groups: {heads}")
    first = page.evaluate("document.activeElement.getAttribute('href')")
    page.keyboard.press("ArrowDown")
    second = page.evaluate("document.activeElement.getAttribute('href')")
    check(first and second and first != second, f"arrows do not move: {first} {second}")
    page.keyboard.press("Enter")
    page.wait_for_url(f"**{second}", timeout=WAIT_MS)
    finish(page, "search names")


def direct_hit_does_not_wait(browser, base):
    """A hit opens as soon as /api/search answers, however slow the names are."""
    held = []
    hold = lambda route: held.append(route)
    routes = [("**/api/pools**", hold), ("**/api/labels**", hold)]
    page = open_page(browser, base, f"/search?q={TXID}", routes=routes)
    page.wait_for_url(f"**/tx/{TXID}", timeout=OPEN_MS)
    check(not held, f"names asked for on a direct hit: {[r.request.url for r in held]}")
    page.close()


def groups_arrive_on_their_own(browser, base):
    held = []
    page = open_page(browser, base, "/search?q=pool", routes=[("**/api/pools**", lambda route: held.append(route))])
    page.wait_for_selector("#s-labels a[data-result]", timeout=WAIT_MS)
    check(page.locator("#s-pools a").count() == 0, "pools shown before they arrived")
    held[0].continue_()
    page.wait_for_selector("#s-pools a[data-result]", timeout=WAIT_MS)
    finish(page, "search groups")


def late_names_leave_typing_alone(browser, base):
    held = []
    hold = lambda route: held.append(route)
    routes = [("**/api/pools**", hold), ("**/api/labels**", hold)]
    page = open_page(browser, base, "/search?q=pool", routes=routes)
    page.wait_for_selector("#s-names", timeout=WAIT_MS)
    page.focus("header input")
    for route in held:
        route.continue_()
    page.wait_for_selector("#s-pools a[data-result]", timeout=WAIT_MS)
    page.wait_for_selector("#s-labels a[data-result]", timeout=WAIT_MS)
    check(page.evaluate("document.activeElement.tagName") == "INPUT", "late names took the focus")
    finish(page, "search focus")


def labels(browser, base):
    found = fetch(base, "/api/labels?per_page=50")
    page = open_page(browser, base, "/labels")
    page.wait_for_selector("#l-results tbody tr", timeout=WAIT_MS)
    check("claim" in page.inner_text("main"), "no word on what labels are")
    rows = list(csv.DictReader(io.StringIO(saved(page, "#l-box [data-export=csv]"))))
    check(list(dict.fromkeys(r["address"] for r in rows)) == [i["address"] for i in found["items"]], "CSV is not the page")
    page.click("#l-cats [data-cat=scam]")
    page.wait_for_function("document.getElementById('l-total').textContent.startsWith('1 ')", timeout=WAIT_MS)
    data = json.loads(saved(page, "#l-box [data-export=json]"))
    check([r["category"] for r in data] == ["scam"], f"export after a filter: {data}")
    sources = fetch(base, "/api/labels/sources")
    check(page.locator("#l-sources .l-source").count() == len(sources), "sources")
    finish(page, "labels")


def narrow(browser, base):
    for path, ready in (("/labels", "#l-results tbody tr"), ("/search?q=pool", "#s-out a[data-result]")):
        page = open_page(browser, base, path, PHONE)
        page.wait_for_selector(ready, timeout=WAIT_MS)
        finish(page, f"{path} phone")


if __name__ == "__main__":
    sys.exit(main("search and labels", plain=[near_misses, header, direct_hit_does_not_wait, groups_arrive_on_their_own, late_names_leave_typing_alone,
                                      names, labels, narrow], flag="--base"))
