#!/usr/bin/env python3
"""Playwright check of the block page audit panel against scripts/mock-api.py.

  python3 frontend/tests/block_audit.py --base http://127.0.0.1:8787
"""
import argparse
import json
import re
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
TXID_RE = re.compile(r"^[0-9a-f]{6,}…[0-9a-f]{6,}$")

failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def api_json(path, base):
    with urllib.request.urlopen(base + path, timeout=60) as r:
        return json.loads(r.read())


def int_group(n):
    return f"{n:,}"


def kvb(v):
    return f"{v / 1000:.1f}"


def pct_signed(f):
    sign = "+" if f >= 0 else "\u2212"
    return f"{sign}{abs(f) * 100:.2f} %"


def signed_amount(sats):
    if sats == 0:
        return "0"
    sign = "+" if sats > 0 else "\u2212" if sats < 0 else ""
    return sign + f"{abs(sats):,}"


def tile_text(page, k):
    return page.locator(f'[data-k="{k}"] dd').inner_text()


def wait_audit_and_grid(page):
    page.wait_for_function(
        "() => { const h = document.getElementById('b-audit-h'); "
        "return h && !h.hidden; }", timeout=20000)
    page.wait_for_function(
        "document.getElementById('b-grid-canvas') && document.getElementById('b-grid-canvas').dataset.n",
        timeout=45000)


def canvas_hash(page):
    return page.evaluate(
        "() => { const c = document.getElementById('b-grid-canvas'); "
        "const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; "
        "let h = 0; for (let i = 0; i < d.length; i += 4) h = ((h << 5) - h + d[i] + d[i + 1] + d[i + 2]) | 0; "
        "return h; }"
    )


def expected_tiles(audit, block):
    want = {
        "projected": f"{int_group(audit['projected_txs'])} txs · {kvb(audit['projected_vsize'])} kvB",
        "mined": f"{int_group(audit['mined_txs'])} txs",
        "matched": int_group(audit["matched_txs"]),
        "missing": int_group(audit["missing_count"]),
        "not-projected": int_group(len(audit["not_projected"])),
        "unseen": int_group(len(audit["unseen"])),
        "projected-fees": f"{int_group(audit['projected_fees'])} sats",
    }
    if block.get("stats") and block["stats"].get("fees") is not None:
        fees = block["stats"]["fees"]
        want["actual-fees"] = f"{int_group(fees)} sats"
        delta = fees - audit["projected_fees"]
        want["fee-delta"] = f"{signed_amount(delta)} {pct_signed(delta / audit['projected_fees'])}"
    else:
        want["actual-fees"] = "\u2014"
        want["fee-delta"] = "\u2014"
    return want


def check_heading_panel(page, vp, audit):
    heading = page.locator("#b-audit-h")
    panel = page.locator("#b-audit")
    check(heading.count() == 1 and not heading.evaluate("el => el.hidden"), f"{vp}: audit heading visible")
    check(panel.count() == 1 and not panel.evaluate("el => el.hidden"), f"{vp}: audit panel visible")
    sub = page.locator("#b-audit-sub").text_content()
    check(sub == f"projected {audit['audited_at'] - audit['projected_at']} s before the block",
          f"{vp}: audit sub {sub!r}")


def check_tiles(page, vp, want):
    for k, v in want.items():
        got = tile_text(page, k)
        check(got == v, f"{vp}: tile {k} {got!r} != {v!r}")


def check_bar(page, vp, audit):
    info = page.evaluate(
        "() => { const bar = document.querySelector('.audit-bar'); "
        "const fill = bar.querySelector('.audit-bar-fill'); "
        "return { track: Math.round(bar.getBoundingClientRect().width), "
        "fill: Math.round(fill.getBoundingClientRect().width) }; }"
    )
    want_fill = round(info["track"] * audit["match_rate"] / 100)
    check(abs(info["fill"] - want_fill) <= 1,
          f"{vp}: bar fill {info['fill']}px vs {want_fill}px (rate {audit['match_rate']})")


FIRST_ROWS = 5


def check_missing_rows(page, vp, audit):
    rows = page.locator("#b-audit-missing-first tr")
    check(rows.count() == min(FIRST_ROWS, audit["missing_count"]), f"{vp}: {rows.count()} first missing rows")
    for i, m in enumerate(audit["missing"][:FIRST_ROWS]):
        want_txid = f"{m['txid'][:12]}…{m['txid'][-12:]}"
        tx_cell = rows.nth(i).locator("td").first
        check(TXID_RE.match(tx_cell.inner_text()) and tx_cell.inner_text() == want_txid,
              f"{vp}: row {i} txid {tx_cell.inner_text()!r}")
        link = rows.nth(i).locator("a")
        check(link.count() == 1 and link.get_attribute("href") == f"/tx/{m['txid']}",
              f"{vp}: row {i} /tx/ link")
        check(rows.nth(i).locator("td").nth(2).inner_text() == int_group(m["vsize"]),
              f"{vp}: row {i} vsize")


