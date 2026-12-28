import { setup, navigate, show, reload, notFoundView } from './lib/router.js';
import { start, on, getTip, isLive } from './lib/events.js';
import { prefs, setPref, applyTheme, onPrefs, addRecent } from './lib/prefs.js';
import { age, int } from './lib/fmt.js';
import { detect } from './lib/detect.js';
import home from './views/home.js';
import { prefetchViews } from './lib/prefetch.js';

const TICK_MS = 15000;
const HEX = '([0-9A-Za-z]+)';
const routes = [
  { re: /^\/$/, view: home },
  { re: new RegExp(`^/block/${HEX}$`), view: () => import('./views/block.js') },
  { re: new RegExp(`^/tx/${HEX}$`), view: () => import('./views/tx.js') },
  { re: new RegExp(`^/address/${HEX}$`), view: () => import('./views/address.js') },
  { re: /^\/mempool\/?$/, view: () => import('./views/mempool.js') },
  { re: /^\/transfers\/?$/, view: () => import('./views/transfers.js') },
  { re: /^\/blocks\/?$/, view: () => import('./views/blocks.js') },
  { re: /^\/status\/?$/, view: () => import('./views/status.js') },
  { re: /^\/network\/?$/, view: () => import('./views/network.js') },
  { re: new RegExp('^/pools/?$'), view: () => import('./views/pools.js') },
  { re: new RegExp(`^/pool/([a-z0-9]+(?:-[a-z0-9]+)*)/?$`), view: () => import('./views/pool.js') },
  { re: /^\/search\/?$/, view: () => import('./views/search.js') },
  { re: /^\/labels\/?$/, view: () => import('./views/labels.js') },
  { re: /^\/wallet\/?$/, view: () => import('./views/wallet.js') },
  { re: /^\/balances\/?$/, view: () => import('./views/balances.js') },
  { re: new RegExp(`^/trace/${HEX}$`), view: () => import('./views/trace.js') },
  { re: /^\/docs\/?$/, view: () => import('./views/docs.js') },
];

applyTheme();
setup(document.getElementById('app'), routes, notFoundView);
start();
show(location.pathname + location.search, 0).then(prefetchViews);

const input = document.getElementById('q');
// Touch: no key hints. Phone: no room.
if (matchMedia('(max-width: 600px)').matches) input.placeholder = 'Height, txid or address';
else if (matchMedia('(pointer: coarse)').matches) input.placeholder = input.placeholder.replace(/\s*\(.*\)$/, '');
document.getElementById('sf').addEventListener('submit', (ev) => {
  ev.preventDefault();
  const q = input.value.trim();
  if (!q) return;
  searchPath(q).then(navigate);
  input.blur();
});

/** A mistyped address goes to /search, which says what is wrong with it. */
async function searchPath(q) {
  const path = detect(q);
  const search = `/search?q=${encodeURIComponent(q)}`;
  if (!path?.startsWith('/address/')) return path || search;
  try {
    const { addressProblem } = await import('./lib/address.js');
    return addressProblem(q) ? search : path;
  } catch (e) {
    console.warn('address check', e.message);
    return path;
  }
}
const openPalette = () => import('./lib/palette.js').then((m) => m.open(navigate)).catch((e) => console.warn('palette', e.message));
const paletteBtn = document.getElementById('cmdk-open');
if (/^(Mac|iPhone|iPad)/.test(navigator.platform)) paletteBtn.textContent = '⌘K';
paletteBtn.addEventListener('click', openPalette);
document.addEventListener('keydown', (ev) => {
  const typing = /input|textarea|select/i.test(ev.target.tagName);
  const chord = (ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'k';
  if (chord || (ev.key === '/' && !typing)) { ev.preventDefault(); openPalette(); }
  if (ev.key !== 'Escape') return;
  closeMenus();
  if (typing) ev.target.blur();
});

// Export menus (details) close on outside click, choice or Escape.
function closeMenus(except) {
  for (const m of document.querySelectorAll('details.menu[open]')) if (m !== except) m.open = false;
}
document.addEventListener('click', (ev) => {
  const menu = ev.target.closest && ev.target.closest('details.menu');
  closeMenus(menu && !ev.target.closest('.menu-list') ? menu : null);
});
window.addEventListener('abyss:page', (ev) => {
  if (/^\/(block|tx|address)\//.test(location.pathname)) addRecent(location.pathname, ev.detail);
});

const unitBtn = document.getElementById('unit');
const themeBtn = document.getElementById('theme');
const syncButtons = () => {
  unitBtn.textContent = prefs.unit === 'btc' ? 'BTC' : 'sats';
  themeBtn.textContent = prefs.theme === 'light' ? 'light' : prefs.theme === 'dark' ? 'dark' : 'auto';
};
syncButtons();
unitBtn.addEventListener('click', () => setPref('unit', prefs.unit === 'btc' ? 'sats' : 'btc'));
themeBtn.addEventListener('click', () => {
  const order = ['', 'light', 'dark'];
  setPref('theme', order[(order.indexOf(prefs.theme) + 1) % order.length]);
});
onPrefs((k) => { syncButtons(); if (k === 'unit' && dispatchEvent(new Event('unit', { cancelable: true }))) reload(); });

const tipEl = document.getElementById('tip');
const dot = document.getElementById('live');
const paintTip = () => { const t = getTip(); if (t.height) tipEl.textContent = int(t.height); };
on('tip', paintTip);
on('status', (ok) => dot.classList.toggle('on', ok));
dot.classList.toggle('on', isLive());

document.addEventListener('click', (ev) => {
  const b = ev.target.closest && ev.target.closest('[data-copy]');
  if (!b) return;
  copyText(b.dataset.copy);
  b.dataset.label ||= b.textContent;
  b.textContent = 'copied';
  setTimeout(() => { b.textContent = b.dataset.label; }, 1200);
});

function copyText(text) {
  if (navigator.clipboard && window.isSecureContext) {
    try { navigator.clipboard.writeText(text); } catch (_) { /* clipboard unavailable */ }
    return;
  }
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.appendChild(ta);
  ta.select();
  try { document.execCommand('copy'); } catch (_) { /* clipboard unavailable */ }
  ta.remove();
}

setInterval(() => {
  const now = Date.now() / 1000;
  for (const el of document.querySelectorAll('[data-t]')) el.textContent = age(+el.dataset.t, now);
}, TICK_MS);
