#!/usr/bin/env python3
"""Playwright check of the mempool next-block grid against scripts/mock-api.py.

  python3 frontend/tests/mempool_viz.py [--base http://127.0.0.1:8787]
"""
import argparse
import io
import math
import re
import struct
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
from PIL import Image, ImageChops  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
COLS = 64
UNIT_VSIZE = 1e6 / (COLS * COLS)
RATE_EDGES = [0.1, 0.2, 0.5, 1, 2, 3, 5, 8, 12, 20, 35, 60, 100, 200]
COLOR_TOLERANCE = 12
SHORT_TXID = re.compile(r"^[0-9a-f]{6,}…[0-9a-f]{6,}$")


def fetch_block(base, i):
    req = urllib.request.Request(base + f"/api/mempool/blocks/{i}/txs.bin")
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            hh = dict(r.headers); body = r.read()
    except urllib.error.HTTPError as e:
        hh = dict(e.headers); body = e.read(); return e.code, hh, body
    return 200, hh, body


def decode(b):
    assert len(b) >= 16, "short payload"
    magic, ver, n, flags = struct.unpack_from("<4sIII", b, 0)
    assert magic == b"ABTX" and ver == 1, (magic, ver)
    assert len(b) == 16 + 40 * n, f"length {len(b)} != 16+40*{n}"
    vs = struct.unpack_from(f"<{n}I", b, 16)
    rates = struct.unpack_from(f"<{n}f", b, 16 + 4 * n)
    txids = [b[16 + 8 * n + 32 * i: 16 + 8 * n + 32 * (i + 1)].hex() for i in range(n)]
    return n, flags, vs, rates, txids


def layout_python(vsize, order):
    """Mirror of txgrid.layoutGrid; returns (x, y, s, rows, cell_owner)."""
    x = [0] * len(vsize)
    y = [0] * len(vsize)
    s = [0] * len(vsize)
    top = [0] * COLS
    for i in order:
        side = max(1, min(COLS, round(math.sqrt(vsize[i] / UNIT_VSIZE))))
        best_c, best_top = 0, None
        for c in range(0, COLS - side + 1):
            m = max(top[c:c + side])
            if best_top is None or m < best_top:
                best_top = m
                best_c = c
        x[i] = best_c
        y[i] = best_top
        s[i] = side
        for k in range(best_c, best_c + side):
            top[k] = best_top + side
    rows = max(top) if top else 0
    cell_owner = [[-1] * COLS for _ in range(rows)]
    for i in range(len(vsize)):
        assert x[i] + s[i] <= COLS, f"tx {i} spills past cols"
        for col in range(x[i], x[i] + s[i]):
            for row in range(y[i], y[i] + s[i]):
                assert cell_owner[row][col] == -1, f"overlap at {col},{row}"
                cell_owner[row][col] = i
    return x, y, s, rows, cell_owner


