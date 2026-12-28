#!/usr/bin/env python3
"""Unit tests for frontend/mock/csvexport.py.

  python3 frontend/mock/test_csvexport.py
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import csvexport as cx  # noqa: E402

failures = []


def check(cond, msg):
    if not cond:
        failures.append(msg)


def lines_of(body):
    return body.split("\r\n")


def has_only_crlf(body):
    return "\n" not in body.replace("\r\n", "")


# ---------------------------------------------------------------- block txs
rows = [
    {"txid": "ab", "fee": None, "vsize": 210, "fee_rate": None, "value_out": 312_500_000,
     "n_in": 1, "n_out": 2, "coinbase": True},
    {"txid": "cd", "fee": 4200, "vsize": 226, "fee_rate": 4.2, "value_out": 50_000,
     "n_in": 1, "n_out": 2, "coinbase": False},
]
body = cx.block_txs_csv(rows)
ls = lines_of(body)
check(ls[0] == "index,txid,fee_sats,vsize,fee_rate,value_out_sats,n_in,n_out,coinbase", "block header row")
check(has_only_crlf(body) and body.endswith("\r\n"), "block CRLF line ends")
check(ls[1] == "0,ab,,210,,312500000,1,2,true", f"block coinbase row: {ls[1]!r}")
check(ls[2] == "1,cd,4200,226,4.20,50000,1,2,false", f"block row: {ls[2]!r}")
check(ls[-1] == "", "block ends after final CRLF")

# ---------------------------------------------------------------- address txs
rows = [
    {"txid": "a", "height": None, "time": None, "delta": 50_000, "fee": None},
    {"txid": "b", "height": 100, "time": 1_000_000, "delta": -10_000, "fee": 1_500},
    {"txid": "c", "height": 101, "time": 1_000_600, "delta": 0, "fee": None},
]
body = cx.address_txs_csv(rows)
ls = lines_of(body)
check(ls[0] == "txid,height,time,delta_sats", "address txs header row")
check(has_only_crlf(body), "address txs CRLF line ends")
check(ls[1] == "a,,,50000", f"address txs empty fields: {ls[1]!r}")
check(ls[2] == "b,100,1000000,-10000", f"address txs signed delta: {ls[2]!r}")
check(ls[3] == "c,101,1000600,0", f"address txs zero delta: {ls[3]!r}")

# ---------------------------------------------------------------- utxos
rows = [
    {"txid": "x", "vout": 1, "value": 546, "height": None},
    {"txid": "y", "vout": 0, "value": 9_000, "height": 5},
]
body = cx.utxos_csv(rows)
ls = lines_of(body)
check(ls[0] == "txid,vout,value_sats,height", "utxos header row")
check(has_only_crlf(body), "utxos CRLF line ends")
check(ls[1] == "x,1,546,", f"utxos empty height: {ls[1]!r}")
check(ls[2] == "y,0,9000,5", f"utxos row: {ls[2]!r}")

if failures:
    for m in failures:
        print("FAIL:", m)
    sys.exit(1)
print("csvexport OK")
sys.exit(0)
