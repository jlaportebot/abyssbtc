"""Mock of POST /api/wallet and its CSVs (docs/API.md, contract 5): one deterministic wallet per
public key and script type. Every figure is added up from one list of transactions, so the totals,
the addresses, the history, the address page and the transaction page agree."""
import functools
import hashlib
import re
from datetime import datetime, timezone

import fixtures as fx

SCRIPTS = ("p2wpkh", "p2tr", "p2sh-p2wpkh", "p2pkh")
VERSIONS = {"xpub": "0488b21e", "ypub": "049d7cb2", "zpub": "04b24746"}
OWN_SCRIPT = {"ypub": "p2sh-p2wpkh", "zpub": "p2wpkh"}
ADDRESS_KIND = {"p2wpkh": "p2wpkh", "p2tr": "p2tr", "p2sh-p2wpkh": "p2sh", "p2pkh": "p2pkh"}
MAX_USED, LISTED_TXS, HISTORY_POINTS = 1000, 200, 500
DEFAULT_GAP, MAX_GAP = 20, 100
PARTIAL_ROUNDS = 2
CHAINS = ("receive", "change")
SECRET_MESSAGE = ("this looks like a private key or a recovery phrase: never enter it anywhere "
                  "but in your wallet")
PRIVATE = re.compile(r"(^|[^1-9A-HJ-NP-Za-km-z])([xyztuv]prv|[5KL9c][1-9A-HJ-NP-Za-km-z]{50,51}($|[^1-9A-HJ-NP-Za-km-z]))", re.I)
OTHER_KEYS = {"Ypub": "a multisig key", "Zpub": "a multisig key", "tpub": "a testnet key",
              "upub": "a testnet key", "vpub": "a testnet key"}
_rounds = {}
_details = {}


class WalletError(Exception):
    def __init__(self, code, message, retry=0):
        self.code, self.message, self.retry = code, message, retry


def make_key(seed, prefix="zpub", depth=3):
    """A well-formed (checksummed) public key that stands for the wallet named `seed`."""
    body = hashlib.sha256(f"wallet:{seed}".encode()).digest()
    point = b"\x02" + hashlib.sha256(body).digest()
    payload = bytes.fromhex(VERSIONS[prefix]) + bytes([depth]) + bytes(8) + body + point
    return fx.base58check(payload)


# Keys with a behaviour of their own; every other key is an ordinary wallet of a dozen addresses.
EMPTY = make_key("empty")
BIG = make_key("big")
PARTIAL = make_key("partial")
TOO_LARGE = make_key("too-large")
BUSY_ONCE, BUSY_ALWAYS = make_key("busy-once"), make_key("busy-always")
HISTORY_XPUB = make_key("history", "xpub")
SIZES = {EMPTY: (0, 0), BIG: (700, 300)}


def _check_key(key):
    if not isinstance(key, str):
        raise WalletError("bad_request", "give a key")
    if PRIVATE.search(key) or len(key.split()) >= 12:
        raise WalletError("bad_request", SECRET_MESSAGE)
    if key[:4] in OTHER_KEYS:
        raise WalletError("bad_request", f"this is {OTHER_KEYS[key[:4]]}, which is not read here")
    if key[:4] not in VERSIONS or not 100 <= len(key) <= 115:
        raise WalletError("bad_request", "not an extended public key")


def _script_of(key, asked):
    own = OWN_SCRIPT.get(key[:4])
    if asked is not None and asked not in SCRIPTS:
        raise WalletError("bad_request", "unknown script type")
    if own and asked not in (None, own):
        raise WalletError("bad_request", f"a {key[:4]} is {own}, not {asked}")
    if own:
        return own, "key"
    return (asked, "request") if asked else ("p2wpkh" if key != HISTORY_XPUB else "p2tr", "history")


def _sizes(key, script):
    if key == HISTORY_XPUB:
        return {"p2tr": (8, 4), "p2pkh": (3, 1)}.get(script, (0, 0))
    if key[:4] == "xpub" and script != "p2wpkh":
        return (0, 0)
    return SIZES.get(key, (12, 7))


