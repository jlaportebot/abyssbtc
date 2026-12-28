#!/usr/bin/env python3
"""No silent loss of columns, one wording for missing things, and no dead ends.

  python3 frontend/tests/page_fixes.py --base http://127.0.0.1:8787
"""
import csv
import io
import json
import sys
import urllib.request
from urllib.parse import quote

from marketkit import FAKE_EVENTS, PHONE, WAIT_MS, check, fetch, finish, main, open_page, saved

import fixtures as fx

NARROW = (1024, 800)
HEADS = "#bl-table th"
# After scrolling the table as far as it goes: where the first and last columns ended up.
SCROLLED = """() => {
  const host = document.getElementById('bl-table');
  const cells = () => [...host.querySelectorAll('thead th')].map((th) => th.getBoundingClientRect());
  const before = cells()[0].left;
  host.scrollLeft = host.scrollWidth;
  const after = cells();
  const box = host.getBoundingClientRect();
  return { moved: Math.abs(after[0].left - before), over: host.scrollWidth - host.clientWidth,
           lastOut: after[after.length - 1].right - box.right, scrolls: getComputedStyle(host).overflowX };
}"""


def columns(browser, base):
    """At 1024 px every column is there, reached sideways, with the height held in place."""
    page = open_page(browser, base, "/blocks", NARROW, init=FAKE_EVENTS)
    page.wait_for_selector("#bl-table tbody tr", timeout=WAIT_MS)
    shown = page.eval_on_selector_all(HEADS, "h => h.filter(x => x.offsetParent).map(x => x.textContent.trim())")
    listed = page.eval_on_selector_all("#bl-cols input:checked", "i => i.length")
    check(len(shown) == listed + 1, f"{len(shown)} columns shown, {listed + 1} chosen: {shown}")
    at = page.evaluate(SCROLLED)
    check(at["moved"] < 1, f"the height column scrolls away: {at}")
    check(at["lastOut"] <= 1 and (at["over"] <= 0 or at["scrolls"] == "auto"), f"last column out of reach: {at}")
    finish(page, "blocks 1024")
    phone = open_page(browser, base, "/blocks", PHONE, init=FAKE_EVENTS)
    phone.wait_for_selector("#bl-table tbody tr", timeout=WAIT_MS)
    labels = phone.eval_on_selector_all("#bl-table tbody tr:first-child td", "c => c.filter(x => x.offsetParent).map(x => x.dataset.label)")
    check("Median sat/vB" in labels and "Median" not in labels, f"phone card labels: {labels}")
    finish(phone, "blocks phone")


def drop_stats(route):
    """Every fourth listed block, and the newest, have no statistics yet."""
    response = route.fetch()
    blocks = response.json()
    for i, block in enumerate(blocks):
        if i % 4 == 0:
            block.pop("stats", None)
    route.fulfill(response=response, json=blocks)


def unread(browser, base):
    """Blocks not read yet are hatched and named, in the chart and in the strip's legend."""
    page = open_page(browser, base, "/blocks", init=FAKE_EVENTS, routes=[("**/api/blocks?limit=50", drop_stats)])
    page.wait_for_selector("#bl-fees[data-holes]", timeout=WAIT_MS)
    check(int(page.get_attribute("#bl-fees", "data-holes")) >= 10, f"holes: {page.get_attribute('#bl-fees', 'data-holes')}")
    check("not read yet" in page.inner_text("#bl-chart"), "the chart's key does not name the hatch")
    page.click("#tab-visualize")
    page.wait_for_selector("#bs-tiles .bt", timeout=WAIT_MS)
    missing = page.locator("#bs-tiles .bt.none")
    check(missing.count() > 0, "the mock's strip has no unread block")
    check("not read yet" in page.inner_text("#bs-legend"), f"strip legend: {page.inner_text('#bs-legend')!r}")
    look = missing.first.evaluate("e => getComputedStyle(e).backgroundImage")
    check("repeating-linear-gradient" in look, f"an unread tile is not hatched: {look}")
    missing.first.focus()
    check("not read yet" in page.inner_text("#bs-read"), f"readout: {page.inner_text('#bs-read')!r}")
    finish(page, "unread blocks")


def options(page):
    return page.eval_on_selector_all("dialog.cmdk li[data-i]", "l => l.map(x => x.textContent)")


def ask(page, text):
    page.fill("dialog.cmdk input", text)


