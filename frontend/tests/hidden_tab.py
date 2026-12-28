#!/usr/bin/env python3
"""A hidden tab fetches nothing on live events and catches up once when it is shown again.

  python3 frontend/tests/hidden_tab.py --base http://127.0.0.1:8787
"""
import sys

from marketkit import FAKE_EVENTS, WAIT_MS, answer, check, fetch, finish, main, open_page
import fixtures as fx

# A tab the test can hide, and a clock it can move past the refresh throttles.
HIDEABLE = """const real = Date.now.bind(Date);
Date.now = () => real() + (window.__skew || 0);
Object.defineProperty(document, 'hidden', { get: () => !!window.__hidden });
Object.defineProperty(document, 'visibilityState', { get: () => (window.__hidden ? 'hidden' : 'visible') });
window.__hide = (on) => { window.__hidden = on; document.dispatchEvent(new Event('visibilitychange')); };"""
INIT = FAKE_EVENTS + HIDEABLE
QUIET_MS = 2500
# Longer than every follow-up a live event schedules (statistics are asked for 8 s after a block).
FOLLOW_UP_MS = 10000


def api_path(url):
    return "/api/" + url.partition("/api/")[2]


def settle(pages):
    """Waits until none of the pages has asked for anything for a moment."""
    asked = []
    note = lambda r: "/api/" in r.url and asked.append(r.url)
    for page in pages:
        page.on("request", note)
    for _ in range(20):
        seen = len(asked)
        pages[0].wait_for_timeout(QUIET_MS)
        if len(asked) == seen:
            break
    for page in pages:
        page.remove_listener("request", note)


def live_events(page, base):
    """Two new blocks and three mempool changes."""
    last = fetch(base, "/api/blocks?limit=1")[0]
    mempool = {"count": 1234, "vsize": 2500000, "total_fee": 5000, "min_fee_rate": 3}
    for up in (1, 2):
        page.evaluate("(b) => window.__emit('block', b)", last | {"height": last["height"] + up, "hash": f"{up}" * 64})
    for _ in range(3):
        page.evaluate("(m) => window.__emit('mempool', m)", mempool)


class Tab:
    """A page to be hidden, and the paths it should ask for once it is shown again."""

    def __init__(self, name, path, ready, wanted, routes=(), counted="/api/", once=True):
        self.name, self.path, self.ready, self.wanted, self.routes = name, path, ready, wanted, routes
        self.counted, self.once = counted, once
        self.page, self.asked = None, []

    def open(self, browser, base):
        self.page = open_page(browser, base, self.path, init=INIT, routes=self.routes)
        self.page.wait_for_selector(self.ready, timeout=WAIT_MS)

    def listen(self):
        self.page.on("request", lambda r: self.counted in r.url and self.asked.append(api_path(r.url)))

    def caught_up(self):
        missing = [w for w in self.wanted if not any(a.startswith(w) for a in self.asked)]
        check(not missing, f"{self.name}: did not catch up on {missing}, asked {self.asked}")
        twice = sorted({a for a in self.asked if self.asked.count(a) > 1})
        check(not (self.once and twice), f"{self.name}: asked twice {twice}")
        self.page.errors.clear()  # the made-up blocks exist on no server
        finish(self.page, self.name)


def home_tabs(base):
    # Blocks with their statistics, as a server sends them once computed: nothing left to poll.
    listed = fetch(base, "/api/blocks?limit=12")
    stats = next(b["stats"] for b in listed if "stats" in b)  # the mock omits them at every ninth height
    whole = [b | {"stats": stats} for b in listed]
    bare = [{k: v for k, v in b.items() if k != "stats"} for b in whole[:1]] + whole[1:]
    return [
        Tab("home", "/", "#h-grid[data-n]", ["/api/network", "/api/mempool", "/api/blocks?"],
            routes=[("**/api/blocks?limit=12", answer(json=whole))]),
        # Home polls for statistics it lacks: not while hidden, and again afterwards.
        Tab("home awaiting statistics", "/", "#h-grid[data-n]", ["/api/blocks?"], counted="/api/blocks?", once=False,
            routes=[("**/api/blocks?limit=12", answer(json=bare))]),
    ]


def list_tabs():
    return [
        Tab("blocks", "/blocks", "#bl-table tbody tr", ["/api/blocks"]),
        Tab("mempool", "/mempool", "#m-hist[data-series]", ["/api/mempool", "/api/fees"]),
        Tab("network", "/network", "#nb-win", ["/api/network"]),
        Tab("pools", "/pools", "h1", []),
    ]


def detail_tabs(base):
    height = fetch(base, "/api/tip")["height"] - 3
    bare = fetch(base, f"/api/block/{height}") | {"stats": None}
    txid = fetch(base, "/api/mempool/recent?limit=1")[0]["txid"]
    return [
        Tab("block", f"/block/{height}", "#b-conf", [f"/api/block/{height}"],
            routes=[(f"**/api/block/{height}", answer(json=bare))]),
        Tab("address", f"/address/{fx.BUSY}", "[role=tab]", [f"/api/address/{fx.BUSY}"]),
        Tab("tx", f"/tx/{txid}", "#t-pending", [f"/api/tx/{txid}"]),
    ]


def hidden_then_shown(browser, base):
    """Nothing is asked for while hidden; on return the wanted paths are, none twice. All tabs wait together."""
    tabs = home_tabs(base) + list_tabs() + detail_tabs(base)
    for tab in tabs:
        tab.open(browser, base)
    settle([tab.page for tab in tabs])
    for tab in tabs:
        tab.listen()
        tab.page.evaluate("window.__skew = 3600000; window.__hide(true)")
        if tab.once:
            live_events(tab.page, base)
    tabs[0].page.wait_for_timeout(FOLLOW_UP_MS)
    for tab in tabs:
        check(not tab.asked, f"{tab.name}: hidden, yet asked {tab.asked}")
        tab.page.evaluate("window.__hide(false)")
    tabs[0].page.wait_for_timeout(FOLLOW_UP_MS)
    for tab in tabs:
        tab.caught_up()


def chart_kept(browser, base):
    """A newer history goes into the home chart that is there: it is not built again."""
    page = open_page(browser, base, "/", init=INIT)
    page.wait_for_selector("#h-metric", timeout=WAIT_MS)
    page.evaluate("""() => { const c = document.getElementById('h-trend'); window.__built = 0;
      const add = c.addEventListener.bind(c); c.addEventListener = (...a) => { window.__built++; add(...a); };
      window.__skew = 3600000; }""")
    with page.expect_response(lambda r: "/api/mempool/history" in r.url, timeout=WAIT_MS):
        page.evaluate("window.__emit('mempool', {count: 1, vsize: 1, total_fee: 1, min_fee_rate: 1})")
    page.wait_for_timeout(1000)
    check(page.evaluate("window.__built") == 0, "a refresh built the chart again")
    page.click("#h-metric [data-v=txs]")
    check(page.evaluate("window.__built") > 0, "another metric did not build its chart")
    finish(page, "home chart")


if __name__ == "__main__":
    sys.exit(main("hidden tab", plain=[hidden_then_shown, chart_kept], flag="--base"))
