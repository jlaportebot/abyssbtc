// /network, chain history: hashrate, difficulty with its adjustments, block interval and the
// epoch table. One range control and one crosshair for all of them.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, mountTable } from '../lib/ui.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv } from '../lib/export.js';
import { chartPanel, mountChart } from './chart-panel.js';

const DAY_S = 86400;
const YEAR_S = 365 * DAY_S;
const RANGES = { '1y': YEAR_S, '4y': 4 * YEAR_S, all: Infinity };
const EPOCH_ROWS = 12;
const EPOCH_HALF_S = 7 * DAY_S;
// Daily points a day apart; more is a missing day.
const DAY_GAP_S = 1.5 * DAY_S;
const MEAN_DAYS = 7;
const TARGET_S = 600;
const EPOCH_BLOCKS = 2016;
const PAD_L = 76;

const trim = (n) => f.dec2(n).replace(/(\.\d*?)0+$/, '$1').replace(/\.$/, '');
const hashFmt = (v) => (v == null ? '–' : f.hashrate(v));
const diffFmt = (v) => {
  const unit = [[1e18, 'E'], [1e15, 'P'], [1e12, 'T'], [1e9, 'G'], [1e6, 'M']].find(([d]) => v >= d);
  return unit ? `${trim(v / unit[0])} ${unit[1]}` : f.int(v);
};

export const chain = () => html`<h2 class="group">Chain history ${seg({ id: 'n-range', label: 'Range', options: [['1y', '1Y'], ['4y', '4Y'], ['all', 'All']], value: '1y' })}</h2>
  <div class="cols">
    ${chartPanel({ id: 'n-c-hash', title: 'Hashrate', how: 'method-hashrate', cls: 'c6' })}
    ${chartPanel({ id: 'n-c-diff', title: 'Difficulty', cls: 'c6', extra: html`<canvas id="n-c-adj" class="chart adj" aria-label="Difficulty adjustment per epoch"></canvas><span class="readout"></span>` })}
    ${chartPanel({ id: 'n-c-btime', title: 'Block interval', unit: 'average per epoch', cls: 'c12' })}
    ${panel({ title: 'Epochs', unit: `newest ${EPOCH_ROWS}`, cls: 'c12', id: 'n-epochs-box', controls: exportMenu([{ kind: 'csv' }]), body: html`<div id="n-epochs"></div>` })}
  </div>`;

/** Trailing mean over `n` values; gaps are left out of the mean. */
export function movingMean(values, n = MEAN_DAYS) {
  return values.map((_, i) => {
    const seen = values.slice(Math.max(0, i - n + 1), i + 1).filter((v) => v != null && v === v);
    return seen.length ? seen.reduce((a, b) => a + b, 0) / seen.length : NaN;
  });
}

/** The epoch that holds the tip: its end, block time and hashrate are only the figures so far. */
const inProgress = (e) => e.end_height - e.start_height + 1 < EPOCH_BLOCKS;
const epochCell = (e) => (inProgress(e) ? html`${e.epoch} <span class="tag">in progress</span>` : e.epoch);

const signedCell = (change) => (change == null ? '–' : html`<span class="${change >= 0 ? 'pos' : 'neg'}">${f.pctSigned(change)}</span>`);

const EPOCH_COLUMNS = [
  { key: 'epoch', label: 'Epoch', cell: epochCell, value: (e) => e.epoch },
  { key: 'heights', label: 'Heights', num: true, sm: true, value: (e) => e.start_height, cell: (e) => `${f.int(e.start_height)}–${f.int(e.end_height)}` },
  { key: 'start', label: 'Start', num: true, value: (e) => e.start_time, cell: (e) => f.absTime(e.start_time).slice(0, 10) },
  { key: 'difficulty', label: 'Difficulty', num: true, value: (e) => e.difficulty, cell: (e) => f.difficulty(e.difficulty) },
  { key: 'change', label: 'Change', num: true, value: (e) => e.change, cell: (e) => signedCell(e.change) },
  { key: 'time', label: 'Block time', num: true, value: (e) => e.avg_block_time, cell: (e) => f.duration(e.avg_block_time) },
  { key: 'hashrate', label: 'Hashrate', num: true, value: (e) => e.hashrate, cell: (e) => f.hashrate(e.hashrate) },
];

/** The epochs CSV: each column's name, with its unit, and its value. */
const EPOCH_CSV = [
  ['epoch', (e) => e.epoch], ['start_height', (e) => e.start_height], ['end_height', (e) => e.end_height],
  ['start_time_unix', (e) => e.start_time], ['start_time_utc', (e) => new Date(e.start_time * 1000).toISOString()],
  ['difficulty', (e) => e.difficulty], ['change_fraction', (e) => e.change],
  ['avg_block_time_s', (e) => e.avg_block_time], ['hashrate_hs', (e) => e.hashrate], ['in_progress', inProgress],
];