def palette(browser, base):
    """Ctrl K finds pools and labels as /search does, and always offers the search page."""
    pool = fetch(base, "/api/pools?blocks=4032")["pools"][0]
    labelled = fetch(base, "/api/labels?per_page=1")["items"][0]
    name = labelled["labels"][0]["name"]
    # A page that asks the server for nothing else, so the palette's own answers are what is timed.
    page = open_page(browser, base, "/balances", init=FAKE_EVENTS)
    page.wait_for_selector("main *", timeout=WAIT_MS)
    page.keyboard.press("Control+k")
    ask(page, pool["name"].lower())
    page.wait_for_function("document.querySelector('dialog.cmdk ul').textContent.includes('Mining pool')", timeout=8000)
    listed = options(page)
    check(listed[0].startswith(pool["name"]), f"the pool is not first: {listed}")
    check(listed[-1].startswith(f"Search for “{pool['name'].lower()}”"), f"last option: {listed[-1]!r}")
    ask(page, name)
    page.wait_for_function("document.querySelector('dialog.cmdk ul').textContent.includes('Labelled address')", timeout=8000)
    ask(page, "zzzz nothing")
    page.wait_for_timeout(800)
    check(options(page) == ["Search for “zzzz nothing”Search"], f"no match: {options(page)}")
    page.keyboard.press("Enter")
    page.wait_for_url(f"**/search?q={quote('zzzz nothing')}", timeout=8000)
    finish(page, "palette")


def home_words(browser, base):
    page = open_page(browser, base, "/", init=FAKE_EVENTS)
    page.wait_for_function("document.querySelector('#h-net')?.textContent.includes('difficulty')", timeout=WAIT_MS)
    text = page.text_content("#h-net")
    check("Hashrate, 1 day" in text and "Retarget, estimated" in text, f"network tiles: {text}")
    check("MvB" in page.text_content("#h-vsize") and " MB" not in page.text_content("#h-vsize"), f"mempool size: {page.text_content('#h-vsize')!r}")
    page.wait_for_selector("#h-trend[data-series]", timeout=WAIT_MS)
    check(page.inner_text("#h-trend-unit").startswith("MvB"), f"history unit: {page.inner_text('#h-trend-unit')!r}")
    finish(page, "home words")


def no_pool(route):
    response = route.fetch()
    blocks = response.json()
    blocks[0].pop("pool", None)
    route.fulfill(response=response, json=blocks)


def unknown_miner(browser, base):
    for path, table in (("/", "#h-blocks"), ("/blocks", "#bl-table")):
        page = open_page(browser, base, path, init=FAKE_EVENTS, routes=[("**/api/blocks?limit=*", no_pool)])
        page.wait_for_selector(f"{table} tbody tr", timeout=WAIT_MS)
        row = page.inner_text(f"{table} tbody tr:first-child")
        check("Unknown" in row, f"{path}: the unnamed miner reads {row!r}")
        finish(page, f"unknown {path}")


def pools_words(browser, base):
    window = fetch(base, "/api/pools?blocks=1008")
    page = open_page(browser, base, "/pools")
    page.wait_for_selector("#pools-cap", timeout=WAIT_MS)
    cap = page.inner_text("#pools-cap")
    check(window["blocks"] < window["to"] - window["from"] + 1, "the mock counts every block")
    check(cap.endswith("not read yet.") and "statistics" not in cap, f"pools caption: {cap!r}")
    finish(page, "pools words")


def not_found(browser, base):
    for path in ("/block/999999999", "/pool/no-such-pool"):
        page = open_page(browser, base, path)
        page.wait_for_selector(".panel.err", timeout=WAIT_MS)
        links = page.eval_on_selector_all(".panel.err a", "a => a.map(x => [x.textContent, x.getAttribute('href')])")
        check(links == [["Latest blocks", "/blocks"], ["Search", "/search"]], f"{path}: links {links}")
        finish(page, f"not found {path[:8]}", allowed=("404",))


def history_columns(browser, base):
    page = open_page(browser, base, f"/address/{fx.BUSY}?tab=data", init=FAKE_EVENTS)
    page.wait_for_selector("#a-list .vr", timeout=WAIT_MS)
    head = page.text_content("#p-hist .vh")
    check("Fee" not in head and page.locator("#a-list .c-fee").count() == 0, f"history head: {head!r}")
    finish(page, "history columns")


def burned(route):
    """Moves half of each side's largest unlabelled part to `burned`."""
    response = route.fetch()
    if response.status != 200:
        return route.fulfill(response=response)
    answer = response.json()
    for side in (answer["incoming"], answer["outgoing"]):
        key = max(side["other"], key=side["other"].get)
        side["other"]["burned"] = side["other"][key] // 2
        side["other"][key] -= side["other"]["burned"]
    route.fulfill(response=response, json=answer)


