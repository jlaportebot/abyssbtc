"""Python port of abyss-trace analysis rules over mock tx detail dicts.

Mirrors crates/abyss-trace/src/analysis.rs so the mock API returns the same
verdicts as the Rust server for the same transaction shape.
"""

# Script type declaration order (matches ScriptType in abyss-core/src/api.rs),
# used for tie-breaking in type_counts.
SCRIPT_TYPES = [
    "p2pk",
    "p2pkh",
    "p2sh",
    "p2wpkh",
    "p2wsh",
    "p2tr",
    "p2a",
    "op_return",
    "multisig",
    "unknown",
]

COINJOIN_MIN_DENOMINATION = 10_000
ROUND_VALUE_SATS = 100_000
DUST_SATS = 546
RBF_SEQUENCE = 0xFFFFFFFE
LOCKTIME_TIME_THRESHOLD = 500_000_000
ANTI_FEE_SNIPE_WINDOW = 2_016
EXCHANGE_FAN_LIMIT = 100


def _is_payable(output):
    return output["script_type"] != "op_return"


def _inputs_resolved(detail):
    if detail["coinbase"] or not detail["inputs"]:
        return False
    return all(
        not inp["is_coinbase"] and inp.get("value") is not None
        for inp in detail["inputs"]
    )


def _exactly_one(candidates):
    candidates = list(candidates)
    return candidates[0] if len(candidates) == 1 else None


def _classify_kind(detail):
    if detail["coinbase"]:
        return "coinbase"
    payable = [o for o in detail["outputs"] if _is_payable(o)]
    # coinjoin: some output value >= 10_000 occurs 3+ times and inputs >= count
    counts = {}
    for o in payable:
        if o["value"] >= COINJOIN_MIN_DENOMINATION:
            counts[o["value"]] = counts.get(o["value"], 0) + 1
    for value, count in counts.items():
        if count >= 3 and len(detail["inputs"]) >= count:
            return "coinjoin"
    # consolidation: 3+ inputs and exactly one payable output
    if len(detail["inputs"]) >= 3 and len(payable) == 1:
        return "consolidation"
    # self transfer: every payable output pays an input address
    if payable and _inputs_resolved(detail):
        input_addrs = {inp.get("address") for inp in detail["inputs"] if inp.get("address")}
        if all(o.get("address") in input_addrs for o in payable):
            return "self_transfer"
    # batch: 5+ payable outputs
    if len(payable) >= 5:
        return "batch"
    return "payment"


def _change_guess(detail):
    if detail["coinbase"]:
        return None
    # same address
    input_addrs = {inp.get("address") for inp in detail["inputs"] if inp.get("address")}
    candidates = [
        o["n"] for o in detail["outputs"]
        if _is_payable(o) and o.get("address") in input_addrs
    ]
    result = _exactly_one(candidates)
    if result is not None:
        return {"vout": result, "reason": "address_reuse"}
    # same script type
    if detail["inputs"]:
        shared = detail["inputs"][0]["script_type"]
        if all(inp["script_type"] == shared for inp in detail["inputs"]):
            candidates = [
                o["n"] for o in detail["outputs"] if o["script_type"] == shared
            ]
            result = _exactly_one(candidates)
            if result is not None:
                return {"vout": result, "reason": "script_type"}
    # only non-round
    if _inputs_resolved(detail) and any(
        _is_payable(o) and o["value"] % ROUND_VALUE_SATS == 0
        for o in detail["outputs"]
    ):
        candidates = [
            o["n"] for o in detail["outputs"]
            if _is_payable(o) and o["value"] % ROUND_VALUE_SATS != 0
        ]
        result = _exactly_one(candidates)
        if result is not None:
            return {"vout": result, "reason": "round_amount"}
    return None


