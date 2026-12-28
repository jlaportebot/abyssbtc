#!/usr/bin/env python3
"""/balances: list checking, progressive report, dates and heights, exports, privacy, phone.

  python3 frontend/tests/market_balances.py --base http://127.0.0.1:8787
"""
import csv
import io
import json
import sys
from pathlib import Path

from marketkit import PHONE, WAIT_MS, check, fetch, finish, main, open_page, saved

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402

A, B = fx.make_address("report-a"), fx.make_address("report-b", "p2pkh")
BAD = A[:-1] + ("q" if A[-1] != "q" else "p")
LIST = f"address,note\n{A},cold\n\n# comment\n{B}\n{A.upper()}\n{BAD}\ntb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx\n"
EXPORT = "#bl-box [data-export={}]"
DONE = "#bl-box [data-export=csv]"


def report(page, text, submit=True):
    page.fill("#bl-in", text)
    if submit:
        page.click("#bl-form [type=submit]")


def private(page, addresses):
    kept = page.evaluate("location.href + JSON.stringify({...localStorage}) + JSON.stringify({...sessionStorage})")
    check(not any(a in kept for a in addresses), "an address reached the URL or storage")
    check(not any(a in line for a in addresses for line in page.errors), "an address was logged")


def listing(browser, base):
    page = open_page(browser, base, "/balances")
    page.wait_for_selector("#bl-in", timeout=WAIT_MS)
    logs = []
    page.on("console", lambda m: logs.append(m.text))
    report(page, LIST)
    page.wait_for_selector(DONE, state="attached", timeout=WAIT_MS)
    notes = page.inner_text("#bl-issues")
    check("Line 6: same address as line 2" in notes, f"repeat not listed: {notes}")
    check("Line 7:" in notes and "checksum" in notes, f"bad checksum not listed: {notes}")
    check("Line 8:" in notes and "testnet" in notes, f"testnet not listed: {notes}")
    check("Line 1:" not in notes and "Line 4:" not in notes, f"header or comment listed: {notes}")
    exports(page, base)
    private(page, [A, B])
    check(not any(A in t or B in t for t in logs), "an address was logged")
    finish(page, "balances list")


def exports(page, base):
    rows = list(csv.DictReader(io.StringIO(saved(page, EXPORT.format("csv")))))
    check([r["address"] for r in rows] == [A, B], f"CSV addresses: {rows}")
    data = json.loads(saved(page, EXPORT.format("json")))
    check(data["total_sat"] == sum(int(r["balance_sats"]) for r in rows), "total is not the sum")
    check(data["excluded_lines"] == [7, 8, 6], f"excluded lines: {data['excluded_lines']}")
    check(all(r["height"] == str(data["height"]) and r["block_hash"] == data["block_hash"] for r in rows), "CSV block")
    lines = [json.loads(x) for x in saved(page, EXPORT.format("ndjson")).splitlines()]
    check([x["balance"] for x in lines] == [i["balance"] for i in data["items"]], "NDJSON differs")
    total = page.inner_text("#bl-total").replace(",", "")
    check(int(total) == data["total_sat"], f"total on screen {total}, exported {data['total_sat']}")


def scanning(browser, base):
    page = open_page(browser, base, "/balances")
    page.wait_for_selector("#bl-in", timeout=WAIT_MS)
    report(page, f"{fx.PARTIAL}\n{A}")
    page.wait_for_selector("#bl-box button[disabled]", timeout=WAIT_MS)
    check("Total so far" in page.inner_text("#bl-sum"), "partial total not marked")
    check(page.locator(DONE).count() == 0, "export offered before the scans finished")
    check("scanning" in page.inner_text("#bl-rows"), "no scan progress")
    page.wait_for_selector(DONE, state="attached", timeout=WAIT_MS)
    check("Total balance" in page.inner_text("#bl-sum"), "total not final")
    finish(page, "balances scanning")


def points(browser, base):
    tip = fx.TIP0
    page = open_page(browser, base, "/balances")
    page.wait_for_selector("#bl-in", timeout=WAIT_MS)
    report(page, A, submit=False)
    page.click("#bl-at [data-v=height]")
    page.fill("#bl-height", str(tip + 10_000))
    page.press("#bl-height", "Enter")
    check("does not exist yet" in page.inner_text("#bl-status"), "future height not explained")
    page.fill("#bl-height", str(tip - 500))
    page.press("#bl-height", "Enter")
    page.wait_for_selector(DONE, state="attached", timeout=WAIT_MS)
    check(f"{tip - 500:,}" in page.inner_text("#bl-sum"), "height not shown")
    page.click("#bl-at [data-v=date]")
    page.fill("#bl-date", "2099-01-01")
    page.press("#bl-in", "Control+Enter")
    page.wait_for_function("document.getElementById('bl-note')?.textContent.includes('newest block was used')", timeout=WAIT_MS)
    finish(page, "balances points")


def refusals(browser, base):
    page = open_page(browser, base, "/balances")
    page.wait_for_selector("#bl-in", timeout=WAIT_MS)
    report(page, "\n".join(fx.make_address(f"many{i}") for i in range(101)))
    check("101 addresses" in page.inner_text("#bl-issues"), "limit not explained")
    check(page.locator("#bl-box").count() == 0, "asked with too many addresses")
    report(page, "<img src=x onerror=alert(1)>")
    check(page.locator("#bl-issues img").count() == 0, "markup in the page")
    check("No valid address" in page.inner_text("#bl-issues"), "empty list not explained")
    page.set_input_files("#bl-file", files=[{"name": "l.csv", "mimeType": "text/csv", "buffer": f"{B}\n".encode()}])
    page.wait_for_function(f"document.getElementById('bl-in').value.trim() === '{B}'", timeout=WAIT_MS)
    finish(page, "balances refusals")


def narrow(browser, base):
    page = open_page(browser, base, "/balances", PHONE)
    page.wait_for_selector("#bl-in", timeout=WAIT_MS)
    page.click("nav .more summary")
    check(page.is_visible("nav .more a[href='/balances']"), "More menu closed")
    page.click("nav .more a[href='/balances']")
    report(page, f"{A}\n{B}")
    page.wait_for_selector(DONE, state="attached", timeout=WAIT_MS)
    finish(page, "balances phone")


if __name__ == "__main__":
    sys.exit(main("balances", plain=[listing, scanning, points, refusals, narrow], flag="--base"))