def exposure_burned(browser, base):
    """Burned value is its own part, in the bar, the table and the CSV, and the parts still add up."""
    page = open_page(browser, base, f"/address/{fx.BUSY}?tab=exposure", init=FAKE_EVENTS,
                     routes=[("**/exposure?*", burned)])
    page.wait_for_selector("#x-total", timeout=WAIT_MS)
    check(page.locator("tr[data-part=burned]").count() == 1, "no Burned row")
    check(page.locator(".xp-seg[data-k=burned]").count() == 1, "no Burned piece in the bar")
    total = int(page.inner_text("#x-total").replace(",", ""))
    parts = page.eval_on_selector_all("tr[data-part] td:nth-child(3)", "c => c.map(x => Number(x.textContent.replace(/,/g, '')))")
    check(abs(sum(parts) - total) <= len(parts), f"parts {sum(parts)} against total {total}")
    rows = list(csv.DictReader(io.StringIO(saved(page, "#x-card [data-export=csv]"))))
    check(any(r["category"] == "burned" for r in rows), "no burned row in the CSV")
    finish(page, "exposure burned")


def partial_mempool(waiting, complete):
    def handle(route):
        response = route.fetch()
        info = response.json()
        info["mempool"]["tx_count"] = waiting
        if complete is None:
            info["mempool"].pop("complete", None)
        else:
            info["mempool"]["complete"] = complete
        route.fulfill(response=response, json=info)

    return handle


def mempool_note(browser, base):
    """An address whose waiting transactions are not all counted says so, also in its export."""
    cases = ((250, False, "Newest 100 of 250 waiting transactions counted"),
             (7, False, "Not all 7 waiting transactions could be read"), (3, True, ""), (3, None, ""))
    for waiting, complete, want in cases:
        page = open_page(browser, base, f"/address/{fx.BUSY}", init=FAKE_EVENTS,
                         routes=[(f"**/api/address/{fx.BUSY}", partial_mempool(waiting, complete))])
        page.wait_for_selector("#k-txs", timeout=WAIT_MS)
        note = page.locator("#a-mempool-note")
        shown = note.inner_text() if note.count() else ""
        check(shown.startswith(want) and bool(shown) == bool(want), f"complete={complete}: {shown!r}")
        summary = json.loads(saved(page, ".eh [data-export=summary]"))
        check(("mempool_note" in summary) == bool(want), f"complete={complete}: summary note")
        finish(page, f"mempool {waiting} {complete}")


def first_unspent_is_unspendable(seen):
    """Marks the first unspent output as one that can never be spent, as for the genesis coinbase."""
    def handle(route):
        response = route.fetch()
        spends = response.json()
        seen.append(next(n for n, s in enumerate(spends) if not s["spent"] and not s.get("unspendable")))
        spends[seen[-1]]["unspendable"] = True
        route.fulfill(response=response, json=spends)

    return handle


def unspent_output_tx(base):
    """A confirmed transaction of a recent block with an output nobody has spent."""
    height = fetch(base, "/api/tip")["height"] - 3
    for row in fetch(base, f"/api/block/{height}/txs?page=0&per_page=50")["txs"]:
        outputs = fetch(base, f"/api/tx/{row['txid']}")["outputs"]
        if any(o["spent"] == "unspent" for o in outputs):
            return row["txid"]
    raise AssertionError("the mock has no unspent output in the block")


def never_spendable(browser, base):
    """An output that can never be spent says so, is not counted unspent, and exports as such."""
    txid, seen = unspent_output_tx(base), []
    unspent = sum(o["spent"] == "unspent" for o in fetch(base, f"/api/tx/{txid}")["outputs"])
    page = open_page(browser, base, f"/tx/{txid}", init=FAKE_EVENTS,
                     routes=[("**/outspends", first_unspent_is_unspendable(seen))])
    # The route has answered once the marker it changed is no longer "unspent".
    page.wait_for_function("[...document.querySelectorAll('.sp')].some(e => e.textContent === 'unspendable')", timeout=WAIT_MS)
    page.wait_for_load_state("networkidle")
    check(seen, "the spends were never asked for")
    check(page.inner_text(f"#sp-{seen[0]}") == "unspendable", f"marker: {page.inner_text(f'#sp-{seen[0]}')!r}")
    sub = page.locator("#t-kpi .cell").nth(5).locator(".sub").inner_text()
    check(sub == f"{unspent - 1} unspent", f"outputs tile: {sub!r}, {unspent} before")
    rows = list(csv.DictReader(io.StringIO(saved(page, ".eh [data-export=outs]"))))
    check(rows[seen[0]]["spent"] == "unspendable", f"outputs CSV: {rows[seen[0]]['spent']!r}")
    finish(page, "unspendable output")


def mined_twice(browser, base):
    txid = next(iter(fx.MINED_TWICE))
    page = open_page(browser, base, f"/tx/{txid}", init=FAKE_EVENTS)
    page.wait_for_selector("#t-twice", timeout=WAIT_MS)
    links = page.eval_on_selector_all("#t-twice a", "a => a.map(x => x.getAttribute('href'))")
    check(links == [f"/block/{h}" for h in fx.MINED_TWICE[txid]], f"heights linked: {links}")
    finish(page, "mined twice")