def _coinjoin_info(detail):
    counts = {}
    for o in detail["outputs"]:
        if o["value"] >= COINJOIN_MIN_DENOMINATION:
            counts[o["value"]] = counts.get(o["value"], 0) + 1
    if not counts:
        return None
    best_value, best_count = None, 0
    for value, count in counts.items():
        if count > best_count or (count == best_count and value > best_value):
            best_value, best_count = value, count
    return {"equal_outputs": best_count, "denomination": best_value}


def _compute_signals(detail, reference_height):
    signals = []
    payable = [o for o in detail["outputs"] if _is_payable(o)]
    input_addrs = {inp.get("address") for inp in detail["inputs"] if inp.get("address")}

    if _inputs_resolved(detail):
        if any(o.get("address") in input_addrs for o in payable):
            signals.append("address_reuse")

    round_count = sum(
        1 for o in payable if o["value"] % ROUND_VALUE_SATS == 0
    )
    if 0 < round_count < len(payable):
        signals.append("round_payment")

    if _inputs_resolved(detail) and len(detail["inputs"]) >= 2 and len(payable) >= 2:
        in_values = [inp["value"] for inp in detail["inputs"] if inp.get("value") is not None]
        out_values = [o["value"] for o in payable]
        if in_values and out_values:
            if max(out_values) < min(in_values):
                signals.append("uih1")
            if min(out_values) < max(in_values):
                signals.append("uih2")

    input_types = [inp["script_type"] for inp in detail["inputs"]]
    if len(input_types) >= 2 and len(set(input_types)) >= 2:
        signals.append("mixed_input_types")

    if any(inp["sequence"] < RBF_SEQUENCE for inp in detail["inputs"]):
        signals.append("rbf_signaled")

    lt = detail["locktime"]
    if 0 < lt < LOCKTIME_TIME_THRESHOLD:
        if reference_height - ANTI_FEE_SNIPE_WINDOW <= lt < reference_height:
            signals.append("anti_fee_sniping")

    if any(_is_payable(o) and o["value"] < DUST_SATS for o in payable):
        signals.append("dust_output")

    if any(o["script_type"] == "op_return" for o in detail["outputs"]):
        signals.append("op_return")

    if len(detail["inputs"]) > EXCHANGE_FAN_LIMIT or len(detail["outputs"]) > EXCHANGE_FAN_LIMIT:
        signals.append("exchange_like")

    return signals


def _locktime_kind(locktime):
    if locktime == 0:
        return "none"
    if locktime < LOCKTIME_TIME_THRESHOLD:
        return "height"
    return "time"


def _taproot_keypath_inputs(detail):
    return sum(
        1 for inp in detail["inputs"]
        if inp["script_type"] == "p2tr" and inp["witness_items"] == 1
    )


def _type_counts(items, key):
    counts = {t: 0 for t in SCRIPT_TYPES}
    for item in items:
        counts[key(item)] = counts.get(key(item), 0) + 1
    ordered = sorted(
        [t for t in SCRIPT_TYPES if counts[t] > 0],
        key=lambda t: (-counts[t], SCRIPT_TYPES.index(t)),
    )
    return [{"type": t, "count": counts[t]} for t in ordered]


def analyze(detail, reference_height):
    """Analyze a transaction detail dict. Returns an analysis dict matching
    the TxAnalysis JSON shape."""
    kind = _classify_kind(detail)
    change = _change_guess(detail)
    coinjoin = _coinjoin_info(detail) if kind == "coinjoin" else None
    signals = _compute_signals(detail, reference_height)
    witness_discount = detail["size"] - detail["vsize"]
    result = {
        "kind": kind,
        "signals": signals,
        "locktime_kind": _locktime_kind(detail["locktime"]),
        "witness_discount_vbytes": witness_discount,
        "taproot_keypath_inputs": _taproot_keypath_inputs(detail),
        "input_types": _type_counts(detail["inputs"], lambda i: i["script_type"]),
        "output_types": _type_counts(detail["outputs"], lambda o: o["script_type"]),
    }
    if change is not None:
        result["change"] = change
    if coinjoin is not None:
        result["coinjoin"] = coinjoin
    return result
