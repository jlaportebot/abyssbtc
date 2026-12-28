#!/usr/bin/env python3
"""Playwright check of the tx analysis panel against scripts/mock-api.py.

  python3 frontend/tests/tx_analysis.py --base http://127.0.0.1:8787
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "mock"))
import fixtures as fx  # noqa: E402
import analysis as analysis_mod  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]


def collect_errors(page):
    errors = []
    page.on("console", lambda m: m.type == "error" and errors.append(m.text))
    page.on("pageerror", lambda e: errors.append(str(e)))
    return errors


def analysis_url(base, txid):
    return f"{base}/api/tx/{txid}/analysis"


def check_panel(page, base, txid, expected_signals_subset=None):
    page.goto(f"{base}/tx/{txid}")
    # The panel exists (showing a skeleton) before its data arrives: wait for the badge.
    page.wait_for_selector("#t-analysis .kind-badge", timeout=15_000)
    assert not page.query_selector("#t-analysis .skel"), "analysis skeleton still showing"
    kind_el = page.query_selector("#t-analysis .kind-badge")
    assert kind_el, "kind badge missing"
    kind = kind_el.get_attribute("data-kind")
    assert kind, "kind badge has no data-kind"
    # chips match the API
    api = page.request.get(analysis_url(base, txid))
    assert api.ok, f"analysis API {api.status}"
    body = json.loads(api.body())
    chips = page.query_selector_all("#t-analysis .chip")
    chip_signals = [c.get_attribute("data-signal") for c in chips]
    assert chip_signals == body["signals"], f"chips {chip_signals} != api {body['signals']}"
    if expected_signals_subset:
        for s in expected_signals_subset:
            assert s in body["signals"], f"missing signal {s} in {body['signals']}"
    # change tag on the right output
    if body.get("change"):
        vout = body["change"]["vout"]
        el = page.query_selector(f'li[data-vout="{vout}"] .tag-change')
        assert el, f"no change tag on vout {vout}"
    return body, kind


def check_coinjoin_analysis():
    """Directly exercise analyze() for a coinjoin-shaped dict."""
    detail = {
        "txid": "test", "wtxid": "test", "version": 2, "locktime": 0,
        "size": 500, "vsize": 300, "weight": 1200,
        "value_in": 5_000_500, "value_out": 5_000_000, "coinbase": False,
        "fee": 500, "fee_rate": 10.0, "rbf": False,
        "status": {"confirmed": True, "height": 1000},
        "inputs": [{"txid": "a", "vout": n, "value": 1_000_100, "address": f"addr{n}",
                    "script_type": "p2wpkh", "sequence": 0xFFFFFFFF, "is_coinbase": False, "witness_items": 2}
                   for n in range(5)],
        "outputs": [{"n": n, "value": 1_000_000, "address": f"out{n}", "script_type": "p2wpkh",
                     "spent": "unspent"} for n in range(5)],
    }
    a = analysis_mod.analyze(detail, 1001)
    assert a["kind"] == "coinjoin", a["kind"]
    assert a["coinjoin"] is not None
    assert a["coinjoin"]["equal_outputs"] == 5
    assert a["coinjoin"]["denomination"] == 1_000_000
    assert "change" not in a, "coinjoin should have no change"
    assert "uih1" in a["signals"], a["signals"]
    assert "uih2" in a["signals"], a["signals"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8787")
    args = ap.parse_args()

    check_coinjoin_analysis()

    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path="/usr/bin/chromium", args=ARGS)
        page = browser.new_page(viewport={"width": 1440, "height": 900})
        errors = collect_errors(page)

        cb = fx.txid_of(*fx.SPECIAL["coinbase"])
        or_ = fx.txid_of(*fx.SPECIAL["opreturn"])
        seg = fx.txid_of(*fx.SPECIAL["segwit"])

        # coinbase: kind coinbase, no change, no coinjoin
        body, kind = check_panel(page, args.base, cb, [])
        assert kind == "coinbase", f"expected coinbase, got {kind}"
        assert "change" not in body
        assert "coinjoin" not in body

        # opreturn: op_return signal present
        body, kind = check_panel(page, args.base, or_, ["op_return"])
        assert "op_return" in body["signals"]

        # segwit: taproot keypath = 0 (p2wpkh), mixed types possible
        body, kind = check_panel(page, args.base, seg)
        assert body["taproot_keypath_inputs"] == 0

        results = {"console_errors": errors}
        page.close()
        browser.close()

    print(json.dumps(results, indent=1))
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
