#!/usr/bin/env python3
"""/docs: every route of openapi.json, deep links, contents list, search, "Try it", escaping of the
document's text, the "How is this computed?" links of other pages, and the four Python examples.

  python3 frontend/tests/docs.py --base http://127.0.0.1:8787
"""
import json
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from playwright.sync_api import TimeoutError as PlaywrightTimeout

from marketkit import PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page

READY = "#doc-api[data-ready]"
SEEN = "el => { const r = el.getBoundingClientRect(); return r.top >= 0 && r.top < innerHeight; }"
ADDRESS = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"
FOLLOW_S = 4
WAIT_S = 20
# Mainnet block 170, the first with a payment: real data, so the proof example can be checked.
TXID = "f4184fc596403b9d638783cf57adfe4c75c605f6356fbc91338530e9831e9e16"
BLOCK = "00000000d1145790a8694403d4063f323d499e655c83426834d4ce2f8dd4a2ee"
SIBLING = "b1fea52486ce0c62bb442b530a3f0132b826c74e473d1f2c220bfa78111c5082"
HEADER = ("0100000055bd840a78798ad0da853f68974f3d183e2bd1db6a842c1feecf222a00000000"
          "ff104ccb05421ab93e63f8c3ce5c2c2e9dbb37de2764b3a3175c8166562cac7d"
          "51b96a49ffff001d283e9e70")
EVIL = '<img src=x onerror="window.__pwned=1">"\'&'


def ready(browser, base, path, **kw):
    page = open_page(browser, base, path, **kw)
    page.wait_for_selector(READY, state="attached", timeout=WAIT_MS)
    return page


def no_empty_band(browser, base):
    """The tabs follow the heading at once: an empty result line takes no room."""
    page = ready(browser, base, "/docs")
    gap = page.evaluate("document.querySelector('.docs .tabs').getBoundingClientRect().top"
                        " - document.querySelector('.docs .eh').getBoundingClientRect().bottom")
    check(gap <= 24, f"{gap}px between the heading and the tabs")
    page.fill("#doc-q", "fee")
    check(page.locator("#doc-found").is_visible() and "match" in page.inner_text("#doc-found"), "no result count")
    finish(page, "no band")


def routes_shown(browser, base):
    spec = fetch(base, "/api/openapi.json")
    wanted = sorted(f"{m.upper()} {path}" for path, ops in spec["paths"].items() for m in ops)
    page = ready(browser, base, "/docs?tab=api")
    shown = page.eval_on_selector_all("#doc-api .route h3", "els => els.map(e => e.querySelector('.verb').textContent + ' ' + e.querySelector('code').textContent)")
    check(sorted(shown) == wanted, f"routes differ: {set(wanted) ^ set(shown)}")
    listed = page.locator("#tp-api .toc-list a").count()
    sections = page.locator("#doc-api .doc-sec").count()
    check(listed == sections, f"contents lists {listed} of {sections} API sections")
    finish(page, "routes")


def deep_links(browser, base):
    for path, target in (("/docs?tab=method#method-exposure", "#method-exposure"),
                         ("/docs#api-get-fees", "#api-get-fees"),
                         ("/docs?tab=api#api-script-proof", "#api-script-proof")):
        page = ready(browser, base, path)
        page.wait_for_function("s => { const r = document.querySelector(s).getBoundingClientRect(); return r.height && r.top >= 0 && r.top < 200; }", arg=target, timeout=WAIT_MS)
        current = f".toc a[data-anchor='{target[1:]}'][aria-current]"
        page.wait_for_selector(current, state="attached", timeout=WAIT_MS)
        finish(page, path)


