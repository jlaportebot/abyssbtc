#!/usr/bin/env python3
"""Playwright check of the home page v2 against scripts/mock-api.py.

  python3 frontend/tests/home_v2.py [--base http://127.0.0.1:8787]

Covers: network strip text + /network link, next-block thumbnail drawn from
the rates-only pack and linked to /mempool, thumbnail + caption inside the viewport at 390 px and
1440 px (no clipping / off-centre push), caption median matches the first
projected-block card's median, no horizontal overflow, no console errors, and
the 8 s exact-fee refetch scheduled after a SSE block event.

The mock broadcasts a block event every 30 s, so the test waits for one (the
tip height changes) then waits ~9 s and confirms /api/blocks was refetched.
Needs `pip install playwright pillow` and a Chromium at /usr/bin/chromium.
"""
import argparse
import io
import json
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
from PIL import Image, ImageChops  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox"]
COLOR_TOLERANCE = 12


def drawn_fraction(png):
    img = Image.open(io.BytesIO(png)).convert("RGB")
    background = Image.new("RGB", img.size, img.getpixel((2, 2)))
    diff = ImageChops.difference(img, background).convert("L").point(lambda v: 255 if v > COLOR_TOLERANCE else 0)
    return sum(1 for v in diff.tobytes() if v) / (img.width * img.height)


def collect_errors(page):
    errors = []
    page.on("console", lambda m: m.type == "error" and errors.append(m.text))
    page.on("pageerror", lambda e: errors.append(str(e)))
    return errors


def fetch_json(path):
    with urllib.request.urlopen(path, timeout=20) as r:
        return json.loads(r.read())


def median_from_caption(cap):
    m = re.search(r"~([\d.]+) sat/vB median", cap)
    assert m, f"caption has no median rate: {cap!r}"
    return m.group(1)


def check_median(page, base, cap, width):
    """Caption median equals the first projected tile's text, which is the API value as shown."""
    card = page.inner_text(".blk.next[title='Projected block 1'] em").lstrip("~")
    assert median_from_caption(cap) == card, \
        f"{width}px: caption median {median_from_caption(cap)!r} != card median {card!r}"
    served = fetch_json(base + "/api/mempool")["projected_blocks"][0]["median_fee_rate"]
    half_step = 0.5 * 10 ** -len(card.partition(".")[2])
    assert float(card) > 0 or served == 0, f"{width}px: rate {served} shown as {card!r}"
    assert abs(float(card) - served) <= half_step + 1e-9, \
        f"{width}px: card median {card!r} is not the served {served}"


