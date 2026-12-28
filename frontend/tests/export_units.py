#!/usr/bin/env python3
"""Every CSV the pages build names its units, and money is in satoshis whatever unit is shown.

  python3 frontend/tests/export_units.py --base http://127.0.0.1:8787
"""
import csv
import io
import sys

from marketkit import WAIT_MS, check, fetch, finish, main, open_page, saved

import fixtures as fx

BTC = "localStorage.setItem('abyss.prefs', JSON.stringify({unit: 'btc'}));"
CSV = "[data-export=csv]"
RATES = "height,time_utc,fee_rate_p10_sat_vb,fee_rate_p90_sat_vb,fee_rate_p50_sat_vb,fee_rate_avg_sat_vb"
BANDS_HEADER_START = "time_utc,vsize_mvb_below_"


def rows_of(page, selector):
    return list(csv.DictReader(io.StringIO(saved(page, selector))))


def header_is(page, selector, want):
    lines = saved(page, selector).splitlines()
    check(lines[0] == want, f"{selector}: header {lines[0]!r}, want {want!r}")
    return list(csv.DictReader(io.StringIO("\n".join(lines))))


def opened(browser, base, path, ready, init=None):
    page = open_page(browser, base, path, init=init)
    page.wait_for_selector(ready, timeout=WAIT_MS, state="attached")
    return page


def network_fees(page, base):
    rows = header_is(page, f"#nb-fees-box {CSV}", "height,time_utc,fees_sats,fees_mean_12_blocks_sats")
    lo, hi = rows[0]["height"], rows[-1]["height"]
    d = fetch(base, f"/api/blocks/stats?from={lo}&to={hi}")
    check([int(r["fees_sats"]) for r in rows] == d["fees"], "network fees CSV is not the API's satoshis")
    check(all("." not in r["fees_mean_12_blocks_sats"] for r in rows), "a fraction of a satoshi")


def network(browser, base):
    for init, unit in ((None, "sats"), (BTC, "BTC")):
        page = opened(browser, base, "/network", "#nb-share[data-series]", init)
        network_fees(page, base)
        check(page.inner_text("#nb-fees-box .ph .unit") == unit, f"fee chart unit is not {unit}")
        ticks = page.get_attribute("#nb-fees", "data-ticks")
        check((("0." in ticks) == (unit == "BTC")), f"fee axis in {unit}: {ticks}")
        finish(page, f"network {unit}")


def network_others(browser, base):
    page = opened(browser, base, "/network", "#nb-share[data-series]")
    header_is(page, f"#nb-rates-box {CSV}", RATES)
    header_is(page, f"#nb-full-box {CSV}", "height,time_utc,fullness_pct")
    header_is(page, f"#nb-share-box {CSV}", "height,time_utc,fee_share_pct")
    header_is(page, f"#nb-pools-box {CSV}", "pool,blocks,share_pct")
    header_is(page, f"#n-c-hash-box {CSV}", "time_utc,hashrate_daily_hs,hashrate_7d_mean_hs")
    header_is(page, f"#n-c-btime-box {CSV}", "time_utc,avg_block_time_s")
    header_is(page, f"#n-c-diff-box {CSV}", "epoch,start_time_utc,difficulty,change_fraction")
    lines = saved(page, f"#n-epochs-box {CSV}").splitlines()
    want = ("epoch,start_height,end_height,start_time_unix,start_time_utc,difficulty,change_fraction,"
            "avg_block_time_s,hashrate_hs")
    check(lines[0].startswith(want), f"epochs header {lines[0]!r}")
    finish(page, "network other exports")


def blocks(browser, base):
    listed = fetch(base, "/api/blocks?limit=50")
    fees = {b["height"]: b["stats"]["fees"] for b in listed if "stats" in b}
    for init in (None, BTC):
        page = opened(browser, base, "/blocks", "#bl-fees[data-series]", init)
        rows = header_is(page, "#bl-chart [data-export=chart-csv]", "height,time_utc,fees_sats")
        got = {int(r["height"]): int(r["fees_sats"]) for r in rows if r["fees_sats"]}
        wrong = {h: (v, fees[h]) for h, v in got.items() if h in fees and v != fees[h]}
        check(len(got) > 40 and not wrong, f"blocks chart CSV fees differ from the API: {len(got)} {wrong}")
        unit = "BTC" if init else "sats"
        check(f"fees {unit}" in page.inner_text("#bl-chart .ph .unit"), "blocks chart title unit")
        header_is(page, "#bl-export [data-export=csv]",
                  "height,time,time_utc,pool,tx_count,size_bytes,weight_wu,fees_sats,subsidy_sats,reward_sats,"
                  "fee_rate_avg_sat_vb,fee_rate_p10_sat_vb,fee_rate_p50_sat_vb,fee_rate_p90_sat_vb,"
                  "fee_rate_min_sat_vb,fee_rate_max_sat_vb,match_rate_pct,exact")
        finish(page, "blocks exports")


def mempool_charts(browser, base):
    page = opened(browser, base, "/mempool", "#m-hist[data-series]")
    page.wait_for_selector("#m-est[data-series]", timeout=WAIT_MS)
    band = saved(page, f"#m-hist-box {CSV}").splitlines()[0]
    check(band.startswith(BANDS_HEADER_START) and band.endswith("_sat_vb_up"), f"band header: {band}")
    header_is(page, f"#m-est-box {CSV}", "time_utc,fastest_sat_vb,half_hour_sat_vb,hour_sat_vb")
    header_is(page, f"#m-depth-box {CSV}", "blocks_ahead,fee_rate_sat_vb")
    finish(page, "mempool charts")


