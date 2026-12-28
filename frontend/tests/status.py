#!/usr/bin/env python3
"""/status: verdict sentences, sources, coverage, speed, memory, refresh, diagnostics, phone.

  python3 frontend/tests/status.py --base http://127.0.0.1:8787
"""
import json
import sys

from marketkit import DESK, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page

VERDICT = "#st-verdict"
HIDDEN = "Object.defineProperty(document, 'visibilityState', { get: () => window.__hidden ? 'hidden' : 'visible' });"
SHIFTS = """window.__cls = 0; new PerformanceObserver((l) => l.getEntries().forEach((e) => { if (!e.hadRecentInput) window.__cls += e.value; }))
  .observe({ type: 'layout-shift', buffered: true });"""
LOADED = "document.querySelector('#st-coverage') && !document.querySelector('#st-coverage').innerText.includes('…')"


def ready(page):
    page.wait_for_function(LOADED, timeout=WAIT_MS)


def healthy(browser, base):
    page = open_page(browser, base, "/status", init=SHIFTS)
    ready(page)
    check("Everything is in order" in page.inner_text(VERDICT), page.inner_text(VERDICT))
    check(page.locator("#st-sources tbody tr").count() == 4, "four sources")
    store = page.locator("#st-sources tbody tr", has_text="Store")
    check(store.locator(".badge").count() == 0, f"the store is not checked, yet: {store.inner_text()!r}")
    history = fetch(base, "/api/mempool/history?range=30d")
    check(("recording since" in page.inner_text("#st-coverage")) == bool(history["points"]), "history")
    stats = fetch(base, "/api/stats")
    check(page.locator("#st-routes tbody tr").count() == len(stats["routes"]), "route rows")
    check(page.locator("#st-phases tbody tr").count() == len(stats["phases"]), "phase rows")
    page.click("#st-phases button[data-sort=p99]")
    first = page.inner_text("#st-phases tbody tr:first-child td:first-child")
    check(first == max(stats["phases"], key=lambda n: stats["phases"][n]["p99_us"]), f"sorted by p99: {first}")
    check("headers" in page.inner_text("#st-memory"), "memory parts")
    check(page.inner_text("#st-age").startswith("as of "), "no time of the figures")
    page.wait_for_timeout(6000)
    check(page.evaluate("window.__cls") < 0.02, f"CLS {page.evaluate('window.__cls')}")
    page.locator("nav").first.wait_for()
    finish(page, "healthy")


def statistics_from_stats(browser, base):
    """Coverage is read from /api/stats, not counted from 290 KB of statistics; without the field
    (an older server) it is a dash."""
    tip = fetch(base, "/api/tip")["height"]
    stats = fetch(base, "/api/stats")
    block_stats = {"from": tip - 4031, "to": tip, "known": 4000, "exact": 1234}
    older = {k: v for k, v in stats.items() if k != "block_stats"}
    cases = ((stats | {"block_stats": block_stats}, "4,000 of the newest 4,032 blocks, 1,234 exact", "32 blocks still"),
             (older, "–", "–"))
    for body, full, work in cases:
        page = open_page(browser, base, "/status", routes=[("**/api/stats", answer(json=body))])
        asked = []
        page.on("request", lambda r: "/api/blocks/stats" in r.url and asked.append(r.url))
        ready(page)
        row = lambda label: page.locator("#st-coverage .kv", has_text=label).locator("dd").inner_text()
        check(row("Full statistics") == full, f"full statistics: {row('Full statistics')!r}")
        check(row("Background work").strip().startswith(work), f"background work: {row('Background work')!r}")
        check(not asked, f"asked for the statistics themselves: {asked}")
        finish(page, "status statistics")


