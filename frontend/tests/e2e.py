#!/usr/bin/env python3
"""Playwright verification against scripts/mock-api.py serving frontend/dist.

  python3 frontend/tests/e2e.py [--base http://127.0.0.1:8787] [--slow http://127.0.0.1:8788]
"""
import argparse
import json
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

SHOTS = Path(__file__).resolve().parent.parent / "screenshots"
VIEWPORTS = {"desktop": (1440, 900), "mobile": (390, 844)}
IGNORED = ()
CB, OPR, SEG = (fx.txid_of(*fx.SPECIAL[k]) for k in ("coinbase", "opreturn", "segwit"))

PAGES = [
    ("home", "/", ".cells .v"),
    ("block", "/block/977399?tab=data", "#b-list .vr"),
    ("tx-segwit", f"/tx/{SEG}", ".flow .io"),
    ("tx-coinbase", f"/tx/{CB}", ".flow .io"),
    ("tx-opreturn", f"/tx/{OPR}", ".flow .io"),
    ("address-busy", f"/address/{fx.BUSY}", "#a-newest li"),
    ("address-partial", f"/address/{fx.PARTIAL}", "#a-newest li"),
    ("mempool", "/mempool?tab=data", "#m-recent tbody tr"),
    ("network", "/network", "#n-c-hash"),
    ("search", "/search?q=977398", "#b-sum"),
    ("trace", f"/trace/{SEG}", "#graph"),
]


def check_pages(browser, base, results):
    SHOTS.mkdir(exist_ok=True)
    for vp, (w, h) in VIEWPORTS.items():
        ctx = browser.new_context(viewport={"width": w, "height": h}, color_scheme="dark")
        page = ctx.new_page()
        errors = []
        page.on("console", lambda m: m.type == "error" and not any(i in (m.location.get("url") or "") for i in IGNORED) and errors.append(m.text))
        page.on("pageerror", lambda e: errors.append(str(e)))
        for name, path, sel in PAGES:
            page.goto(base + path)
            page.wait_for_selector(sel, timeout=8000)
            if name == "address-partial":
                page.wait_for_selector("#a-status[data-complete=true]", timeout=8000)
            if name == "trace":
                page.wait_for_function("document.querySelector('#graph canvas, #graph .gmsg')")
            page.wait_for_timeout(250)
            overflow = page.evaluate("document.documentElement.scrollWidth - innerWidth")
            if overflow > 0:
                errors.append(f"{name}@{vp}: horizontal overflow {overflow}px")
            page.screenshot(path=str(SHOTS / f"{name}-{vp}.png"), full_page=name not in ("block", "address-busy"))
        if vp == "desktop":
            page.goto(base + "/")
            page.click("#theme")
            page.click("#unit")
            page.wait_for_timeout(300)
            page.screenshot(path=str(SHOTS / "home-desktop-light-btc.png"))
            page.goto(base + f"/tx/{SEG}?tab=data")
            page.click("#t-hex-btn")
            page.wait_for_selector(".hex")
        results[f"console_errors_{vp}"] = errors
        ctx.close()


def canvas_variance(page, cid):
    return page.evaluate(
        "(id) => {"
        "const c = document.getElementById(id);"
        "if (!c) return null;"
        "const x = c.getContext('2d');"
        "const w = c.width, h = c.height, d = x.getImageData(0, 0, w, h).data;"
        "let n = 0, mean = 0;"
        "for (let i = 0; i < d.length; i += 4) { mean += d[i]; n++; }"
        "mean /= n;"
        "let v = 0;"
        "for (let i = 0; i < d.length; i += 4) { v += (d[i] - mean) ** 2; }"
        "return v / n;"
        "}",
        cid,
    )


