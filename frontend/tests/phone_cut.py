#!/usr/bin/env python3
"""Nothing is cut off, crowded out or written over on a phone: figures, output indices, labels,
long lists, touch wording, chart labels and the status lists.

  python3 frontend/tests/phone_cut.py --base http://127.0.0.1:8787
"""
import re

from marketkit import DESK, PHONE, WAIT_MS, check, main, open_page, saved
import fixtures as fx  # noqa: E402  (marketkit puts the mock on the path)

ROWS_PHONE, ROWS_DESK = 25, 50
CUT = """(sel) => [...document.querySelectorAll(sel)].filter((e) => e.offsetParent && e.scrollWidth > e.clientWidth + 1)
  .map((e) => e.innerText.slice(0, 40))"""
INDEX_HIDDEN = """() => [...document.querySelectorAll('#u-list .c-id')].filter((cell) => {
  const v = cell.querySelector('.vout').getBoundingClientRect();
  return v.right > cell.getBoundingClientRect().right + 1 || v.width < 5; }).length"""


def touch(browser, base, path, size=PHONE):
    context = browser.new_context(viewport={"width": size[0], "height": size[1]}, has_touch=True, is_mobile=True)
    page = context.new_page()
    page.goto(base + path, wait_until="domcontentloaded")
    return page


def whole_figures(browser, base):
    height = fx.TIP0 - 5
    for path, ready in ((f"/block/{height}?tab=composition", "#b-large-table table"), ("/status", "#st-routes table")):
        page = open_page(browser, base, path, size=PHONE)
        page.wait_for_selector(ready, timeout=WAIT_MS)
        cut = page.evaluate(CUT, ".t.cards td, .cell .v, .st-scroll td, #st-labels td")
        check(not cut, f"{path}: cut off: {cut[:4]}")
        page.close()


def status_lists_run_on(browser, base):
    page = open_page(browser, base, "/status", size=PHONE)
    page.wait_for_selector("#st-routes table", timeout=WAIT_MS)
    inner = page.evaluate("[...document.querySelectorAll('.st-scroll')].filter((e) => e.scrollHeight > e.clientHeight + 1).length")
    check(inner == 0, f"status: {inner} scroll boxes inside the page")
    page.close()


def output_index_stays(browser, base):
    page = open_page(browser, base, f"/address/{fx.BUSY}?tab=data", size=PHONE)
    page.wait_for_selector("#u-list .c-id .vout", timeout=WAIT_MS)
    check(page.evaluate(INDEX_HIDDEN) == 0, "unspent outputs: the index is cut off")
    page.close()


def labels_get_the_width(browser, base):
    page = open_page(browser, base, "/labels", size=PHONE)
    page.wait_for_selector("#l-results tbody tr", timeout=WAIT_MS)
    row = page.locator("#l-results tbody tr").first
    share = row.locator("td[data-label=Labels]").bounding_box()["width"] / row.bounding_box()["width"]
    check(share > 0.85, f"labels get {share:.0%} of the row")
    page.close()


def transfers_come_in_pages(browser, base):
    for size, first in ((PHONE, ROWS_PHONE), (DESK, ROWS_DESK)):
        page = open_page(browser, base, "/transfers?min=1", size=size)
        page.wait_for_selector("#tr-table tbody tr", timeout=WAIT_MS)
        rows = page.locator("#tr-table tbody tr")
        said = page.inner_text("#tr-cap")
        total = int(re.search(r"([\d,]+) (?:are )?listed", said).group(1).replace(",", ""))
        check(total > first, f"too few rows to page: {said}")
        check(rows.count() == min(first, total), f"{size[0]}: {rows.count()} rows at first")
        more = page.inner_text("#tr-more")
        check(more == f"Show more ({total - first} left)", f"button says {more!r}, {total} rows")
        check(len(saved(page, ".eh [data-export=csv]").splitlines()) == total + 1, "the export lost rows")
        page.click("#tr-more")
        check(rows.count() == min(2 * first, total), f"after Show more: {rows.count()}")
        page.close()


def touch_words(browser, base):
    height = fx.TIP0 - 5
    page = touch(browser, base, f"/block/{height}?tab=visualize")
    page.wait_for_selector("#bb-ro", timeout=WAIT_MS, state="attached")
    said = page.text_content("#bb-ro")
    check(said.startswith("Tap a bubble"), f"touch screen is told {said!r}")
    broken = page.eval_on_selector("#bb-ro", "(e) => getComputedStyle(e).wordBreak")
    check(broken != "break-all", "the hint breaks inside words")
    page.context.close()


def text_below_fee_range(browser, base):
    page = open_page(browser, base, "/mempool?tab=visualize", size=PHONE)
    page.wait_for_selector("#m-grid-facts .kv", timeout=WAIT_MS)
    gap = page.evaluate("""() => document.querySelector('#m-grid-facts + .src').getBoundingClientRect().top
      - [...document.querySelectorAll('#m-grid-facts .kv')].at(-1).getBoundingClientRect().bottom""")
    check(gap >= 2, f"the line under Fee range runs into the text: {gap}")
    page.close()


def target_label_is_clear(browser, base):
    for size in (PHONE, DESK):
        page = open_page(browser, base, "/network", size=size)
        page.wait_for_function("document.querySelector('canvas[data-ref-hits]')", timeout=WAIT_MS)
        hits = page.eval_on_selector("canvas[data-ref-hits]", "(c) => Number(c.dataset.refHits)")
        check(hits == 0, f"{size[0]}: the target label lies on the curve ({hits} points)")
        page.close()


if __name__ == "__main__":
    raise SystemExit(main("phone_cut", plain=[whole_figures, status_lists_run_on, output_index_stays, labels_get_the_width,
                                              transfers_come_in_pages, touch_words, text_below_fee_range, target_label_is_clear]))