def check_viewport(page, base, width):
    """Assert thumbnail + caption placement and median agreement for one viewport."""
    errors = collect_errors(page)
    # Spy on /api/blocks fetches to detect the 8 s post-block refetch.
    page.add_init_script("""
    window.__blockFetchTimes = [];
    const _fetch = window.fetch;
    window.fetch = function(...args) {
      const u = String(args[0] || '');
      if (u.indexOf('/api/blocks') >= 0) {
        window.__blockFetchTimes.push({ t: performance.now(), u: u });
      }
      return _fetch.apply(window, args);
    };
    """)
    page.goto(base + "/")
    page.wait_for_selector("#h-net", timeout=10000)
    page.wait_for_function("document.getElementById('h-grid') && document.getElementById('h-grid').dataset.n",
                           timeout=10000)

    strip = page.inner_text("#h-net")
    assert "H/s" in strip, f"{width}px: network strip lacks hashrate: {strip!r}"
    assert "%" in strip, f"{width}px: network strip lacks retarget %: {strip!r}"
    assert re.search(r"halving", strip, re.I), f"{width}px: network strip lacks halving: {strip!r}"
    assert page.query_selector("a#h-net[href='/network']") is not None, f"{width}px: network strip does not link to /network"

    g = page.query_selector("#h-grid")
    assert g is not None, f"{width}px: thumbnail canvas missing"
    gw = page.evaluate("document.getElementById('h-grid').getBoundingClientRect().width")
    panel_w = page.evaluate("document.getElementById('h-proj').clientWidth")
    assert gw <= panel_w, f"{width}px: home grid is {gw:.0f} px wide, wider than its panel ({panel_w})"
    n = int(page.evaluate("document.getElementById('h-grid').dataset.n"))
    mp_n = fetch_json(base + "/api/mempool")["projected_blocks"][0]["n_tx"]
    assert abs(n - min(mp_n, 6000)) <= max(50, mp_n // 20), f"{width}px: thumbnail drew {n} txs vs next block {mp_n}"
    colours = page.evaluate("""() => {
      const c = document.getElementById('h-grid');
      const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      const s = new Set();
      for (let i = 0; i < d.length; i += 4 * 29) s.add(d[i] << 16 | d[i + 1] << 8 | d[i + 2]);
      return s.size;
    }""")
    assert colours >= 4, f"{width}px: thumbnail looks blank"
    assert page.query_selector("a#h-grid-link[href='/mempool']") is not None, f"{width}px: thumbnail is not a link to /mempool"
    cap = page.inner_text("#h-grid-cap")
    assert "txs" in cap and "sat/vB" in cap, f"{width}px: caption missing txs/sat/vB: {cap!r}"

    # Thumbnail + caption must lie inside the viewport; caption must not clip.
    inside = page.evaluate("""() => {
      const g = document.getElementById('h-grid');
      const c = document.getElementById('h-grid-cap');
      const gb = g.getBoundingClientRect();
      const cb = c.getBoundingClientRect();
      return { gx: gb.x, gw: gb.width, cx: cb.x, cw: cb.width, csw: c.scrollWidth, ccw: c.clientWidth, vw: innerWidth };
    }""")
    assert inside["gx"] >= 0 and inside["gx"] + inside["gw"] <= inside["vw"], \
        f"{width}px: thumbnail outside viewport: {inside}"
    assert inside["cx"] >= 0 and inside["cx"] + inside["cw"] <= inside["vw"], \
        f"{width}px: caption outside viewport: {inside}"
    assert inside["csw"] <= inside["ccw"], \
        f"{width}px: caption scrollWidth {inside['csw']} > clientWidth {inside['ccw']} (clipped)"

    check_median(page, base, cap, width)

    overflow = page.evaluate("document.documentElement.scrollWidth - innerWidth")
    assert overflow <= 0, f"{width}px: horizontal overflow {overflow}px"
    assert not errors, f"{width}px: console errors: {errors[:3]}"

    # 8 s exact-fee refetch after a block event: wait for the tip to change,
    # then confirm /api/blocks is refetched roughly 8 s later.
    initial_height = page.inner_text("#h-ribbon .mined b")
    page.wait_for_function("h => document.querySelector('#h-ribbon .mined b').textContent !== h",
                           arg=initial_height, timeout=45000)
    t_block = page.evaluate("performance.now()")
    page.wait_for_timeout(9000)
    fetch_times = page.evaluate("window.__blockFetchTimes")
    refetch = [ft for ft in fetch_times if ft["t"] > t_block + 7000]
    assert refetch, f"{width}px: no /api/blocks refetch ~8 s after block event: {fetch_times}"
    return round(refetch[0]["t"] - t_block)


def check_leave_with_queued_flush(browser, base):
    """A live update queued for the next frame must not touch the page that replaced home."""
    page = browser.new_page()
    page.goto(base + "/")
    page.wait_for_selector("#h-count", timeout=20000)
    page.wait_for_timeout(1500)
    page.evaluate("() => { window.__raf = []; window.requestAnimationFrame = (f) => window.__raf.push(f); }")
    page.wait_for_function("window.__raf.length > 0", timeout=20000, polling=200)
    page.evaluate("() => { window.__held = window.__raf.splice(0); }")
    page.click("nav a[href='/network']")
    page.wait_for_selector("#nb-win", timeout=20000)
    page.evaluate("() => window.__held.forEach((f) => f(performance.now()))")
    page.close()


THUMB_PATH = "/api/mempool/blocks/0/txs.bin"
HEADER_BYTES, SLIM_TX_BYTES, FULL_TX_BYTES = 16, 8, 40
DECODE_SLIM = """async (url) => {
  const { decodeAbtx } = await import('/assets/lib/abtx.js');
  const a = decodeAbtx(await (await fetch(url)).arrayBuffer());
  try { a.txidHex(0); return 'read a txid that was not sent'; } catch { return `${a.n}`; }
}"""


def status_of(url):
    try:
        with urllib.request.urlopen(url, timeout=20) as r:
            return r.status
    except urllib.error.HTTPError as e:
        return e.code


def thumb_picture(browser, base, route=None):
    """The thumbnail's pixels, and the (query, bytes) of every pack the page fetched."""
    page = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
    seen = []
    page.on("response", lambda r: THUMB_PATH in r.url and seen.append((r.url.partition("?")[2], len(r.body()))))
    if route:
        page.route(f"**{THUMB_PATH}*", route)
    page.goto(base + "/")
    page.wait_for_selector("#h-grid[data-n]", timeout=20000)
    page.wait_for_load_state("load")
    picture = page.evaluate("document.getElementById('h-grid').toDataURL()")
    page.close()
    return picture, seen


def check_slim_thumbnail(browser, base):
    """Home asks for rates only (16 + 8 n bytes) and draws what the whole list would draw."""
    with urllib.request.urlopen(base + THUMB_PATH, timeout=20) as r:
        full = r.read()
    n = int.from_bytes(full[8:12], "little")
    assert len(full) == HEADER_BYTES + FULL_TX_BYTES * n, f"full pack: {len(full)} bytes for {n}"
    slim_picture, seen = thumb_picture(browser, base)
    assert seen == [("only=rates", HEADER_BYTES + SLIM_TX_BYTES * n)], f"thumbnail fetched {seen}, n={n}"
    whole = lambda route: route.fulfill(body=full, content_type="application/octet-stream")
    full_picture, _ = thumb_picture(browser, base, whole)
    assert slim_picture == full_picture, "the thumbnail differs from the one drawn from the whole list"
    page = browser.new_page()
    page.goto(base + "/")
    assert page.evaluate(DECODE_SLIM, THUMB_PATH + "?only=rates") == str(n)
    page.close()
    bad = ("?only=rates&with=values", "?only=vsize")
    assert [status_of(base + THUMB_PATH + q) for q in bad] == [400, 400], "bad only= accepted"
    height = fetch_json(base + "/api/tip")["height"] - 3
    assert status_of(f"{base}/api/block/{height}/txs.bin?only=rates") == 400, "a block list took only="
    return {"n": n, "full_bytes": len(full), "slim_bytes": seen[0][1]}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base
    results = {}
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)

        # ---- desktop -------------------------------------------------------
        page = browser.new_page(viewport={"width": 1440, "height": 900}, color_scheme="dark")
        results["block_refetch_ms_desktop"] = check_viewport(page, base, 1440)
        results["console_errors_desktop"] = []
        page.close()

        # ---- mobile --------------------------------------------------------
        page = browser.new_page(viewport={"width": 390, "height": 844}, color_scheme="dark")
        results["block_refetch_ms_mobile"] = check_viewport(page, base, 390)
        results["console_errors_mobile"] = []
        page.close()
        check_leave_with_queued_flush(browser, base)
        results["thumbnail"] = check_slim_thumbnail(browser, base)
        browser.close()

    print(json.dumps(results, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
