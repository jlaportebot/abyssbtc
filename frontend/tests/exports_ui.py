#!/usr/bin/env python3
"""Playwright check of the CSV download links on the block and address pages.

  python3 frontend/tests/exports_ui.py --base http://127.0.0.1:8787
Needs `pip install playwright` and a Chromium at /usr/bin/chromium.
"""
import argparse
import json
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
BLOCK_HEADER = "index,txid,fee_sats,vsize,fee_rate,value_out_sats,n_in,n_out,coinbase"
ADDR_TXS_HEADER = "txid,height,time,delta_sats"
UTXOS_HEADER = "txid,vout,value_sats,height"
BLOCK_CSV = ".eh a.dl[data-kind=csv]"
failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def api_json(path, base):
    with urllib.request.urlopen(base + path, timeout=60) as r:
        return json.loads(r.read())


def download_csv(page, selector, base, name, header, expect_rows):
    with page.expect_download() as dl:
        page.locator(selector).click()
    download = dl.value
    check(download.suggested_filename == name, f"{name}: suggested filename {download.suggested_filename!r}")
    body = Path(download.path()).read_bytes()
    rows = [l for l in body.decode("utf-8").split("\r\n") if l]
    check(rows and rows[0] == header, f"{name}: header row {rows[0] if rows else None!r}")
    check(len(rows) - 1 == expect_rows, f"{name}: {len(rows) - 1} rows, want {expect_rows}")
    check(body.endswith(b"\r\n") and b"\n" not in body.replace(b"\r\n", b""), f"{name}: CRLF line ends")


def links_inside(page, sel, w, hh):
    loc = page.locator(sel)
    ok = True
    for nth in range(loc.count()):
        box = loc.nth(nth).bounding_box()
        if not (box and box["x"] >= 0 and box["y"] >= 0
                and box["x"] + box["width"] <= w and box["y"] + box["height"] <= hh):
            ok = False
    return ok


def check_block(page, base, height, tx_count):
    page.wait_for_selector(".eh .menu summary", timeout=15000)
    page.click(".eh .menu summary")
    link = page.locator(BLOCK_CSV)
    check(link.get_attribute("href").endswith(f"/api/block/{height}/txs.csv"), "block link href")
    download_csv(page, BLOCK_CSV, base, f"block-{height}-txs.csv", BLOCK_HEADER, tx_count)


def check_address(page, base, addr, expect_txs, expect_utxos):
    page.wait_for_selector(".eh .menu summary", timeout=15000)
    page.click(".eh .menu summary")
    actions = page.locator(".eh .menu-list a.dl")
    check(actions.count() == 2, "two address download links")
    check(actions.nth(0).get_attribute("href").endswith(f"/api/address/{addr}/txs.csv"), "history CSV href")
    check(actions.nth(1).get_attribute("href").endswith(f"/api/address/{addr}/utxos.csv"), "UTXO CSV href")
    for nth, (name, header, expect) in enumerate(((f"{addr}-txs.csv", ADDR_TXS_HEADER, expect_txs),
                                                  (f"{addr}-utxos.csv", UTXOS_HEADER, expect_utxos))):
        if not actions.nth(nth).is_visible():
            page.click(".eh .menu summary")
        with page.expect_download() as dl:
            actions.nth(nth).click()
        d = dl.value
        check(d.suggested_filename == name, f"{name}: filename {d.suggested_filename!r}")
        body = Path(d.path()).read_bytes()
        rows = [l for l in body.decode("utf-8").split("\r\n") if l]
        check(rows and rows[0] == header, f"{name}: header row")
        check(len(rows) - 1 == expect, f"{name}: {len(rows) - 1} rows, want {expect}")


def check_mobile(page, w, hh):
    overflow = page.evaluate("document.documentElement.scrollWidth - innerWidth")
    check(overflow <= 1, f"mobile: horizontal overflow {overflow}px")
    check(links_inside(page, ".eh .menu summary", w, hh), "mobile: block CSV link inside viewport")
    page.click(".eh .menu summary")
    check(links_inside(page, ".eh .menu-list a.dl", w, hh), "mobile: address CSV links inside viewport")


def check_viewport(browser, base, vp, w, hh, height, tx_count, addr, expect_txs, expect_utxos):
    page_errors = []
    page = browser.new_page(viewport={"width": w, "height": hh}, color_scheme="dark")
    page.on("console", lambda m: m.type == "error" and page_errors.append(m))
    page.on("pageerror", lambda e: page_errors.append(str(e)))
    try:
        page.goto(base + f"/block/{height}")
        check_block(page, base, height, tx_count)
        page.goto(base + f"/address/{addr}")
        check_address(page, base, addr, expect_txs, expect_utxos)
        for m in page_errors:
            if "txs.bin" not in m.location.get("url", ""):
                failures.append(f"{vp}: {m.text}")
        if vp == "mobile":
            check_mobile(page, w, hh)
    finally:
        page.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base
    tip = api_json("/api/tip", base)["height"]
    height = max(0, tip - 300)
    tx_count = api_json(f"/api/block/{height}", base)["tx_count"]
    addr = fx.BUSY
    info = api_json(f"/api/address/{addr}", base)
    expect_txs = info["confirmed"]["tx_count"] + info["mempool"]["tx_count"]
    expect_utxos = len(fx.utxos(addr))

    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            for vp, (w, hh) in (("desktop", (1440, 900)), ("mobile", (390, 844))):
                check_viewport(browser, base, vp, w, hh, height, tx_count, addr, expect_txs, expect_utxos)
        finally:
            browser.close()
    if failures:
        for m in failures[:10]:
            print("FAIL:", m)
        sys.exit(1)
    print("exports_ui OK")
    sys.exit(0)


if __name__ == "__main__":
    main()
