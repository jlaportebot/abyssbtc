#!/usr/bin/env python3
"""Playwright check that views load on demand (lazy views).

  python3 frontend/tests/lazy_views.py --base http://127.0.0.1:8787
"""
import argparse
import json
import re
import sys
import time
import urllib.request
from pathlib import Path
from urllib.parse import urlparse

from playwright.sync_api import sync_playwright  # noqa: E402

# No software-GL flags: under load they stall animation frames for seconds, so Playwright's
# click waits on them and the time to the error panel measures the renderer, not the app.
ARGS = ["--no-sandbox"]
LAZY = re.compile(r"views/(block|tx|address|mempool|network|pools|pool|labels|search|trace|balances|wallet)\.[0-9a-f]{8}\.js$")
LAZY_VIEWS = ("block", "tx", "address", "mempool", "network", "pools", "pool", "search", "labels", "trace", "balances", "wallet")
PRELOAD_PATH = Path(__file__).resolve().parent.parent / "dist" / "preload.json"
RENDERED = ("document.querySelector('#app') && document.querySelector('#app').children.length > 0 "
            "&& !document.querySelector('#app .skel-page')")
PREFETCH_WAIT_S = 30
MARK_RENDER = ("new MutationObserver((_, o) => { const a = document.getElementById('app');"
               " if (a && a.children.length && !a.querySelector('.skel-page'))"
               " { window.__renderedAt = performance.now(); o.disconnect(); } })"
               ".observe(document, { childList: true, subtree: true });")
SAVEDATA = ('Object.defineProperty(navigator, "connection", '
            '{ value: { saveData: true }, configurable: true, writable: true });')


def check(cond, msg, failures):
    if not cond:
        failures.append(msg)


def add_recorders(page):
    reqs, errors = [], []
    page.on("request", lambda r: reqs.append((time.monotonic(), r.url)))
    page.on("console", lambda m: m.type == "error" and errors.append(m.text))
    page.on("pageerror", lambda e: errors.append(str(e)))
    return reqs, errors


def wait_rendered(page):
    page.wait_for_function(RENDERED, timeout=20000)


def lazy_requested(reqs, since=None):
    out = set()
    for t, u in reqs:
        if since is not None and t < since:
            continue
        m = LAZY.search(u)
        if m:
            out.add(m.group(1))
    return out


def preload_links_match(base, preload):
    html = urllib.request.urlopen(base + "/", timeout=20).read().decode("utf-8")
    m = re.search(r'<script type="importmap">(.*?)</script>', html)
    imap = json.loads(m.group(1))["imports"]
    links = re.findall(r'<link rel="modulepreload" href="([^"]+)"', html)
    expected = {imap[k] for k in preload}
    got = {urlparse(u).path for u in links}
    return got == expected


def lazy_before_render(page):
    """Lazy views the browser started to fetch before the first view was on screen (page clock)."""
    urls = page.evaluate("() => performance.getEntriesByType('resource')"
                         ".filter((e) => e.startTime < window.__renderedAt).map((e) => e.name)")
    return [u for u in urls if LAZY.search(u)]


def first_load(page, base, preload, failures):
    reqs, _ = add_recorders(page)
    page.add_init_script(MARK_RENDER)
    page.goto(base + "/")
    wait_rendered(page)
    early = lazy_before_render(page)
    check(not early, f"lazy views requested before home rendered: {early}", failures)
    check(preload_links_match(base, preload), "modulepreload links != preload.json", failures)
    deadline = time.monotonic() + PREFETCH_WAIT_S
    while time.monotonic() < deadline and not set(LAZY_VIEWS) <= lazy_requested(reqs):
        page.wait_for_timeout(200)
    page.wait_for_timeout(1000)
    fetched = sorted(m.group(1) for _, u in reqs for m in [LAZY.search(u)] if m)
    check(fetched == sorted(LAZY_VIEWS), f"idle prefetch fetched {fetched}", failures)


def save_data_disables_prefetch(page, base, failures):
    page.add_init_script(SAVEDATA)
    reqs, _ = add_recorders(page)
    page.goto(base + "/")
    wait_rendered(page)
    page.wait_for_timeout(8000)
    check(not lazy_requested(reqs),
          f"lazy views requested with saveData: {sorted(lazy_requested(reqs))}", failures)


def navigations_render(page, base, failures):
    errors = []
    page.on("console", lambda m: m.type == "error" and errors.append(m.text))
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.click("nav a[href='/network']")
    page.wait_for_selector("#nb-win", timeout=20000)
    check(page.url == base + "/network", f"URL after nav click: {page.url}", failures)
    page.go_back()
    page.wait_for_function("location.pathname === '/'", timeout=10000)
    wait_rendered(page)
    with urllib.request.urlopen(base + "/api/tip", timeout=20) as r:
        tip = json.loads(r.read())["height"]
    page.goto(base + f"/block/{tip}")
    page.wait_for_selector("#b-grid-canvas", state="attached", timeout=20000)
    check(str(tip) in page.inner_text("h1").replace(",", "").replace(" ", ""),
          "direct block load did not render the block heading", failures)
    check(not errors, f"console errors: {errors[:3]}", failures)


def failed_import_retries(page, base, failures):
    page.add_init_script(SAVEDATA)
    page.route("**/views/network.*.js", lambda route: route.abort())
    page.goto(base + "/")
    wait_rendered(page)
    t_click = time.monotonic()
    page.click("nav a[href='/network']")
    page.wait_for_selector(".panel.err", timeout=5000)
    t_panel = time.monotonic()
    check(page.url == base + "/network", f"URL after failed import: {page.url}", failures)
    panel = page.inner_text(".panel.err")
    check("Could not load this page" in panel, f"error panel text: {panel!r}", failures)
    check(t_panel - t_click <= 3.0, f"error panel appeared after {t_panel - t_click:.1f}s", failures)
    retry = page.locator('a:has-text("Retry")')
    check(retry.count() >= 1, "error panel has no Retry button", failures)
    page.unroute("**/views/network.*.js")
    retry.click()
    page.wait_for_selector("#nb-win", timeout=20000)
    check(page.url == base + "/network", f"URL after Retry: {page.url}", failures)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base.rstrip("/")
    preload = json.loads(PRELOAD_PATH.read_text())
    failures = []
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        page = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
        first_load(page, base, preload, failures)
        spage = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
        save_data_disables_prefetch(spage, base, failures)
        navigations_render(page, base, failures)
        fpage = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
        failed_import_retries(fpage, base, failures)
        browser.close()
    if failures:
        print("LAZY VIEWS FAIL:")
        for m in failures:
            print("  -", m)
        return 1
    print(json.dumps({"lazy_views": "ok"}, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
