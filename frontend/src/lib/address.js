// Mainnet address checks done in the page: checksums, and why a near miss is one.
const BECH = 'qpzry9x8gf2tvdw0s3jn54khce6mua7l';
const B58 = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';
const GEN = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
const BECH32_CONST = 1;
const BECH32M_CONST = 0x2bc830a3;
const HRP_BC = [3, 3, 0, 2, 3];
const CHECKSUM_CHARS = 6;
const BECH32_MIN = 14;
const BECH32_MAX = 74;
const BASE58_BYTES = 25;
const BASE58_MIN = 26;
const BASE58_MAX = 35;
const CHECK_BYTES = 4;
const MISTYPED = 'The checksum does not match: a character is probably mistyped or missing.';

// SHA-256 by hand: crypto.subtle does not exist on a plain-http LAN page.
const primes = (n) => { const out = []; for (let i = 2; out.length < n; i++) if (out.every((p) => i % p)) out.push(i); return out; };
const fraction = (x) => Math.floor((x % 1) * 2 ** 32) | 0;
const K = primes(64).map((p) => fraction(Math.cbrt(p)));
const H0 = primes(8).map((p) => fraction(Math.sqrt(p)));
const rot = (x, n) => (x >>> n) | (x << (32 - n));

function compress(state, words) {
  const w = words.slice();
  for (let i = 16; i < 64; i++) {
    const s0 = rot(w[i - 15], 7) ^ rot(w[i - 15], 18) ^ (w[i - 15] >>> 3);
    const s1 = rot(w[i - 2], 17) ^ rot(w[i - 2], 19) ^ (w[i - 2] >>> 10);
    w[i] = (w[i - 16] + s0 + w[i - 7] + s1) | 0;
  }
  let [a, b, c, d, e, f, g, h] = state;
  for (let i = 0; i < 64; i++) {
    const t1 = (h + (rot(e, 6) ^ rot(e, 11) ^ rot(e, 25)) + ((e & f) ^ (~e & g)) + K[i] + w[i]) | 0;
    const t2 = ((rot(a, 2) ^ rot(a, 13) ^ rot(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
    [a, b, c, d, e, f, g, h] = [(t1 + t2) | 0, a, b, c, (d + t1) | 0, e, f, g];
  }
  return [a, b, c, d, e, f, g, h].map((v, i) => (v + state[i]) | 0);
}

/** SHA-256 of at most 55 bytes (one block), as 32 bytes. */
function sha256(bytes) {
  const block = new Uint8Array(64);
  block.set(bytes);
  block[bytes.length] = 0x80;
  new DataView(block.buffer).setUint32(60, bytes.length * 8);
  const view = new DataView(block.buffer);
  const state = compress(H0, Array.from({ length: 16 }, (_, i) => view.getInt32(i * 4)));
  const out = new DataView(new ArrayBuffer(32));
  state.forEach((v, i) => out.setInt32(i * 4, v));
  return new Uint8Array(out.buffer);
}

function polymod(values) {
  let chk = 1;
  for (const v of values) {
    const top = chk >>> 25;
    chk = ((chk & 0x1ffffff) << 5) ^ v;
    for (let i = 0; i < 5; i++) if ((top >>> i) & 1) chk ^= GEN[i];
  }
  return chk;
}

function bech32Problem(text) {
  if (text !== text.toLowerCase() && text !== text.toUpperCase()) return 'A bech32 address is all lower case or all upper case, not a mix.';
  const s = text.toLowerCase();
  if (s.length < BECH32_MIN) return 'Too short for an address.';
  if (s.length > BECH32_MAX) return 'Too long for an address.';
  const data = [...s.slice(3)].map((c) => BECH.indexOf(c));
  if (data.includes(-1)) return 'Contains a character that bech32 addresses never use (1, b, i, o or a symbol).';
  const version = data[0];
  const bytes = Math.floor(((data.length - 1 - CHECKSUM_CHARS) * 5) / 8);
  if (polymod([...HRP_BC, ...data]) !== (version === 0 ? BECH32_CONST : BECH32M_CONST)) return MISTYPED;
  if (version === 0 && bytes !== 20 && bytes !== 32) return 'Wrong length for this kind of address.';
  return null;
}

function base58Bytes(s) {
  let n = 0n;
  for (const c of s) n = n * 58n + BigInt(B58.indexOf(c));
  const out = [];
  for (; n > 0n; n >>= 8n) out.unshift(Number(n & 255n));
  for (let i = 0; s[i] === '1'; i++) out.unshift(0);
  return out;
}

function base58Problem(s) {
  if ([...s].some((c) => !B58.includes(c))) return 'Contains a character that these addresses never use (0, O, I, l or a symbol).';
  if (s.length < BASE58_MIN) return 'Too short for an address.';
  if (s.length > BASE58_MAX) return 'Too long for an address.';
  const bytes = base58Bytes(s);
  if (bytes.length !== BASE58_BYTES) return MISTYPED;
  const body = new Uint8Array(bytes.slice(0, -CHECK_BYTES));
  const want = sha256(sha256(body)).slice(0, CHECK_BYTES);
  return want.every((b, i) => b === bytes[body.length + i]) ? null : MISTYPED;
}

const OTHER = [
  [/^(tb1|bcrt1)/i, 'This is a testnet or regtest address. This explorer shows mainnet only.'],
  [/^[mn2][1-9A-HJ-NP-Za-km-z]{25,34}$/, 'This looks like a testnet address. This explorer shows mainnet only.'],
  [/^(lnbc|lntb|lnurl)/i, 'This is a Lightning invoice or link, not an on-chain address.'],
  [/^[xyzt]pub/, 'This is an extended public key. Paste single addresses instead.'],
];

/** True when `s` is shaped like an attempt at an address (right or wrong). */
export const looksLikeAddress = (s) => /^(bc1|tb1|bcrt1|[13])[0-9A-Za-z]{3,}$/i.test(s) || OTHER.some(([re]) => re.test(s));

/** null for a valid mainnet address, else one sentence saying what is wrong. */
export function addressProblem(s) {
  const other = OTHER.find(([re]) => re.test(s));
  if (other) return other[1];
  if (/^bc1/i.test(s)) return bech32Problem(s);
  if (/^[13]/.test(s)) return base58Problem(s);
  return 'Not a Bitcoin address.';
}

/** The spelling to send and compare: bech32 is case-insensitive. */
export const canonical = (s) => (/^bc1/i.test(s) ? s.toLowerCase() : s);
