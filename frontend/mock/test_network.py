"""Unit checks for frontend/mock/network.py on a small synthetic chain.

Run: python3 frontend/mock/test_network.py
"""
import math
import sys
import threading

sys.path.insert(0, __import__("os").path.dirname(__file__))
import network  # noqa: E402

EPOCH = 2016
HALVING = 210_000


def approx(a, b, tol=1e-6):
    assert abs(a - b) <= tol * max(1.0, abs(a), abs(b)), f"{a} != {b}"


def check_single_flight(tip_height, tip_time, callers=4):
    """The page asks for info, epochs and days at once: one new tip, one recompute."""
    calls, real = [], network.synth_facts

    def counted(*args):
        calls.append(args)
        return real(*args)

    network.synth_facts = counted
    threads = [threading.Thread(target=network.get, args=(tip_height, tip_time)) for _ in range(callers)]
    try:
        for t in threads:
            t.start()
        for t in threads:
            t.join()
    finally:
        network.synth_facts = real
    assert len(calls) == 1, f"{len(calls)} recomputes for one tip"


def main():
    # Tiny chain: 3 epochs, tip inside the 3rd. tip_time chosen so times stay positive.
    tip_height = 3 * EPOCH + 500
    tip_time = 1_700_000_000
    facts = network.synth_facts(tip_height, tip_time)
    assert len(facts) == tip_height + 1

    # difficulty constant within an epoch, changes between epochs
    d0 = facts[0][1]
    d_epoch1 = facts[EPOCH][1]
    d_epoch2 = facts[2 * EPOCH][1]
    assert d0 == facts[EPOCH - 1][1]
    assert d_epoch1 != d0
    assert d_epoch2 != d_epoch1

    # times strictly increase going forward (built backwards)
    for h in range(1, tip_height + 1):
        assert facts[h][0] > facts[h - 1][0], f"time not monotonic at {h}"

    # spacing between h-1 and h == 600 + int(60*sin(h/5000))
    for h in range(1, 50):
        expected = facts[h - 1][0] + (600 + int(60.0 * math.sin(h / 5000.0)))
        assert facts[h][0] == expected, f"spacing off at {h}"

    info, epochs, days = network.compute(facts)

    # --- info sanity ---
    assert info["height"] == tip_height
    assert info["difficulty"] == facts[tip_height][1]
    assert info["hashrate"]["day"] > 0
    assert info["block_time"]["day"] > 0
    assert 500 < info["block_time"]["day"] < 700

    ep = info["epoch"]
    assert ep["index"] == tip_height // EPOCH
    assert ep["start_height"] == (tip_height // EPOCH) * EPOCH
    assert ep["blocks_mined"] == tip_height - ep["start_height"] + 1
    assert ep["blocks_left"] == ep["retarget_height"] - tip_height
    assert ep["avg_block_time"] is not None
    assert 500 < ep["avg_block_time"] < 700
    assert -0.75 <= ep["difficulty_change"] <= 3.0
    assert ep["retarget_eta"] > tip_time
    assert ep["previous_change"] is not None  # not epoch 0

    # --- halving ---
    assert info["halving"]["height"] == (tip_height // HALVING + 1) * HALVING
    assert info["halving"]["blocks_left"] == info["halving"]["height"] - tip_height
    assert info["halving"]["subsidy"] == 5_000_000_000 >> ((tip_height + 1) // HALVING)
    assert info["halving"]["next_subsidy"] == 5_000_000_000 >> (info["halving"]["height"] // HALVING)
    assert info["halving"]["eta"] > tip_time

    # --- supply ---
    expected_issued = sum(5_000_000_000 >> (h // HALVING) for h in range(tip_height + 1))
    assert info["supply"]["issued"] == expected_issued
    assert info["supply"]["max"] == 2_099_999_997_690_000

    # --- epochs list ---
    assert epochs[0]["epoch"] == 0
    assert epochs[-1]["epoch"] == tip_height // EPOCH
    assert epochs[-1]["end_height"] == tip_height
    assert "change" not in epochs[0]  # epoch 0 omits change
    for e in epochs[1:]:
        assert e["change"] is not None
    # last epoch avg/hashrate present (multi-block)
    assert epochs[-1]["avg_block_time"] is not None
    assert epochs[-1]["hashrate"] is not None

    # --- days: complete days only, tip day excluded ---
    assert all(isinstance(d["day"], int) for d in days)
    assert days == sorted(days, key=lambda d: d["day"])  # oldest first
    tip_day = tip_time // 86400
    assert all(d["day"] != tip_day for d in days)
    for d in days:
        assert d["blocks"] >= 1
        assert d["difficulty"] > 0
        assert d["hashrate"] > 0

    # --- memoization: same tip returns cached object ---
    info_a, _, _ = network.get(tip_height, tip_time)
    info_b, _, _ = network.get(tip_height, tip_time)
    assert info_a is info_b
    check_single_flight(tip_height + 1, tip_time)

    # --- performance: ~977k blocks recompute < 3 s ---
    import time
    big = 977_400
    big_time = 1_796_000_000
    # Processor time: the wall clock would measure whatever else the machine is doing.
    t0 = time.process_time()
    bi, be, bd = network.get(big, big_time)
    dt = time.process_time() - t0
    assert dt < 3.0, f"recompute took {dt:.2f}s"
    assert bi["height"] == big
    assert abs(bi["difficulty"] - 1.4e14) < 0.5e14
    assert len(be) == big // EPOCH + 1
    print(f"big-chain recompute: {dt:.3f}s for {big} blocks")

    print("ALL TESTS PASSED")


if __name__ == "__main__":
    main()
