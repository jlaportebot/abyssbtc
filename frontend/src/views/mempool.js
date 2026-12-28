// /mempool: live figures, recorded history (Overview), pictures (Visualize), rows (Data).
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { kpiGrid, skelBlock } from '../lib/ui.js';
import { tabs, mountTabs, activeTab } from '../lib/frame.js';
import { onVisible } from '../lib/visible.js';
import { overview, mountOverview } from './mempool-history.js';
import { nextBlock, mountNextBlock } from './mempool-next.js';
import { bubbles, mountBubbles } from './mempool-bubbles.js';
import { data, mountData } from './mempool-data.js';
import { replacements, mountReplacements } from './mempool-replacements.js';

const REFRESH_MIN_MS = 4000;
const BLOCK_VSIZE = 1e6;
const RECENT_URL = '/api/mempool/recent?limit=100';
const TABS = ['overview', 'visualize', 'data'];
const URLS = { mempool: '/api/mempool', recent: RECENT_URL, fees: '/api/fees' };

/** The figures that move with every mempool event, by element id. */
const figures = (m) => ({
  'm-count': f.int(m.count),
  'm-vsize': (m.vsize / BLOCK_VSIZE).toFixed(2),
  'm-fees': f.amount(m.total_fee),
  'm-min': f.rate(m.purge_fee_rate),
  'm-lowest': m.min_fee_rate ? `lowest in pool: ${f.rate(m.min_fee_rate)}` : '',
  'm-clear': (m.vsize / BLOCK_VSIZE).toFixed(1),
});

function kpis(m) {
  const v = figures(m);
  const item = (id, label, extra = {}) => ({ id, label, value: v[id], ...extra });
  return kpiGrid([
    item('m-count', 'Transactions', { sub: 'waiting to be mined' }),
    item('m-vsize', 'Virtual size', { unit: 'MvB', sub: 'all waiting transactions' }),
    item('m-fees', `Total fees (${f.unitLabel()})`, { sub: 'waiting to be collected' }),
    item('m-min', 'Floor to enter', { unit: 'sat/vB', sub: html`<span id="m-lowest">${v['m-lowest']}</span>` }),
    item('m-clear', 'Blocks to clear', { sub: 'if nothing else arrived' }),
  ]);
}

function paintFigures(root, m) {
  for (const [id, text] of Object.entries(figures(m))) root.querySelector(`#${id}`).textContent = text;
}

const items = (d) => [
  { id: 'overview', label: 'Overview', body: html`${overview(d.fees)}${replacements()}` },
  { id: 'visualize', label: 'Visualize', body: html`${nextBlock(d.mempool)}${bubbles()}` },
  { id: 'data', label: 'Data', body: data() },
];

async function refresh(s) {
  s.fetchedAt = performance.now();
  try {
    const get = (url) => api.get(url, { signal: s.signal, force: true });
    const [mempool, recent, fees] = await Promise.all([get(URLS.mempool), get(URLS.recent), get(URLS.fees)]);
    s.mempool = mempool;
    paintFigures(s.root, mempool);
    s.parts.overview.update(mempool, fees);
    s.parts.next.update(mempool);
    s.parts.bubbles.feed(recent);
    s.parts.data.feed(recent);
    s.parts.replaced.refresh();
  } catch (e) {
    if (e.name !== 'AbortError') console.warn('mempool refresh', e.message);
  }
}

const onScreen = () => document.visibilityState === 'visible';
const due = (s) => onScreen() && performance.now() - s.fetchedAt >= REFRESH_MIN_MS;

function mountParts(s, d) {
  const visualizing = () => onScreen() && !s.root.querySelector('#tp-visualize').hidden;
  s.parts = {
    overview: mountOverview(s.root, d, s.signal),
    next: mountNextBlock(s.root, d.mempool, s.signal, visualizing),
    bubbles: mountBubbles(s.root, d.recent, s.signal, visualizing),
    data: mountData(s.root, d.recent),
    replaced: mountReplacements(s.root, s.signal),
  };
}

function show(s, tab) {
  if (tab !== 'visualize') return;
  s.parts.next.show();
  s.parts.bubbles.show();
}

function listen(s) {
  const offs = [
    // A live event has only the totals: what it lacks stays as last fetched.
    onVisible('mempool', (m) => { paintFigures(s.root, { ...s.mempool, ...m }); s.parts.bubbles.moved(); if (due(s)) refresh(s); }),
    onVisible('block', () => s.parts.bubbles.mined()),
    mountTabs(s.root, (tab) => show(s, tab)),
  ];
  return () => offs.forEach((off) => off());
}

export default {
  urls: () => URLS,
  title: () => 'Mempool',
  skeleton: () => html`<div class="skel-page">${skelBlock(70)}${skelBlock(34)}${skelBlock(340)}${skelBlock(280)}</div>`,
  render: (d, _p, ctx) => html`<header class="eh"><h1>Mempool</h1></header>${kpis(d.mempool)}
    ${tabs({ items: items(d), active: activeTab(ctx.query, TABS) })}`,
  mount(root, d, _p, ctx) {
    const s = { root, signal: ctx.signal, fetchedAt: performance.now(), parts: null, mempool: d.mempool };
    mountParts(s, d);
    const off = listen(s);
    return () => { off(); Object.values(s.parts).forEach((p) => p.destroy()); };
  },
};
