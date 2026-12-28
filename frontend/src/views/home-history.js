// Recorded mempool history on the home page (GET /api/mempool/history). Where the
// route does not exist, it plots the samples seen since the page opened.
import * as f from '../lib/fmt.js';
import { chartAmount } from '../lib/chart-scale.js';
import * as api from '../lib/api.js';
import { createChart } from '../lib/chart.js';
import { html } from '../lib/html.js';
import { rateBucket } from '../lib/txgrid.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';

const MB = 1e6;
const NOT_FOUND = 404;
const GAP_STEPS = 3; // the contract: clients must not join lines across longer gaps
const MIN_REFRESH_S = 10;
const SESSION_MAX = 720;
export const SPANS = { '2h': 7200, '24h': 86400, '7d': 604800, '30d': 2592000 };
const RANGES = Object.keys(SPANS);
/** While less than this share of the range is recorded, the chart shows the recorded part only. */
const ZOOM_SHARE = 0.25;
const DAY_S = 86400;
// Positions in a history point: [time, count, vsize, total_fee, min_fee_rate, fastest, half_hour, hour, bands]
const METRICS = {
  size: { label: 'Size', unit: 'MvB', banded: true, series: [{ label: 'MvB', at: 2, scale: 1 / MB, csv: 'vsize_mvb' }] },
  // `money`: the values are satoshis, and the axis and unit follow the reader's choice.
  fees: { label: 'Fees', money: true, series: [{ label: 'fees', at: 3, scale: 1, csv: 'total_fee_sats' }] },
  txs: { label: 'Txs', unit: 'transactions', series: [{ label: 'txs', at: 1, scale: 1, csv: 'tx_count' }] },
  rate: {
    label: 'Fee rate', unit: 'sat/vB',
    series: [{ label: 'fastest', at: 5, scale: 1, csv: 'fastest_sat_vb' }, { label: '30 min', at: 6, scale: 1, csv: 'half_hour_sat_vb' },
      { label: '1 hour', at: 7, scale: 1, csv: 'hour_sat_vb' }],
  },
};
const COLORS = ['--accent', '--s2', '--s3'];
const BANDS_AT = 8;
/** Session samples in the same layout; kept across visits so the fallback survives navigation. */
const samples = [];

function addSample(m) {
  const t = Math.floor(Date.now() / 1000);
  if (samples.length && samples[samples.length - 1][0] >= t) return;
  samples.push([t, m.count, m.vsize, m.total_fee, m.min_fee_rate]);
  if (samples.length > SESSION_MAX) samples.shift();
}

const points = (s) => (s.recorded ? s.data.points : samples);

const isBanded = (s) => s.recorded && !!METRICS[s.metric].banded;
const column = (list, pick, scale) => list.map((p) => (pick(p) == null ? NaN : pick(p) * scale));

/** The x range of a history answer, the same wherever it is drawn; null shows the data's extent. */
export function visibleRange({ points, from, to, range }) {
  const span = SPANS[range];
  return points.length && to - from >= span * ZOOM_SHARE ? [to - span, to] : null;
}

/** `recording since 23:33 UTC` when the recording is shorter than the range, else ''. */
export function sinceText({ points, from, to, range, step }) {
  if (!points.length || from - (to - SPANS[range]) <= GAP_STEPS * step) return '';
  const at = f.absTime(from);
  return `recording since ${to - from < DAY_S ? at.slice(11, 16) : at.slice(0, 16)} UTC`;
}

/** The indexes of the bands with anything in them: what a legend lists. */
export const usedBands = (points) => new Set(points.flatMap((p) => (p[BANDS_AT] || []).flatMap((size, i) => (size > 0 ? [i] : []))));

/** One stacked layer per fee-rate band, lowest rate at the bottom, coloured like the block grid. */
export function bandSeries(bounds) {
  return [0, ...bounds].map((low, i) => ({
    label: i === 0 ? `<${bounds[0]}` : i === bounds.length ? `${low}+` : `${low}–${bounds[i]}`,
    color: `--fee-${rateBucket(i === 0 ? low + bounds[0] / 2 : low)}`,
    kind: 'stack',
    csv: bandColumn(bounds, i),
  }));
}

/** The CSV column of band `i`: its virtual size in MvB, named by its fee rates in sat/vB. */
function bandColumn(bounds, i) {
  if (i === 0) return `vsize_mvb_below_${bounds[0]}_sat_vb`;
  const from = bounds[i - 1];
  return i === bounds.length ? `vsize_mvb_${from}_sat_vb_up` : `vsize_mvb_${from}_to_${bounds[i]}_sat_vb`;
}

function lineSeries(metric) {
  const kind = metric.series.length > 1 ? 'line' : 'area';
  return metric.series.map((m, i) => ({ label: m.label, color: COLORS[i], kind, csv: m.csv }));
}

