// Command palette (Ctrl/Cmd-K and /): search, recent pages, page jumps. Loaded on first use.
import { get } from './api.js';
import { detect } from './detect.js';
import { html } from './html.js';
import { recent } from './prefs.js';
import { short } from './fmt.js';
import { matchingPools } from './names.js';

const DEBOUNCE_MS = 120;
const SHORT_ID = 10;
const NAMES_SHOWN = 5;
const POOL_WINDOW = 4032;
const PAGES = [['Home', '/'], ['Mempool', '/mempool'], ['Large transfers', '/transfers'], ['Blocks', '/blocks'], ['Network', '/network'], ['Mining pools', '/pools'], ['Labels', '/labels'], ['Balances report', '/balances'], ['Wallet by public key', '/wallet'], ['Documentation: API and methodology', '/docs'], ['System status', '/status']];
const KIND_PATH = { block: '/block/', tx: '/tx/', address: '/address/' };

let dialog = null;
let state = { items: [], at: 0, timer: 0, query: '', go: null, hit: null, names: [] };

const matches = (text, q) => text.toLowerCase().includes(q.toLowerCase());

function staticItems(q) {
  const seen = recent().filter((r) => !q || matches(r.title + r.url, q)).map((r) => ({ label: r.title, url: r.url, hint: 'Recent' }));
  const pages = PAGES.filter(([name]) => !q || matches(name, q)).map(([label, url]) => ({ label, url, hint: 'Page' }));
  return q ? [...pages, ...seen] : [...seen, ...pages];
}

const found = (url, q) => ({ url, label: `${url.split('/')[1]} ${short(q, SHORT_ID)}`, hint: 'Open' });

function paint() {
  const list = dialog.querySelector('ul');
  list.innerHTML = state.items.map((it, i) => html`<li role="option" id="cmdk-${i}" data-i="${i}" aria-selected="${i === state.at}"><span>${it.label}</span><span class="dim">${it.hint}</span></li>`.s).join('');
  dialog.querySelector('input').setAttribute('aria-activedescendant', `cmdk-${state.at}`);
  const sel = list.querySelector('[aria-selected="true"]');
  if (sel) sel.scrollIntoView({ block: 'nearest' });
}

const searchPage = (q) => ({ url: `/search?q=${encodeURIComponent(q)}`, label: `Search for “${q}”`, hint: 'Search' });

/** What is listed for the query: a direct hit, names, pages, and last the search page. */
function compose(q) {
  if (!q) return staticItems(q);
  return [...(state.hit ? [state.hit] : []), ...state.names, ...staticItems(q), searchPage(q)];
}

/** Lists again as answers arrive; an entry the reader has moved to stays selected. */
function relist() {
  const chosen = state.at ? state.items[state.at]?.url : null;
  state.items = compose(state.query);
  state.at = Math.max(0, state.items.findIndex((it) => it.url === chosen));
  paint();
}

async function findHit(q) {
  const r = await get(`/api/search?q=${encodeURIComponent(q)}`);
  if (state.query !== q || !KIND_PATH[r.kind]) return;
  state.hit = found(KIND_PATH[r.kind] + encodeURIComponent(r.id), r.id);
  relist();
}

const poolItem = (p) => ({ url: `/pool/${p.slug}`, label: p.name, hint: 'Mining pool' });
const labelItem = ({ address, labels }) => ({
  url: `/address/${encodeURIComponent(address)}`, label: `${labels[0]?.name || ''} ${short(address, SHORT_ID)}`, hint: 'Labelled address',
});

/** The pools and labelled addresses of that name, as /search lists them. */
async function findNames(q) {
  const [pools, labels] = await Promise.allSettled([
    get(`/api/pools?blocks=${POOL_WINDOW}`),
    get(`/api/labels?q=${encodeURIComponent(q)}&per_page=${NAMES_SHOWN}`),
  ]);
  if (state.query !== q) return;
  state.names = [
    ...(pools.value ? matchingPools(pools.value, q, NAMES_SHOWN).map(poolItem) : []),
    ...(labels.value ? labels.value.items.map(labelItem) : []),
  ];
  for (const failed of [pools, labels].filter((a) => a.status === 'rejected')) console.warn('palette names', failed.reason.message);
  relist();
}

const search = (q) => Promise.all([findHit(q), findNames(q)]).catch((e) => console.warn('palette search', e.message));

function update(q) {
  clearTimeout(state.timer);
  const direct = q && detect(q);
  Object.assign(state, { query: q, at: 0, names: [], hit: direct ? found(direct, q) : null });
  state.items = compose(q);
  paint();
  if (q && !direct) state.timer = setTimeout(() => search(q), DEBOUNCE_MS);
}

function choose(i) {
  const it = state.items[i];
  if (!it) return;
  // Focus is moved off the input now; a "/" pressed right away must not count as typing.
  document.activeElement.blur();
  dialog.close();
  state.go(it.url);
}

function onKey(ev) {
  const step = { ArrowDown: 1, ArrowUp: -1 }[ev.key];
  if (step && state.items.length) {
    ev.preventDefault();
    state.at = (state.at + step + state.items.length) % state.items.length;
    paint();
  }
  if (ev.key === 'Enter') { ev.preventDefault(); choose(state.at); }
}

function onClick(ev) {
  if (ev.target === dialog) { dialog.close(); return; }
  const li = ev.target.closest('li[data-i]');
  if (li) choose(Number(li.dataset.i));
}

function build() {
  const d = document.createElement('dialog');
  d.className = 'cmdk';
  d.setAttribute('aria-label', 'Command palette');
  d.innerHTML = html`<input type="text" role="combobox" aria-expanded="true" aria-controls="cmdk-list" placeholder="Height, hash, txid, address, pool, label or page" spellcheck="false" autocapitalize="off" autocomplete="off"><ul id="cmdk-list" role="listbox"></ul><p>↑↓ select · Enter open · Esc close</p>`.s;
  document.body.appendChild(d);
  d.querySelector('input').addEventListener('input', (ev) => update(ev.target.value.trim()));
  d.addEventListener('keydown', onKey);
  d.addEventListener('click', onClick);
  return d;
}

/** Open the palette; `go(url)` performs the navigation. */
export function open(go) {
  dialog = dialog || build();
  state.go = go;
  if (dialog.open) return;
  const input = dialog.querySelector('input');
  input.value = '';
  update('');
  dialog.showModal();
  input.focus();
}
