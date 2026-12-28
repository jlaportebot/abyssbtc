#!/usr/bin/env python3
"""Every route, while loading and once loaded: no printed markup, no skeleton left behind.

  python3 frontend/tests/routes.py --base http://127.0.0.1:8787
"""
import argparse
import json
import sys
import urllib.request

from playwright.sync_api import sync_playwright

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
MARKUP = ("<div", "<span", "class=\"", "[object Object]")
LOAD_MS = 90000
SKELETON_MS = 700
# Only what a reader can see counts: a tab that was never opened keeps its placeholder.
LOADED = """() => document.querySelector('#app').children.length > 0
  && ![...document.querySelectorAll('#app .skel, #app .skel-page')].some((e) => e.checkVisibility())"""
failures = []


def fetch(base, path):
    with urllib.request.urlopen(base + path, timeout=60) as r:
        return json.loads(r.read())


def routes(base):
    height = fetch(base, "/api/tip")["height"] - 5
    txid = fetch(base, f"/api/block/{height}/txs")["txs"][3]["txid"]
    addr = next(o["address"] for o in fetch(base, f"/api/tx/{txid}")["outputs"] if o.get("address"))
    slug = fetch(base, "/api/pools?blocks=144")["pools"][0]["slug"]
    return ["/", f"/block/{height}", f"/block/{height}?tab=visualize", f"/block/{height}?tab=data", f"/tx/{txid}",
            f"/address/{addr}", "/mempool", "/blocks", "/blocks?tab=visualize", "/status", "/network", "/pools", f"/pool/{slug}", "/labels",
            "/search?q=nothing-here", f"/trace/{txid}", "/no-such-page"]


def check_text(page, path, when):
    text = page.inner_text("body")
    found = [m for m in MARKUP if m in text]
    if found:
        failures.append(f"{path} ({when}): visible markup {found}")


def check_loading(browser, base, path):
    """The API never answers, so what is on screen is the skeleton."""
    page = browser.new_page()
    page.route("**/api/**", lambda route: None)
    page.goto(base + path, wait_until="domcontentloaded")
    page.wait_for_timeout(SKELETON_MS)
    check_text(page, path, "loading")
    page.unroute_all(behavior="ignoreErrors")
    page.close()


def check_loaded(browser, base, path):
    page = browser.new_page()
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.goto(base + path, wait_until="domcontentloaded")
    try:
        page.wait_for_function(LOADED, timeout=LOAD_MS)
        check_text(page, path, "loaded")
    except Exception as e:  # report every route, not only the first stuck one
        failures.append(f"{path}: still loading after {LOAD_MS} ms ({type(e).__name__})")
    if errors:
        failures.append(f"{path}: {errors[:2]}")
    page.close()


def check_bad_escapes(browser, base):
    """A malformed percent escape is an unknown page, not a blank one."""
    for path in ("/address/%zz", "/tx/%", "/block/%E0%A4%A", "/pool/%c0"):
        page = browser.new_page()
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto(base + path, wait_until="domcontentloaded")
        try:
            page.wait_for_function("document.querySelector('main')?.innerText.includes('No such page')", timeout=LOAD_MS)
        except Exception:
            failures.append(f"{path}: no not-found view")
        if errors:
            failures.append(f"{path}: {errors[:2]}")
        page.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        for path in routes(base):
            check_loading(browser, base, path)
            check_loaded(browser, base, path)
        check_bad_escapes(browser, base)
        browser.close()
    for f in failures:
        print("FAIL:", f)
    print(f"routes: {len(failures)} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
