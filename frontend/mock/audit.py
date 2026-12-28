"""Deterministic block-audit mock data for the block page audit panel.

Mirrors the contract in docs/API.md ("Block audit"). Every block within 20 of
the tip gets an audit; older blocks have none (return None).
"""
from __future__ import annotations

from typing import Optional

import fixtures as fx  # noqa: E402  (imported by name from the mock package)

# A block this close to the tip or closer has an audit.
AUDIT_WINDOW = 20
# not_projected positions are every 10th block position below tx_count.
NOT_PROJECTED_STEP = 10
# unseen positions are every 50th block position below tx_count.
UNSEEN_STEP = 50
# Synthetic "left out by the miner" transactions, highest fee rate first.
MISSING_COUNT = 37
MISSING_BASE_VSIZE = 110
MISSING_VSIZE_STEP = 7
MISSING_BASE_RATE = 60.0
MISSING_RATE_STEP = 1.25


def missing_txs(h: int) -> list:
    """Synthetic "left out by the miner" transactions, highest fee rate first."""
    out = []
    for k in range(MISSING_COUNT):
        out.append({
            "txid": fx.sha("missing", h, k),
            "vsize": MISSING_BASE_VSIZE + MISSING_VSIZE_STEP * k,
            "fee_rate": round(MISSING_BASE_RATE - MISSING_RATE_STEP * k, 2),
        })
    return out


def projected_sums(h, matched_positions, missing):
    """Sum matched and missing vsize/fees for the projection."""
    shapes = fx.block_shapes(h)
    matched_vsize = sum(shapes[i]["vsize"] for i in matched_positions)
    missing_vsize = sum(m["vsize"] for m in missing)
    matched_fees = sum(shapes[i]["fee"] for i in matched_positions)
    missing_fees = sum(int(m["fee_rate"] * m["vsize"]) for m in missing)
    return matched_vsize, missing_vsize, matched_fees, missing_fees


def block_audit(h: int) -> Optional[dict]:
    """BlockAudit dict for block `h`, or None when it has no audit."""
    if h < fx.tip_height() - AUDIT_WINDOW:
        return None
    n = fx.tx_count(h)
    t = fx.block_time(h)
    not_projected = [i for i in range(NOT_PROJECTED_STEP, n, NOT_PROJECTED_STEP)]
    unseen = [i for i in range(UNSEEN_STEP, n, UNSEEN_STEP)]
    np_set = set(not_projected)
    matched_positions = [i for i in range(1, n) if i not in np_set]

    mined_txs = n - 1
    matched_txs = mined_txs - len(not_projected)
    missing = missing_txs(h)
    missing_count = len(missing)

    matched_vsize, missing_vsize, matched_fees, missing_fees = projected_sums(
        h, matched_positions, missing
    )
    projected_txs = matched_txs + missing_count
    projected_vsize = matched_vsize + missing_vsize
    match_rate = round(100.0 * matched_vsize / projected_vsize, 2)
    projected_fees = matched_fees + missing_fees

    return {
        "height": h,
        "hash": fx.block_hash(h),
        "projected_at": t - 2,
        "audited_at": t + 1,
        "projected_txs": projected_txs,
        "projected_vsize": projected_vsize,
        "projected_fees": projected_fees,
        "mined_txs": mined_txs,
        "matched_txs": matched_txs,
        "match_rate": match_rate,
        "missing_count": missing_count,
        "missing": missing,
        "not_projected": not_projected,
        "unseen": unseen,
    }
