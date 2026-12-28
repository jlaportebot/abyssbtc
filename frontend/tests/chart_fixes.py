#!/usr/bin/env python3
"""The address overview's charts: one month is a bar, and a partial history is not a balance.

  python3 frontend/tests/chart_fixes.py --base http://127.0.0.1:8787
"""
import csv
import io
import sys

from marketkit import FAKE_EVENTS, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

import fixtures as fx

MAX_BAR_PX = 48
MARCH = 1_741_000_000  # 2025-03-03, so three blocks ten minutes apart share a month.
# Newest first: a spend of 30 000 after two receipts.
ROWS = [(103, -30_000), (102, 50_000), (101, 60_000)]
BEHIND = 5_000  # A total from before the newest rows were found.


def routes(base, complete):
    """The busy address with three transactions and a confirmed balance that lags them."""
    scan = {"complete": complete, "scanned_heights": 100 if complete else 10, "total_heights": 100, "as_of_height": 103}
    info = fetch(base, f"/api/address/{fx.BUSY}")
    info["scan"] = scan
    info["confirmed"].update(balance=BEHIND, tx_count=len(ROWS))
    txs = [{"txid": f"{h:064x}", "height": h, "time": MARCH + (h - 101) * 600, "delta": d} for h, d in ROWS]
    return [(f"**/api/address/{fx.BUSY}", answer(json=info)),
            (f"**/api/address/{fx.BUSY}/txs?*", answer(json={"txs": txs, "next_before": None, "scan": scan}))]


def table(page, button):
    return list(csv.DictReader(io.StringIO(saved(page, f"[data-export={button}]"))))


def overview(browser, base, complete):
    page = open_page(browser, base, f"/address/{fx.BUSY}", init=FAKE_EVENTS, routes=routes(base, complete))
    page.wait_for_function("document.querySelector('#a-bal')?.dataset.n", timeout=WAIT_MS)
    page.wait_for_function("document.querySelector('#a-bal').dataset.series", timeout=WAIT_MS)
    return page


def one_month(browser, base):
    page = overview(browser, base, True)
    page.wait_for_function("(c => c.dataset.series || c.dataset.empty)(document.querySelector('#a-flow'))", timeout=WAIT_MS)
    check(page.get_attribute("#a-flow", "data-empty") is None, "one month of activity is drawn as no transactions")
    drawn = page.eval_on_selector("#a-flow", "c => JSON.parse(c.dataset.series || '[]').map(s => s.n)")
    check(drawn == [1, 1], f"points per series: {drawn}")
    page.focus("#a-flow")
    page.keyboard.press("ArrowLeft")
    page.wait_for_function("document.querySelector('#a-flow-ro').textContent", timeout=5000)
    read = page.inner_text("#a-flow-ro")
    check("110,000" in read and "30,000" in read, f"readout: {read!r}")
    box = page.locator("#a-flow").bounding_box()
    page.focus("#a-bal")
    page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
    page.wait_for_function("document.querySelector('#a-flow').dataset.hover === '0'", timeout=5000)
    drawn_as = page.evaluate("""() => { const d = document.querySelector('#a-flow').dataset;
      return { marks: JSON.parse(d.marks), labels: JSON.parse(d.xgrid).map((b) => b[0]) }; }""")
    check(drawn_as["marks"][1] - drawn_as["marks"][0] <= MAX_BAR_PX, f"one month as wide as the chart: {drawn_as['marks']}")
    check(drawn_as["labels"] == ["Mar\n2025"], f"month labels: {drawn_as['labels']}")
    check("Mar 2025" in read and "00:00" not in read, f"a month reads as a month: {read!r}")
    rows = table(page, "flow-csv")
    got = [(r["time_utc"][:10], float(r["raised_sats"]), float(r["lowered_sats"])) for r in rows]
    check(got == [("2025-03-01", 110_000.0, -30_000.0)], f"CSV: {got}")
    finish(page, "one month")


def one_day_pool(browser, base):
    pool = fetch(base, "/api/pool/foundry-usa?limit=25")
    pool["days"] = pool["days"][-1:]
    page = open_page(browser, base, "/pool/foundry-usa", init=FAKE_EVENTS,
                     routes=[("**/api/pool/foundry-usa?*", answer(json=pool))])
    page.wait_for_function("(c => c && (c.dataset.series || c.dataset.empty))(document.querySelector('#pool-days'))", timeout=WAIT_MS)
    check(page.get_attribute("#pool-days", "data-empty") is None, "a pool with one day of blocks has an empty chart")
    finish(page, "one day pool")


def partial_history(browser, base):
    """While the scan runs, the walk starts at 0: the total and the rows are from different moments."""
    page = overview(browser, base, False)
    got = [float(r["balance_sats"]) for r in table(page, "bal-csv")]
    check(got == [60_000, 110_000, 80_000], f"partial: {got}")
    caption = page.inner_text("#a-bal-cap")
    want = "Scan incomplete (10 / 100 heights): change since block 101, not the full balance"
    check(caption == want, f"caption: {caption!r}")
    finish(page, "partial history")


AXES = """async spans => {
  const { xTicks } = await import('/assets/lib/chart-scale.js');
  return spans.map(([from, to]) => {
    const { ticks, fmt } = xTicks(Date.parse(from) / 1000, Date.parse(to) / 1000, 'time');
    return ticks.map((t, i) => [new Date(t * 1000).toISOString().slice(0, 19), fmt(t, i)]);
  });
}"""
JAN = "-01-01T00:00:00"


