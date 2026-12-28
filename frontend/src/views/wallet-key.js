// What was typed or pasted into the wallet field, judged in the page: nothing that is not a
// whole, checksummed public key is ever sent.
import { sha256 } from '../lib/sha256.js';

const B58 = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';
const NOT_B58 = '[^1-9A-HJ-NP-Za-km-z]';
/** xprv, yprv, zprv, tprv, uprv, vprv and the multisig ones, at the start of a word. */
const EXTENDED_PRIVATE = new RegExp(`(^|${NOT_B58})[xyztuv]prv`, 'i');
/** A single private key in wallet import format, mainnet or testnet. */
const WIF = new RegExp(`(^|${NOT_B58})(5[HJK][1-9A-HJ-NP-Za-km-z]{49}|[KL][1-9A-HJ-NP-Za-km-z]{51}|9[1-9A-HJ-NP-Za-km-z]{50}|c[1-9A-HJ-NP-Za-km-z]{51})($|${NOT_B58})`);
const RAW_KEY = /^(0x)?[0-9a-f]{64}$/i;
const PHRASE_WORDS = 12;
const SERIALIZED_BYTES = 78;
const CHECK_BYTES = 4;
const POINT_AT = 45;
const PUBLIC_KEY = /^[xyz]pub[1-9A-HJ-NP-Za-km-z]{100,115}$/;
const VERSIONS = { xpub: 0x0488b21e, ypub: 0x049d7cb2, zpub: 0x04b24746 };

const PASTE = 'Paste the account public key instead: it starts with xpub, ypub or zpub, and your wallet shows it with the account details.';

export const SECRET = {
  private: `That is a private key. Anyone who has it can spend the money, so it was removed from the field and was not sent anywhere. Never enter it anywhere but in your wallet. ${PASTE}`,
  phrase: `That looks like a recovery phrase. Anyone who has it can spend the money, so it was removed from the field and was not sent anywhere. Never enter it anywhere but in your wallet. ${PASTE}`,
};

/** Twelve or more words of letters only, numbered or not, in any script. */
function isPhrase(text) {
  const words = text.split(/[\s,;]+/).filter((w) => !/^\d+[.):]?$/.test(w));
  return words.filter((w) => /^(\d+[.):])?\p{L}+$/u.test(w)).length >= PHRASE_WORDS;
}

/** 'private', 'phrase' or null. */
export function secretKind(text) {
  const t = text.trim();
  if (EXTENDED_PRIVATE.test(t) || WIF.test(t) || RAW_KEY.test(t)) return 'private';
  return isPhrase(t) ? 'phrase' : null;
}

/** The serialized key behind a base58check string, or null when the checksum is wrong. */
function payload(key) {
  let n = 0n;
  for (const c of key) n = n * 58n + BigInt(B58.indexOf(c));
  const bytes = [];
  for (; n > 0n; n >>= 8n) bytes.unshift(Number(n & 255n));
  if (bytes.length !== SERIALIZED_BYTES + CHECK_BYTES) return null;
  const body = Uint8Array.from(bytes.slice(0, SERIALIZED_BYTES));
  const want = sha256(sha256(body));
  return bytes.slice(SERIALIZED_BYTES).every((b, i) => b === want[i]) ? body : null;
}

const OTHER = [
  [/^[YZ]pub/, 'This is a multisig key. A multisig wallet needs all of its keys; this page reads single-key wallets only.'],
  [/^[tuv]pub/, 'This is a testnet key. This explorer shows mainnet only.'],
  [/^(bc1|[13])[0-9A-Za-z]{20,70}$/, 'This is an address, not a public key. Look it up with the search field, or put several into the Balances report.'],
];

/** A sentence saying why `key` cannot be asked about, or null. */
export function keyProblem(key) {
  if (!key) return 'Paste an account public key: it starts with xpub, ypub or zpub.';
  const other = OTHER.find(([re]) => re.test(key));
  if (other) return other[1];
  if (!PUBLIC_KEY.test(key)) return 'This is not an account public key. It starts with xpub, ypub or zpub and has about 111 characters, with nothing before or after it.';
  const body = payload(key);
  const version = body && new DataView(body.buffer).getUint32(0);
  if (version !== VERSIONS[key.slice(0, 4)]) return 'The checksum does not match: a character is probably mistyped or missing.';
  // A private key dressed up with a public prefix starts its key bytes with 0.
  return body[POINT_AT] === 2 || body[POINT_AT] === 3 ? null : 'This does not hold a public key. Do not enter it anywhere.';
}