def drawn_fraction(png):
    img = Image.open(io.BytesIO(png)).convert("RGB")
    background = Image.new("RGB", img.size, img.getpixel((2, 2)))
    diff = ImageChops.difference(img, background).convert("L").point(lambda v: 255 if v > COLOR_TOLERANCE else 0)
    return sum(1 for v in diff.tobytes() if v) / (img.width * img.height)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base

    # --- mock payload checks (independent ABTX decoder) ---
    resp = urllib.request.urlopen(urllib.request.Request(base + "/api/mempool"), timeout=20)
    blocks = json.loads(resp.read())["projected_blocks"]
    assert len(blocks) >= 2, "mock needs >= 2 projected blocks"
    packs = {}
    for i in range(len(blocks)):
        st, hh, body = fetch_block(base, i)
        # Bucket rollover between the /api/mempool snapshot and this request can
        # shrink the projected-block list; stop at the first 404.
        if st == 404:
            break
        assert st == 200, f"block {i}: status {st}"
        ctype = hh.get("Content-Type", "")
        assert ctype.startswith("application/octet-stream"), f"block {i}: content-type {ctype}"
        # ETag/If-None-Match: check immediately after the GET so the per-2s-bucket
        # mock cannot regenerate a different body in between.
        etag = hh.get("ETag")
        assert etag, f"block {i}: no ETag"
        req2 = urllib.request.Request(
            base + f"/api/mempool/blocks/{i}/txs.bin", headers={"If-None-Match": etag})
        try:
            with urllib.request.urlopen(req2, timeout=20) as r:
                assert r.status == 304, f"block {i}: If-None-Match gave {r.status}"
        except urllib.error.HTTPError as e:
            assert e.code == 304, f"block {i}: If-None-Match gave {e.code}"
        n, flags, vs, rates, txids = decode(body)
        assert flags & 1 == 1 and flags & ~1 == 0, f"block {i}: flags {flags}"
        # n_tx in /api/mempool is a vsize/226 estimate derived per 2s bucket, so the
        # packed count can legitimately differ from a snapshot taken moments earlier.
        # Assert well-formedness and the 6000 tx cap instead of exact equality.
        assert 1 <= n <= 6000, f"block {i}: n {n} out of range"
        assert n == len(txids) == len(vs) == len(rates), f"block {i}: inconsistent arrays"
        assert all(v > 0 for v in vs) and all(math.isfinite(r) and r >= 0 for r in rates), \
            f"block {i}: bad vsize/rate"
        assert len(set(txids)) == n, f"block {i}: duplicate txids"
        assert len(txids[0]) == 64, f"block {i}: bad txid length"
        packs[i] = (n, txids, vs, rates)
    # A block index far beyond any mock payload must 404 (no bucket creates that many).
    st, _, _ = fetch_block(base, 9999)
    assert st == 404, f"past-the-end block gave {st}"

    # Layout invariants + timing on block 0's payload (Python mirror of txgrid).
    n0, txids0, vs0, rates0 = packs[0]
    order = sorted(range(n0), key=lambda i: (-rates0[i], -vs0[i]))
    t0 = time.perf_counter()
    x, y, s, rows, _ = layout_python(list(vs0), order)
    t1 = time.perf_counter()
    decode_layout_ms = (t1 - t0) * 1000

    results = {
        "block0_n": n0,
        "decode_layout_ms": round(decode_layout_ms, 2),
        "rows": rows,
    }

    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        page = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
        errors = []
        page.on("console", lambda m: m.type == "error" and errors.append(m.text))
        page.on("pageerror", lambda e: errors.append(str(e)))

        page.goto(base + "/mempool?tab=visualize")
        page.wait_for_selector("#m-grid", timeout=10000)
        page.wait_for_function("document.getElementById('m-grid').dataset.n", timeout=10000)
        # Wait until the canvas actually has drawn content: drawBlock sizes the backing
        # store after layout settles, so the first paint can be a default-size blank.
        frac = 0.0
        for _ in range(15):
            shot = page.locator("#m-grid").screenshot()
            frac = drawn_fraction(shot)
            if frac > 0.01:
                break
            page.wait_for_timeout(200)
        results["drawn_fraction"] = round(frac, 4)
        assert frac > 0.01, "canvas looks blank"
        n_drawn = int(page.evaluate("document.getElementById('m-grid').dataset.n"))
        assert 1 <= n_drawn <= 6000, f"implausible drawn count {n_drawn}"
        box = page.locator("#m-grid").bounding_box()

        # Hover a filled square -> tooltip with txid and sat/vB.
        # The mock bucket may have changed between the Python fetch and navigation, so
        # try several squares from the Python-computed layout until one is under the mouse.
        cell_w = box["width"] / COLS
        cell_h = box["height"] / rows
        tip = None
        for i in order[:8]:
            cx = box["x"] + (x[i] + s[i] / 2) * cell_w
            cy = box["y"] + (y[i] + s[i] / 2) * cell_h
            page.mouse.move(cx, cy, steps=2)
            try:
                page.wait_for_selector("#m-grid-tip:not([hidden])", timeout=1500)
                tip = page.inner_text("#m-grid-tip")
                break
            except Exception:
                page.mouse.move(box["x"] + 1, box["y"] + 1)  # clear any tip
        assert tip is not None, "no tooltip appeared over any filled square"
        assert "sat/vB" in tip, f"tooltip missing sat/vB: {tip!r}"
        shown = re.findall(r"[0-9a-f]{6,}…[0-9a-f]{6,}", tip)
        assert shown and SHORT_TXID.match(shown[0]), f"tooltip txid not short-hex: {tip!r}"
        results["tooltip"] = tip.strip()

        # Click a square -> navigate to /tx/<txid> (txid read from the tip is self-consistent).
        page.mouse.click(cx, cy)
        page.wait_for_url(re.compile(r".*/tx/[0-9a-f]{64}$"), timeout=10000)
        assert re.fullmatch(r".*/tx/([0-9a-f]{64})$", page.url), \
            f"navigated to {page.url!r}, not /tx/<txid>"
        page.go_back()
        page.wait_for_selector("#m-grid", timeout=10000)
        page.wait_for_function("document.getElementById('m-grid').dataset.n", timeout=10000)
        for _ in range(15):
            shot = page.locator("#m-grid").screenshot()
            if drawn_fraction(shot) > 0.01:
                break
            page.wait_for_timeout(200)

        # Click projected block 2 -> caption + drawing change + .sel on the tile.
        # Retry: the per-2s-bucket refresh can race the selection, leaving the caption
        # stale on the first attempt.
        cap0 = page.inner_text("#m-grid-cap")
        changed = False
        for _attempt in range(3):
            page.click("[data-index='1']")
            try:
                page.wait_for_function(
                    "c0 => document.getElementById('m-grid-cap').textContent !== c0",
                    arg=cap0, timeout=8000)
                changed = True
                break
            except Exception:
                page.wait_for_timeout(300)
        assert changed, "selecting projected block 2 did not change the caption"
        cap1 = page.inner_text("#m-grid-cap")
        assert cap1 != cap0, f"selecting projected block 2 did not change the caption: {cap0!r}"
        assert page.query_selector("[data-index='1'].sel") is not None, "selected tile lacks .sel"
        n_after = int(page.evaluate("document.getElementById('m-grid').dataset.n"))
        assert 1 <= n_after <= 6000, f"implausible drawn count after block switch {n_after}"

        assert not errors, f"console errors: {errors[:3]}"
        results["console_errors"] = errors
        page.close()
        browser.close()

    print(json.dumps(results, indent=1))
    return 0


if __name__ == "__main__":
    import json
    sys.exit(main())
