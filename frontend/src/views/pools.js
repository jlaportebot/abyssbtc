// /pools: who mined the newest blocks, as bubbles and as a ranked table on a 0-100 % scale.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { kpiGrid, panel, bar, mountTable, emptyState, skelBlock, skelRows, layingOut } from '../lib/ui.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv, toNdjson } from '../lib/export.js';

const DEFAULT_BLOCKS = 1008;
const MAX_BLOCKS = 4032;
const WINDOWS = [['144', '1 day'], ['1008', '1 week'], ['4032', '4 weeks']];
const DAY_BLOCKS = 144;
const UNKNOWN = 'unknown';

// Requested window size, clamped to what the API accepts.
const requested = (query) => Math.min(MAX_BLOCKS, Math.max(1, Number(query.get('blocks')) || DEFAULT_BLOCKS));
const hashrateKey = (n) => (n <= DAY_BLOCKS ? 'day' : n <= DEFAULT_BLOCKS ? 'week' : 'month');
const percent = (share) => `${share.toFixed(1)} %`;

/** Table rows: rank, the server's figures and the hashrate estimated from the blocks found. */
export function poolRows(window, hashrate) {
  return window.pools.map((p, i) => ({
    ...p, rank: i + 1, share: window.blocks ? (p.blocks / window.blocks) * 100 : 0,
    hashrate: window.blocks ? (p.blocks / window.blocks) * hashrate : 0,
  }));
}

/** What was counted, of which heights. */
function caption({ from, to, blocks }) {
  const asked = to - from + 1;
  const range = `blocks from ${f.int(from)} to ${f.int(to)}`;
  if (blocks >= asked) return `All ${f.int(asked)} ${range} are counted.`;
  const left = asked - blocks;
  return `${f.int(blocks)} of the ${f.int(asked)} ${range} are counted; ${f.int(left)} not read yet.`;
}

function kpis(window, rows) {
  const top = rows.find((r) => r.slug !== UNKNOWN);
  const unknown = rows.find((r) => r.slug === UNKNOWN);
  const empty = rows.reduce((sum, r) => sum + r.empty_blocks, 0);
  return kpiGrid([
    { label: 'Blocks counted', value: f.int(window.blocks) },
    { label: 'Pools seen', value: f.int(rows.length - (unknown ? 1 : 0)) },
    { label: 'Largest share', value: top ? percent(top.share) : '–', sub: top?.name },
    { label: 'Unknown miner', value: percent(unknown?.share || 0), sub: `${f.int(unknown?.blocks || 0)} blocks` },
    { label: 'Empty blocks', value: f.int(empty), sub: 'coinbase transaction only' },
  ]);
}

const column = (key, label, value, cell, extra = {}) => ({ key, label, value, cell, num: true, ...extra });
const nameCell = (p) => (p.slug === UNKNOWN ? p.name : html`<a href="/pool/${p.slug}">${p.name}</a>`);
const COLUMNS = () => [
  column('rank', '#', (p) => p.rank, (p) => p.rank, { num: false, cls: 'c-rank' }),
  { key: 'name', label: 'Pool', value: (p) => p.name, cell: nameCell },
  column('blocks', 'Blocks', (p) => p.blocks, (p) => f.int(p.blocks)),
  { key: 'share', label: 'Share of blocks', cls: 'c-share', value: (p) => p.share, cell: (p) => html`<span class="share-cell">${bar(p.share / 100)}<span>${percent(p.share)}</span></span>` },
  column('hashrate', 'Est. hashrate', (p) => p.hashrate, (p) => f.hashrate(p.hashrate)),
  column('empty', 'Empty', (p) => p.empty_blocks, (p) => f.int(p.empty_blocks)),
  column('rate', 'Avg sat/vB', (p) => p.avg_fee_rate, (p) => f.rate(p.avg_fee_rate)),
  column('fees', `Fees (${f.unitLabel()})`, (p) => p.fees, (p) => f.amount(p.fees)),
  column('last', 'Last block', (p) => p.last_height, (p) => html`<a href="/block/${p.last_height}">${f.int(p.last_height)}</a>`),
];

const windowSeg = (value) => seg({ id: 'pools-win', label: 'Window', options: WINDOWS, value });

