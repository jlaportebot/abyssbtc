#!/usr/bin/env python3
"""Recompute what a running Abyss reports from independent sources.

    python3 scripts/verify-live.py --base URL [--mempool URL] [--electrum HOST:PORT] [--height N]

Bitcoin Core (BITCOIN_RPC_HOST/_PORT/_USER/_PASSWORD, from the environment or --env-file) and, when
given, a mempool.space backend (pools) and an Electrum server (addresses) are the references. Nothing is computed with Abyss code. The checks run
side by side, with at most 3 Core calls at a time. Exit 0 = every check passed. stdlib only.
"""
import argparse
import base64
import csv
import hashlib
import io
import itertools
import json
import os
import random
import socket
import threading
import time
import urllib.error
import urllib.request
from concurrent.futures import Future, ThreadPoolExecutor

CORE_SLOTS = threading.Semaphore(3)
WORKERS = 6
TIMEOUT_S = 25
SATS = 100_000_000
HALVING_BLOCKS = 210_000
WITNESS_SCALE = 4
HEADER_BYTES = 80
RATE_TOLERANCE = 0.02
# Hashrate estimates of two programs differ by the block they start from.
HASHRATE_TOLERANCE = 0.02
PENDING_TRIES = 30
# An Electrum server reads whole transactions to answer: large addresses take it half a minute.
MAX_ADDRESS_TXS = 50
MAX_SAMPLE = 12
MAX_ROUNDS = 4
MAX_LOOKED_AT = 2_000
HISTORY_SAMPLE = 5
POOL_WINDOW = 1_008
# Blocks per answer of the other explorer.
PEER_PAGE = 15


class TooLarge(Exception):
    """The Electrum server refuses an address with this many outputs."""


class Sources:
    """The server under test and its references."""

    def __init__(self, args, env):
        self.base, self.mempool = args.base.rstrip('/'), args.mempool and args.mempool.rstrip('/')
        self.rpc_url = f"http://{env['BITCOIN_RPC_HOST']}:{env['BITCOIN_RPC_PORT']}/"
        token = f"{env['BITCOIN_RPC_USER']}:{env['BITCOIN_RPC_PASSWORD']}".encode()
        self.auth = 'Basic ' + base64.b64encode(token).decode()
        self.seed = args.seed
        self.electrum = args.electrum
        self.answers, self.answers_lock = {}, threading.Lock()
        self.height = args.height or self.json('/api/tip')['height'] - 3
        self.hash = self.core('getblockhash', self.height)

    def raw(self, path, body=None):
        """Body of a route; waits while the server answers 202 (work started, ask again)."""
        for _ in range(PENDING_TRIES):
            req = urllib.request.Request(self.base + path, data=body and json.dumps(body).encode(),
                                         headers={'Content-Type': 'application/json'} if body else {})
            with urllib.request.urlopen(req, timeout=TIMEOUT_S) as r:
                if r.status != 202:
                    return r.read()
            time.sleep(1)
        raise AssertionError(f'{path}: still 202 after {PENDING_TRIES} tries')

    def json(self, path, body=None):
        return json.loads(self.raw(path, body))

    def core(self, method, *params):
        """An answer of Core; checks that ask the same question share one call."""
        key = (method, *map(str, params))
        with self.answers_lock:
            asked = key in self.answers
            answer = self.answers.setdefault(key, Future())
        if not asked:
            try:
                answer.set_result(self.ask_core(method, params))
            except Exception as e:  # handed to every check that waits for this answer
                answer.set_exception(e)
        return answer.result()

    def ask_core(self, method, params):
        body = json.dumps({'method': method, 'params': params}).encode()
        req = urllib.request.Request(self.rpc_url, data=body, headers={'Authorization': self.auth})
        with CORE_SLOTS, urllib.request.urlopen(req, timeout=TIMEOUT_S) as r:
            return json.loads(r.read())['result']

    def electrum_history(self, scripthash):
        """Balance and history of a script hash from an Electrum server."""
        host, port = self.electrum.rsplit(':', 1)
        methods = ('blockchain.scripthash.get_balance', 'blockchain.scripthash.get_history')
        with socket.create_connection((host, int(port)), timeout=TIMEOUT_S) as conn, conn.makefile('rw') as stream:
            answers = []
            for n, (method, params) in enumerate([('server.version', ['verify-live', '1.4']),
                                                  *((m, [scripthash]) for m in methods)]):
                stream.write(json.dumps({'jsonrpc': '2.0', 'id': n, 'method': method, 'params': params}) + '\n')
                stream.flush()
                answer = json.loads(stream.readline())
                if 'query may take too long' in str(answer.get('error')):
                    raise TooLarge
                assert 'result' in answer, f"the Electrum server failed: {answer.get('error')}"
                answers.append(answer['result'])
        return answers[1], answers[2]

    def peer(self, path):
        with urllib.request.urlopen(self.mempool + path, timeout=TIMEOUT_S) as r:
            return json.loads(r.read())