def contents(browser, base):
    page = ready(browser, base, "/docs")
    page.click("#tp-method .toc a[data-anchor='method-pools']")
    check(page.url.endswith("#method-pools"), f"address after a contents click: {page.url}")
    check(page.eval_on_selector("#method-pools", SEEN), "section not scrolled to")
    page.locator("#method-units").scroll_into_view_if_needed()
    page.evaluate("scrollTo(0, document.body.scrollHeight)")
    page.wait_for_selector(".toc a[data-anchor='method-units'][aria-current]", timeout=WAIT_MS)
    finish(page, "contents")
    phone = ready(browser, base, "/docs", size=PHONE)
    phone.click("#tp-method .toc > summary")
    phone.click("#tp-method .toc a[data-anchor='method-labels']")
    check(not phone.eval_on_selector("#tp-method .toc", "t => t.open"), "phone contents stay open")
    finish(phone, "phone")


def search(browser, base):
    page = ready(browser, base, "/docs")
    page.fill("#doc-q", "merkle proof")
    check(not page.is_visible("#method-pools") and page.is_visible("#api-script-proof"), "search does not filter")
    check(not page.is_visible("#tp-method"), "a tab without a match is still shown")
    check("in both tabs" in page.inner_text("#doc-found"), "no count")
    page.fill("#doc-q", "coinbase")
    check(page.is_visible("#tp-method") and page.is_visible("#tp-api"), "matches of both tabs not shown")
    page.fill("#doc-q", "zzzqqq")
    check(page.inner_text("#doc-found").startswith("0 sections"), "no-match count")
    page.press("#doc-q", "Escape")
    check(page.is_visible("#method-pools") and not page.is_visible("#tp-api"), "Escape does not restore")
    finish(page, "search")


def try_it(browser, base):
    page = ready(browser, base, "/docs?tab=api")
    route = page.locator("#api-get-address-addr-txs")
    route.locator("summary", has_text="Try it").click()
    page.wait_for_function("document.querySelector('#api-get-address-addr-txs input[name=addr]').value", timeout=WAIT_MS)
    route.locator("button[type=submit]").click()
    route.locator(".try-status").wait_for(timeout=WAIT_MS)
    status = route.locator(".try-status").inner_text()
    check(status.startswith("200") and "ms" in status and "B" in status, f"status line: {status}")
    check('"txs"' in route.locator(".try-out pre").inner_text(), "no answer body")
    lines = route.locator(".try-out pre").inner_text().count("\n") + 1
    check(lines <= 200, f"{lines} lines shown")
    finish(page, "try it")


def evil_spec():
    schema = {"type": "object", "properties": {EVIL: {"type": "string", "description": EVIL}}}
    op = {"summary": EVIL, "x-cache": f"`{EVIL}`", "parameters": [{"name": EVIL, "in": "query", "description": EVIL, "schema": {"type": "string", "enum": [EVIL]}}],
          "responses": {"200": {"description": EVIL, "content": {"application/json": {"schema": schema}}}}}
    info = {"description": EVIL, "x-conventions": EVIL, "x-statuses": [[EVIL, EVIL, EVIL]]}
    return {"info": info, "paths": {f"/api/{EVIL}": {"get": op}}, "components": {"schemas": {}}}


def escaping(browser, base):
    spec = answer(body=json.dumps(evil_spec()), content_type="application/json")
    page = ready(browser, base, "/docs?tab=api", routes=[("**/api/openapi.json", spec)])
    check(page.locator(".docs img").count() == 0, "markup of the document became elements")
    check(page.evaluate("window.__pwned === undefined"), "script of the document ran")
    check(EVIL in page.text_content("#doc-api .route h3"), "path not shown as text")
    page.close()


