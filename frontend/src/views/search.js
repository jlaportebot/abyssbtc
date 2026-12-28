// /search: a direct hit opens at once; anything else is answered with the names that match,
// grouped by kind, or with the reason why it is not a hash, height or address.
import { html } from '../lib/html.js';
import { emptyState, panel, skelBlock } from '../lib/ui.js';
import * as api from '../lib/api.js';
import { navigate } from '../lib/router.js';
import { labelChips } from '../lib/labels.js';
import { addressProblem, looksLikeAddress } from '../lib/address.js';
import { int } from '../lib/fmt.js';
import { getTip } from '../lib/events.js';
import { matchingPools } from '../lib/names.js';

const ROUTES = { block: '/block/', tx: '/tx/', address: '/address/' };
const SHOWN = 8;
const HASH_CHARS = 64;
const HASH_LIKE = 16;
const POOL_WINDOW = 4032;
const STEP = { ArrowDown: 1, ArrowUp: -1 };

/** One sentence on a near miss, or '' when the text is not shaped like any identifier. */
export function diagnose(q, tip) {
  if (/^\d+$/.test(q) && tip && Number(q) > tip) return `Block ${q} does not exist yet; the newest block is ${tip}.`;
  if (/^[0-9a-f]+$/i.test(q) && q.length >= HASH_LIKE && q.length !== HASH_CHARS) {
    return `A txid or block hash has exactly ${HASH_CHARS} hex characters; this has ${q.length}.`;
  }
  return looksLikeAddress(q) ? addressProblem(q) || '' : '';
}

/** Where to go without showing anything, or null. */
function direct(q, r) {
  if (!ROUTES[r.kind]) return null;
  if (r.kind === 'address' && addressProblem(q)) return null;
  return ROUTES[r.kind] + encodeURIComponent(r.id);
}

const hit = (href, main, extra) => html`<li><a data-result href="${href}"><span>${main}</span><span class="dim">${extra}</span></a></li>`;
const group = (title, items) => (items.length ? panel({ title, body: html`<ul class="results">${items}</ul>` }) : '');

function poolHits(window, q) {
  const items = matchingPools(window, q, SHOWN)
    .map((p) => hit(`/pool/${p.slug}`, p.name, `${int(p.blocks)} blocks in 4 weeks`));
  return { count: items.length, body: group('Mining pools', items) };
}

function labelHits({ items, total }, q) {
  const addresses = items.map((it) => hit(`/address/${encodeURIComponent(it.address)}`, html`<span class="mono">${it.address}</span>`, labelChips(it.labels)));
  const more = total > addresses.length
    ? html`<p><a data-result href="/labels?q=${encodeURIComponent(q)}">All ${int(total)} labelled addresses</a></p>` : '';
  return { count: addresses.length, body: html`${group('Labelled addresses', addresses)}${more}` };
}

/** The groups of names, in the order shown; each is asked for on its own. */
const GROUPS = [
  { id: 's-pools', url: () => `/api/pools?blocks=${POOL_WINDOW}`, hits: poolHits },
  { id: 's-labels', url: (q) => `/api/labels?q=${encodeURIComponent(q)}&per_page=${SHOWN}`, hits: labelHits },
];

function answer(q, r) {
  if (!q) return emptyState({ title: 'Search for a block height, block hash, txid, address or name' });
  if (direct(q, r)) return html`<div class="panel dim">Opening ${r.kind}…</div>`;
  const why = diagnose(q, getTip().height);
  return html`<div class="panel" id="s-why"><p>No block, transaction or address matches <span class="mono">${q}</span>.</p>
    ${why ? html`<p><b>${why}</b></p>` : ''}<p class="dim" id="s-names" role="status">Looking for pool and label names…</p></div>
    ${GROUPS.map((g) => html`<div id="${g.id}"></div>`)}`;
}

const NO_NAME = 'No pool or label has this name either. Enter a block height, a block hash, a txid or a mainnet address.';

/** True while the reader is typing or has already reached a result. */
const busy = () => !!document.activeElement?.matches('input, textarea, select, a[data-result]');

/** Shows each group of names as soon as it arrives. */
async function showNames(root, q, signal) {
  const load = async (g) => {
    const found = g.hits(await api.get(g.url(q), { signal }), q);
    root.querySelector(`#${g.id}`).innerHTML = found.body.toString();
    if (found.count && !busy()) root.querySelector('a[data-result]').focus();
    return found.count;
  };
  const done = await Promise.allSettled(GROUPS.map(load));
  if (signal.aborted) return;
  const failed = done.some((d) => d.status === 'rejected');
  const count = done.reduce((sum, d) => sum + (d.value || 0), 0);
  let note = count ? '' : NO_NAME;
  if (failed) note = 'Pool or label names could not be loaded.';
  root.querySelector('#s-names').textContent = note;
}

const textOf = (query) => (query.get('q') || '').trim();

/** Arrow keys walk the results; Enter then follows the focused link. */
function walk(root, ev) {
  const links = [...root.querySelectorAll('a[data-result]')];
  if (!STEP[ev.key] || !links.length) return;
  ev.preventDefault();
  const at = links.indexOf(document.activeElement);
  links[(at + STEP[ev.key] + links.length) % links.length].focus();
}

const TITLE = html`<header class="eh"><h1>Search</h1></header>`;

export default {
  urls: (_, query) => {
    const q = textOf(query);
    return q ? { r: `/api/search?q=${encodeURIComponent(q)}` } : {};
  },
  title: () => 'Search',
  skeleton: () => html`${TITLE}${skelBlock(60)}`,
  render: (d, _p, { query }) => html`${TITLE}<div id="s-out">${answer(textOf(query), d.r)}</div>`,
  mount(root, { r }, _p, { query, signal }) {
    const q = textOf(query);
    const path = r && direct(q, r);
    if (path) { navigate(path, { replace: true }); return null; }
    const onKey = (ev) => walk(root, ev);
    document.addEventListener('keydown', onKey);
    if (r) showNames(root, q, signal);
    return () => document.removeEventListener('keydown', onKey);
  },
};
