#!/usr/bin/env python3
"""The health and stats fixtures keep the documented shapes and their sums add up."""
import re
import unittest
from pathlib import Path

import status

API = (Path(__file__).resolve().parents[2] / "docs" / "API.md").read_text()


class StatusFixtures(unittest.TestCase):
    def test_cache_counters_add_up_to_the_requests(self):
        s = status.stats()
        cache = s["cache"]
        self.assertEqual(cache["hits"] + cache["misses"] + cache["coalesced"], s["requests"])
        self.assertEqual(s["requests"], sum(r["count"] for r in s["routes"].values()))
        self.assertEqual(s["bytes_out"], sum(r["bytes_out"] for r in s["routes"].values()))

    def test_phases_are_the_documented_ones(self):
        section = API.split("### Engine phases")[1].split("###")[0]
        self.assertEqual(set(status.stats()["phases"]), set(re.findall(r"\| `([a-z_.0-9]+)` \|", section)))

    def test_memory_components_are_the_documented_ones(self):
        section = API.split("### Memory")[1].split("###")[0]
        for name in status.stats()["memory"]["components"]:
            self.assertIn(f"`{name}`", section)

    def test_quantiles_do_not_decrease(self):
        for r in [*status.stats()["routes"].values(), *status.stats()["phases"].values()]:
            self.assertTrue(r["p50_us"] <= r["p90_us"] <= r["p99_us"] <= r["max_us"])

    def test_health_has_every_source_at_the_tip(self):
        h = status.health()
        self.assertEqual({h[k]["height"] for k in ("rpc", "p2p", "electrs_db")}, {status.fx.tip_height()})


if __name__ == "__main__":
    unittest.main()
