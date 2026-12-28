// SHA-256 and the merkle branch check. crypto.subtle is missing on plain HTTP, which is how a
// self-hosted explorer is usually reached, so the hash is done here.
const BLOCK = 64;
const primes = (n) => {
  const out = [];
  for (let c = 2; out.length < n; c++) if (out.every((p) => c % p)) out.push(c);
  return out;
};
const fraction = (x) => ((x % 1) * 2 ** 32) >>> 0;
const K = primes(64).map((p) => fraction(Math.cbrt(p)));
const START = primes(8).map((p) => fraction(Math.sqrt(p)));
const rotr = (x, n) => (x >>> n) | (x << (32 - n));

function compress(state, view, offset) {
  const w = new Uint32Array(64);
  for (let i = 0; i < 16; i++) w[i] = view.getUint32(offset + i * 4);
  for (let i = 16; i < 64; i++) {
    const a = w[i - 15];
    const b = w[i - 2];
    w[i] = w[i - 16] + (rotr(a, 7) ^ rotr(a, 18) ^ (a >>> 3)) + w[i - 7] + (rotr(b, 17) ^ rotr(b, 19) ^ (b >>> 10));
  }
  let [a, b, c, d, e, f, g, h] = state;
  for (let i = 0; i < 64; i++) {
    const t1 = (h + (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) + ((e & f) ^ (~e & g)) + K[i] + w[i]) | 0;
    const t2 = ((rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
    h = g; g = f; f = e; e = (d + t1) | 0; d = c; c = b; b = a; a = (t1 + t2) | 0;
  }
  [a, b, c, d, e, f, g, h].forEach((v, i) => { state[i] = (state[i] + v) >>> 0; });
}

export function sha256(bytes) {
  const size = Math.ceil((bytes.length + 9) / BLOCK) * BLOCK;
  const data = new Uint8Array(size);
  data.set(bytes);
  data[bytes.length] = 0x80;
  const view = new DataView(data.buffer);
  view.setUint32(size - 4, bytes.length * 8);
  const state = START.slice();
  for (let at = 0; at < size; at += BLOCK) compress(state, view, at);
  const out = new DataView(new ArrayBuffer(32));
  state.forEach((v, i) => out.setUint32(i * 4, v));
  return new Uint8Array(out.buffer);
}

/** Display-order hex to internal byte order. */
const internal = (hex) => Uint8Array.from(hex.match(/../g), (b) => Number.parseInt(b, 16)).reverse();
const display = (bytes) => [...bytes].reverse().map((b) => b.toString(16).padStart(2, '0')).join('');

/** The merkle root reached from `txid` at position `pos` through the branch `merkle`. */
export function merkleRoot(txid, pos, merkle) {
  let node = internal(txid);
  let at = pos;
  for (const sibling of merkle) {
    const pair = new Uint8Array(64);
    pair.set(at % 2 ? internal(sibling) : node, 0);
    pair.set(at % 2 ? node : internal(sibling), 32);
    node = sha256(sha256(pair));
    at = Math.floor(at / 2);
  }
  return display(node);
}