def check_show_all(page, vp, audit):
    if audit["missing_count"] <= FIRST_ROWS:
        return
    page.click("#b-audit-show-all")
    page.wait_for_timeout(200)
    host = page.locator("#b-audit-missing-all")
    check(not host.evaluate("el => el.hidden"), f"{vp}: full list shown")
    check(host.get_attribute("data-total") == str(audit["missing_count"]),
          f"{vp}: data-total {host.get_attribute('data-total')}")


def click_mark(page, vp, mark, want_count):
    t0 = page.evaluate(
        f"() => {{ const s = performance.now(); "
        f"document.querySelector('#b-audit-marks button[data-mark=\"{mark}\"]').click(); "
        f"return performance.now() - s; }}")
    page.wait_for_timeout(100)
    check(page.get_attribute("#b-grid-canvas", "data-marked") == str(want_count),
          f"{vp}: {mark} marked {want_count}")
    return t0


def check_marks(page, vp, audit):
    none_hash = canvas_hash(page)
    check(page.get_attribute("#b-grid-canvas", "data-marked") == "0", f"{vp}: None marked 0")
    np_time = click_mark(page, vp, "np", len(audit["not_projected"]))
    check(canvas_hash(page) != none_hash, f"{vp}: np canvas differs from None")
    unseen_time = click_mark(page, vp, "unseen", len(audit["unseen"]))
    check(canvas_hash(page) != none_hash, f"{vp}: unseen canvas differs from None")
    none_time = click_mark(page, vp, "none", 0)
    check(page.get_attribute("#b-grid-canvas", "data-marked") == "0", f"{vp}: back to None marked 0")
    # Grid must be static once the highlight is removed: no lingering dim
    # overlay or animation keeps redrawing after None is selected.
    h1 = canvas_hash(page)
    page.wait_for_timeout(30)
    h2 = canvas_hash(page)
    check(h1 == h2, f"{vp}: None canvas stable")
    print(f"{vp}: overlay redraw ms np={np_time:.2f} unseen={unseen_time:.2f} none={none_time:.2f}")


def check_viewport(browser, base, vp, w, hh, height, audit, block):
    page_errors = []
    page = browser.new_page(viewport={"width": w, "height": hh}, color_scheme="dark")
    page.on("console", lambda m: m.type == "error" and page_errors.append(m.text))
    page.on("pageerror", lambda e: page_errors.append(str(e)))
    try:
        page.goto(base + f"/block/{height}?tab=visualize")
        wait_audit_and_grid(page)
        want = expected_tiles(audit, block)
        check_heading_panel(page, vp, audit)
        check_tiles(page, vp, want)
        check_bar(page, vp, audit)
        check_missing_rows(page, vp, audit)
        check_show_all(page, vp, audit)
        check_marks(page, vp, audit)
        check(not page_errors, f"{vp}: console errors {page_errors[:3]}")
        overflow = page.evaluate("document.documentElement.scrollWidth - innerWidth")
        check(overflow <= 0, f"{vp}: horizontal overflow {overflow}px")
    finally:
        page.close()


def run_desktop_mobile(browser, base, height, audit, block):
    for vp, (w, hh) in (("desktop", (1280, 900)), ("mobile", (390, 844))):
        check_viewport(browser, base, vp, w, hh, height, audit, block)


def check_old_block(base, tip):
    page_errors = []
    with sync_playwright() as p:
        browser2 = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            pg = browser2.new_page(viewport={"width": 1280, "height": 900}, color_scheme="dark")
            pg.on("console", lambda m: m.type == "error" and page_errors.append(m.text))
            pg.goto(base + f"/block/{tip - 40}?tab=visualize")
            pg.wait_for_function(
                "document.getElementById('b-grid-canvas') && document.getElementById('b-grid-canvas').dataset.n",
                timeout=15000)
            heading = pg.locator("#b-audit-h")
            panel = pg.locator("#b-audit")
            check(heading.evaluate("el => el.hidden"), "old block: audit heading hidden")
            check(panel.evaluate("el => el.hidden"), "old block: audit panel hidden")
            check(pg.locator('[data-k]').count() == 0, "old block: no audit tiles")
            check(not page_errors, f"console errors {page_errors[:3]}")
            overflow = pg.evaluate("document.documentElement.scrollWidth - innerWidth")
            check(overflow <= 0, f"old block: horizontal overflow {overflow}px")
            pg.close()
        finally:
            browser2.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base

    tip = api_json("/api/tip", base)["height"]
    height = tip
    audit = api_json(f"/api/block/{height}/audit", base)
    block = api_json(f"/api/block/{height}", base)
    check(audit is not None, f"tip block {height} should have an audit")

    old = api_json(f"/api/block/{tip - 40}/audit", base)
    check(old is None, f"old block {tip - 40} should have no audit")

    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            run_desktop_mobile(browser, base, height, audit, block)
        finally:
            browser.close()

    check_old_block(base, tip)

    if failures:
        for m in failures[:10]:
            print("FAIL:", m)
        sys.exit(1)
    print("block_audit OK")
    sys.exit(0)


if __name__ == "__main__":
    main()
