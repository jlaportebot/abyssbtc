// /network, recent blocks: fee rates, fees, fullness, the fees' share of miner revenue and the
// pools that found them. One window switch and one crosshair (by height) for all of them.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { chartAmount } from '../lib/chart-scale.js';
import * as api from '../lib/api.js';
import { panel, bar } from '../lib/ui.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv } from '../lib/export.js';
import { chartPanel, mountChart } from './chart-panel.js';

export const DEFAULT_BLOCKS = 1008;
const WINDOWS = [['144', '1 day'], ['1008', '1 week'], ['4032', '4 weeks']];
const TOP_POOLS = 12;
const UNKNOWN = 'unknown';
const WEIGHT_MAX = 4e6;
const MEAN_BLOCKS = 12;
const PAD_L = 52;

export const recent = () => html`<h2 class="group">Recent blocks ${seg({ id: 'nb-win', label: 'Window', options: WINDOWS, value: DEFAULT_BLOCKS })}<a href="/blocks">Block list →</a></h2>
  <p class="src" id="nb-cap">&nbsp;</p>
  <div class="cols">
    ${chartPanel({ id: 'nb-rates', title: 'Fee rates', unit: 'sat/vB', cls: 'c6' })}
    ${chartPanel({ id: 'nb-fees', title: 'Fees per block', unit: f.unitLabel(), cls: 'c6' })}
    ${chartPanel({ id: 'nb-full', title: 'Block fullness', unit: '% of 4 MWU', cls: 'c6' })}
    ${chartPanel({ id: 'nb-share', title: 'Fees in miner revenue', unit: '%', cls: 'c6' })}
    ${panel({ title: 'Pools in this window', cls: 'c12', id: 'nb-pools-box', controls: html`<a href="/pools">All pools →</a>${exportMenu([{ kind: 'csv' }])}`,
      body: html`<p class="src" id="nb-pools-src">&nbsp;</p><table id="nb-pools" class="t"><thead><tr><th>Pool</th><th class="r">Blocks</th><th class="r">Share</th><th class="r"></th></tr></thead><tbody></tbody></table>` })}
  </div>`;

/** Rows of a PoolsWindow: the largest pools, then "Other"; unknown miners stay visible. */
export function topPools(pools) {
  const named = pools.filter((p) => p.slug !== UNKNOWN);
  const rows = named.slice(0, TOP_POOLS);
  const rest = named.slice(TOP_POOLS).reduce((sum, p) => sum + p.blocks, 0);
  if (rest) rows.push({ name: 'Other', blocks: rest });
  rows.push(...pools.filter((p) => p.slug === UNKNOWN));
  return rows.sort((a, b) => b.blocks - a.blocks);
}

/** What the table counts: blocks whose miner the server has not read yet are left out. */
function poolsCaption({ from, to, blocks }) {
  const asked = to - from + 1;
  const counted = `${f.int(blocks)} of ${f.int(asked)} blocks counted`;
  return blocks < asked ? `${counted}; the rest not read yet.` : `${counted}.`;
}

const poolRow = (p, total) => html`<tr><td>${p.slug && p.slug !== UNKNOWN ? html`<a href="/pool/${p.slug}">${p.name}</a>` : p.name}</td>
  <td class="r num">${f.int(p.blocks)}</td><td class="r num">${((p.blocks / total) * 100).toFixed(1)} %</td><td class="r">${bar(p.blocks / total)}</td></tr>`;

const height = (v) => f.int(Math.round(v));

function createCharts(root) {
  // One point per height: any wider step is a block the server has not read.
  const common = { x: 'number', xName: 'height', sync: 'blocks', xFmt: height, minPadL: PAD_L, maxGap: 1, holes: 'not read yet' };
  const rates = mountChart(root, 'nb-rates', 'fee-rates', { ...common, y: { log: true },
    series: [{ label: 'p10–p90', kind: 'band', csv: ['fee_rate_p10_sat_vb', 'fee_rate_p90_sat_vb'] },
      { label: 'p50', color: '--pos', csv: 'fee_rate_p50_sat_vb' }, { label: 'avg', color: '--s2', csv: 'fee_rate_avg_sat_vb' }] }, { key: true });
  const fees = mountChart(root, 'nb-fees', 'fees-per-block', { ...common, y: { fmt: chartAmount },
    series: [{ label: 'fees', kind: 'bar', csv: 'fees_sats' },
      { label: `${MEAN_BLOCKS}-block mean`, color: '--s2', csv: `fees_mean_${MEAN_BLOCKS}_blocks_sats` }] }, { key: true });
  const full = mountChart(root, 'nb-full', 'block-fullness', { ...common, y: { zero: true, fmt: (v) => `${Math.round(v)} %` },
    series: [{ label: 'fullness', kind: 'bar', csv: 'fullness_pct' }], refs: [{ y: 100, label: '100 %' }] });
  const share = mountChart(root, 'nb-share', 'fee-share-of-revenue', { ...common, y: { zero: true, fmt: (v) => `${f.dec2(Math.max(0, v))} %` },
    series: [{ label: 'fees', kind: 'area', csv: 'fee_share_pct' }] });
  return { rates, fees, full, share };
}

