"""Synthetic network analytics for the mock API.

Builds a full header chain backwards from the tip (spacing + per-epoch
difficulty) and derives NetworkInfo / NetworkEpoch / NetworkDay exactly per
docs/API.md section "Network analytics (/api/network*)".

Memoized per tip height: recomputed only when the tip advances, kept well
under 3 s for ~977 400 blocks.
"""
import math
import threading

EPOCH = 2016
HALVING = 210_000
SUPPLY_MAX = 2_099_999_997_690_000
INITIAL_SUBSIDY = 5_000_000_000  # sats
WORK_SCALE = 2.0 ** 48 / 65535  # == 2**32

# tip_height -> (info, epochs, days)
_CACHE = {}
_LAST_TIP = None
_LOCK = threading.Lock()


def _subsidy(height):
    return INITIAL_SUBSIDY >> (height // HALVING)


def _epoch_difficulty(epoch, total_epochs):
    if total_epochs <= 0:
        return 1.0
    return (2.0 ** (47.04 * epoch / total_epochs)) * (1.0 + 0.03 * math.sin(epoch / 3.0))


def synth_facts(tip_height, tip_time):
    """Return [(time, difficulty)] for heights 0..=tip_height, built backwards.

    spacing(h) = seconds between block h-1 and h.
    Difficulty is constant within an epoch.
    """
    total_epochs = tip_height // EPOCH
    ep_diff = [_epoch_difficulty(e, total_epochs) for e in range(total_epochs + 1)]

    facts = [(0, 0.0)] * (tip_height + 1)
    t = tip_time
    facts[tip_height] = (t, ep_diff[tip_height // EPOCH])
    for h in range(tip_height, 0, -1):
        t -= 600 + int(60.0 * math.sin(h / 5000.0))
        facts[h - 1] = (t, ep_diff[(h - 1) // EPOCH])
    return facts


def _window(facts, tip, n):
    """Core getnetworkhashps n: work of tip-n+1..=tip over span tip-n..=tip."""
    tip_time = facts[tip][0]
    lo = max(0, tip - n)
    span = tip_time - facts[lo][0]
    if span <= 0:
        return 0.0
    work = 0.0
    for h in range(max(0, tip - n + 1), tip + 1):
        work += facts[h][1] * WORK_SCALE
    return work / span


def _block_time(facts, tip, n):
    return (facts[tip][0] - facts[max(0, tip - n)][0]) / n


def _clamp(v, lo, hi):
    return max(lo, min(hi, v))


def compute(facts):
    """Return (info, epochs, days) per the API contract."""
    tip = len(facts) - 1
    tip_time, tip_diff = facts[tip]
    index = tip // EPOCH
    start_height = index * EPOCH
    retarget_height = start_height + EPOCH

    # --- hashrate / block_time windows ---
    hashrate = {n: _window(facts, tip, n) for n in (144, 1008, 4320)}
    block_time = {n: _block_time(facts, tip, n) for n in (144, 1008, 4320)}

    # --- epoch progress ---
    avg = None
    if tip > start_height:
        avg = (tip_time - facts[start_height][0]) / (tip - start_height)
    change = None
    retarget_eta = tip_time + (retarget_height - tip) * 600
    if avg is not None:
        change = 1_209_600.0 / _clamp(avg * 2015, 302_400, 4_838_400) - 1.0
        retarget_eta = tip_time + (retarget_height - tip) * avg
    previous_change = None
    if index > 0:
        previous_change = facts[start_height][1] / facts[start_height - EPOCH][1] - 1.0
    epoch = {
        "index": index,
        "start_height": start_height,
        "retarget_height": retarget_height,
        "blocks_mined": tip - start_height + 1,
        "blocks_left": retarget_height - tip,
    }
    if avg is not None:
        epoch["avg_block_time"] = avg
        epoch["difficulty_change"] = change
    epoch["retarget_eta"] = int(retarget_eta)
    if previous_change is not None:
        epoch["previous_change"] = previous_change

    # --- halving ---
    halving_height = (tip // HALVING + 1) * HALVING
    subsidy = _subsidy(tip + 1)
    next_subsidy = _subsidy(halving_height)
    halving = {
        "height": halving_height,
        "blocks_left": halving_height - tip,
        "eta": int(tip_time + (halving_height - tip) * 600),
        "subsidy": subsidy,
        "next_subsidy": next_subsidy,
    }

    # --- supply ---
    issued = 0
    for h in range(tip + 1):
        issued += _subsidy(h)
    supply = {"issued": issued, "max": SUPPLY_MAX}

    info = {
        "height": tip,
        "time": tip_time,
        "difficulty": tip_diff,
        "hashrate": {"day": hashrate[144], "week": hashrate[1008], "month": hashrate[4320]},
        "block_time": {"day": block_time[144], "week": block_time[1008], "month": block_time[4320]},
        "epoch": epoch,
        "halving": halving,
        "supply": supply,
    }

    # --- epochs list (oldest first) ---
    total_epochs = index + 1
    epochs = []
    for e in range(total_epochs):
        es = e * EPOCH
        ee = min(es + EPOCH - 1, tip)
        diff = facts[es][1]
        row = {
            "epoch": e,
            "start_height": es,
            "end_height": ee,
            "start_time": facts[es][0],
            "end_time": facts[ee][0],
            "difficulty": diff,
        }
        if ee > es:
            abt = (facts[ee][0] - facts[es][0]) / (ee - es)
            if abt > 0:
                row["avg_block_time"] = abt
                row["hashrate"] = diff * WORK_SCALE / abt
        if e > 0:
            row["change"] = diff / facts[es - EPOCH][1] - 1.0
        epochs.append(row)

    # --- days list, complete days only ---
    days = {}
    for h in range(tip + 1):
        t, d = facts[h]
        day = t // 86400
        entry = days.get(day)
        if entry is None:
            days[day] = {"day": day, "blocks": 0, "first_height": h,
                         "difficulty": d, "work": 0.0}
            entry = days[day]
        entry["blocks"] += 1
        entry["work"] += d * WORK_SCALE
        entry["difficulty"] = d  # difficulty of the highest block in the day
    # drop the tip's own (incomplete) day
    days.pop(tip_time // 86400, None)
    day_list = []
    for day in sorted(days):
        entry = days[day]
        day_list.append({
            "day": entry["day"],
            "blocks": entry["blocks"],
            "first_height": entry["first_height"],
            "difficulty": entry["difficulty"],
            "hashrate": entry["work"] / 86400.0,
        })

    return info, epochs, day_list


def get(tip_height, tip_time):
    """Memoized (info, epochs, days) for a tip; recomputed when the tip changes.

    One caller computes while the others wait: concurrent recomputes would take
    turns on the interpreter lock and each answer as late as all of them together.
    """
    global _LAST_TIP
    with _LOCK:
        if _LAST_TIP != tip_height:
            result = compute(synth_facts(tip_height, tip_time))
            _CACHE.clear()
            _CACHE[tip_height] = result
            _LAST_TIP = tip_height
        return _CACHE[tip_height]