def same(name, got, want):
    assert got == want, f'{name}: got {got!r}, want {want!r}'


def near(name, got, want, tolerance):
    assert abs(got - want) <= tolerance * max(abs(want), 1e-9), f'{name}: got {got}, want {want}'


def dsha(data):
    return hashlib.sha256(hashlib.sha256(data).digest()).digest()


def block_stats(s):
    """Fees, subsidy, totals and rates of one block against getblockstats."""
    core = s.core('getblockstats', s.height)
    block = s.json(f'/api/block/{s.height}')
    summary = block.get('summary', block)
    stats = summary['stats']
    same('hash', summary['hash'], core['blockhash'])
    same('fees', stats['fees'], core['totalfee'])
    same('subsidy', stats['subsidy'], core['subsidy'])
    same('subsidy by consensus', stats['subsidy'], (50 * SATS) >> (s.height // HALVING_BLOCKS))
    same('tx_count', summary['tx_count'], core['txs'])
    same('outputs', stats['outputs'], core['outs'])
    same('inputs without coinbase', stats['inputs'], core['ins'])
    return f"fees {stats['fees']} sat, {summary['tx_count']} txs"


def fee_rates(s):
    """Average and percentiles recomputed from every transaction of the block."""
    txs = s.core('getblock', s.hash, 3)['tx'][1:]
    fees = [round(t['fee'] * SATS) for t in txs]
    stats = s.json(f'/api/blocks/stats?from={s.height}&to={s.height}')
    near('average rate', stats['fee_rate_avg'][0], sum(fees) * WITNESS_SCALE / sum(t['weight'] for t in txs),
         RATE_TOLERANCE)
    rated = sorted((f * WITNESS_SCALE / t['weight'], t['weight']) for f, t in zip(fees, txs))
    total, seen, median = sum(w for _, w in rated), 0, None
    for rate, weight in rated:
        seen += weight
        if seen * 2 >= total:
            median = rate
            break
    near('median rate', stats['fee_rate_p50'][0], median, RATE_TOLERANCE)
    return f'avg {stats["fee_rate_avg"][0]:.3f}, median {median:.3f} sat/vB over {len(txs)} txs'


def merkle_proofs(s):
    """Fold five proofs to the root of the header Core has."""
    header = s.core('getblockheader', s.hash)
    txids = s.core('getblock', s.hash, 1)['tx']
    for pos in {0, len(txids) - 1, *random.Random(s.seed).sample(range(len(txids)), min(3, len(txids)))}:
        proof = s.json(f'/api/tx/{txids[pos]}/proof')
        same('position', proof['pos'], pos)
        node, index = bytes.fromhex(txids[pos])[::-1], pos
        for step in proof['merkle']:
            other = bytes.fromhex(step)[::-1]
            node = dsha(other + node if index & 1 else node + other)
            index >>= 1
        same('root', node[::-1].hex(), header['merkleroot'])
    return f'{len(txids)} transactions'


def raw_block(s):
    raw = s.raw(f'/api/block/{s.hash}/raw')
    text = raw.decode('ascii') if raw[:1] in b'0123456789abcdef' and len(raw) % 2 == 0 and raw.isalnum() else None
    data = bytes.fromhex(text) if text else raw
    same('block hash', dsha(data[:HEADER_BYTES])[::-1].hex(), s.hash)
    same('raw block', hashlib.sha256(data).hexdigest(),
         hashlib.sha256(bytes.fromhex(s.core('getblock', s.hash, 0))).hexdigest())
    return f'{len(data)} bytes'


def transactions(s):
    """Fee, size and value of random transactions of the block."""
    block = s.core('getblock', s.hash, 3)['tx']
    for tx in random.Random(s.seed).sample(block[1:], min(6, len(block) - 1)):
        got = s.json(f"/api/tx/{tx['txid']}")
        same('fee', got['fee'], round(tx['fee'] * SATS))
        same('weight', got['weight'], tx['weight'])
        same('outputs', [o['value'] for o in got['outputs']], [round(o['value'] * SATS) for o in tx['vout']])
    return '6 transactions'


def paid_addresses(s):
    """Different addresses paid by random transactions of the block, at most one per transaction."""
    # A block can pay one address thousands of times: each is given once.
    seen = set()
    txs = s.core('getblock', s.hash, 3)['tx']
    for tx in random.Random(s.seed).sample(txs, min(len(txs), MAX_LOOKED_AT)):
        first = next((o['scriptPubKey']['address'] for o in tx['vout'] if 'address' in o['scriptPubKey']), None)
        if first and first not in seen:
            seen.add(first)
            yield first


def small_addresses(s, count, least=1):
    """Addresses paid by the block with `least`..=MAX_ADDRESS_TXS heights of history."""
    # Opening an address makes the server read its history: a few at a time, and more rounds only
    # while too few fit.
    small, asked, addresses = [], [], paid_addresses(s)
    while len(small) < count and len(asked) < MAX_ROUNDS * MAX_SAMPLE:
        batch = list(itertools.islice(addresses, MAX_SAMPLE))
        if not batch:
            break
        asked += batch
        with ThreadPoolExecutor(3) as pool:
            heights = list(pool.map(lambda a: s.json(f'/api/address/{a}')['scan']['total_heights'], batch))
        small += [a for a, n in zip(batch, heights) if least <= n <= MAX_ADDRESS_TXS]
    small = small[:count]
    assert small, f'no address of {len(asked)} is small enough'
    return small


def complete_address(s, addr):
    """The address once its whole history is read; totals of a running scan are partial and say so."""
    for _ in range(PENDING_TRIES):
        info = s.json(f'/api/address/{addr}')
        if info['scan']['complete']:
            return info
        time.sleep(1)
    raise AssertionError(f'{addr}: not read completely after {PENDING_TRIES} s')


def address_totals(s, addr):
    info = complete_address(s, addr)
    got, pending = info['confirmed'], info['mempool']
    rows = list(csv.DictReader(io.StringIO(s.raw(f'/api/address/{addr}/utxos.csv').decode())))
    # An output spent in the mempool is no longer listed, one created there is.
    same(f'{addr} utxo sum', sum(int(r['value_sats']) for r in rows),
         sum(part['funded_sum'] - part['spent_sum'] for part in (got, pending)))
    if s.electrum:
        script = bytes.fromhex(s.core('validateaddress', addr)['scriptPubKey'])
        try:
            balance, history = s.electrum_history(hashlib.sha256(script).digest()[::-1].hex())
        except TooLarge:
            return False
        same(f'{addr} balance', got['funded_sum'] - got['spent_sum'], balance['confirmed'])
        same(f'{addr} transactions', got['tx_count'], sum(h['height'] > 0 for h in history))
    return True


def addresses(s):
    """Totals against the other explorer, and balance = sum of the unspent outputs."""
    with ThreadPoolExecutor(3) as pool:
        checked = sum(pool.map(lambda a: address_totals(s, a), small_addresses(s, 5)))
    assert checked, 'the reference refused every address'
    return f'{checked} addresses'


def moved_in(block, addr):
    """What the transactions of a verbose block add to an address, in satoshis."""
    moved = 0
    for tx in block:
        moved += sum(round(o['value'] * SATS) for o in tx['vout'] if o['scriptPubKey'].get('address') == addr)
        moved -= sum(round(i['prevout']['value'] * SATS) for i in tx['vin']
                     if i.get('prevout', {}).get('scriptPubKey', {}).get('address') == addr)
    return moved


def balance_history(s):
    """The balance before and after the block differs by what the block moved."""
    block = s.core('getblock', s.hash, 3)['tx']
    moves = {a: moved_in(block, a) for a in small_addresses(s, HISTORY_SAMPLE)}
    addr, moved = next((a, m) for a, m in moves.items() if m)
    complete_address(s, addr)  # until then the balances are partial and say so
    before, after = (s.json(f'/api/address/{addr}/balance?height={h}')['balance'] for h in (s.height - 1, s.height))
    same(addr, after - before, moved)
    return f'{moved:+d} sat in block {s.height}'


def flows(s):
    """Every satoshi of the read transactions is attributed exactly once."""
    addr = small_addresses(s, 1, least=2)[0]
    flow = s.json(f'/api/address/{addr}/flows')
    total = s.json(f'/api/address/{addr}')
    stats = [total['confirmed'], total['mempool']]
    if flow['complete']:
        net = sum(x['funded_sum'] - x['spent_sum'] for x in stats)
        same('received - sent - fees', flow['received'] - flow['sent'] - flow['fees'], net)
    named = sum(c['received_from'] for c in flow['counterparties']) + flow['others']['received_from']
    same('received', named + flow['coinbase'] + flow['unattributed']['received'], flow['received'])
    named = sum(c['sent_to'] for c in flow['counterparties']) + flow['others']['sent_to']
    same('sent', named + flow['unattributed']['sent'], flow['sent'])
    return f"{flow['txs']} transactions of {addr}"


def pools(s):
    """The miner of every block of the window against the other explorer, and the window's sums."""
    if not s.mempool:
        return 'skipped: no --mempool'
    window = s.json(f'/api/pools?blocks={POOL_WINDOW}')
    same('sum', sum(p['blocks'] for p in window['pools']), window['blocks'])
    stats = s.json(f"/api/blocks/stats?from={window['from']}&to={window['to']}")
    ours = {h: stats['pools'][i] for h, i in zip(stats['height'], stats['pool']) if i is not None and i >= 0}
    with ThreadPoolExecutor(3) as pool:
        pages = pool.map(lambda h: s.peer(f'/api/v1/blocks/{h}'), range(window['to'], window['from'], -PEER_PAGE))
        theirs = {b['height']: b['extras']['pool']['name'] for page in pages for b in page}
    both = [h for h in ours if h in theirs]
    wrong = [(h, ours[h], theirs[h]) for h in both if ours[h] != theirs[h]]
    assert not wrong, f'{len(wrong)} of {len(both)} blocks differ, first {wrong[:3]}'
    assert window['blocks'] == POOL_WINDOW, f"{len(both)} blocks agree, but only {window['blocks']} are counted yet"
    return f'{len(both)} blocks, {len(window["pools"])} pools'


def network(s):
    info = s.json('/api/network')
    core = s.core('getdifficulty')
    near('difficulty', float(info['difficulty']), core, 1e-9)
    same('supply', supply_at(info['height']), supply_of(info))
    rates = info['hashrate']
    want = s.core('getnetworkhashps', 1008, info['height'])
    got = min((float(v) for v in rates.values() if isinstance(v, (int, float))), key=lambda v: abs(v - want))
    near('hashrate over a week', got, want, HASHRATE_TOLERANCE)
    return f'{got / 1e18:.0f} EH/s'


def supply_at(height):
    return sum((50 * SATS) >> (h // HALVING_BLOCKS) for h in range(height + 1))


def supply_of(info):
    supply = info['supply']
    return next(v for k, v in supply.items() if k.startswith('issued') and isinstance(v, int))


def exports(s):
    """The block's CSV and NDJSON hold the same rows, and they add up to the block's fees."""
    with ThreadPoolExecutor(2) as pool:
        text, lines = pool.map(s.raw, (f'/api/block/{s.hash}/txs.csv', f'/api/block/{s.hash}/txs.ndjson'))
    rows = list(csv.DictReader(io.StringIO(text.decode())))
    objects = [json.loads(line) for line in lines.splitlines()]
    same('rows', len(rows), len(objects))
    same('txids', [r['txid'] for r in rows], [o['txid'] for o in objects])
    column = next(c for c in rows[0] if c.startswith('fee') and 'rate' not in c)
    same('fees', sum(int(r[column] or 0) for r in rows), s.core('getblockstats', s.height, ['totalfee'])['totalfee'])
    return f'{len(rows)} rows'


def mempool_size(s):
    """Transaction count and size against getmempoolinfo, a few seconds apart."""
    got, want = s.json('/api/mempool'), s.core('getmempoolinfo')
    near('count', got['count'], want['size'], 0.05)
    near('vsize', got['vsize'], want['bytes'], 0.05)
    return f"{got['count']} transactions"


CHECKS = [block_stats, fee_rates, merkle_proofs, raw_block, transactions, addresses, balance_history, flows,
          pools, network, exports, mempool_size]


def run(check, sources):
    started = time.monotonic()
    try:
        ok, note = True, check(sources)
    except (AssertionError, KeyError, StopIteration, ValueError, urllib.error.URLError, OSError) as e:
        ok, note = False, f'{type(e).__name__}: {e}'
    print(f"{'ok  ' if ok else 'FAIL'} {check.__name__:16} {time.monotonic() - started:5.1f}s  {note}", flush=True)
    return ok


def environment(path):
    env = dict(os.environ)
    if path:
        with open(path) as f:
            pairs = (line.strip().removeprefix('export ').split('=', 1) for line in f if '=' in line and line[0] != '#')
            env = {**{k: v.strip('"\'') for k, v in pairs}, **env}
    return env


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument('--base', required=True)
    p.add_argument('--mempool')
    p.add_argument('--electrum', help='host:port of an Electrum server (address reference)')
    p.add_argument('--env-file')
    p.add_argument('--height', type=int)
    p.add_argument('--seed', type=int, default=1)
    p.add_argument('--only', help='comma-separated check names')
    args = p.parse_args()
    sources = Sources(args, environment(args.env_file))
    chosen = [c for c in CHECKS if not args.only or c.__name__ in args.only.split(',')]
    print(f'block {sources.height} {sources.hash}')
    with ThreadPoolExecutor(WORKERS) as pool:
        results = list(pool.map(lambda c: run(c, sources), chosen))
    print(f'{sum(results)} of {len(results)} checks passed')
    raise SystemExit(0 if all(results) else 1)


if __name__ == '__main__':
    main()
