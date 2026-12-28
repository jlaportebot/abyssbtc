#!/usr/bin/env python3
"""Playwright verification of the address overview charts and unspent buckets against scripts/mock-api.py.

  python3 frontend/tests/address_insights.py --base http://127.0.0.1:8787

Needs `pip install playwright` and a Chromium at /usr/bin/chromium.
"""
import argparse
import json
import sys
import time
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]
VALUE_EDGES = [10_000, 100_000, 1_000_000, 10_000_000, 100_000_000]
AGE_EDGES = [144, 1008, 4320, 52_560]
failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def get(path, base):
    with urllib.request.urlopen(base + path, timeout=60) as r:
        return json.loads(r.read())


def all_rows(base, addr):
    rows, before = [], None
    while True:
        q = f"/api/address/{addr}/txs?limit=100" + ("" if before is None else f"&before={before}")
        page = get(q, base)
        rows += page["txs"]
        before = page.get("next_before")
        if before is None:
            return rows


def months_between(t0, t1):
    a, b = time.gmtime(t0), time.gmtime(t1)
    return (b.tm_year - a.tm_year) * 12 + (b.tm_mon - a.tm_mon) + 1


def table_rows(page, tid):
    return page.evaluate(
        """(tid) => Array.from(document.querySelectorAll('#' + tid + ' tr[data-count]')).map((tr) => ({
        count: Number(tr.dataset.count),
        value: Number(tr.dataset.value),
        share: parseFloat((tr.textContent.match(/([0-9]+(?:\\.[0-9]+)?)\\s*%/) || [null, 'NaN'])[1])
    }))""", tid,
    )


def expect_buckets(tables, utxos, tip, label):
    by_value = [0] * 6
    for u in utxos:
        by_value[sum(1 for e in VALUE_EDGES if u["value"] >= e)] += 1
    ok_age = False
    for t in (tip, tip - 1, tip + 1):
        by_age = [0] * 6
        for u in utxos:
            k = 5 if u.get("height") is None else sum(1 for e in AGE_EDGES if t - u["height"] + 1 >= e)
            by_age[k] += 1
        ok_age = ok_age or [r["count"] for r in tables["age"]] == by_age
    check(ok_age, f"{label}: age buckets do not match utxos at tip {tip}")
    check([r["count"] for r in tables["value"]] == by_value, f"{label}: value buckets {[r['count'] for r in tables['value']]} != {by_value}")
    for name in ("value", "age"):
        t = tables[name]
        check(len(t) == 6, f"{label}: {name} table has {len(t)} bucket rows, want 6")
        check(sum(r["count"] for r in t) == len(utxos), f"{label}: {name} counts sum {sum(r['count'] for r in t)} != {len(utxos)} UTXOs")
        check(sum(r["value"] for r in t) == sum(u["value"] for u in utxos), f"{label}: {name} values do not sum to the UTXO total")
        shares = [r["share"] for r in t]
        check(abs(sum(shares) - 100) <= 0.2 or not utxos, f"{label}: {name} shares sum to {sum(shares)}")


def hooks(page):
    return page.evaluate(
        "() => { const b = document.getElementById('a-bal').dataset, f = document.getElementById('a-flow').dataset;"
        " return { n: +b.n, first: +b.first, last: +b.last, final: +b.final, months: +f.months,"
        " cap: (document.getElementById('a-bal-cap') || {}).textContent || '' }; }"
    )


def open_overview(page, base, addr):
    """The overview loads the history behind its charts; flows and exposure wait for their tabs."""
    reqs = []
    page.on("request", lambda r: reqs.append(r.url))
    t0 = time.time()
    page.goto(f"{base}/address/{addr}")
    page.wait_for_function(
        "() => { const b = document.getElementById('a-bal');"
        " return document.querySelector('#a-status[data-complete=true]') && b && b.dataset.n"
        " && document.getElementById('a-bal-cap').textContent.startsWith('Complete')"
        " && document.querySelectorAll('#a-utxo-age tr[data-count]').length; }",
        timeout=90000,
    )
    early = [u for u in reqs if "/flows" in u or "/exposure" in u]
    check(not early, f"{addr}: other tabs' data fetched by the overview: {early[:3]}")
    return time.time() - t0


def check_address(page, base, addr, caption_contains, strict=False):
    info = get(f"/api/address/{addr}", base)
    rows = all_rows(base, addr)
    conf = [r for r in rows if r.get("height") is not None]
    utxos = get(f"/api/address/{addr}/utxos", base)
    tip = get("/api/tip", base)["height"]
    h = hooks(page)
    check(h["final"] == info["confirmed"]["balance"],
          f"{addr}: final balance {h['final']} != confirmed {info['confirmed']['balance']}")
    if strict:
        check(h["n"] == len(conf) + 2, f"{addr}: balance points {h['n']} != {len(conf)} confirmed rows + 2")
        check(h["first"] == min(r["time"] for r in conf) - 1, f"{addr}: first x {h['first']}")
        check(h["months"] == months_between(min(r["time"] for r in conf), max(r["time"] for r in conf)),
              f"{addr}: {h['months']} months drawn, want {months_between(min(r['time'] for r in conf), max(r['time'] for r in conf))}")
    else:
        check(h["n"] >= 2, f"{addr}: balance points {h['n']} < 2")
    check(abs(h["last"] - time.time()) < 900, f"{addr}: last x {h['last']} is not now")
    check(caption_contains in h["cap"], f"{addr}: caption missing {caption_contains!r}: {h['cap']!r}")
    expect_buckets({"value": table_rows(page, "a-utxo-value"), "age": table_rows(page, "a-utxo-age")},
                   utxos, tip, addr)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()
    base = args.base
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        try:
            for vp, (w, h) in (("desktop", (1440, 900)), ("mobile", (390, 844))):
                page = browser.new_page(viewport={"width": w, "height": h}, color_scheme="dark")
                errors = []
                page.on("console", lambda m: m.type == "error" and failures.append(f"{vp}: console: {m.text}"))
                page.on("pageerror", lambda e: failures.append(f"{vp}: pageerror: {e}"))

                took = open_overview(page, base, fx.BUSY)
                check_address(page, base, fx.BUSY, "Complete history", strict=True)
                open_overview(page, base, fx.PARTIAL)
                check_address(page, base, fx.PARTIAL, "Complete history")
                rand = fx.make_address("addr-insights-random", "p2tr")
                open_overview(page, base, rand)
                check_address(page, base, rand, "Complete history")

                if vp == "mobile":
                    overflow = page.evaluate("document.documentElement.scrollWidth - innerWidth")
                    check(overflow <= 1, f"mobile: horizontal overflow {overflow}px")
                print(f"{vp}: busy overview complete {took:.1f}s after navigation", flush=True)
                page.close()
        finally:
            browser.close()
    if failures:
        for m in failures[:10]:
            print("FAIL:", m)
        sys.exit(1)
    print("address_insights OK")
    sys.exit(0)


if __name__ == "__main__":
    main()
