"""The recorded history ends at the current figures: python3 frontend/mock/test_history.py"""
import time
import unittest

import fixtures as fx
import history


class History(unittest.TestCase):
    def test_newest_point_equals_current_estimates_and_size(self):
        fees, mp = fx.fees(), fx.mempool()
        for name in history.RANGES:
            point = history.history(name, time.time())["points"][-1]
            self.assertEqual(point[5:8], [fees["fastest"], fees["half_hour"], fees["hour"]], name)
            self.assertEqual(point[1:4], [mp["count"], mp["vsize"], mp["total_fee"]], name)


if __name__ == "__main__":
    unittest.main()