const body = (window, rows) => html`${kpis(window, rows)}
  <div class="cols">
    ${panel({ title: 'Share of blocks found', cls: 'c12', how: 'method-pools', id: 'pools-map-box', controls: exportMenu([{ kind: 'png' }]),
    body: html`<p class="src">Area = blocks found in this window; grey = miner not identified. Enter or double click opens a pool.</p><div id="pools-bubbles" class="bubbles pools">${layingOut(rows.length)}</div>` })}
    ${panel({ title: 'Ranking', cls: 'c12', id: 'pools-rank', controls: exportMenu([{ kind: 'csv' }, { kind: 'json' }, { kind: 'ndjson' }]),
    body: html`<p class="src">Hashrate is estimated from blocks found (share × network hashrate of the same period), so luck moves it. Audit match rates are on each pool's page.</p><div id="pools-table"></div>` })}
  </div>`;

const bubble = (p) => ({
  id: p.slug, label: p.name, value: p.blocks, sub: percent(p.share),
  color: p.slug === UNKNOWN ? 'var(--g-neutral)' : 'var(--accent)',
  href: p.slug === UNKNOWN ? undefined : `/pool/${p.slug}`, detail: `${f.int(p.blocks)} blocks`, kind: 'entity',
});

async function mountMap(el, rows, signal) {
  try {
    const { createBubbleMap } = await import('../graph/bubblemap.js');
    if (signal.aborted) return null;
    el.dataset.count = String(rows.length);
    return createBubbleMap(el, { nodes: rows.map(bubble), links: [], legend: false, direction: false, ariaLabel: 'Mining pools by blocks found' });
  } catch (e) {
    el.innerHTML = emptyState({ title: 'The bubble view could not be loaded', hint: e.message, height: 200 }).s;
    return null;
  }
}

const HEADER = ['rank', 'pool', 'slug', 'blocks', 'share_pct', 'estimated_hashrate_hs', 'empty_blocks', 'avg_fee_rate_sat_vb', 'fees_sats', 'last_height', 'from_height', 'to_height'];
const exportRow = (p, w) => [p.rank, p.name, p.slug, p.blocks, p.share.toFixed(2), Math.round(p.hashrate), p.empty_blocks, p.avg_fee_rate, p.fees, p.last_height, w.from, w.to];

function exports(window, rows) {
  const name = `pools-${window.from}-${window.to}`;
  return {
    csv: () => download(`${name}.csv`, toCsv(HEADER, rows.map((p) => exportRow(p, window))), 'text/csv'),
    json: () => download(`${name}.json`, JSON.stringify({ ...window, pools: rows }, null, 2), 'application/json'),
    ndjson: () => download(`${name}.ndjson`, toNdjson(rows), 'application/x-ndjson'),
  };
}

export default {
  urls: (_, q) => ({ pools: `/api/pools?blocks=${requested(q)}`, net: '/api/network' }),
  title: () => 'Pools',
  skeleton: () => html`<header class="eh"><h1>Pools</h1></header>${skelBlock(70)}${skelRows(8)}`,
  render: ({ pools, net }, _p, { query }) => {
    const blocks = requested(query);
    const rows = poolRows(pools, net.hashrate[hashrateKey(blocks)]);
    return html`<header class="eh"><h1>Pools</h1>${windowSeg(blocks)}</header>
      <p id="pools-cap" class="src">${caption(pools)}</p>
      ${rows.length ? body(pools, rows) : emptyState({ title: 'No blocks counted yet', hint: 'Statistics are still being collected.', height: 200 })}`;
  },
  mount(root, { pools, net }, _p, { query, navigate, signal }) {
    const off = mountSeg(root.querySelector('#pools-win'), (v) => navigate(`/pools?blocks=${v}`, { replace: true }));
    const rows = poolRows(pools, net.hashrate[hashrateKey(requested(query))]);
    if (!rows.length) return off;
    const table = mountTable(root.querySelector('#pools-table'), { columns: COLUMNS(), rows });
    let map = null;
    mountMap(root.querySelector('#pools-bubbles'), rows, signal).then((m) => { if (signal.aborted) m?.destroy(); else map = m; });
    const offs = [
      off,
      mountExport(root.querySelector('#pools-rank'), exports(pools, rows)),
      mountExport(root.querySelector('#pools-map-box'), { png: () => map?.exportPng('pools.png') }),
    ];
    return () => { offs.forEach((fn) => fn()); table.destroy(); map?.destroy(); };
  },
};