def check_network(browser, base, results):
    for vp, (w, h) in VIEWPORTS.items():
        ctx = browser.new_context(viewport={"width": w, "height": h}, color_scheme="dark")
        page = ctx.new_page()
        errors = []
        page.on("console", lambda m: m.type == "error" and not any(i in (m.location.get("url") or "") for i in IGNORED) and errors.append(m.text))
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto(base + "/network")
        page.wait_for_selector("#n-c-hash", timeout=8000)
        page.wait_for_timeout(300)
        text = page.text_content("body") or ""
        if "H/s" not in text:
            errors.append(f"network@{vp}: tile missing H/s")
        if "%" not in text:
            errors.append(f"network@{vp}: tile missing %")
        for cid in ("n-c-hash", "n-c-diff", "n-c-adj", "n-c-btime"):
            var = canvas_variance(page, cid)
            if var is None or var < 1:
                errors.append(f"network@{vp}: canvas {cid} blank (variance {var})")
        # hover middle of hashrate canvas
        box = page.locator("#n-c-hash").bounding_box()
        if box:
            page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
            page.wait_for_timeout(200)
            info = page.evaluate(
                "() => {"
                "const c = document.getElementById('n-c-hash');"
                "const ro = c.nextElementSibling;"
                "return { hover: c.dataset.hover || '', readout: (ro && ro.textContent) || '' };"
                "}"
            )
            if not info.get("hover"):
                errors.append(f"network@{vp}: hover did not set data-hover")
            if not info.get("readout"):
                errors.append(f"network@{vp}: hover readout empty")
        # clicking All changes the hashrate canvas
        before = canvas_variance(page, "n-c-hash")
        page.click('#n-range [data-v="all"]')
        page.wait_for_timeout(300)
        after = canvas_variance(page, "n-c-hash")
        if before is not None and after is not None and abs(before - after) < 1:
            errors.append(f"network@{vp}: clicking All did not change hashrate canvas")
        results[f"network_errors_{vp}"] = errors
        ctx.close()


def fcp(browser, base, results):
    vals = []
    for _ in range(3):
        ctx = browser.new_context(viewport={"width": 1440, "height": 900})
        page = ctx.new_page()
        page.goto(base + "/")
        page.wait_for_selector(".cells .v")
        vals.append(page.evaluate("performance.getEntriesByName('first-contentful-paint')[0].startTime"))
        ctx.close()
    results["fcp_ms_cold"] = [round(v, 1) for v in vals]


NAV_JS = """([sel, ready]) => new Promise((resolve) => {
  const app = document.getElementById('app');
  const a = document.querySelector(sel);
  const t0 = performance.now();
  let skel = null;
  const mo = new MutationObserver(() => {
    if (skel === null && app.querySelector('.skel')) skel = performance.now() - t0;
    if (app.querySelector(ready) && !app.querySelector('.skel-page')) {
      mo.disconnect();
      const dom = performance.now() - t0;
      requestAnimationFrame(() => resolve({ dom_ms: Math.round(dom * 10) / 10, render_ms: Math.round((performance.now() - t0) * 10) / 10, skeleton_ms: skel }));
    }
  });
  mo.observe(app, { childList: true, subtree: true });
  a.click();
})"""


def hover_then_nav(page, link_sel, ready, wait_ms):
    page.hover(link_sel)
    page.wait_for_timeout(wait_ms)
    return page.evaluate(NAV_JS, [link_sel, ready])


def navigation(browser, base, key, wait_ms, results):
    ctx = browser.new_context(viewport={"width": 1440, "height": 900})
    page = ctx.new_page()
    page.add_init_script("""window.__cls=0;new PerformanceObserver(l=>{for(const e of l.getEntries())if(!e.hadRecentInput)window.__cls+=e.value}).observe({type:'layout-shift',buffered:true});""")
    page.goto(base + "/")
    page.wait_for_selector("#h-blocks tbody tr")
    out = {}
    out["home_to_block"] = hover_then_nav(page, "#h-blocks tbody tr:nth-child(2) a", "#b-list .vr", wait_ms)
    page.click("#tab-data")
    page.wait_for_timeout(100)
    out["block_to_tx"] = hover_then_nav(page, "#b-list .vr:nth-child(5) a.c-id", ".flow .io", wait_ms)
    page.wait_for_timeout(100)
    out["tx_to_address"] = hover_then_nav(page, ".flow .who a.addr", "#a-newest li, #a-status", wait_ms)
    out["cls_total"] = page.evaluate("window.__cls")
    results[key] = out
    ctx.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    ap.add_argument("--slow", default="http://127.0.0.1:8788")
    args = ap.parse_args()
    results = {}
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=["--no-sandbox"])
        check_pages(browser, args.base, results)
        check_network(browser, args.base, results)
        fcp(browser, args.base, results)
        navigation(browser, args.base, "nav_warm", 250, results)
        navigation(browser, args.slow, "nav_latency300_hover", 450, results)
        navigation(browser, args.slow, "nav_latency300_cold", 0, results)
        browser.close()
    print(json.dumps(results, indent=1))
    bad = results["console_errors_desktop"] + results["console_errors_mobile"]
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