def mempool_tables(browser, base):
    page = opened(browser, base, "/mempool?tab=data", "#m-recent tbody tr")
    header_is(page, f"#m-data-box {CSV}", "txid,fee_rate_sat_vb,vsize_vb,fee_sats,value_out_sats,first_seen_unix")
    page.click("#tab-visualize")
    page.wait_for_selector("#m-grid-facts *", timeout=WAIT_MS, state="attached")
    page.wait_for_timeout(1500)
    header_is(page, f"#m-next-box {CSV}", "txid,vsize_vb,fee_rate_effective_sat_vb")
    finish(page, "mempool tables")


def home(browser, base):
    for init, unit in ((None, "sats"), (BTC, "BTC")):
        page = opened(browser, base, "/", "#h-trend[data-series]", init)
        export = f"#h-history {CSV}"
        band = saved(page, export).splitlines()[0]
        check(band.startswith(BANDS_HEADER_START), f"home band header: {band}")
        page.click("#h-metric [data-v=fees]")
        data = fetch(base, "/api/mempool/history?range=24h")
        rows = header_is(page, export, "time_utc,total_fee_sats")
        check([int(r["total_fee_sats"]) for r in rows][:20] == [p[3] for p in data["points"]][:20], "home fees CSV sats")
        check(page.inner_text("#h-trend-unit").startswith(unit), f"home fee chart unit is not {unit}")
        page.click("#h-metric [data-v=txs]")
        header_is(page, export, "time_utc,tx_count")
        page.click("#h-metric [data-v=rate]")
        header_is(page, export, "time_utc,fastest_sat_vb,half_hour_sat_vb,hour_sat_vb")
        finish(page, f"home {unit}")


def address(browser, base):
    page = opened(browser, base, f"/address/{fx.BUSY}", "#a-bal[data-n]", BTC)
    page.wait_for_selector("#a-flow[data-series]", timeout=WAIT_MS)
    info = fetch(base, f"/api/address/{fx.BUSY}")
    rows = header_is(page, "#a-bal-panel [data-export=bal-csv]", "time_utc,balance_sats")
    check(int(rows[-1]["balance_sats"]) == info["confirmed"]["balance"], f"balance CSV end {rows[-1]}")
    header_is(page, "[data-export=flow-csv]", "time_utc,raised_sats,lowered_sats")
    page.click("#tab-data")
    page.fill("#a-at input[name=height]", str(fetch(base, "/api/tip")["height"]))
    page.press("#a-at input[name=height]", "Enter")
    page.wait_for_selector("#a-at-bal", timeout=WAIT_MS)
    header_is(page, "#a-at-out [data-export=at-csv]",
              "address,height,block_hash,block_time_unix,balance_sats,received_sats,sent_sats,tx_count,complete")
    page.click("#tab-visualize")
    page.wait_for_selector(".mapcard tbody tr", timeout=WAIT_MS)
    header_is(page, f".mapcard {CSV}",
              "address,label,label_category,script_type,received_from_sats,sent_to_sats,txs,first_time_unix,"
              "first_time_utc,last_time_unix,last_time_utc,spent_together_group,change")
    finish(page, "address exports")


def block(browser, base):
    height = fetch(base, "/api/tip")["height"] - 300
    for init, unit in ((None, "sats"), (BTC, "BTC")):
        page = opened(browser, base, f"/block/{height}?tab=data", "#b-list .vr", init)
        head = page.text_content(".panel > .vh .c-fee")
        check(head == f"Fee ({unit})", f"block table head: {head!r}")
        finish(page, f"block head {unit}")
    page = opened(browser, base, f"/block/{height}?tab=visualize", "#b-fee[data-series]")
    header_is(page, f"#b-curve {CSV}", "cumulative_vsize_mvb,fee_rate_sat_vb")
    finish(page, "block fee curve")


def pools(browser, base):
    page = opened(browser, base, "/pools", "#pools-table tbody tr")
    header_is(page, f"#pools-rank {CSV}",
              "rank,pool,slug,blocks,share_pct,estimated_hashrate_hs,empty_blocks,avg_fee_rate_sat_vb,"
              "fees_sats,last_height,from_height,to_height")
    slug = fetch(base, "/api/pools?blocks=1008")["pools"][0]["slug"]
    finish(page, "pools export")
    page = opened(browser, base, f"/pool/{slug}", "#pool-blocks tbody tr")
    rows = header_is(page, f"#pool-blocks-box {CSV}", "height,time,time_utc,tx_count,fees_sats,avg_fee_rate_sat_vb,match_rate_pct")
    want = fetch(base, f"/api/pool/{slug}")["blocks"][0]["fees"]
    check(int(rows[0]["fees_sats"]) == want, f"pool blocks CSV fees {rows[0]}")
    finish(page, "pool export")


def balances(browser, base):
    page = opened(browser, base, "/balances", "#bl-in")
    page.fill("#bl-in", f"{fx.BUSY}\n")
    page.click("#bl-form [type=submit]")
    page.wait_for_selector("#bl-box [data-export=csv]", state="attached", timeout=WAIT_MS)
    header_is(page, f"#bl-box {CSV}",
              "address,balance_sats,funded_sats,spent_sats,tx_count,height,block_hash,time_utc")
    finish(page, "balances export")


if __name__ == "__main__":
    sys.exit(main("export units", plain=[network, network_others, blocks, mempool_charts, home, block, pools, balances],
                  gl=[mempool_tables, address]))
