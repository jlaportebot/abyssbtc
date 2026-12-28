import { html, raw } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { blockHref, bar, skelBlock, skelRows, panel, dataTable, figureChars } from '../lib/ui.js';
import { rateBucket } from '../lib/txgrid.js';

export const BLOCKS_LIMIT = 12;
const BLOCK_WEIGHT_MAX = 4e6;
const BLOCK_VSIZE = 1e6;
const BLOCK_MINUTES = 10;
const RIBBON_PROJECTED = 5;
const FEES = [['Fastest', 'fastest'], ['30 min', 'half_hour'], ['1 hour', 'hour'], ['Economy', 'economy'], ['Minimum', 'minimum']];

const fillStyle = (rate, frac) => raw(`--c:var(--fee-${rateBucket(rate || 0)});width:${Math.min(100, frac * 100).toFixed(1)}%`);

function projectedTile(b, i) {
  return html`<a class="blk next" href="/mempool" title="Projected block ${i + 1}">
    <b class="dim">+${(i + 1) * BLOCK_MINUTES} min</b><em>~${f.rate(b.median_fee_rate)}</em>
    <span>${f.int(b.n_tx)} txs</span><span>${f.rate(b.fee_range[0])} – ${f.rate(b.fee_range[1])}</span>
    <i style="${fillStyle(b.median_fee_rate, b.vsize / BLOCK_VSIZE)}"></i></a>`;
}

function minedTile(b, entering) {
  const median = b.stats ? b.stats.fee_rate_percentiles[2] : null;
  return html`<a class="blk mined${entering ? ' enter' : ''}" href="${blockHref(b.height)}">
    <b>${f.int(b.height)}</b><em>${median == null ? pendingDash : f.feeRate(median, b.stats.exact)}</em>
    <span>${f.int(b.tx_count || null)} txs</span><span>${f.time(b.time)}</span><span>${f.miner(b)}</span>
    <i style="${fillStyle(median, b.weight / BLOCK_WEIGHT_MAX)}"></i></a>`;
}

export const projectedTiles = (mempool) => html`${mempool.projected_blocks.slice(0, RIBBON_PROJECTED).map(projectedTile)}`;

/** Projected blocks on the left (nearest at the divider), mined blocks on the right. */
export function ribbon(mempool, blocks, entering = 0) {
  return html`<div><div class="rib-h"><span>sat/vB median</span><span>Next blocks, projected</span></div>
      <div class="rib-side future">${projectedTiles(mempool)}</div></div>
    <div class="rib-cut"></div>
    <div><div class="rib-h"><span>Mined</span><span class="hide-sm">bar: block fullness</span></div>
      <div class="rib-side">${blocks.map((b) => minedTile(b, b.height === entering))}</div></div>`;
}

export const thumbCaption = (txs, median) => `${f.int(txs)} txs, ~${f.rate(median)} sat/vB median`;

export function projected(blocks) {
  if (!blocks.length) return html`<div class="dim pad">No pending blocks</div>`;
  return html`<div class="proj">${blocks.map((b, i) => html`<div class="pb">
    <div class="pb-r num">~${f.rate(b.median_fee_rate)} <span class="dim">sat/vB</span></div>
    <div class="dim num">${f.rate(b.fee_range[0])} – ${f.rate(b.fee_range[1])}</div>
    ${bar(b.vsize / BLOCK_VSIZE)}
    <div class="dim num">${f.int(b.n_tx)} txs · ${f.amount(b.total_fees)} ${f.unitLabel()}</div>
    <div class="faint">in ~${(i + 1) * BLOCK_MINUTES} min</div>
  </div>`)}</div>`;
}

const median = (b) => (b.stats ? b.stats.fee_rate_percentiles[2] : null);
const PENDING = 'Fee statistics are still being computed';
const faintDash = html`<span class="faint">–</span>`;
const pendingDash = html`<span class="faint" role="img" title="${PENDING}" aria-label="${PENDING}">–</span>`;

