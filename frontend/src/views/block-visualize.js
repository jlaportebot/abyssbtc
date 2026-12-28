// Visualize tab of the block page: transaction treemap and fee curve.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, howLink } from '../lib/ui.js';
import { exportMenu, mountExport } from '../lib/frame.js';
import { decodeAbtx } from '../lib/abtx.js';
import { createGridPanel, legendHtml } from '../lib/gridpanel.js';
import { createChart } from '../lib/chart.js';
import { navigate } from '../lib/router.js';
import { mountBubbles } from './block-bubbles.js';
import { drawMap, mountThumbHover } from '../lib/gridthumb.js';
import { watchTheme } from '../graph/theme.js';

const BACKOFF_S = [1, 2, 4, 8, 8, 8, 8];
const MVB = 1e6;
const WEIGHT_PER_VB = 4;
const PENDING = 202;

export const gridCaption = (b) => (!b.tx_count ? 'Transactions not loaded yet' : `${f.int(b.tx_count)} txs · ${(b.weight / WEIGHT_PER_VB / MVB).toFixed(2)} MvB${b.stats ? ` · median ${f.rate(b.stats.fee_rate_percentiles[2])} sat/vB` : ''}`);

const gridBody = (b) => html`<div class="grid-bar"><div class="seg" id="b-grid-order" role="group" aria-label="Order">
    <button type="button" data-order="rate" aria-pressed="true">Fee rate</button>
    <button type="button" data-order="block" aria-pressed="false">Block order</button>
  </div></div>
  <div id="b-grid-box"><canvas id="b-grid-canvas" role="img" aria-label="Transactions of this block, sized by virtual size, coloured by fee rate"></canvas></div>
  <div id="b-grid-tip" hidden></div>
  <div id="b-grid-legend">${legendHtml()}</div>
  <div id="b-grid-cap">${gridCaption(b)}</div>
  <div id="b-grid-status"></div>`;

export const visualize = (b) => html`<div class="cols viz">
    ${panel({ title: 'Transaction map', unit: 'area = vsize, colour = fee rate', cls: 'c7', id: 'b-grid', body: gridBody(b) })}
    ${panel({
    title: 'Fee curve', unit: 'sat/vB by cumulative MvB', cls: 'c5', id: 'b-curve',
    controls: exportMenu([{ kind: 'csv' }, { kind: 'png' }]),
    body: html`<div class="fill-box"><canvas id="b-fee" class="chart"></canvas></div><span class="readout" id="b-fee-ro"></span>`,
  })}
  </div>
  <div data-slot="bubbles" data-pool="${b.pool || ''}" hidden></div>
  <h2 id="b-audit-h" class="group" hidden>Audit <span class="dim" id="b-audit-sub"></span> ${howLink('method-block-audit')}${exportMenu([{ kind: 'csv' }, { kind: 'json' }])}</h2>
  <p class="caption" id="b-audit-note" role="status"></p>
  <section class="panel" id="b-audit" hidden></section>`;

function orderOf(abtx, name) {
  const order = Array.from({ length: abtx.n }, (_, i) => i);
  if (name === 'rate') order.sort((a, b) => abtx.rate[b] - abtx.rate[a] || abtx.vsize[b] - abtx.vsize[a]);
  return order;
}

/** Fee rate by cumulative vsize, highest first. */
export function drawCurve(chart, abtx) {
  const xs = [], ys = [];
  let total = 0;
  for (const i of orderOf(abtx, 'rate')) {
    if (!(abtx.rate[i] > 0)) continue;
    total += abtx.vsize[i] / MVB;
    xs.push(total);
    ys.push(abtx.rate[i]);
  }
  chart.setData(xs, [ys]);
}

export const curveChart = (root, canvas = '#b-fee', readout = '#b-fee-ro') => createChart(root.querySelector(canvas), {
  x: 'number',
  xName: 'cumulative_vsize_mvb',
  xFmt: (v) => `${v.toFixed(2)} MvB`,
  y: { log: true },
  series: [{ label: 'sat/vB', color: '--accent', kind: 'area', csv: 'fee_rate_sat_vb' }],
  readout: root.querySelector(readout),
  emptyText: 'Fee rates not resolved yet',
});

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function giveUp(status) {
  status.textContent = 'Fees not available yet';
  status.insertAdjacentHTML('beforeend', ' <button type="button" class="btn" data-retry>Retry</button>');
}

