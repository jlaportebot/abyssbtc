"""Shared helpers of the market page tests (mempool, network, pools, balances, labels, search)."""
import argparse
import json
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))

from playwright.sync_api import sync_playwright  # noqa: E402

PLAIN_ARGS = ["--no-sandbox"]
GL_ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
DESK, PHONE = (1440, 900), (390, 844)
WAIT_MS = 60000
MARKUP = ("<div", "<span", "class=\"", "[object Object]", "undefined", "NaN")
# EventSources the test drives: __emit('block', {...}) reaches every open one that listens for it
# (a page may hold its own beside the shared one, as an unconfirmed transaction does).
FAKE_EVENTS = """window.__sources = [];
window.EventSource = class {
  constructor() { this.handlers = {}; this.closed = false; window.__sources.push(this); }
  addEventListener(type, fn) { this.handlers[type] = fn; }
  close() { this.closed = true; }
};
window.__emit = (type, data) => {
  const to = window.__sources.filter((s) => !s.closed && s.handlers[type]);
  if (!to.length) throw new Error(`no open EventSource listens for ${type}`);
  to.forEach((s) => s.handlers[type]({ data: JSON.stringify(data) }));
};"""

failures = []


def check(ok, message):
    if not ok:
        failures.append(message)


def fetch(base, path):
    with urllib.request.urlopen(base + path, timeout=30) as r:
        return json.loads(r.read())


def open_page(browser, base, path, size=DESK, init=None, routes=()):
    """A new page at `path`; page.errors collects console and page errors."""
    page = browser.new_page(viewport={"width": size[0], "height": size[1]}, color_scheme="dark")
    page.errors = []
    page.on("pageerror", lambda e: page.errors.append(str(e)))
    page.on("console", lambda m: m.type == "error" and page.errors.append(m.text))
    if init:
        page.add_init_script(init)
    for pattern, handler in routes:
        page.route(pattern, handler)
    page.goto(base + path, wait_until="domcontentloaded")
    return page


def answer(**kw):
    """A route handler that always fulfils with `kw`."""
    return lambda route: route.fulfill(**kw)


def finish(page, name, allowed=()):
    """No markup or placeholder values in the text, no overflow, no errors; then close."""
    text = page.inner_text("body")
    found = [m for m in MARKUP if m in text]
    check(not found, f"{name}: visible {found}")
    over = page.evaluate("document.documentElement.scrollWidth - innerWidth")
    check(over <= 0, f"{name}: horizontal overflow {over}px")
    errors = [e for e in page.errors if not any(a in e for a in allowed)]
    check(not errors, f"{name}: {errors[:3]}")
    page.close()


def saved(page, click):
    """Text of the file the click on `click` downloads; opens its Export menu first."""
    page.locator(click).locator("xpath=ancestor::details/summary").click()
    with page.expect_download() as got:
        page.click(click)
    return Path(got.value.path()).read_text(encoding="utf-8")


def main(name, plain=(), gl=(), flag="--base"):
    """Runs the checks, `gl` ones in a browser with software WebGL."""
    ap = argparse.ArgumentParser()
    ap.add_argument(flag, dest="base", default="http://127.0.0.1:8787")
    base = ap.parse_args().base
    with sync_playwright() as p:
        for args, checks in ((PLAIN_ARGS, plain), (GL_ARGS, gl)):
            if not checks:
                continue
            browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=args)
            for run in checks:
                try:
                    run(browser, base)
                except Exception as e:  # report every check, not only the first stuck one
                    failures.append(f"{run.__name__}: {type(e).__name__}: {str(e)[:300]}")
            browser.close()
    for f in failures:
        print("FAIL:", f)
    print(f"{name}: {len(failures)} failures")
    return 1 if failures else 0
