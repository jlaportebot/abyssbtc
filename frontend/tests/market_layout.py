#!/usr/bin/env python3
"""One title position on every market page, bars and areas that start at zero, short amounts.

  python3 frontend/tests/market_layout.py --base http://127.0.0.1:8787
"""
import sys

from marketkit import DESK, PHONE, WAIT_MS, check, finish, main, open_page

PAGES = ["/mempool", "/network", "/pools", "/labels", "/balances", "/search?q=pool", "/pool/foundry-usa"]
TITLE_TOP = "() => Math.round(document.querySelector('#app h1').getBoundingClientRect().top + scrollY)"
DOMAINS = """async () => {
  const s = await import('/assets/lib/chart-scale.js');
  const low = (kind, ys, opt = {}) => {
    const zero = s.zeroBased([{ kind }], opt.zero);
    return s.yDomain([ys], 0, ys.length - 1, { log: !!opt.log, zero }).domainLo;
  };
  return {
    empty: low('bar', [0, 0]),
    bar: low('bar', [5, 9]), area: low('area', [5, 9]), line: low('line', [5, 9]),
    step: low('step', [5, 9]), logged: low('area', [5, 9], { log: true }), below: low('bar', [-4, 9]),
  };
}"""


SHORT = {
    0: "0 sats", 546: "546 sats", 846_000: "846k sats", 999_499: "999k sats", 999_700: "0.01 BTC",
    1_000_000: "0.01 BTC", 35_000_000: "0.35 BTC", 7_540_000_000: "75.4 BTC",
    99_960_000_000: "1k BTC", 120_000_000_000: "1.2k BTC",
}
SHORT_FORMS = """async (values) => {
  const f = await import('/assets/lib/fmt.js');
  const { setPref } = await import('/assets/lib/prefs.js');
  return ['sats', 'btc'].map((unit) => { setPref('unit', unit); return values.map((v) => f.shortAmount(v)); });
}"""


def short_amounts(browser, base):
    """The same short form in either unit, rounded before the unit is picked."""
    page = open_page(browser, base, "/network")
    page.wait_for_selector("#app h1", timeout=WAIT_MS)
    for got in page.evaluate(SHORT_FORMS, list(SHORT)):
        wrong = {v: g for v, g in zip(SHORT, got) if g != SHORT[v]}
        check(not wrong, f"short amounts: {wrong}")
    finish(page, "short amounts")


def titles(browser, base):
    for size in (DESK, PHONE):
        tops = {}
        for path in PAGES:
            page = open_page(browser, base, path, size)
            page.wait_for_selector("#app h1", timeout=WAIT_MS)
            page.wait_for_function("!document.querySelector('#app .skel')", timeout=WAIT_MS)
            tops[path] = page.evaluate(TITLE_TOP)
            page.close()
        check(len(set(tops.values())) == 1, f"titles @{size[0]} at different heights: {tops}")


def zero_based(browser, base):
    page = open_page(browser, base, "/network")
    page.wait_for_selector("#app h1", timeout=WAIT_MS)
    low = page.evaluate(DOMAINS)
    check(low["bar"] == 0 and low["area"] == 0, f"bars and areas do not start at zero: {low}")
    check(low["line"] > 0 and low["step"] > 0 and low["logged"] > 0, f"line or log scales changed: {low}")
    check(low["empty"] == 0, f"a chart of zeros reaches below zero: {low}")
    check(low["below"] < -4, f"negative bars lost their room: {low}")
    finish(page, "zero based")


if __name__ == "__main__":
    sys.exit(main("market layout", plain=[titles, zero_based, short_amounts], flag="--base"))