function shareCell(share) {
  if (share == null) return faintDash;
  return html`<span class="share-cell">${bar(share / 100)}<span>${share.toFixed(1)}%</span></span>`;
}

/** Columns of the latest-blocks table; `shares` maps pool name to its percentage. */
export const blockColumns = (shares) => [
  { key: 'height', label: 'Height', cls: 'c-h', value: (b) => b.height, cell: (b) => html`<a class="num" href="${blockHref(b.height)}">${f.int(b.height)}</a>` },
  { key: 'age', label: 'Age', cls: 'dim c-age', value: (b) => b.time, cell: (b) => f.time(b.time) },
  { key: 'txs', label: 'Txs', num: true, cls: 'c-txs', value: (b) => b.tx_count, cell: (b) => html`${f.int(b.tx_count || null)}<span class="only-sm"> txs</span>` },
  { key: 'size', label: 'Size', num: true, sm: true, value: (b) => b.size, cell: (b) => f.bytes(b.size || null) },
  { key: 'weight', label: 'Fullness', sm: true, cls: 'c-full', value: (b) => b.weight, cell: (b) => (b.weight ? bar(b.weight / BLOCK_WEIGHT_MAX) : faintDash) },
  { key: 'fee', label: 'Median fee', num: true, cls: 'c-fee', value: median, cell: (b) => (b.stats ? html`${f.feeRate(median(b), b.stats.exact)}<span class="only-sm"> sat/vB</span>` : pendingDash) },
  { key: 'pool', label: 'Pool', cls: 'c-pool', value: (b) => b.pool, cell: f.miner },
  { key: 'share', label: 'Pool share, 1 week', sm: true, cls: 'share', value: (b) => shares.get(b.pool), cell: (b) => shareCell(shares.get(b.pool)) },
];

const cell = ({ label, value, unit, sub, id }) => html`<div class="k">${label}</div>
  <div class="v num" style="--n:${figureChars(value, unit) + 1}"><span id="${id || ''}">${value}</span>${unit ? html`<span class="unit">${unit}</span>` : ''}</div>
  <div class="sub" id="${id ? `${id}-sub` : ''}">${sub || ''}</div>`;
const tile = (c) => html`<div class="cell">${cell(c)}</div>`;

const DASH = '–';
const VBYTES_PER_BLOCK = 1e6;
// The tile is the floor to enter the mempool; this is the cheapest transaction in it.
const minFeeSub = (mp) => (mp.min_fee_rate ? `lowest in pool ${f.rate(mp.min_fee_rate)}` : '');

/** Sublines of the mempool tiles: what the number means, or nothing. */
export function mempoolSubs(mp) {
  const next = mp.projected_blocks[0];
  return {
    next: next && mp.total_fee ? `${Math.round((next.total_fees / mp.total_fee) * 100)}% of mempool fees` : '',
    vsize: `${(mp.vsize / VBYTES_PER_BLOCK).toFixed(1)} blocks to clear`,
    fees: mp.vsize ? `average ${f.rate(mp.total_fee / mp.vsize)} sat/vB` : '',
    min: minFeeSub(mp),
  };
}

function netTiles(n) {
  if (!n) return ['Hashrate, 1 day', 'Retarget, estimated', 'Halving'].map((label) => ({ label, value: DASH, sub: DASH }));
  const e = n.epoch;
  const eta = f.duration(Math.max(0, e.retarget_eta - Date.now() / 1000));
  const when = new Date(n.halving.eta * 1000).toLocaleString('en-US', { month: 'short', year: 'numeric' });
  return [
    { label: 'Hashrate, 1 day', value: f.hashrate(n.hashrate.day), sub: `difficulty ${f.difficulty(n.difficulty)}` },
    { label: 'Retarget, estimated', value: e.difficulty_change != null ? f.pctSigned(e.difficulty_change) : DASH, sub: `in ${f.int(e.blocks_left)} blocks, ~${eta}` },
    { label: 'Halving', value: `~${when}`, sub: `in ${f.int(n.halving.blocks_left)} blocks` },
  ];
}

