#!/usr/bin/env python3
"""A block known only from its header (no transactions yet) shows dashes, not zeros, and fills in.

  python3 frontend/tests/header_blocks.py --base http://127.0.0.1:8787
"""
import copy
import csv
import io
import re
import sys

from marketkit import FAKE_EVENTS, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

LOAD_MS = 30_000
LIST = re.compile(r"/api/blocks\?limit=\d+$")


def bare(block):
    """The block as the server lists it before its data has loaded."""
    out = copy.deepcopy(block)
    out.update(tx_count=0, size=0, weight=0)
    for key in ("stats", "pool"):
        out.pop(key, None)
    return out


def late(first, then):
    """Answers `first` once, then `then`: the block's data arrives between the two."""
    served = []

    def handle(route):
        route.fulfill(json=then if served else first)
        served.append(route.request.url)

    return handle


def listed(base, limit):
    blocks = fetch(base, f"/api/blocks?limit={limit}")
    return blocks, [bare(blocks[0]), *blocks[1:]]


def texts(page, selector):
    return page.eval_on_selector_all(selector, "els => els.map(e => e.textContent.trim())")


def home(browser, base):
    real, early = listed(base, 12)
    page = open_page(browser, base, "/", init=FAKE_EVENTS, routes=[(LIST, late(early, real))])
    page.wait_for_selector(".c-txs", timeout=WAIT_MS)
    row = [texts(page, f"tbody tr:first-child td.{c}")[0] for c in ("c-txs", "c-full")]
    check(row == ["– txs", "–"], f"home table: {row}")
    check(texts(page, "tbody tr:first-child td")[3] == "–", f"home size: {texts(page, 'tbody tr:first-child td')}")
    tile = texts(page, ".blk.mined > span")[0]
    check(tile == "– txs", f"home tile: {tile!r}")
    miners = [texts(page, s)[0] for s in ("tbody tr:first-child td.c-pool", ".blk.mined > span:last-of-type")]
    check(miners == ["–", "–"], f"home miner: {miners}")
    want = f"{real[0]['tx_count']:,} txs"
    page.wait_for_function("(w) => document.querySelector('.blk.mined > span').textContent === w", arg=want, timeout=LOAD_MS)
    finish(page, "home")


def cells(page, *labels):
    return [texts(page, f"#bl-table tbody tr:first-child td[data-label='{label}']")[0] for label in labels]


def blocks(browser, base):
    real, early = listed(base, 50)
    page = open_page(browser, base, "/blocks", init=FAKE_EVENTS, routes=[(LIST, late(early, real))])
    page.wait_for_selector("#bl-table tbody tr", timeout=WAIT_MS)
    got = cells(page, "Pool", "Txs", "Size", "Fullness")
    check(got == ["–"] * 4, f"blocks row: {got}")
    mean = sum(b["weight"] for b in early[1:]) / len(early[1:]) / 4e4
    kpi = page.inner_text("#bl-kpis")
    check(f"{mean:.1f}" in kpi, f"average fullness should be {mean:.1f}: {kpi!r}")
    rows = list(csv.DictReader(io.StringIO(saved(page, "#bl-export [data-export=csv]"))))
    got = [rows[0][k] for k in ("tx_count", "size_bytes", "weight_wu")]
    check(got == ["", "", ""], f"CSV cells of an unloaded block: {got}")
    want = f"{real[0]['tx_count']:,}"
    page.wait_for_function(
        "(w) => document.querySelector(\"#bl-table tbody tr td[data-label='Txs']\").textContent.trim() === w",
        arg=want, timeout=LOAD_MS)
    finish(page, "blocks")


def block_page(browser, base):
    real = next(b for b in fetch(base, "/api/blocks?limit=20")[3:] if "stats" in b)
    url = f"/api/block/{real['height']}"
    page = open_page(browser, base, f"/block/{real['height']}", init=FAKE_EVENTS,
                     routes=[("**" + url, late(bare(real), real))])
    page.wait_for_selector("#b-kpi .cell", timeout=WAIT_MS)
    values = texts(page, "#b-kpi .cell .v")[:3]
    check(values == ["–", "–", "–"], f"block tiles: {values}")
    page.click("#tab-visualize")
    caption = page.inner_text("#b-grid-cap")
    check("0 txs" not in caption and "0.00" not in caption, f"map caption: {caption!r}")
    page.wait_for_function("(w) => document.querySelector('#b-kpi .v').textContent.trim() === w",
                           arg=f"{real['tx_count']:,}", timeout=LOAD_MS)
    check(f"{real['tx_count']:,} txs" in page.inner_text("#b-grid-cap"), page.inner_text("#b-grid-cap"))
    finish(page, "block page")


if __name__ == "__main__":
    sys.exit(main("header blocks", plain=(home, blocks, block_page)))
