// /network, what blocks are made of: outputs by script type, coin days destroyed, the value spent
// by coin age and OP_RETURN data. A block the server has not read is a hole, never a zero.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { download, toCsv } from '../lib/export.js';
import { AGE_BANDS, AGE_COLORS } from '../lib/coin-age.js';
import { typeColor, orderedTypes } from '../lib/script-types.js';
import { chartPanel, mountChart } from './chart-panel.js';
import { DEFAULT_BLOCKS } from './network-blocks.js';

/** As on the recent blocks above, so that the plots line up. */
const PAD_L = 52;
const COMPACT = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 });

/** The second half of the recent blocks: the window chosen above holds for it too. */
export const coins = () => html`<h2 class="group">Coins and scripts</h2>
  <p class="src" id="np-cap" role="status">&nbsp;</p>
  <div class="cols">
    ${chartPanel({ id: 'np-types', title: 'Outputs by script type', unit: '% of outputs', cls: 'c6', how: 'method-composition', extra: html`<div class="band-legend" id="np-types-key"></div>` })}
    ${chartPanel({ id: 'np-ages', title: 'Value spent by coin age', cls: 'c6', how: 'method-age-bands', extra: html`<div class="band-legend" id="np-ages-key"></div>` })}
    ${chartPanel({ id: 'np-cdd', title: 'Coin days destroyed', unit: 'coin days', cls: 'c6', how: 'method-coin-days' })}
    ${chartPanel({ id: 'np-opr', title: 'OP_RETURN data', unit: 'bytes', cls: 'c6', how: 'method-composition' })}
  </div>`;

const keyItem = (color, label) => html`<span><i style="background:var(${color})"></i>${label}</span>`;

/** Blocks behind one point: 1 for a day of blocks, 7 for a week, 28 for four weeks. */
const POINTS = 144;
export const bucketSize = (blocks) => Math.max(1, Math.round(blocks / POINTS));

/** A series' columns as one point per `size` blocks from `from` to `to`: the mean per block over
 *  those of them that were read, NaN where none was. */
export function bucketed(d, from, to, size) {
  const at = new Map(d.height.map((h, i) => [h, i]));
  const spans = Array.from({ length: Math.ceil((to - from + 1) / size) }, (_, k) => {
    const lo = from + k * size;
    const hi = Math.min(to, lo + size - 1);
    const read = Array.from({ length: hi - lo + 1 }, (_h, j) => at.get(lo + j)).filter((i) => i !== undefined);
    return { lo, hi, read };
  });
  const mean = (column) => spans.map(({ read }) => (read.length ? read.reduce((sum, i) => sum + column[i], 0) / read.length : NaN));
  return { spans, mean };
}

/** Per height, each type's share of the block's outputs in percent. */
function typeShares(d, types) {
  const total = d.height.map((_, i) => d.outputs_count.reduce((sum, column) => sum + column[i], 0));
  return types.map((type) => {
    const column = d.outputs_count[d.script_types.indexOf(type)];
    return d.height.map((_, i) => (total[i] ? (column[i] / total[i]) * 100 : 0));
  });
}

const FILES = { 'np-types': 'outputs-by-script-type', 'np-ages': 'value-by-coin-age', 'np-cdd': 'coin-days-destroyed', 'np-opr': 'op-return-bytes' };
const CSV_NAMES = {
  'np-ages': AGE_BANDS.map((a) => `value_sats_${a.replaceAll(' ', '_')}`),
  'np-cdd': ['coin_days_destroyed'],
  'np-opr': ['op_return_bytes'],
};

/** The points as drawn: a mean per block over each span, spans without a read block left out. */
function exportCsv(s, id) {
  if (!s.shown) return;
  const { spans, columns } = s.shown;
  const rows = spans.map((span, k) => [span.lo, span.hi, span.read.length, ...columns[id].map((c) => c[k])]).filter((r) => r[2]);
  const names = id === 'np-types' ? s.shown.types.map((t) => `outputs_share_pct_${t}`) : CSV_NAMES[id];
  download(`${FILES[id]}.csv`, toCsv(['height_from', 'height_to', 'blocks_read', ...names], rows), 'text/csv');
}

const stack = (labels, colors) => labels.map((label, i) => ({ label, color: colors[i], kind: 'stack' }));

