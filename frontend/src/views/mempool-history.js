// Mempool Overview: recorded size by fee band, fee estimates over the same range, depth curve.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { tick } from '../lib/chart-scale.js';
import * as api from '../lib/api.js';
import { panel } from '../lib/ui.js';
import { seg, mountSeg } from '../lib/frame.js';
import { chartPanel, mountChart } from './chart-panel.js';
import { bandSeries, usedBands, visibleRange, sinceText, SPANS } from './home-history.js';

const MB = 1e6;
const BLOCK_VSIZE = 1e6;
const GAP_STEPS = 3; // the contract: clients must not join lines across longer gaps
const MIN_REFRESH_S = 10;
const NOT_FOUND = 404;
/** Positions in a history point. */
const AT = { time: 0, fastest: 5, halfHour: 6, hour: 7, bands: 8 };
const PAD_L = 52;
export const FEES = [['Fastest', 'fastest'], ['30 min', 'half_hour'], ['1 hour', 'hour'], ['Economy', 'economy'], ['Minimum', 'minimum']];

/** The estimates that are lines of the chart above the tiles, with their colours. */
const LINES = { fastest: '--accent', half_hour: '--s2', hour: '--s3' };
const swatch = (key) => (LINES[key] ? html`<i style="background:var(${LINES[key]})"></i>` : '');
const CADENCE = { 10: 'every 10 seconds', 60: 'per minute', 600: 'every 10 minutes', 3600: 'per hour' };
const cadence = (step) => CADENCE[step] || `every ${f.duration(step)}`;

const floored = (fees, mp) => mp?.min_fee_rate > 0 && fees.minimum > mp.min_fee_rate && FEES.every(([, k]) => fees[k] === fees.minimum);
const feeRow = (fees, mp) => html`<div id="m-fee-now"><div class="fee-row">${FEES.map(([label, key]) => html`<div><div class="k">${swatch(key)}${label}</div><div class="v">${f.rate(fees[key])}</div></div>`)}</div>${floored(fees, mp) ? html`<p class="src" id="m-fee-floor">Floored at the node's current entry floor (${f.rate(fees.minimum)} sat/vB).</p>` : ''}</div>`;

export const overview = (fees) => html`<div class="cols">
  ${chartPanel({ id: 'm-hist', title: 'Mempool size', how: 'method-mempool-history', unit: 'MvB by fee rate, sat/vB', cls: 'c12',
    controls: seg({ id: 'm-range', label: 'Range', options: Object.keys(SPANS).map((r) => [r, r]), value: '24h' }),
    extra: html`<div class="band-legend" id="m-hist-leg"></div>` })}
  ${chartPanel({ id: 'm-est', title: 'Fee estimates', unit: 'sat/vB', cls: 'c6', extra: feeRow(fees) })}
  ${chartPanel({ id: 'm-depth', title: 'Fee needed by waiting time', unit: 'sat/vB', cls: 'c6' })}
</div>`;

/** Depth curve: x = blocks of 1 MvB ahead in the queue, y = the fee rate found there.
 *  `free` is the size that pays nothing: a log axis has no place for it, so it is told instead. */
export function depthPoints(histogram, lowest) {
  const xs = [];
  const ys = [];
  let ahead = 0;
  let free = 0;
  for (const [rate, vsize] of histogram) {
    const paid = rate || lowest;
    if (!(paid > 0)) { free += vsize; continue; }
    xs.push(ahead / BLOCK_VSIZE);
    ys.push(paid);
    ahead += vsize;
  }
  if (xs.length) { xs.push(ahead / BLOCK_VSIZE); ys.push(ys[ys.length - 1]); }
  return { xs, ys, free };
}

const DEPTH_NOTE = 'Current mempool: blocks of 1 MvB ahead of a transaction paying this rate.';
const depthNote = (free) => (free ? `${DEPTH_NOTE} Another ${f.vb(free)} pay 0 sat/vB and are not on the log axis.` : DEPTH_NOTE);

/** What the panel says about the recording: its source, and since when if it is shorter than asked. */
export function recordingNote(data) {
  if (!data.points.length) {
    return 'Nothing recorded yet. The 2h series starts empty after a server restart.';
  }
  const text = sinceText(data);
  const since = text ? ` ${text[0].toUpperCase()}${text.slice(1)}.` : '';
  return `Recorded by this server, one point ${cadence(data.step)}; gaps were not recorded.${since}`;
}

