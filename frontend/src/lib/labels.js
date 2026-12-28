import { html } from './html.js';

export const CATEGORIES = ['sanctioned', 'scam', 'darknet', 'mixer', 'gambling', 'exchange',
  'mining_pool', 'service', 'personal', 'other'];
const LOOKUP_LIMIT = 1000;
const BANNER_NAMES = 3;

const chip = (l) => html`<span class="lchip" data-cat="${l.category}" title="${l.source} · ${l.category.replace('_', ' ')}">${l.category === 'sanctioned' ? '⚠ ' : ''}${l.name}</span>`;

export const labelChips = (labels) => html`${labels.map(chip)}`;

export const sanctionedEntry = (labels) => labels.find((l) => l.category === 'sanctioned');

/** One entry per sanctioned address. */
export function sanctionBanner(entries) {
  if (!entries.length) return '';
  const names = entries.map((e) => e.name);
  const more = names.length > BANNER_NAMES ? ' …' : '';
  const list = names.slice(0, BANNER_NAMES).join(', ') + more;
  const text = entries.length === 1
    ? `Sanctioned address: ${list} (${entries[0].source})`
    : `${entries.length} sanctioned addresses: ${list}`;
  return html`<div class="banner danger" role="alert" id="label-banner" title="${text}">${text}</div>`;
}

async function lookupBatch(addresses, signal) {
  const r = await fetch('/api/labels/lookup', {
    method: 'POST',
    signal,
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ addresses }),
  });
  if (!r.ok) throw new Error(`label lookup answered ${r.status}`);
  return Object.entries(await r.json());
}

/** The labels of every address, asked for in batches the server accepts. Throws when one fails,
 *  so that a failed check is never shown as "nothing found". */
export async function checkLabels(addresses, signal) {
  const distinct = [...new Set(addresses)];
  const found = new Map();
  for (let at = 0; at < distinct.length; at += LOOKUP_LIMIT) {
    for (const [address, labels] of await lookupBatch(distinct.slice(at, at + LOOKUP_LIMIT), signal)) found.set(address, labels);
  }
  return found;
}

/** For decoration only: any failure but an abort yields an empty map. */
export async function lookupLabels(addresses, signal) {
  try {
    return await checkLabels(addresses, signal);
  } catch (e) {
    if (e.name === 'AbortError') throw e;
    return new Map();
  }
}