def how_links(browser, base):
    height = fetch(base, "/api/tip")["height"] - 10
    txid = fetch(base, f"/api/block/{height}/txs?per_page=3")["txs"][1]["txid"]
    pages = {"/": ["method-fee-estimates"], "/mempool": ["method-projected-blocks"],
             "/mempool?tab=overview": ["method-mempool-history"], f"/block/{height}": ["method-block-fee-stats"],
             f"/block/{height}?tab=visualize": ["method-block-audit"], "/pools": ["method-pools"],
             "/network": ["method-hashrate"], f"/tx/{txid}": ["method-tx-heuristics"],
             f"/address/{ADDRESS}?tab=visualize": ["method-flows"], f"/address/{ADDRESS}?tab=exposure": ["method-exposure"],
             "/balances": ["method-balances"]}
    for path, ids in pages.items():
        page = open_page(browser, base, path)
        if path == "/balances":
            page.fill("textarea", ADDRESS)
            page.click("form button[type=submit]")
        for anchor in ids:
            try:
                page.wait_for_selector(f"a.how[href$='#{anchor}']", state="attached", timeout=WAIT_S * 1000)
            except PlaywrightTimeout:
                check(False, f"{path}: no link to {anchor}")
        page.close()
    page = open_page(browser, base, "/pools")
    page.click("a.how")
    page.wait_for_selector(READY, state="attached", timeout=WAIT_MS)
    page.wait_for_function("() => { const r = document.querySelector('#method-pools')?.getBoundingClientRect(); return r && r.height && r.top >= 0 && r.top < 200; }", timeout=WAIT_MS)
    check(page.url.endswith("#method-pools"), f"after the link: {page.url}")
    finish(page, "how link")


def block_170(path):
    if path == f"/api/tx/{TXID}/proof":
        return json.dumps({"height": 170, "block_hash": BLOCK, "pos": 1, "merkle": [SIBLING]})
    return HEADER if path == f"/api/block/{BLOCK}/header" else None


class Block170(BaseHTTPRequestHandler):
    def do_GET(self):
        body = block_170(self.path)
        self.send_response(200 if body else 404)
        self.end_headers()
        self.wfile.write((body or "").encode())

    def log_message(self, *_args):
        pass


def run(code, args, workdir, seconds=60):
    """(exit code or None when still running, output) of a Python example."""
    command = [sys.executable, "-I", "-u", "-c", code, *args]
    try:
        done = subprocess.run(command, cwd=workdir, capture_output=True, text=True, timeout=seconds)
        return done.returncode, done.stdout + done.stderr
    except subprocess.TimeoutExpired as still:
        return None, (still.stdout or b"").decode()


def proof_example(code, base, workdir):
    server = ThreadingHTTPServer(("127.0.0.1", 0), Block170)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    local = code.replace(base, f"http://127.0.0.1:{server.server_port}")
    status, output = run(local, [TXID], workdir)
    check(status == 0 and f"is in block 170 {BLOCK}" in output, f"proof example: {output[-300:]}")
    status, output = run(local, [SIBLING], workdir)
    check(status != 0, "proof example accepts a transaction the server has no proof for")
    server.shutdown()


def script_examples(browser, base):
    page = ready(browser, base, "/docs?tab=api")
    code = {name: page.locator(f"#api-script-{name} pre code").nth(1).text_content()
            for name in ("history", "balances", "proof", "follow")}
    page.close()
    with tempfile.TemporaryDirectory() as workdir:
        Path(workdir, "addresses.txt").write_text(ADDRESS + "\n", encoding="utf-8")
        status, output = run(code["history"], [ADDRESS], workdir)
        saved = Path(workdir, f"{ADDRESS}-txs.csv")
        check(status == 0 and saved.read_text().startswith("txid,height,time"), f"history example: {output[-300:]}")
        status, output = run(code["balances"], ["addresses.txt", "2026-09-30"], workdir)
        check(status == 0 and "complete=True" in output and list(Path(workdir).glob("balances-h*.csv")), f"balances example: {output[-300:]}")
        proof_example(code["proof"], base, workdir)
        status, output = run(code["follow"], [], workdir, FOLLOW_S)
        check(status is None and "reconnecting" not in output, f"follow example: {status} {output[-300:]}")


if __name__ == "__main__":
    main("docs", plain=[no_empty_band, routes_shown, deep_links, contents, search, try_it, escaping, how_links, script_examples])