const legend = (series, used) => html`<b>sat/vB</b>${series.filter((_, i) => used.has(i)).map((s) => html`<span><i style="background:var(${s.color})"></i>${s.label}</span>`)}`;

function paintCharts(s) {
  const { points, step, bands } = s.data;
  const xs = points.map((p) => p[AT.time]);
  const series = bandSeries(bands);
  s.root.querySelector('#m-hist-leg').innerHTML = legend(series, usedBands(points)).s;
  s.hist.chart.setData(xs, series.map((_, i) => points.map((p) => p[AT.bands][i] / MB)));
  s.est.chart.setData(xs, [AT.fastest, AT.halfHour, AT.hour].map((at) => points.map((p) => p[at])));
  const shown = visibleRange(s.data);
  for (const c of [s.hist, s.est]) {
    if (shown) c.chart.setRange(...shown);
  }
  s.hist.note(recordingNote(s.data));
  s.est.note(`Estimates of this server, one value ${cadence(step)}.`);
}

function buildCharts(s, bands) {
  s.hist?.destroy();
  s.est?.destroy();
  const common = { maxGap: s.data.step * GAP_STEPS, emptyText: 'Nothing recorded yet', minPadL: PAD_L, xPad: 0 };
  s.hist = mountChart(s.root, 'm-hist', `mempool-size-${s.range}`, { ...common, series: bandSeries(bands), y: { fmt: f.dec2 } });
  s.est = mountChart(s.root, 'm-est', `fee-estimates-${s.range}`, {
    ...common,
    y: { fmt: f.rate },
    series: [['fastest', 'fastest'], ['30 min', 'half_hour'], ['1 hour', 'hour']].map(([label, key]) => ({ label, color: LINES[key], csv: `${key}_sat_vb` })),
  });
}

function fail(s, error) {
  const text = error.status === NOT_FOUND ? 'This server does not record mempool history.' : `History unavailable: ${error.message}`;
  for (const id of ['m-hist', 'm-est']) s.root.querySelector(`#${id}-src`).textContent = text;
}

async function load(s) {
  s.loadedAt = Date.now() / 1000;
  const range = s.range;
  try {
    const data = await api.get(`/api/mempool/history?range=${range}`, { signal: s.signal, force: true });
    if (s.signal.aborted || range !== s.range) return;
    const rebuild = !s.data || s.data.step !== data.step;
    s.data = data;
    if (rebuild) buildCharts(s, data.bands);
    paintCharts(s);
  } catch (e) {
    if (e.name !== 'AbortError') fail(s, e);
  }
}

function mountDepth(s) {
  s.depth = mountChart(s.root, 'm-depth', 'mempool-depth', {
    x: 'number', sync: null, xName: 'blocks_ahead', y: { log: true, fmt: tick },
    series: [{ label: 'sat/vB', kind: 'step', csv: 'fee_rate_sat_vb' }],
    xFmt: (v) => `${Math.round(v * 10) / 10} blk`,
  });
}

function update(s, mempool, fees) {
  const { xs, ys, free } = depthPoints(mempool.fee_histogram, mempool.min_fee_rate);
  s.depth.note(depthNote(free));
  s.depth.chart.setData(xs, [ys]);
  s.root.querySelector('#m-fee-now').outerHTML = feeRow(fees, mempool).s;
  if (s.data && Date.now() / 1000 - s.loadedAt >= Math.max(s.data.step, MIN_REFRESH_S)) load(s);
}

/** Wires the Overview tab; returns { update(mempool, fees), destroy() }. */
export function mountOverview(root, { mempool, fees }, signal) {
  const s = { root, signal, range: '24h', data: null, loadedAt: 0, hist: null, est: null, depth: null };
  mountDepth(s);
  update(s, mempool, fees);
  load(s);
  const off = mountSeg(root.querySelector('#m-range'), (range) => { s.range = range; s.data = null; load(s); });
  return {
    update: (m, fe) => update(s, m, fe),
    destroy: () => { off(); [s.hist, s.est, s.depth].forEach((c) => c?.destroy()); },
  };
}