def history_csv_note(browser, base):
    """The API page lists the columns the address history download really has."""
    page = open_page(browser, base, "/docs?tab=api#api-script-history", init=FAKE_EVENTS)
    page.wait_for_selector("#api-script-history", timeout=WAIT_MS)
    note = page.text_content("#api-script-history")
    with urllib.request.urlopen(f"{base}/api/address/{fx.BUSY}/txs.csv", timeout=30) as answered:
        header = answered.read().decode().splitlines()[0]
    check(f"Columns: {header.replace(',', ', ')};" in note, f"note does not list {header}")
    finish(page, "history CSV note")


UNDER_ONE = "Below 1 sat/vB; this block's transactions have not been read yet"


def truncated(block):
    """A block as Core's whole-number statistics tell it: every rate 0 and nothing exact."""
    stats = block.get("stats")
    if stats:
        stats.pop("exact", None)
        stats.update(fee_rate_min=0, fee_rate_max=0, fee_rate_avg=0, fee_rate_percentiles=[0] * 5)


def rewritten(change):
    def handle(route):
        response = route.fetch()
        data = response.json()
        change(data)
        route.fulfill(response=response, json=data)

    return handle


def all_truncated(blocks):
    for block in blocks:
        truncated(block)


def series_truncated(series):
    for key in ("fee_rate_p50", "fee_rate_avg"):
        series[key] = [0] * len(series[key])
    series["exact"] = [False] * len(series["exact"])


def pool_truncated(pool):
    for block in pool["blocks"]:
        block["avg_fee_rate"] = 0


def says_under_one(page, selector, where):
    page.wait_for_selector(selector, timeout=WAIT_MS, state="attached")
    found = page.eval_on_selector(selector, "e => [e.textContent, e.querySelector('[title^=Below]')?.title]")
    check("<1" in found[0] and found[1] == UNDER_ONE, f"{where}: {found}")


def under_one_lists(browser, base):
    """A rate of 0 in a block not read yet shows as below 1, with why, in every list."""
    listed = [("**/api/blocks?limit=*", rewritten(all_truncated))]
    page = open_page(browser, base, "/blocks", init=FAKE_EVENTS, routes=listed)
    row = "#bl-table tbody tr:has(td[data-label='Median sat/vB'] [title^=Below])"
    for label in ("Avg sat/vB", "Median sat/vB", "Min – max sat/vB"):
        says_under_one(page, f"{row} td[data-label='{label}']", label)
    rows = list(csv.DictReader(io.StringIO(saved(page, "[data-export=csv] >> nth=0"))))
    got = {(r["fee_rate_p50_sat_vb"], r["exact"]) for r in rows if r["fee_rate_p50_sat_vb"]}
    check(got == {("0", "false")}, f"the export keeps the number and the flag: {got}")
    finish(page, "under one: blocks")
    home = open_page(browser, base, "/", init=FAKE_EVENTS, routes=listed)
    says_under_one(home, ".c-fee:has([title^=Below]) >> nth=0", "home table")
    says_under_one(home, "em:has([title^=Below]) >> nth=0", "home tiles")
    finish(home, "under one: home")


def with_stats(base):
    """The height of a recent block the mock has statistics for."""
    return next(b["height"] for b in fetch(base, "/api/blocks?limit=20")[3:] if "stats" in b)


def under_one_pages(browser, base):
    height = with_stats(base)
    block = [(f"**/api/block/{height}", rewritten(truncated))]
    page = open_page(browser, base, f"/block/{height}", init=FAKE_EVENTS, routes=block)
    says_under_one(page, "#b-kpi .cell >> nth=4", "block tile and average")
    check(page.locator("#b-kpi .cell").nth(4).locator("[title^=Below]").count() == 2, "the average is not marked")
    says_under_one(page, "#b-sum .c3:not(.b-mini)", "block fee rates")
    finish(page, "under one: block")
    strip = [("**/api/blocks/stats?*", rewritten(series_truncated))]
    page = open_page(browser, base, "/blocks?tab=visualize", init=FAKE_EVENTS, routes=strip)
    page.locator("#bs-tiles .bt:not(.none)").first.focus()
    says_under_one(page, "#bs-read", "strip readout")
    finish(page, "under one: strip")
    page = open_page(browser, base, "/pool/foundry-usa", init=FAKE_EVENTS,
                     routes=[("**/api/pool/foundry-usa?*", rewritten(pool_truncated))])
    says_under_one(page, "#pool-blocks tbody tr >> nth=0", "pool blocks")
    finish(page, "under one: pool")


if __name__ == "__main__":
    sys.exit(main("page fixes", plain=[columns, unread, palette, home_words, unknown_miner, pools_words, not_found,
                                       history_columns, exposure_burned, mempool_note,
                                       never_spendable, mined_twice, history_csv_note,
                                       under_one_lists, under_one_pages], flag="--base"))