def _indices(r, count):
    """`count` used indices from 0 upwards with a few holes."""
    if not count:
        return []
    return [0] + sorted(r.sample(range(1, count + count // 3 + 2), count - 1))


class Ledger:
    """The wallet's transactions, oldest first, made by receiving, paying and moving inside."""

    def __init__(self, seed, script, sizes):
        self.r = fx.rng("wallet", seed, script)
        self.seed, self.kind = f"{seed}:{script}", ADDRESS_KIND[script]
        self.utxos, self.txs = [], []
        receive, change = (_indices(self.r, n) for n in sizes)
        self.slots = {"receive": receive, "change": change}
        self._build(list(receive), list(change))

    def address(self, chain, index):
        return fx.make_address(f"w:{self.seed}:{chain}:{index}", self.kind)

    def _build(self, receive, change):
        total = len(receive) + len(change) + (len(change) // 4 + 1 if receive else 0)
        heights = sorted(self.r.sample(range(fx.TIP0 - 120_000, fx.TIP0 - 5), total))
        ops = ["receive"] * len(receive) + ["pay"] * len(change)
        ops += ["move"] * (total - len(ops))
        self.r.shuffle(ops)
        for height in heights:
            op = self._next_op(ops)
            self._add(height, op, receive, change)

    def _next_op(self, ops):
        """The next operation that can be done: spending needs a coin."""
        at = next((i for i, op in enumerate(ops) if op == "receive" or self.utxos), 0)
        return ops.pop(at)

    def _add(self, height, op, receive, change):
        txid = fx.sha("wallet-tx", self.seed, len(self.txs))
        if op == "receive":
            index = receive.pop(0)
            value = self.r.randint(200_000, 90_000_000)
            inputs, fee = [(None, value + 900)], 900
            outputs = [(("receive", index), value)]
        else:
            inputs, outputs, fee = self._spend(op, change)
        self._record(txid, height, inputs, outputs, fee)

    def _spend(self, op, change):
        taken = [self.utxos.pop(self.r.randrange(len(self.utxos))) for _ in range(min(len(self.utxos), self.r.randint(1, 2)))]
        value = sum(u[1] for u in taken)
        fee = min(value // 4, self.r.randint(300, 4_000))
        if op == "move" or not change:
            return taken, [(("receive", self.slots["receive"][0]), value - fee)], fee
        pay = int((value - fee) * self.r.uniform(0.2, 0.7))
        return taken, [(None, pay), (("change", change.pop(0)), value - fee - pay)], fee

    def _record(self, txid, height, inputs, outputs, fee):
        self.txs.append({"txid": txid, "height": height, "time": fx.block_time(height),
                         "inputs": inputs, "outputs": outputs, "fee": fee})
        self.utxos += [(slot, value) for slot, value in outputs if slot]


@functools.lru_cache(maxsize=16)
def ledger(key, script):
    book = Ledger(key, script, _sizes(key, script))
    _register(book)
    return book


def _movements(txs):
    """`{slot: [(tx, funded, spent)]}` in the order of `txs`, one entry per transaction and slot."""
    out = {}
    for tx in txs:
        mine = {}
        for side, rows in enumerate((tx["outputs"], tx["inputs"])):
            for slot, value in rows:
                if slot:
                    mine.setdefault(slot, [0, 0])[side] += value
        for slot, (funded, spent) in mine.items():
            out.setdefault(slot, []).append((tx, funded, spent))
    return out


def _register(book):
    """Lets the address page and the transaction page show the same coins."""
    for slot, moves in _movements(book.txs).items():
        fx.HIST[book.address(*slot)] = [
            {"txid": tx["txid"], "height": tx["height"], "time": tx["time"], "delta": funded - spent}
            for tx, funded, spent in reversed(moves)]
    for n, tx in enumerate(book.txs):
        fx.TXIDX[tx["txid"]] = (tx["height"], 3 + n % 2000)
        _details[tx["txid"]] = (book, tx)


def _end(book, slot, value, n, name):
    address = book.address(*slot) if slot else fx.make_address(f"{name}:{n}", "p2wpkh")
    return {"n": n, "value": value, "address": address, "script_type": book.kind if slot else "p2wpkh"}


def tx_detail(txid):
    """The TxDetail of a wallet transaction, or None."""
    found = _details.get(txid)
    if not found:
        return None
    book, tx = found
    inputs = [{**_end(book, slot, value, n, f"{txid}:in"), "txid": fx.sha("prev", txid, n), "vout": 0,
               "sequence": 4294967293, "is_coinbase": False, "witness_items": 2} for n, (slot, value) in enumerate(tx["inputs"])]
    outputs = [{**_end(book, slot, value, n, f"{txid}:out"), "spent": "unknown"} for n, (slot, value) in enumerate(tx["outputs"])]
    vsize = 68 * len(inputs) + 31 * len(outputs) + 11
    value_out = sum(o["value"] for o in outputs)
    return {"txid": txid, "wtxid": fx.sha("wtx", txid), "version": 2, "locktime": 0, "size": vsize + 80, "vsize": vsize,
            "weight": vsize * 4, "value_in": value_out + tx["fee"], "value_out": value_out, "coinbase": False,
            "fee": tx["fee"], "fee_rate": round(tx["fee"] / vsize, 2), "rbf": True, "inputs": inputs, "outputs": outputs,
            "status": {"confirmed": True, "height": tx["height"], "block_hash": fx.block_hash(tx["height"]), "block_time": tx["time"]}}


def _height_of(body):
    height, when = body.get("height"), body.get("time")
    if height is not None and when is not None:
        raise WalletError("bad_request", "give height or time, not both")
    if when is not None:
        return _block_at(when)
    if height is not None and height > fx.tip_height():
        raise WalletError("bad_request", "height is above the tip")
    return fx.tip_height() if height is None else height


def _block_at(when):
    lo, hi = 0, fx.tip_height()
    while lo < hi:
        mid = (lo + hi + 1) // 2
        lo, hi = (mid, hi) if fx.block_time(mid) <= when else (lo, mid - 1)
    return lo


def _read(key, book, upto):
    """The transactions read by now, and whether that is all of them."""
    rows = [tx for tx in book.txs if tx["height"] <= upto]
    if key != PARTIAL:
        return rows, True
    round_ = _rounds.get(key, 0)
    _rounds[key] = (round_ + 1) % (PARTIAL_ROUNDS + 1)
    if round_ == PARTIAL_ROUNDS:
        return rows, True
    return rows[:len(rows) * (round_ + 1) // (PARTIAL_ROUNDS + 1)], False


def _address(book, slot, moves, done):
    funded, spent = sum(m[1] for m in moves), sum(m[2] for m in moves)
    out = {"address": book.address(*slot), "chain": slot[0], "index": slot[1], "pending": False,
           "balance": funded - spent, "funded_sum": funded, "spent_sum": spent, "tx_count": len(moves),
           "scan": {"complete": done, "scanned_heights": len(moves), "total_heights": len(moves) + (not done),
                    "as_of_height": fx.tip_height()}}
    if moves:
        out.update(first_height=moves[0][0]["height"], last_height=moves[-1][0]["height"])
    return out


def _addresses(book, rows, later):
    """Used addresses in the order of the contract: receive before change, by index."""
    used, unread = _movements(rows), _movements(later)
    order = sorted(used, key=lambda s: (CHAINS.index(s[0]), s[1]))
    return [_address(book, slot, used[slot], slot not in unread) for slot in order]


def _pending(book, addresses):
    """One address that only a pool transaction pays yet: used, holding nothing."""
    if not book.slots["receive"]:
        return addresses
    index = book.slots["receive"][-1] + 1
    entry = {"address": book.address("receive", index), "chain": "receive", "index": index, "pending": True,
             "balance": 0, "funded_sum": 0, "spent_sum": 0, "tx_count": 0,
             "scan": {"complete": True, "scanned_heights": 0, "total_heights": 0, "as_of_height": fx.tip_height()}}
    at = sum(a["chain"] == "receive" for a in addresses)
    return addresses[:at] + [entry] + addresses[at:]


def _chain(book, name, addresses, gap):
    used = [a["index"] for a in addresses if a["chain"] == name]
    last = max(used, default=-1)
    out = {"chain": name, "used": len(used), "scanned": last + 1 + gap, "next_unused": last + 1,
           "next_address": book.address(name, last + 1)}
    if used:
        out["last_used"] = last
    return out


def _transaction(tx):
    funded = sum(v for s, v in tx["outputs"] if s)
    spent = sum(v for s, v in tx["inputs"] if s)
    return {"txid": tx["txid"], "height": tx["height"], "time": tx["time"], "funded": funded,
            "spent": spent, "net": funded - spent}


def thin(points, limit=HISTORY_POINTS):
    """At most `limit` points: first, last, highest and lowest always, the rest evenly spread."""
    if len(points) <= limit:
        return points
    values = [p["balance"] for p in points]
    keep = {0, len(points) - 1, values.index(max(values)), values.index(min(values))}
    spread = limit - len(keep)
    keep |= {round(i * (len(points) - 1) / (spread - 1)) for i in range(spread)}
    return [points[i] for i in sorted(keep)]


def _history(txs):
    points, balance = [], 0
    for tx in txs:
        balance += tx["net"]
        if points and points[-1]["height"] == tx["height"]:
            points[-1]["balance"] = balance
        else:
            points.append({"height": tx["height"], "time": tx["time"], "balance": balance})
    return thin(points)


def _check_busy(key):
    """`too_busy`: once for one key (every other request), always for the other."""
    if key == BUSY_ONCE:
        _rounds[key] = (_rounds.get(key, 0) + 1) % 2
    if key == BUSY_ALWAYS or (key == BUSY_ONCE and _rounds[key]):
        raise WalletError("too_busy", "two other wallets are being read", retry=1 if key == BUSY_ONCE else 3)


def _request(body):
    key = body.get("key")
    _check_key(key)
    gap = body.get("gap", DEFAULT_GAP)
    if not isinstance(gap, int) or not 1 <= gap <= MAX_GAP:
        raise WalletError("bad_request", f"gap must be 1..{MAX_GAP}")
    if key == TOO_LARGE:
        raise WalletError("too_large", f"the wallet has more than {MAX_USED} used addresses")
    _check_busy(key)
    script, script_from = _script_of(key, body.get("script"))
    return key, script, script_from, gap, _height_of(body)


def _everything(body):
    """The answer with every transaction listed."""
    key, script, script_from, gap, height = _request(body)
    book = ledger(key, script)
    rows, complete = _read(key, book, height)
    later = [tx for tx in book.txs if tx["height"] <= height][len(rows):]
    addresses = _addresses(book, rows, later)
    if height == fx.tip_height():
        addresses = _pending(book, addresses)
    present = _pending(book, _addresses(book, book.txs, []))
    txs = [_transaction(tx) for tx in rows]
    raw = hashlib.sha256(key.encode()).hexdigest()
    answer = {"script": script, "script_from": script_from, "fingerprint": raw[:8], "depth": 3, "gap": gap,
              "height": height, "hash": fx.block_hash(height), "time": fx.block_time(height), "complete": complete,
              "totals": _totals(addresses, len(txs)), "chains": [_chain(book, c, present, gap) for c in CHAINS],
              "addresses": addresses, "transactions": txs[::-1], "transactions_total": len(txs),
              "balance_history": _history(txs)}
    if key == HISTORY_XPUB and script_from == "history":
        answer["other_scripts"] = ["p2pkh"]
    return answer


def _totals(addresses, tx_count):
    total = lambda name: sum(a[name] for a in addresses)
    return {"balance": total("balance"), "funded_sum": total("funded_sum"), "spent_sum": total("spent_sum"),
            "tx_count": tx_count, "used_addresses": len(addresses)}


def wallet(body):
    """The answer of POST /api/wallet; WalletError is a 400."""
    answer = _everything(body)
    return {**answer, "transactions": answer["transactions"][:LISTED_TXS]}


def _utc(t):
    return datetime.fromtimestamp(t, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def _csv(header, rows):
    text = lambda v: "true" if v is True else "false" if v is False else str(v)
    return "".join(",".join(map(text, row)) + "\r\n" for row in [header.split(","), *rows])


def addresses_csv(body):
    a = _everything(body)
    head = ("chain,index,address,height,block_hash,time,time_utc,balance_sats,funded_sats,spent_sats,"
            "tx_count,pending,scan_complete")
    rows = [(x["chain"], x["index"], x["address"], a["height"], a["hash"], a["time"], _utc(a["time"]), x["balance"],
             x["funded_sum"], x["spent_sum"], x["tx_count"], x["pending"], x["scan"]["complete"]) for x in a["addresses"]]
    return _csv(head, rows), f"wallet-h{a['height']}.csv"


def transactions_csv(body):
    a = _everything(body)
    rows = [(t["txid"], t["height"], t["time"], _utc(t["time"]), t["funded"], t["spent"], t["net"])
            for t in a["transactions"]]
    return _csv("txid,height,time,time_utc,funded_sats,spent_sats,net_sats", rows), f"wallet-transactions-h{a['height']}.csv"