function exportDifficulty(s) {
  const rows = s.all.map((e) => [e.epoch, new Date(e.start_time * 1000).toISOString(), e.difficulty, e.change]);
  download('difficulty.csv', toCsv(['epoch', 'start_time_utc', 'difficulty', 'change_fraction'], rows), 'text/csv');
}

function createCharts(root, csv) {
  const time = { minPadL: PAD_L, xPad: EPOCH_HALF_S };
  const hash = mountChart(root, 'n-c-hash', 'hashrate', { ...time, maxGap: DAY_GAP_S, holes: 'not read yet', y: { log: true, fmt: hashFmt },
    series: [{ label: 'daily', kind: 'area', csv: 'hashrate_daily_hs' }, { label: '7-day mean', color: '--s2', csv: 'hashrate_7d_mean_hs' }] }, { key: true });
  const diff = mountChart(root, 'n-c-diff', 'difficulty', { ...time, y: { log: true, fmt: diffFmt },
    series: [{ label: 'difficulty', kind: 'step' }] }, { csv });
  const adj = mountChart(root, 'n-c-adj', 'difficulty-adjustment', { ...time, y: { zero: true, fmt: (v) => f.pctSigned(v) },
    series: [{ label: 'adjustment', color: null, kind: 'bar' }] }, { inside: 'n-c-diff' });
  const interval = mountChart(root, 'n-c-btime', 'block-interval', { ...time, y: { fmt: (v) => f.duration(v) },
    series: [{ label: 'average block time', csv: 'avg_block_time_s' }], refs: [{ y: TARGET_S, label: '10 min target' }] });
  return { hash, diff, adj, interval };
}

function applyRange(s) {
  const span = RANGES[s.range];
  for (const c of Object.values(s.charts)) {
    c.chart.setRange(span === Infinity ? null : s.newest - span, span === Infinity ? null : s.newest);
  }
}

function paintCharts(s, epochs, days) {
  const { hash, diff, adj, interval } = s.charts;
  const daily = days.map((d) => d.hashrate);
  hash.chart.setData(days.map((d) => d.day * DAY_S), [daily, movingMean(daily)]);
  const starts = epochs.map((e) => e.start_time);
  diff.chart.setData(starts, [epochs.map((e) => e.difficulty)]);
  adj.chart.setData(starts, [epochs.map((e) => e.change ?? NaN)]);
  interval.chart.setData(starts, [epochs.map((e) => e.avg_block_time ?? NaN)]);
  s.newest = Math.max(starts[starts.length - 1] ?? 0, (days[days.length - 1]?.day ?? 0) * DAY_S);
  applyRange(s);
}

function exportEpochs(s) {
  const rows = s.rows.map((e) => EPOCH_CSV.map(([, value]) => value(e)));
  download('epochs.csv', toCsv(EPOCH_CSV.map(([name]) => name), rows), 'text/csv');
}

function update(s, epochs, days) {
  s.all = epochs;
  s.rows = epochs.slice(-EPOCH_ROWS).reverse();
  s.table.update(s.rows);
  paintCharts(s, epochs, days);
}

function notes(charts) {
  charts.hash.note('Estimated from block difficulty, per complete UTC day, with its 7-day mean.');
  charts.diff.note('Per retarget period (2,016 blocks); bars below: change against the period before.');
  charts.interval.note('From block header times; 10 minutes is the target. The newest period is still in progress.');
}

/** Wires the section; returns { update(epochs, days), destroy() }. */
export function mountChain(root, epochs, days) {
  const s = { range: '1y', newest: 0, all: [], rows: [], charts: null };
  s.charts = createCharts(root, () => exportDifficulty(s));
  s.table = mountTable(root.querySelector('#n-epochs'), { columns: EPOCH_COLUMNS, rows: [], sort: { key: 'epoch', dir: -1 } });
  notes(s.charts);
  update(s, epochs, days);
  const offs = [
    mountSeg(root.querySelector('#n-range'), (range) => { s.range = range; applyRange(s); }),
    mountExport(root.querySelector('#n-epochs-box'), { csv: () => exportEpochs(s) }),
  ];
  return {
    update: (e, d) => update(s, e, d),
    destroy: () => { offs.forEach((off) => off()); s.table.destroy(); Object.values(s.charts).forEach((c) => c.destroy()); },
  };
}