def axis_ticks(browser, base):
    """Every time tick is labelled with the instant it stands at, and no axis has a lone tick."""
    page = open_page(browser, base, "/network")
    page.wait_for_selector("#app h1", timeout=WAIT_MS)
    spans = [("2023-06-15", "2026-06-15"), ("2023-12-31T12:00:00Z", "2025-12-31T12:00:00Z"),
             ("2025-11-15", "2026-03-15"), ("2026-02-26", "2026-03-04"), ("2026-03-01T01:30:00Z", "2026-03-01T13:30:00Z"),
             ("2026-03-01T10:00:10Z", "2026-03-01T10:00:50Z"), ("2026-03-01T10:00:30Z", "2026-03-01T10:01:30Z")]
    years, edge, months, days, clock, seconds, minute = page.evaluate(AXES, [list(s) for s in spans])
    check(years == [[f"{y}{JAN}", str(y)] for y in (2024, 2025, 2026)], f"year ticks: {years}")
    check(len(edge) >= 2, f"two years with one New Year inside: {edge}")
    check(months[:3] == [["2025-12-01T00:00:00", "Dec\n2025"], [f"2026{JAN}", "Jan\n2026"], ["2026-02-01T00:00:00", "Feb"]],
          f"month ticks: {months}")
    check(days[0] == ["2026-02-26T00:00:00", "Feb 26"] and days[-1] == ["2026-03-04T00:00:00", "Mar 4"], f"day ticks: {days}")
    check(all(label == at[11:16] for at, label in clock if "T00:00" not in at) and len(clock) >= 2, f"clock ticks: {clock}")
    for name, got in (("40 s", seconds), ("60 s", minute)):
        check(len(got) >= 2 and all(label == at[11:19] for at, label in got), f"ticks of {name}: {got}")
    finish(page, "axis ticks")


# The live histogram ends with a tiny band at rate 0, which a log axis cannot hold.
BANDS = [[0.2, 271_756], [0.1, 2_588_393], [0.0, 220]]


def free_band(browser, base):
    mp = fetch(base, "/api/mempool") | {"fee_histogram": BANDS, "min_fee_rate": 0}
    page = open_page(browser, base, "/mempool", init=FAKE_EVENTS, routes=[("**/api/mempool", answer(json=mp))])
    page.wait_for_selector("#m-depth[data-series]", timeout=WAIT_MS)
    end = float(page.get_attribute("#m-depth", "data-xrange").split(",")[1])
    check(abs(end - 2.860149) < 1e-6, f"the curve ends at {end} blocks, 2.86 pay something")
    note = page.inner_text("#m-depth-src")
    check("220 vB" in note and "0 sat/vB" in note, f"the free remainder: {note!r}")
    finish(page, "free band")


# Label boxes of a row of `n` ticks, 40 px wide, `gap` px apart; the first label is `first` px wide.
ROW = """async ([n, gap, first, anchor]) => {
  const { xLabelBoxes } = await import('/assets/lib/chart-scale.js');
  const items = Array.from({ length: n }, (_, i) => ({ s: String(i), w: i ? 40 : first, cx: 100 + i * gap }));
  return xLabelBoxes(items, 100, 100 + (n - 1) * gap, anchor).map((b) => Number(b.s));
}"""


def even_labels(browser, base):
    """Every label, or every second, and so on: never one missing from an even row."""
    page = open_page(browser, base, "/network")
    page.wait_for_selector("#app h1", timeout=WAIT_MS)
    for case in ([6, 60, 40, 0], [14, 55, 90, 0], [30, 20, 40, 0], [14, 30, 40, 3], [2, 500, 40, 0]):
        got = page.evaluate(ROW, case)
        steps = {b - a for a, b in zip(got, got[1:])}
        check(len(got) >= 2 and len(steps) == 1, f"row {case}: {got}")
    check(3 in page.evaluate(ROW, [14, 30, 40, 3]), "the January tick, which carries the year, is kept")
    finish(page, "even labels")


def clock_axis(browser, base):
    page = open_page(browser, base, "/network")
    page.wait_for_selector("#app h1", timeout=WAIT_MS)
    day, = page.evaluate(AXES, [["2026-12-23T12:00:00Z", "2026-12-25T00:00:00Z"]])
    at_midnight = [label for at, label in day if at.endswith("T00:00:00")]
    check(at_midnight == ["Dec 24", "Dec 25"], f"midnight does not say which day: {day}")
    page.goto(base + "/mempool")
    page.wait_for_selector("#m-hist[data-series]", timeout=WAIT_MS)
    zones = page.eval_on_selector_all("#m-hist, #m-est, #m-depth", "els => els.map(e => e.dataset.zone || '')")
    check(zones == ["UTC", "UTC", ""], f"time axes say UTC, a block axis does not: {zones}")
    finish(page, "clock axis")


def rows_ahead_of_total(browser, base):
    """A complete history never shows a balance below 0, even when the total lags its rows."""
    page = overview(browser, base, True)
    got = [float(r["balance_sats"]) for r in table(page, "bal-csv")]
    check(got == [60_000, 110_000, 80_000], f"complete: {got}")
    finish(page, "rows ahead")


if __name__ == "__main__":
    sys.exit(main("chart fixes", plain=(axis_ticks, free_band, even_labels, clock_axis, one_month, one_day_pool, partial_history, rows_ahead_of_total)))