// Fetches the binary tx list, waiting while the server is still resolving it (202).
async function fetchPack(url, signal, status) {
  for (let attempt = 0; ; attempt++) {
    const r = await fetch(url, { signal });
    if (r.status === PENDING && attempt < BACKOFF_S.length) {
      status.textContent = 'Resolving fees… retrying';
      await sleep(BACKOFF_S[attempt] * 1000);
      continue;
    }
    if (r.status === PENDING) { giveUp(status); return null; }
    if (!r.ok) { status.textContent = `Fees unavailable (HTTP ${r.status})`; return null; }
    return decodeAbtx(await r.arrayBuffer());
  }
}

async function loadGrid(s) {
  s.status.hidden = false;
  try {
    s.abtx = await fetchPack(s.url, s.signal, s.status);
  } catch (e) {
    if (e.name !== 'AbortError') s.status.textContent = e.message || String(e);
    return;
  }
  if (!s.abtx || s.signal.aborted) return;
  s.status.textContent = '';
  draw(s);
  s.mini();
  drawCurve(s.chart, s.abtx);
}

const draw = (s) => { if (s.abtx) s.panel.draw(s.abtx, orderOf(s.abtx, s.order)); };

function onClick(s, ev) {
  const b = ev.target.closest('button');
  if (!b) return;
  if (b.dataset.retry != null) { s.status.textContent = ''; loadGrid(s); }
  if (!b.dataset.order || b.dataset.order === s.order) return;
  s.order = b.dataset.order;
  for (const x of s.root.querySelectorAll('button[data-order]')) x.setAttribute('aria-pressed', x === b);
  draw(s);
}

/** The Overview's small map, from the same download as the full one. */
function miniMap(root, s) {
  const canvas = () => root.querySelector('#b-thumb');
  const hover = mountThumbHover(canvas());
  const draw_ = () => {
    if (!s.abtx || !canvas().clientWidth) return;
    hover.update(s.abtx, drawMap(canvas(), s.abtx));
  };
  const resize = new ResizeObserver(draw_);
  resize.observe(canvas().parentElement);
  const offTheme = watchTheme(draw_);
  const goto = (ev) => { if (ev.target.closest('[data-goto]')) root.querySelector('#tab-visualize').click(); };
  root.addEventListener('click', goto);
  return { draw: draw_, destroy: () => { hover.destroy(); resize.disconnect(); offTheme(); root.removeEventListener('click', goto); } };
}

/** Wires the grid and the fee curve; returns { panel, canvas, destroy }. */
export function mountVisualize(root, id, ctx) {
  const gRoot = root.querySelector('#b-grid');
  const canvas = gRoot.querySelector('#b-grid-canvas');
  const panelApi = createGridPanel({
    canvas,
    tip: gRoot.querySelector('#b-grid-tip'),
    container: gRoot.querySelector('#b-grid-box'),
    onOpen: (txid) => navigate(`/tx/${txid}`),
    fill: true,
    mined: true,
    legend: gRoot.querySelector('#b-grid-legend'),
  });
  const s = {
    root: gRoot, panel: panelApi, chart: curveChart(root), status: gRoot.querySelector('#b-grid-status'),
    url: `/api/block/${encodeURIComponent(id)}/txs.bin`, signal: ctx.signal, abtx: null, order: 'rate',
  };
  const mini = miniMap(root, s);
  s.mini = mini.draw;
  gRoot.addEventListener('click', (ev) => onClick(s, ev));
  const resize = new ResizeObserver(() => draw(s));
  resize.observe(gRoot.querySelector('#b-grid-box'));
  loadGrid(s);
  const bubbles = mountBubbles(root.querySelector('[data-slot="bubbles"]'), id, ctx);
  const offExport = mountExport(root.querySelector('#b-curve'), {
    csv: () => s.chart.exportCsv('fee-curve.csv'),
    png: () => s.chart.exportPng('fee-curve.png'),
  });
  return { panel: panelApi, canvas, pack: () => s.abtx, destroy: () => { mini.destroy(); bubbles.destroy(); offExport(); resize.disconnect(); panelApi.destroy(); s.chart.destroy(); } };
}
