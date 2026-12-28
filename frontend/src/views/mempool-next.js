// Mempool Visualize: the projected blocks and the transaction grid of the selected one.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel } from '../lib/ui.js';
import { exportMenu, mountExport } from '../lib/frame.js';
import { navigate } from '../lib/router.js';
import { decodeAbtx, exactRate } from '../lib/abtx.js';
import { createGridPanel, legendHtml } from '../lib/gridpanel.js';
import { download, toCsv, downloadCanvas } from '../lib/export.js';
import { projected } from './home.js';
import { curveChart, drawCurve } from './block-visualize.js';

const REFRESH_MIN_MS = 4000;
const RETRIES = 3;
const RETRY_MS = 150;

// Block facts for the side column of the currently selected projected block.
function factsHtml(b) {
  const [lo, hi] = b.fee_range;
  const rows = [
    ['Txs', f.int(b.n_tx)], ['Vsize', `${(b.vsize / 1e6).toFixed(2)} MvB`], ['Total fees', `${f.amount(b.total_fees)} ${f.unitLabel()}`],
    ['Median fee', `${f.rate(b.median_fee_rate)} sat/vB`], ['Fee range', `${f.rate(lo)} – ${f.rate(hi)} sat/vB`],
  ];
  return html`${rows.map(([k, v]) => html`<div class="kv"><dt>${k}</dt><dd>${v}</dd></div>`)}`;
}

export const nextBlock = (mempool) => html`
  ${panel({ title: 'Projected blocks', id: 'm-proj-box', how: 'method-projected-blocks', body: html`<div id="m-proj">${projected(mempool.projected_blocks)}</div>` })}
  <div class="cols viz">
    ${panel({ title: 'Transactions of the block', unit: 'area = vsize, colour = fee rate', id: 'm-next-box', cls: 'c7',
      controls: exportMenu([{ kind: 'csv' }, { kind: 'png' }]),
      body: html`<div id="m-grid-cap" class="cap"></div>
        <div id="m-grid-box"><canvas id="m-grid" role="img" aria-label="Transactions of the projected block, by size and fee rate"></canvas></div>
        <div id="m-grid-tip" class="tip" hidden></div><div id="m-grid-legend">${legendHtml()}</div>` })}
    ${panel({ title: 'This block', id: 'm-facts-box', cls: 'c5',
      body: html`<div id="m-grid-facts"></div><p class="src">Fee rate (sat/vB) by cumulative MvB, highest first.</p>
        <div class="fill-box"><canvas id="m-curve" class="chart"></canvas></div><span class="readout" id="m-curve-ro"></span>` })}
  </div>`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** The projected block's transactions, or null when unchanged or unavailable. */
async function fetchPack(s, index) {
  let lastError;
  // A briefly busy server or a block rollover must not leave the grid blank.
  for (let attempt = 0; attempt < RETRIES; attempt++) {
    const headers = s.etags[index] && s.drawn === index ? { 'If-None-Match': s.etags[index] } : {};
    try {
      const r = await fetch(`/api/mempool/blocks/${index}/txs.bin`, { signal: s.signal, headers });
      if (r.status === 304) return null;
      if (r.status === 200) {
        s.etags[index] = r.headers.get('etag');
        return decodeAbtx(await r.arrayBuffer());
      }
      lastError = new Error(`HTTP ${r.status}`);
    } catch (e) {
      if (e.name === 'AbortError') return null;
      lastError = e;
    }
    await sleep(RETRY_MS * (attempt + 1));
  }
  console.warn('mempool grid', lastError?.message);
  return null;
}

function caption(s) {
  const blocks = s.mempool.projected_blocks;
  const b = blocks[s.index];
  if (!b) return;
  s.root.querySelector('#m-grid-cap').textContent = `Projected block ${s.index + 1} of ${blocks.length} · ${f.int(b.n_tx)} txs · ${(b.vsize / 1e6).toFixed(2)} MvB`;
  s.root.querySelector('#m-grid-facts').innerHTML = factsHtml(b).s;
}

async function loadBlock(s) {
  s.fetchedAt = performance.now();
  const index = s.index;
  const abtx = await fetchPack(s, index);
  if (!abtx || index !== s.index) return;
  const order = Array.from({ length: abtx.n }, (_, i) => i);
  order.sort((a, b) => abtx.rate[b] - abtx.rate[a] || abtx.vsize[b] - abtx.vsize[a]);
  s.abtx = abtx;
  s.order = order;
  s.drawn = index;
  s.grid.draw(abtx, order);
  drawCurve(s.curve, abtx);
  caption(s);
}

/** Makes the projected tiles selectable by click and keyboard (home.js draws them). */
function markTiles(s) {
  s.root.querySelectorAll('#m-proj .pb').forEach((el, i) => {
    el.dataset.index = String(i);
    el.tabIndex = 0;
    el.setAttribute('role', 'button');
    el.setAttribute('aria-pressed', String(i === s.index));
    el.classList.toggle('sel', i === s.index);
  });
}

function onPick(s, ev) {
  const tile = ev.target.closest('.pb[data-index]');
  if (!tile || (ev.type === 'keydown' && ev.key !== 'Enter' && ev.key !== ' ')) return;
  ev.preventDefault();
  s.index = Number(tile.dataset.index);
  markTiles(s);
  loadBlock(s);
}

function exportRows(s) {
  if (!s.abtx) return;
  const { rate, vsize, txidHex } = s.abtx;
  const rows = s.order.map((i) => [txidHex(i), vsize[i], exactRate(rate[i])]);
  download(`mempool-block-${s.drawn + 1}.csv`, toCsv(['txid', 'vsize_vb', 'fee_rate_effective_sat_vb'], rows), 'text/csv');
}

function update(s, mempool) {
  s.mempool = mempool;
  s.root.querySelector('#m-proj').innerHTML = projected(mempool.projected_blocks).s;
  markTiles(s);
  if (s.shown() && performance.now() - s.fetchedAt >= REFRESH_MIN_MS) loadBlock(s);
}

function wire(s) {
  const proj = s.root.querySelector('#m-proj');
  const pick = (ev) => onPick(s, ev);
  proj.addEventListener('click', pick);
  proj.addEventListener('keydown', pick);
  const box = s.root.querySelector('#m-next-box');
  const off = mountExport(box, {
    csv: () => exportRows(s),
    png: () => downloadCanvas(s.root.querySelector('#m-grid'), 'mempool-block.png', getComputedStyle(document.body).backgroundColor),
  });
  return () => { off(); proj.removeEventListener('click', pick); proj.removeEventListener('keydown', pick); };
}

/** Wires the grid; `shown()` says whether it is on screen. Returns { update(mempool), show(), destroy() }. */
export function mountNextBlock(root, mempool, signal, shown) {
  const s = { root, mempool, signal, shown, index: 0, drawn: -1, abtx: null, order: [], etags: {}, fetchedAt: 0 };
  s.grid = createGridPanel({
    canvas: root.querySelector('#m-grid'), tip: root.querySelector('#m-grid-tip'), container: root.querySelector('#m-grid-box'), fill: true,
    onOpen: (txid) => navigate(`/tx/${txid}`), legend: root.querySelector('#m-grid-legend'),
  });
  s.curve = curveChart(root, '#m-curve', '#m-curve-ro');
  const off = wire(s);
  markTiles(s);
  if (shown()) loadBlock(s);
  return {
    update: (m) => update(s, m),
    show: () => loadBlock(s),
    destroy: () => { off(); s.grid.destroy(); s.curve.destroy(); },
  };
}
