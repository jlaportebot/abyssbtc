"""Binary ABTX v1 payload builder for the mock mempool endpoint.

See docs/API.md, section "Binary transaction lists (ABTX v1)":

  magic "ABTX" | u32 version=1 | u32 n | u32 flags | u32 vsize[n] |
  f32 fee_rate[n] | 32-byte txid[n]  (little-endian, display-order txids)

All sections are 4-byte aligned so clients can view them as typed arrays.
"""
import hashlib
import struct

MAGIC = b"ABTX"
VERSION = 1
HEADER = struct.Struct("<4sIII")
TXID_LEN = 32


def encode(vsizes, rates, txids, flags=1, values=None, links=None):
    """Pack `n` transactions into an ABTX v1 payload (bytes).

    `vsizes` and `rates` are indexable sequences of length `n`; `txids` is a
    sequence of 32-byte strings (raw bytes) in display order. `flags` defaults
    to bit 0 set (fee rates are ancestor-package rates).
    """
    n = len(vsizes)
    if len(rates) != n or len(txids) != n:
        raise ValueError("abtx encode: length mismatch n=%d rates=%d txids=%d" % (n, len(rates), len(txids)))
    vs = bytearray(4 * n)
    rs = bytearray(4 * n)
    for i in range(n):
        struct.pack_into("<I", vs, 4 * i, int(vsizes[i]))
        struct.pack_into("<f", rs, 4 * i, float(rates[i]))
    txids_b = b"".join(bytes(t) for t in txids)
    tail = b""
    if values is not None:
        flags |= 2
        tail += struct.pack(f"<{n}I", *(v & 0xFFFFFFFF for v in values))
        tail += struct.pack(f"<{n}I", *(v >> 32 for v in values))
    if links is not None:
        flags |= 4
        tail += struct.pack("<I", len(links)) + b"".join(struct.pack("<II", a, b) for a, b in links)
    return HEADER.pack(MAGIC, VERSION, n, flags) + bytes(vs) + bytes(rs) + txids_b + tail


def rates_only(body):
    """The `?only=rates` form of a pack: header, vsizes and rates, flag bit 3 set."""
    magic, version, n, flags = HEADER.unpack_from(body)
    return HEADER.pack(magic, version, n, flags | 8) + body[HEADER.size:HEADER.size + 8 * n]


def etag(body):
    return '"' + hashlib.md5(body).hexdigest() + '"'


def projected_block_pack(n, mempool):
    """Build the ABTX payload for projected block `n` of the mock mempool.

    Produces `n_tx` (capped at 6000) deterministic transactions whose vsizes are
    log-normal-ish (most 110-400 vB, a few large, never above 100 000 vB) and
    whose fee rates cluster near the block's median with a long upper tail,
    still spanning `fee_range` exactly and summing to the block's vsize.
    """
    import math

    import fixtures as fx  # noqa: E402 (loaded as a top-level module by mock-api.py)

    blocks = mempool["projected_blocks"]
    if n < 0 or n >= len(blocks):
        raise IndexError("abtx projected_block_pack: block %d out of range (%d)" % (n, len(blocks)))
    b = blocks[n]
    n_tx = min(int(b["n_tx"]), 6000)
    if n_tx <= 0:
        return encode([], [], [], 1)

    lo, hi = b["fee_range"]
    vsize = int(b["vsize"])
    median = b["median_fee_rate"]
    rng = fx.rng("abtx", n)

    # vsizes: log-normal around ~226 vB (most 110-400, a few up to 100 000).
    vsizes = [max(60, min(100000, int(rng.lognormvariate(math.log(226), 0.85)))) for _ in range(n_tx)]
    # Scale so vsizes sum exactly to the block's vsize.
    total = float(sum(vsizes)) or 1.0
    ratio = vsize / total
    vsizes = [max(60, int(v * ratio)) for v in vsizes]
    # Distribute any rounding remainder so the sum matches vsize exactly,
    # keeping every vsize >= 60.
    remainder = vsize - sum(vsizes)
    i = len(vsizes) - 1
    while remainder != 0:
        if remainder > 0:
            headroom = 100000 - vsizes[i]
            add = min(remainder, headroom)
            vsizes[i] += add
            remainder -= add
        elif vsizes[i] > 60:
            vsizes[i] -= 1
            remainder += 1
        else:
            i -= 1

    # Fee rates: concentrated near the median with a long upper tail, spanning
    # [lo, hi] exactly (hi at top -> warm, lo at bottom -> cool).
    rates = []
    for _ in range(n_tx):
        u = rng.random()
        if u < 0.72:
            r = median * math.exp(rng.gauss(0, 0.5))
        elif u < 0.94:
            r = median * (1.0 + rng.random() * 4.0)
        else:
            r = median * 5.0 * (1.0 + rng.random() * max(0.0, hi / (median * 5.0) - 1.0))
        rates.append(round(max(lo, min(r, hi)), 2))
    rates.sort(reverse=True)
    rates[0] = hi
    rates[-1] = lo

    txids = [bytes.fromhex(fx.txid_of(977400 + n, i)) for i in range(n_tx)]
    return encode(vsizes, rates, txids, 1)
