"""CSV renderers for the export endpoints (pure, no I/O).

Mirrors crates/abyss-server/src/export.rs: RFC 4180 bodies with CRLF line
endings, a header row, empty fields for unknown values, booleans as
true/false, fee_rate with exactly two decimals or empty, signed deltas.
"""
from datetime import datetime, timezone

HEADER_BLOCK = "index,txid,fee_sats,vsize,fee_rate,value_out_sats,n_in,n_out,coinbase\r\n"
HEADER_ADDR_TXS = "txid,height,time,delta_sats\r\n"
HEADER_UTXOS = "txid,vout,value_sats,height\r\n"
HEADER_BALANCES = ("address,height,block_hash,time,time_utc,balance_sats,funded_sats,spent_sats,"
                   "tx_count,scan_complete\r\n")


def _fmt(v):
    """Render one CSV field: None -> empty, booleans as true/false, else decimal."""
    if v is None:
        return ""
    if v is True:
        return "true"
    if v is False:
        return "false"
    return str(v)


def _fee_rate(rate):
    return "" if rate is None else f"{rate:.2f}"


def _row(*fields):
    return ",".join(_fmt(f) for f in fields) + "\r\n"


def block_txs_csv(rows):
    """`GET /api/block/:id/txs.csv`: index,txid,fee_sats,vsize,fee_rate,value_out_sats,n_in,n_out,coinbase.

    `rows` is already in block order; index numbers them 0..n-1.
    """
    out = [HEADER_BLOCK]
    for i, t in enumerate(rows):
        out.append(_row(i, t["txid"], t.get("fee"), t["vsize"], _fee_rate(t.get("fee_rate")),
                        t["value_out"], t["n_in"], t["n_out"], t["coinbase"]))
    return "".join(out)


def address_txs_csv(rows):
    """`GET /api/address/:addr/txs.csv`: txid,height,time,delta_sats, newest first, mempool rows first."""
    out = [HEADER_ADDR_TXS]
    for r in rows:
        out.append(_row(r["txid"], r.get("height"), r.get("time"), r["delta"]))
    return "".join(out)


def utxos_csv(rows):
    """`GET /api/address/:addr/utxos.csv`: txid,vout,value_sats,height."""
    out = [HEADER_UTXOS]
    for u in rows:
        out.append(_row(u["txid"], u["vout"], u["value"], u["height"]))
    return "".join(out)


PROFILE_SCALARS = ("height", "time", "coin_days_destroyed", "op_return_bytes", "segwit_txs", "rbf_txs", "tx_count")
HEADER_TRANSFERS = "txid,value_out_sats,to_self_sats,moved_sats,fee_sats,fee_rate,vsize,n_in,n_out,time,height,block_hash\r\n"
TRANSFER_KEYS = ("txid", "value_out", "to_self", "moved", "fee", "fee_rate", "vsize", "n_in", "n_out", "time", "height", "block_hash")
HEADER_REPLACEMENTS = "at,old_txid,old_fee_sats,old_fee_rate,new_txid,new_fee_sats,new_fee_rate,signalled\r\n"


def profile_csv(d):
    """`GET /api/blocks/profile.csv`: one row per block of the series."""
    wide = [k for k in ("outputs_count", "outputs_value", "inputs_count", "inputs_value")]
    header = list(PROFILE_SCALARS) + [f"{k}_{t}" for k in wide for t in d["script_types"]]
    header += [f"age_{k}_{b}" for k in ("value", "count") for b in range(len(d["age_value"]))]
    columns = [d[k] for k in PROFILE_SCALARS] + [col for k in wide for col in d[k]] + d["age_value"] + d["age_count"]
    return "".join([_row(*header)] + [_row(*fields) for fields in zip(*columns)])


def transfers_csv(answer):
    """`GET /api/transfers.csv`: one row per transfer."""
    return HEADER_TRANSFERS + "".join(_row(*(t.get(k) for k in TRANSFER_KEYS)) for t in answer["transfers"])


def replacements_csv(answer):
    """`GET /api/mempool/replacements.csv`: one row per replacement."""
    out = [HEADER_REPLACEMENTS]
    for r in answer["replacements"]:
        old, new = r["old"], r["new"]
        out.append(_row(r["at"], old["txid"], old["fee"], _fee_rate(old["fee_rate"]), new["txid"], new["fee"],
                        _fee_rate(new["fee_rate"]), old["signalled"]))
    return "".join(out)


def balances_csv(report):
    """`POST /api/balances.csv`: one row per address of a BalancesAt."""
    out = [HEADER_BALANCES]
    for i in report["items"]:
        utc = datetime.fromtimestamp(i["time"], timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        out.append(_row(i["address"], i["height"], i["hash"], i["time"], utc, i["balance"],
                        i["funded_sum"], i["spent_sum"], i["tx_count"], i["scan"]["complete"]))
    return "".join(out)
