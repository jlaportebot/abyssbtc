// ABTX v1 binary decoder (zero-copy typed-array views).
// Layout (little-endian): magic "ABTX" | u32 version=1 | u32 n | u32 flags |
// u32 vsize[n] | f32 fee_rate[n] | 32-byte txid[n] (display byte order).
// Flag bit 3 (`?only=rates`): the pack ends after the rates, with no txids.
// See docs/API.md, "Binary transaction lists (ABTX v1)".
const MAGIC = "ABTX";
const VERSION = 1;
const HEADER = 16; // bytes

const HAS_VALUES = 2;
const HAS_LINKS = 4;
const NO_TXIDS = 8;
const TX_BYTES = 40; // vsize, rate and txid
const RATES_BYTES = 8; // vsize and rate

/** The optional sections after the txids: output values, then in-block spends. */
function extras(buffer, dv, n, flags) {
  let at = HEADER + (flags & NO_TXIDS ? RATES_BYTES : TX_BYTES) * n;
  const size = buffer.byteLength;
  const need = (bytes) => {
    if (at + bytes > size) throw new Error(`bad ABTX: length ${size} < ${at + bytes} (n=${n})`);
  };
  need(0);
  let value = null;
  if (flags & HAS_VALUES) {
    need(8 * n);
    const lo = new Uint32Array(buffer, at, n);
    const hi = new Uint32Array(buffer, at + 4 * n, n);
    value = Float64Array.from(lo, (v, i) => hi[i] * 2 ** 32 + v);
    at += 8 * n;
  }
  let links = new Uint32Array(0);
  if (flags & HAS_LINKS) {
    need(4);
    const m = dv.getUint32(at, true);
    need(4 + 8 * m);
    links = new Uint32Array(buffer, at + 4, 2 * m);
    at += 4 + 8 * m;
  }
  if (at !== size) throw new Error(`bad ABTX: length ${size} != ${at} (n=${n})`);
  return { value, links };
}

export function decodeAbtx(buffer) {
  const b = new Uint8Array(buffer);
  if (b.byteLength < HEADER) throw new Error(`bad ABTX: payload ${b.byteLength} bytes < 16 header`);
  const dv = new DataView(buffer);
  let magic = "";
  for (let i = 0; i < 4; i++) magic += String.fromCharCode(b[i]);
  if (magic !== MAGIC) throw new Error(`bad ABTX: magic ${JSON.stringify(magic)}`);
  const version = dv.getUint32(4, true);
  if (version !== VERSION) throw new Error(`bad ABTX: version ${version}`);
  const n = dv.getUint32(8, true);
  const flags = dv.getUint32(12, true);
  const { value, links } = extras(buffer, dv, n, flags);
  const vsize = new Uint32Array(buffer, HEADER, n);
  const rate = new Float32Array(buffer, HEADER + 4 * n, n);
  const txidOff = HEADER + 8 * n;
  const HEX = "0123456789abcdef";
  function txidHex(i) {
    if (flags & NO_TXIDS) throw new Error("bad ABTX: this pack has no txids");
    if (i < 0 || i >= n) throw new Error(`bad ABTX: txid index ${i} out of range`);
    const o = txidOff + 32 * i;
    let s = "";
    for (let j = 0; j < 32; j++) {
      const v = b[o + j];
      s += HEX[(v >> 4) & 0xf] + HEX[v & 0xf];
    }
    return s;
  }
  return { n, flags, vsize, rate, txidHex, value, links };
}

/** A pack's rate without the noise of its 32-bit float, for exports (no rounding to show). */
export const exactRate = (r) => Number(r.toPrecision(7));