def broken(browser, base):
    # The tip is pinned with the health report: the mock mines while the page loads.
    at = fetch(base, "/api/tip")
    tip = at["height"]
    health = fetch(base, "/api/health")
    health["rpc"]["height"] = health["p2p"]["height"] = tip
    health["electrs_db"] = {"ok": True, "height": tip - 3}
    health["p2p"] = {"ok": False, "detail": "<img src=x> read /home/alice/.abyss/x at 192.168.1.2:8333 for bc1qm34lsc65zpw79lxes69zkqmk6ee3ewf0j77s3h via mynode.local:8332 [fe80::1c2b:3aff:fe4d:5e6f]:8333 BC1QM34LSC65ZPW79LXES69ZKQMK6EE3EWF0J77S3H"}
    stats = fetch(base, "/api/stats")
    del stats["memory"]
    labels = fetch(base, "/api/labels/sources")
    labels[0]["errors"] = ["line 3: not an address"]
    routes = [("**/api/tip", answer(json=at)), ("**/api/health", answer(json=health)), ("**/api/stats", answer(json=stats)), ("**/api/labels/sources", answer(json=labels))]
    page = open_page(browser, base, "/status", routes=routes)
    ready(page)
    text = page.inner_text(VERDICT)
    check("3 blocks behind: balances may miss" in text and "P2P connection is down" in text, text)
    check(page.locator("#st-sources img").count() == 0, "detail not escaped")
    check("1 label set has errors" in text, text)
    check("not reported by this server" in page.inner_text("#st-memory"), "missing memory")
    copied = page.get_attribute("#st-copy", "data-copy")
    check(not any(x in copied for x in ("alice", "192.168", "bc1qm34", "btcnode", "fe80", "BC1QM34", "mining-pools")), "private data in diagnostics")
    data = json.loads(copied)
    check(len(data["problems"]) == 3 and data["stats"]["cache"]["hit_rate"] > 0 and data["labels"]["sets"] >= 1, "diagnostics")
    page.click("#st-copy")
    page.wait_for_function("document.getElementById('st-copy').textContent === 'Copy diagnostics'", timeout=WAIT_MS)
    page.close()


def polling(browser, base):
    seen = []
    page = open_page(browser, base, "/status", init=HIDDEN)
    page.on("request", lambda r: r.url.endswith("/api/health") and seen.append(r.url))
    ready(page)
    seen.clear()
    with page.expect_request("**/api/health", timeout=WAIT_MS):
        pass
    page.evaluate("window.__hidden = true")
    page.wait_for_timeout(500)
    seen.clear()
    page.wait_for_timeout(11000)
    check(not seen, f"{len(seen)} requests while hidden")
    page.route("**/api/health", answer(status=502, body="bad gateway"))
    page.evaluate("window.__hidden = false; document.dispatchEvent(new Event('visibilitychange'))")
    page.wait_for_function(f"document.querySelector('{VERDICT}').innerText.includes('does not answer')", timeout=WAIT_MS)
    page.close()


# The page's clock, so that a minute passes when the test says so.
SKEW = "window.__skew = 0; const real = Date.now.bind(Date); Date.now = () => real() + window.__skew;"


def one_block_behind(browser, base):
    """Normal for a few seconds after every block; a problem only when it has lasted a minute."""
    tip = fetch(base, "/api/tip")
    health = fetch(base, "/api/health")
    health["electrs_db"] = {"ok": True, "height": tip["height"] - 1}
    routes = [("**/api/health", answer(json=health)), ("**/api/tip", answer(json=tip))]
    page = open_page(browser, base, "/status", init=SKEW, routes=routes)
    ready(page)
    text = page.inner_text(VERDICT)
    check("Everything is in order" in text, f"one block behind for a moment: {text}")
    page.evaluate("window.__skew = 61000")
    page.wait_for_function(f"document.querySelector('{VERDICT}').innerText.includes('1 block behind')", timeout=WAIT_MS)
    finish(page, "one block behind")


def entry_and_sizes(browser, base):
    for size in ((1024, DESK[1]), PHONE):
        page = open_page(browser, base, "/", size)
        page.click("header a.tipchip[href='/status']")
        ready(page)
        finish(page, f"status @{size[0]}")


if __name__ == "__main__":
    sys.exit(main("status", plain=(healthy, statistics_from_stats, broken, polling, one_block_behind, entry_and_sizes)))