/** The second row, linking to the network page; dashes until /api/network has answered. */
export function netCells(n, mp) {
  const min = { label: 'Min fee', value: f.rate(mp.purge_fee_rate), unit: 'sat/vB', sub: minFeeSub(mp), id: 'h-min' };
  return html`${[min, ...netTiles(n)].map(tile)}`;
}

function kpis(mp) {
  const p0 = mp.projected_blocks[0];
  const subs = mempoolSubs(mp);
  return html`<section class="cells home-kpis">
    ${[
    { label: `Next block fees (${f.unitLabel()})`, value: f.amount(p0 ? p0.total_fees : 0), sub: subs.next, id: 'h-next' },
    { label: 'Mempool txs', value: f.int(mp.count), id: 'h-count' },
    { label: 'Mempool size', value: f.mvb(mp.vsize), sub: subs.vsize, id: 'h-vsize' },
    { label: `Mempool fees (${f.unitLabel()})`, value: f.amount(mp.total_fee), sub: subs.fees, id: 'h-fees' },
  ].map(tile)}
    <a id="h-net" href="/network" aria-label="Network">${netCells(null, mp)}</a>
  </section>`;
}

const feeRow = (fees) => html`<div class="fee-row">${FEES.map(([label, key]) => html`<div><div class="k">${label}</div><div class="v num">${f.rate(fees[key])}</div></div>`)}</div>`;

function sidePanels(d) {
  const p0 = d.mempool.projected_blocks[0];
  const caption = html`<span id="h-grid-cap">${thumbCaption(p0 ? p0.n_tx : 0, p0 ? p0.median_fee_rate : 0)}</span>`;
  const grid = html`<div class="next-box"><a id="h-grid-link" href="/mempool" aria-label="Next block transaction grid"><canvas id="h-grid"></canvas></a></div>`;
  return html`${panel({ title: 'Fee estimates', unit: 'sat/vB', how: 'method-fee-estimates', body: feeRow(d.fees) })}
    ${panel({ title: 'Next block', unit: caption, body: grid, id: 'h-proj' })}`;
}

const historyPanel = () => panel({
  title: 'Mempool history', unit: html`<span id="h-trend-unit"></span>`, id: 'h-history',
  body: html`<canvas id="h-trend" class="chart"></canvas><span class="readout" id="h-trend-ro"></span><div class="band-legend" id="h-trend-leg"></div>`,
});

const blocksPanel = (blocks) => panel({
  title: 'Latest blocks', flush: true, controls: html`<a href="/blocks">All blocks →</a>`,
  body: html`<div id="h-blocks">${dataTable({ columns: blockColumns(new Map()), rows: blocks, cls: 'blocks' })}</div>`,
});

export default {
  urls: () => ({ tip: '/api/tip', blocks: `/api/blocks?limit=${BLOCKS_LIMIT}`, mempool: '/api/mempool', fees: '/api/fees' }),
  title: () => 'Abyss',
  skeleton: () => html`<div class="skel-page">${skelBlock(132)}${skelBlock(70)}${skelRows(BLOCKS_LIMIT, 32)}</div>`,
  render: (d) => html`<h1 class="sr">Bitcoin chain and mempool</h1>
    <section id="h-ribbon" class="ribbon" aria-label="Chain">${ribbon(d.mempool, d.blocks)}</section>
    ${kpis(d.mempool)}
    <div class="cols home-cols">
      <div class="c8">${blocksPanel(d.blocks)}${historyPanel()}</div>
      <div class="c4">${sidePanels(d)}</div>
    </div>`,
  // The live half is fetched after the first paint; it is not needed to show the page.
  mount(root, d, params, ctx) {
    let cleanup = null;
    import('./home-live.js')
      .then((m) => { if (!ctx.signal.aborted) cleanup = m.mountHome(root, d, params, ctx); })
      .catch((e) => console.warn('home live', e.message));
    return () => { if (cleanup) cleanup(); };
  },
};