const exactOnly = (values, exact) => values.map((v, i) => (exact[i] ? v : NaN));

/** Mean over the blocks read among the last MEAN_BLOCKS heights, never reaching across a hole. */
function trailingMean(values, heights) {
  return values.map((_, i) => {
    const part = values.slice(Math.max(0, i - MEAN_BLOCKS + 1), i + 1)
      .filter((_v, k, a) => heights[i - a.length + 1 + k] > heights[i] - MEAN_BLOCKS);
    return part.reduce((a, b) => a + b, 0) / part.length;
  });
}

function paintCharts(charts, d) {
  const xs = d.height;
  const band = ['fee_rate_p10', 'fee_rate_p90', 'fee_rate_p50'].map((k) => exactOnly(d[k], d.exact));
  charts.rates.chart.setData(xs, [...band, d.fee_rate_avg], d.time);
  charts.fees.chart.setData(xs, [d.fees, trailingMean(d.fees, xs).map(Math.round)], d.time);
  charts.full.chart.setData(xs, [d.weight.map((w) => (w / WEIGHT_MAX) * 100)], d.time);
  charts.share.chart.setData(xs, [d.fees.map((v, i) => (v / (v + d.subsidy[i])) * 100)], d.time);
}

function paintNotes(s, d, asked) {
  const n = d.height.length;
  const unread = asked > n ? ` · ${f.int(asked - n)} not read yet` : '';
  const exact = d.exact.filter(Boolean).length;
  s.cap.textContent = `${f.int(n)} blocks · ${f.int(d.height[0])}–${f.int(d.height[n - 1])} · ${f.int(exact)} with exact fee rates${unread}. Block statistics reach back 4 weeks at most.`;
  s.charts.rates.note('Percentiles only where exact; average for every block.');
  s.charts.fees.note('Total fees of each block, subsidy excluded.');
  s.charts.full.note('Block weight against the 4,000,000 limit.');
  s.charts.share.note('Fees / (fees + subsidy) per block; the rest is newly issued coins.');
}

function paint(s, d, asked) {
  if (!d.height.length) { s.cap.textContent = 'No block statistics yet.'; return; }
  paintCharts(s.charts, d);
  paintNotes(s, d, asked);
}

function paintPools(s, window) {
  s.pools = topPools(window.pools);
  s.total = window.blocks;
  s.root.querySelector('#nb-pools-src').textContent = poolsCaption(window);
  s.root.querySelector('#nb-pools tbody').innerHTML = html`${s.pools.map((p) => poolRow(p, s.total))}`.s;
}

/** Shares come from /api/pools, so they are the ones /pools shows for the same window. */
async function loadPools(s, force) {
  const blocks = s.blocks;
  try {
    const window = await api.get(`/api/pools?blocks=${blocks}`, { signal: s.signal, force });
    if (blocks === s.blocks && !s.signal.aborted) paintPools(s, window);
  } catch (e) {
    if (e.name !== 'AbortError') s.root.querySelector('#nb-pools-src').textContent = `Pool shares unavailable: ${e.message}`;
  }
}

async function load(s, force = false) {
  const blocks = s.blocks;
  const from = Math.max(0, s.tip - blocks + 1), asked = s.tip - from + 1;
  const url = `/api/blocks/stats?from=${from}&to=${s.tip}`;
  try {
    const d = await api.get(url, { signal: s.signal, force });
    if (blocks === s.blocks && !s.signal.aborted) paint(s, d, asked);
  } catch (e) {
    if (e.name !== 'AbortError') s.cap.textContent = `Block statistics unavailable: ${e.message}`;
  }
}

function exportPools(s) {
  const rows = s.pools.map((p) => [p.name, p.blocks, ((p.blocks / s.total) * 100).toFixed(2)]);
  download(`pools-${s.total}-blocks.csv`, toCsv(['pool', 'blocks', 'share_pct'], rows), 'text/csv');
}

/** Wires the section; returns { update(tip), destroy() }. */
export function mountRecent(root, tip, signal, onWindow = () => {}) {
  const s = { root, signal, tip, blocks: DEFAULT_BLOCKS, pools: [], total: 0, cap: root.querySelector('#nb-cap'), charts: createCharts(root) };
  const both = (force) => { load(s, force); loadPools(s, force); };
  both();
  const offs = [
    mountSeg(root.querySelector('#nb-win'), (v) => { s.blocks = Number(v); both(); onWindow(s.blocks); }),
    mountExport(root.querySelector('#nb-pools-box'), { csv: () => exportPools(s) }),
  ];
  return {
    update: (next) => { s.tip = next; both(true); },
    destroy: () => { offs.forEach((off) => off()); Object.values(s.charts).forEach((c) => c.destroy()); },
  };
}
