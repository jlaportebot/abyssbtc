"""The balances fixture keeps the documented contract: python3 frontend/mock/test_balances.py"""
import unittest

import balances
import fixtures as fx


class Balances(unittest.TestCase):
    def test_total_and_block_are_shared_by_all_items(self):
        addresses = [fx.make_address("a"), fx.make_address("b", "p2pkh")]
        got = balances.batch({"addresses": addresses, "height": fx.TIP0 - 100})
        self.assertTrue(got["complete"])
        self.assertEqual(got["total"], sum(i["balance"] for i in got["items"]))
        for item in got["items"]:
            self.assertEqual((item["height"], item["hash"]), (got["height"], got["hash"]))
            self.assertEqual(item["balance"], item["funded_sum"] - item["spent_sum"])
            self.assertGreaterEqual(item["balance"], 0)

    def test_time_picks_the_last_block_not_after_it_and_the_future_the_tip(self):
        when = fx.block_time(fx.TIP0 - 50) + 1
        self.assertEqual(balances.block_at_time(when), fx.TIP0 - 50)
        self.assertEqual(balances.block_at_time(when + 10 ** 8), fx.tip_height())

    def test_partial_scan_finishes_after_some_rounds(self):
        seen = [balances.batch({"addresses": [fx.PARTIAL]})["complete"] for _ in range(3)]
        self.assertEqual(seen, [False, False, True])

    def test_bad_requests(self):
        a = fx.make_address("a")
        for body in ({"addresses": []}, {"addresses": [a, a]}, {"addresses": ["x"]},
                     {"addresses": [a], "height": 1, "time": 1}, {"addresses": [a], "height": 10 ** 7}):
            with self.assertRaises(ValueError):
                balances.batch(body)


if __name__ == "__main__":
    unittest.main()
