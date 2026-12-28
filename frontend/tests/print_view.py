#!/usr/bin/env python3
"""The printed report of address, transaction, block and balances pages: the menu entry, the rows as
tables with full ids, the footer, no navigation, and everything put back afterwards.

  python3 frontend/tests/print_view.py --base http://127.0.0.1:8787
"""
import re

from marketkit import WAIT_MS, check, fetch, finish, main, open_page

ADDRESS = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"
# window.print() blocks on a dialog: the events it raises are what the page sees.
FAKE_PRINT = "window.print = () => { dispatchEvent(new Event('beforeprint')); window.__printed = true; };"
ROWS = "els => els.map(t => [t.tHead.rows.length, t.tBodies[0].rows.length])"


def printed(browser, base, path, ready, size=(1440, 900)):
    """The page after its menu's print entry, with print styles applied."""
    page = open_page(browser, base, path, size=size, init=FAKE_PRINT)
    if path == "/balances":
        page.fill("textarea", ADDRESS)
        page.click("form button[type=submit]")
    page.wait_for_selector(ready, state="attached", timeout=WAIT_MS)
    page.locator("[data-print]").locator("xpath=ancestor::details/summary").click()
    page.click("[data-print]")
    page.wait_for_function("window.__printed", timeout=WAIT_MS)
    page.emulate_media(media="print")
    return page


def common(page, name, base):
    foot = page.inner_text(".print-foot")
    check(re.search(r"block [\d,]+ [0-9a-f]{64}, mined [\d-]+ [\d:]+ UTC", foot), f"{name} footer: {foot}")
    check(base + "/" in foot and "Printed" in foot, f"{name} footer lacks address or time: {foot}")
    for hidden in (".top", ".foot", ".eh-actions"):
        check(not page.is_visible(hidden), f"{name}: {hidden} is printed")
    background = page.evaluate("getComputedStyle(document.body).backgroundColor")
    check(background == "rgb(255, 255, 255)", f"{name}: background {background}")
    ages = page.eval_on_selector_all("#app [data-t]", "els => els.filter(e => !e.textContent.endsWith('UTC')).length")
    check(ages == 0, f"{name}: {ages} relative times")


def restored(page, name):
    page.evaluate("dispatchEvent(new Event('afterprint'))")
    page.emulate_media(media="screen")
    # Chromium's own printing, as with Ctrl+P: it raises both events itself.
    check(len(page.pdf(format="A4")) > 1000, f"{name}: no PDF")
    check(page.locator(".print-only:not(:empty)").count() == 0, f"{name}: print parts left behind")
    check(page.evaluate("document.documentElement.dataset.theme || ''") == "", f"{name}: theme not restored")
    finish(page, name)


def address(browser, base):
    page = printed(browser, base, f"/address/{ADDRESS}?tab=data", "#a-list .vr a")
    common(page, "address", base)
    tables = page.eval_on_selector_all(".print-t", ROWS)
    check(len(tables) == 2 and all(head == 1 and body > 0 for head, body in tables), f"address tables: {tables}")
    ids = page.eval_on_selector_all(".print-t a[href^='/tx/']", "els => els.map(a => a.textContent.length)")
    check(ids and min(ids) == 64, f"shortened ids on paper: {ids[:3]}")
    restored(page, "address")


def block(browser, base):
    height = fetch(base, "/api/tip")["height"] - 10
    total = fetch(base, f"/api/block/{height}")["tx_count"]
    page = printed(browser, base, f"/block/{height}?tab=data", "#b-list .vr a")
    common(page, "block", base)
    wanted = min(total, 1000)
    check(page.locator(".print-t tbody tr").count() == wanted, f"block rows: {page.locator('.print-t tbody tr').count()} of {wanted}")
    text = page.inner_text("#app")
    check((f"first {wanted:,} of {total:,} rows" in text) == (total > wanted), "note on the rows left out")
    first = page.inner_text(".print-t tbody tr:nth-child(2) .c-id")
    check(len(first.strip()) == 64, f"block id on paper: {first}")
    restored(page, "block")


def picture(browser, base):
    height = fetch(base, "/api/tip")["height"] - 10
    page = printed(browser, base, f"/block/{height}?tab=visualize", "#b-fee")
    check(page.is_visible("#b-fee"), "the picture is not printed")
    common(page, "visualize", base)
    restored(page, "visualize")


def transaction(browser, base):
    height = fetch(base, "/api/tip")["height"] - 10
    txid = fetch(base, f"/api/block/{height}/txs?per_page=3")["txs"][1]["txid"]
    page = printed(browser, base, f"/tx/{txid}", "#t-analysis")
    common(page, "tx", base)
    restored(page, "tx")


def balances(browser, base):
    page = printed(browser, base, "/balances", "#bl-rows table")
    common(page, "balances", base)
    check(page.is_visible("#bl-rows table") and not page.is_visible("#bl-input"), "report without the form")
    restored(page, "balances")


if __name__ == "__main__":
    main("print_view", plain=[address, block, picture, transaction, balances])