function paint(s) {
  if (!s.chart) return;
  const list = points(s);
  const ys = isBanded(s)
    ? [0, ...s.data.bands].map((_, i) => column(list, (p) => p[BANDS_AT]?.[i], 1 / MB))
    : METRICS[s.metric].series.map((m) => column(list, (p) => p[m.at], m.scale));
  s.chart.setData(list.map((p) => p[0]), ys);
  const shown = s.recorded && visibleRange(s.data);
  if (shown) s.chart.setRange(...shown);
}

function paintLegend(s, series) {
  const used = isBanded(s) && usedBands(s.data.points);
  const keys = used ? series.filter((_, i) => used.has(i)) : [];
  s.box.querySelector('#h-trend-leg').innerHTML = html`${keys.length ? html`<b>sat/vB</b>` : ''}${keys.map((k) => html`<span><i style="background:var(${k.color})"></i>${k.label}</span>`)}`.s;
}

/** Everything a chart is built from: while it stays the same, new data goes into the chart. */
const shape = (s) => JSON.stringify([s.metric, s.range, s.recorded, s.data?.step, s.data?.bands, f.unitLabel()]);

function captionChart(s, series) {
  const metric = METRICS[s.metric];
  const named = metric.money ? f.unitLabel() : metric.unit;
  const unit = isBanded(s) ? `${named} by fee rate` : named;
  const since = s.recorded ? sinceText(s.data) : 'since this page opened';
  s.box.querySelector('#h-trend-unit').textContent = since ? `${unit}, ${since}` : unit;
  paintLegend(s, series);
}

const seriesOf = (s) => (isBanded(s) ? bandSeries(s.data.bands) : lineSeries(METRICS[s.metric]));

function refreshChart(s) {
  if (shape(s) !== s.shape) { buildChart(s); return; }
  captionChart(s, seriesOf(s));
  paint(s);
}

function buildChart(s) {
  if (s.chart) s.chart.destroy();
  s.shape = shape(s);
  const metric = METRICS[s.metric];
  const series = seriesOf(s);
  s.chart = createChart(s.box.querySelector('#h-trend'), {
    y: { fmt: metric.money ? chartAmount : (v) => (v == null ? '–' : f.dec2(v)) },
    series,
    readout: s.box.querySelector('#h-trend-ro'),
    maxGap: s.recorded ? s.data.step * GAP_STEPS : 0,
    emptyText: s.recorded ? 'No history recorded yet' : 'Collecting samples…',
  });
  captionChart(s, series);
  paint(s);
}

// The fallback has only what /api/mempool reports, so there is no fee-rate metric or range.
function controls(s) {
  const options = Object.entries(METRICS).filter(([key]) => s.recorded || key !== 'rate').map(([key, m]) => [key, m.label]);
  return `<div class="ph-ctl">${seg({ id: 'h-metric', label: 'Metric', options, value: s.metric }).s}
    ${s.recorded ? seg({ id: 'h-range', label: 'Range', options: RANGES.map((r) => [r, r]), value: s.range }).s : ''}
    ${exportMenu([{ kind: 'csv' }, { kind: 'png' }]).s}</div>`;
}

function wire(s) {
  s.box.querySelector('.ph').insertAdjacentHTML('beforeend', controls(s));
  s.offs.push(mountSeg(s.box.querySelector('#h-metric'), (metric) => { s.metric = metric; buildChart(s); }));
  if (s.recorded) s.offs.push(mountSeg(s.box.querySelector('#h-range'), (range) => { s.range = range; load(s); }));
  s.offs.push(mountExport(s.box, {
    csv: () => s.chart.exportCsv(`mempool-${s.metric}.csv`),
    png: () => s.chart.exportPng(`mempool-${s.metric}.png`),
  }));
}

async function fetchHistory(s) {
  try {
    return await api.get(`/api/mempool/history?range=${s.range}`, { signal: s.signal, force: true });
  } catch (e) {
    if (e.status !== NOT_FOUND) console.warn('mempool history', e.message);
    return null;
  }
}

async function load(s) {
  s.loadedAt = Date.now() / 1000;
  const range = s.range;
  const data = await fetchHistory(s);
  if (s.signal.aborted || range !== s.range) return;
  const first = !s.chart;
  // A failed refresh keeps the recorded series that is already shown.
  if (!data && s.recorded) return;
  s.data = data;
  s.recorded = !!data;
  if (first) wire(s);
  refreshChart(s);
  s.onPoints(points(s));
}

function update(s, m) {
  addSample(m);
  if (!s.recorded) { paint(s); return; }
  if (Date.now() / 1000 - s.loadedAt >= Math.max(s.data.step, MIN_REFRESH_S)) load(s);
}

/** Fills the history panel; returns { update(mempool), destroy }. */
export function mountHistory(box, { signal, mempool, onPoints }) {
  const s = { box, signal, onPoints, metric: 'size', range: '24h', recorded: false, data: null, chart: null, loadedAt: 0, offs: [] };
  if (mempool) addSample(mempool);
  load(s);
  return {
    update: (m) => update(s, m),
    destroy: () => { s.offs.forEach((off) => off()); if (s.chart) s.chart.destroy(); },
  };
}
