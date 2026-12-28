#!/usr/bin/env python3
"""The wallet fixture agrees with itself and with contract 5. Run: python3 frontend/mock/test_wallet.py"""
import unittest

import fixtures as fx
import wallet as w


def answer(key, **extra):
    return w.wallet({"key": key, **extra})


class Wallet(unittest.TestCase):
    def agrees(self, a, every):
        total = a["totals"]["balance"]
        self.assertEqual(total, sum(x["balance"] for x in a["addresses"]))
        self.assertEqual(total, sum(t["net"] for t in every))
        self.assertEqual(total, a["balance_history"][-1]["balance"] if a["balance_history"] else 0)
        self.assertEqual(a["totals"]["funded_sum"] - a["totals"]["spent_sum"], total)
        self.assertEqual(a["totals"]["used_addresses"], len(a["addresses"]))
        self.assertTrue(all(t["net"] == t["funded"] - t["spent"] for t in every))

    def test_figures_agree_for_every_wallet_and_past_block(self):
        for key in (w.make_key("a"), w.BIG, w.make_key("b", "ypub")):
            for extra in ({}, {"height": fx.TIP0 - 50_000}):
                a = w._everything({"key": key, **extra})
                self.agrees(a, a["transactions"])
                self.assertTrue(all(t["height"] <= a["height"] for t in a["transactions"]))

    def test_big_wallet_has_1000_addresses_200_rows_and_500_points(self):
        a = answer(w.BIG)
        self.assertEqual(len(a["addresses"]), 1001)  # and the pending one
        self.assertEqual(len(a["transactions"]), 200)
        self.assertGreater(a["transactions_total"], 1000)
        self.assertLessEqual(len(a["balance_history"]), 500)
        self.assertEqual(a["balance_history"][-1]["balance"], a["totals"]["balance"])

    def test_thinning_keeps_first_last_highest_and_lowest(self):
        points = [{"balance": v} for v in [5] + [1] * 600 + [99, 0] + [2] * 600]
        kept = [p["balance"] for p in w.thin(points)]
        self.assertLessEqual(len(kept), 500)
        self.assertEqual((kept[0], kept[-1], max(kept), min(kept)), (5, 2, 99, 0))

    def test_an_incomplete_answer_completes(self):
        rounds = [answer(w.PARTIAL) for _ in range(3)]
        self.assertEqual([a["complete"] for a in rounds], [False, False, True])
        self.assertLess(rounds[0]["transactions_total"], rounds[2]["transactions_total"])
        for a in rounds:
            self.agrees(a, a["transactions"])
        self.assertTrue(any(not x["scan"]["complete"] for x in rounds[0]["addresses"]))

    def test_pending_address_is_used_and_not_proposed(self):
        a = answer(w.make_key("a"))
        pending = [x for x in a["addresses"] if x["pending"]]
        self.assertEqual([(x["balance"], x["chain"]) for x in pending], [(0, "receive")])
        chain = a["chains"][0]
        self.assertEqual(chain["next_unused"], pending[0]["index"] + 1)
        self.assertNotIn(chain["next_address"], [x["address"] for x in a["addresses"]])

    def test_the_past_lists_no_pending_address_and_chains_stay_the_present(self):
        key = w.make_key("past")
        now = answer(key)
        then = answer(key, height=now["transactions"][-3]["height"])
        self.assertFalse([x for x in then["addresses"] if x["pending"]])
        self.assertLess(then["totals"]["used_addresses"], now["totals"]["used_addresses"])
        self.assertEqual(then["totals"]["used_addresses"], len(then["addresses"]))
        self.assertEqual(then["chains"], now["chains"])

    def test_empty_wallet(self):
        a = answer(w.EMPTY)
        self.assertEqual((a["totals"]["balance"], a["addresses"], a["balance_history"]), (0, [], []))
        self.assertEqual([(c["used"], c["scanned"], c["next_unused"]) for c in a["chains"]], [(0, 20, 0)] * 2)
        self.assertNotIn("last_used", a["chains"][0])

    def test_script_types(self):
        self.assertEqual(answer(w.make_key("a"))["script_from"], "key")
        found = answer(w.HISTORY_XPUB)
        self.assertEqual((found["script"], found["script_from"], found["other_scripts"]), ("p2tr", "history", ["p2pkh"]))
        self.assertEqual(answer(w.HISTORY_XPUB, script="p2pkh")["script_from"], "request")
        with self.assertRaises(w.WalletError):
            answer(w.make_key("a"), script="p2pkh")

    def test_secrets_are_refused_without_being_echoed(self):
        secret = "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi"
        for bad in (secret, "abandon " * 11 + "about", "L1aW4aubDFB7yfras2S1mN3bqg9nwySY8nkoLmJebSLD5BWv3ENZ"):
            with self.assertRaises(w.WalletError) as caught:
                answer(bad)
            self.assertEqual(caught.exception.message, w.SECRET_MESSAGE)

    def test_too_large(self):
        with self.assertRaises(w.WalletError) as caught:
            answer(w.TOO_LARGE)
        self.assertEqual(caught.exception.code, "too_large")

    def test_csvs(self):
        key = w.make_key("a")
        a = answer(key)
        rows = w.addresses_csv({"key": key})[0].splitlines()
        self.assertTrue(rows[0].startswith("chain,index,address,height,block_hash"))
        self.assertEqual(len(rows) - 1, len(a["addresses"]))
        self.assertEqual(sum(int(r.split(",")[7]) for r in rows[1:]), a["totals"]["balance"])
        txs = w.transactions_csv({"key": w.BIG})[0].splitlines()
        self.assertEqual(len(txs) - 1, answer(w.BIG)["transactions_total"])

    def test_address_and_transaction_pages_agree(self):
        a = answer(w.make_key("a"))
        first = a["addresses"][0]
        self.assertEqual(sum(r["delta"] for r in fx.history(first["address"])), first["balance"])
        t = a["transactions"][0]
        detail = w.tx_detail(t["txid"])
        self.assertEqual(detail["value_in"] - detail["value_out"], detail["fee"])


if __name__ == "__main__":
    unittest.main()
