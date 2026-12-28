// The pasted or dropped list: addresses, lines that are not, and repeats.
import { addressProblem, canonical } from '../lib/address.js';

export const MAX_ADDRESSES = 100;

/** `{addresses, invalid: [{line, text, why}], repeats: [{line, address, first}]}`; line numbers start at 1. */
export function parseList(text) {
  const out = { addresses: [], invalid: [], repeats: [] };
  const seen = new Map();
  text.split(/\r\n|\r|\n/).forEach((row, i) => {
    const token = row.trim().split(/[\s,;]+/)[0].replace(/^["']|["']$/g, '');
    const header = !seen.size && /^address(es)?$/i.test(token);
    if (!token || token.startsWith('#') || header) return;
    const why = addressProblem(token);
    if (why) { out.invalid.push({ line: i + 1, text: token, why }); return; }
    const address = canonical(token);
    if (seen.has(address)) { out.repeats.push({ line: i + 1, address, first: seen.get(address) }); return; }
    seen.set(address, i + 1);
    out.addresses.push(address);
  });
  return out;
}

/** The query for the chosen point; throws with a sentence when it cannot be asked. */
export function pointOf(mode, { date, height }, tip) {
  if (mode === 'date') {
    const ms = Date.parse(`${date}T23:59:59Z`);
    if (Number.isNaN(ms)) throw new Error('Choose a date.');
    return { time: Math.floor(ms / 1000) };
  }
  if (mode !== 'height') return {};
  if (!/^\d+$/.test(height.trim())) throw new Error('Enter a block height (a whole number).');
  const h = Number(height);
  if (tip && h > tip) throw new Error(`Block ${h} does not exist yet; the newest block is ${tip}.`);
  return { height: h };
}