function createCharts(s) {
  const common = { x: 'number', xName: 'height', sync: 'profile', xFmt: (v) => f.int(Math.round(v)), minPadL: PAD_L, holes: 'not read yet' };
  const make = (id, options) => mountChart(s.root, id, FILES[id], { ...common, ...options }, { csv: () => exportCsv(s, id) });
  return {
    // Which types there are is in the answer: paintCharts() sets the layers.
    'np-types': make('np-types', { y: { zero: true, fmt: (v) => `${Math.round(v)} %` }, series: [] }),
    'np-ages': make('np-ages', { y: { zero: true, fmt: (v) => (v ? f.shortAmount(v) : '0') }, series: stack(AGE_BANDS, AGE_COLORS) }),
    'np-cdd': make('np-cdd', { y: { zero: true, fmt: (v) => COMPACT.format(v) }, series: [{ label: 'coin days', kind: 'area', color: '--accent' }] }),
    'np-opr': make('np-opr', { y: { zero: true, fmt: (v) => COMPACT.format(v) }, series: [{ label: 'bytes', kind: 'area', color: '--s2' }] }),
  };
}

function paintCharts(s, d, from, to) {
  const size = bucketSize(to - from + 1);
  const { spans, mean } = bucketed(d, from, to, size);
  const types = orderedTypes(d.script_types);
  s.charts['np-types'].chart.setSeries(stack(types, types.map(typeColor)));
  const columns = {
    'np-types': typeShares(d, types).map(mean),
    'np-ages': d.age_value.map(mean),
    'np-cdd': [mean(d.coin_days_destroyed)],
    'np-opr': [mean(d.op_return_bytes)],
  };
  s.shown = { spans, columns, types };
  const xs = spans.map((span) => span.lo);
  for (const [id, { chart }] of Object.entries(s.charts)) {
    chart.setMaxGap(size);
    chart.setData(xs, columns[id]);
    chart.setRange(from, to);
  }
}

function paintNotes(s, d) {
  s.root.querySelector('#np-types-key').innerHTML = html`${orderedTypes(d.script_types).map((t) => keyItem(typeColor(t), t))}`.s;
  s.root.querySelector('#np-ages-key').innerHTML = html`${AGE_BANDS.map((a, i) => keyItem(AGE_COLORS[i], a))}`.s;
  s.charts['np-types'].note('Share of the outputs of each block, by number.');
  s.charts['np-ages'].note('Value of the coins each block spent, by how long they had rested.');
  s.charts['np-cdd'].note('BTC spent × days since the block that created it.');
  s.charts['np-opr'].note('Script bytes of all OP_RETURN outputs of each block.');
}

function paint(s, d, from, to) {
  const asked = to - from + 1;
  const read = d.height.length;
  const partial = read < asked ? ` ${f.int(read)} of ${f.int(asked)} blocks read so far.` : '';
  const size = bucketSize(asked);
  const spanned = size > 1 ? ` One point is the mean per block over ${f.int(size)} blocks.` : ' One point per block.';
  s.cap.textContent = `Blocks ${f.int(from)}–${f.int(to)}.${spanned}${partial}`;
  paintCharts(s, d, from, to);
  paintNotes(s, d);
}

async function load(s, force = false) {
  const blocks = s.blocks;
  const from = Math.max(0, s.tip - blocks + 1), to = s.tip;
  try {
    const d = await api.get(`/api/blocks/profile?from=${from}&to=${to}`, { signal: s.signal, force });
    if (blocks === s.blocks && !s.signal.aborted) paint(s, d, from, to);
  } catch (e) {
    if (e.name === 'AbortError') return;
    s.cap.textContent = e.status === 404 ? 'This Abyss server does not serve block profiles.' : `Block profiles unavailable: ${e.message}`;
  }
}

/** Wires the section; returns { show(blocks), update(tip), destroy() }. */
export function mountCoins(root, tip, signal) {
  const s = { root, signal, tip, blocks: DEFAULT_BLOCKS, shown: null, cap: root.querySelector('#np-cap') };
  s.charts = createCharts(s);
  load(s);
  return {
    show: (blocks) => { s.blocks = blocks; load(s); },
    update: (next) => { s.tip = next; load(s, true); },
    destroy: () => Object.values(s.charts).forEach((c) => c.destroy()),
  };
}
