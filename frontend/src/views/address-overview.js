// Overview tab of the address page: balance over time, monthly in and out, the newest
// transactions, unspent outputs by value and age, and the compact facts.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, kv, blockHref, txLink, emptyState, copyBtn } from '../lib/ui.js';
import { exportMenu, mountExport } from '../lib/frame.js';
import { createChart } from '../lib/chart.js';
import { getTip } from '../lib/events.js';
import { balanceSeries, monthlyFlows, utxoBuckets } from '../lib/addrstats.js';

const NEWEST = 8;
const REDRAW_MS = 250;

const chartBody = (id, label) => html`<div class="chartbox"><canvas id="${id}" class="chart" role="img" aria-label="${label}"></canvas></div>
  <span class="readout" id="${id}-ro"></span>`;

const bucketTable = (id, title) => html`<table id="${id}" class="t buckets">
  <thead><tr><th>${title}</th><th class="r">Outputs</th><th class="r">Value ${f.unitLabel()}</th><th class="r">Share</th></tr></thead>
  <tbody id="${id}-body"></tbody></table>`;

export const render = () => html`<div class="cols">
  ${panel({ title: 'Balance over time', unit: f.unitLabel(), cls: 'c12', id: 'a-bal-panel', controls: exportMenu([{ kind: 'csv', key: 'bal-csv' }, { kind: 'png', key: 'bal-png' }]), body: html`<p class="caption" id="a-bal-cap">&nbsp;</p>${chartBody('a-bal', 'Balance after each transaction')}` })}
  ${panel({ title: 'Monthly in and out', unit: f.unitLabel(), cls: 'c8', controls: exportMenu([{ kind: 'csv', key: 'flow-csv' }, { kind: 'png', key: 'flow-png' }]), body: html`<p class="caption"><span class="swatch pos-bg"></span>Balance raised <span class="swatch neg-bg"></span>lowered, per transaction net</p>${chartBody('a-flow', 'Amount in and out per month')}` })}
  ${panel({ title: 'Facts', cls: 'c4 facts', body: html`<div id="a-facts"></div>` })}
  ${panel({ title: 'Newest transactions', cls: 'c6', controls: html`<button type="button" class="btn" data-goto="data">All transactions</button>`, body: html`<div id="a-newest"></div>` })}
  ${panel({ title: 'Unspent outputs', cls: 'c6', body: html`${bucketTable('a-utxo-value', 'By value (sats)')}${bucketTable('a-utxo-age', 'By age')}<p class="caption" id="a-utxo-cap" hidden></p>` })}
</div>`;

/** What the balance chart shows while the scan runs; `oldest` is the oldest confirmed row found. */
function unfinished(s, oldest) {
  const what = oldest ? `change since block ${f.int(oldest.height)}, not the full balance` : 'no confirmed transaction found yet';
  return `Scan incomplete (${f.int(s.scanned_heights)} / ${f.int(s.total_heights)} heights): ${what}`;
}

/** How much of the history the charts cover. */
export function coverage(store) {
  const s = store.scan;
  if (!s.complete) return unfinished(s, store.rows.findLast((r) => r.height != null));
  if (store.historyError) return `Newest ${f.int(store.rows.length)} transactions; older ones failed to load: ${store.historyError}`;
  if (store.cursor != null) return `Newest ${f.int(store.rows.length)} of ${f.int(store.total)} transactions`;
  return `Complete history · ${f.int(store.info.confirmed.tx_count)} confirmed transactions`;
}

const newestRow = (t) => html`<li><span class="num">${t.height == null ? html`<span class="tag">mempool</span>` : html`<a href="${blockHref(t.height)}">${f.int(t.height)}</a>`}</span>
  <span class="dim hide-sm">${t.time ? f.time(t.time) : ''}</span><span class="grow">${txLink(t.txid, 8)}</span>
  <span class="num ${t.delta < 0 ? 'neg' : 'pos'}">${f.signed(t.delta)}</span></li>`;

const newest = (rows) => (rows.length
  ? html`<ul class="rows">${rows.slice(0, NEWEST).map(newestRow)}</ul>`
  : emptyState({ title: 'No transactions', height: 240 }));

function facts(info) {
  const c = info.confirmed;
  const block = (h) => (h == null ? null : html`<a class="num" href="${blockHref(h)}">${f.int(h)}</a>`);
  return kv([
    ['Script type', info.script_type],
    ['First seen', block(info.first_seen_height)],
    ['Last seen', block(info.last_seen_height)],
    ['Outputs received', html`<span class="num">${f.int(c.funded_count)}</span>`],
    ['Outputs spent', html`<span class="num">${f.int(c.spent_count)}</span>`],
    ['Average received', c.funded_count ? html`<span class="num">${f.amount(Math.round(c.funded_sum / c.funded_count))}</span> ${f.unitLabel()}` : null],
    ['Electrum hash', html`<span class="mono clip" title="${info.scripthash}">${f.short(info.scripthash, 8)}</span> ${copyBtn(info.scripthash)}`],
  ]);
}

function makeCharts(box) {
  const $ = (s) => box.querySelector(s);
  const y = { fmt: (v) => f.amount(v) };
  const bal = createChart($('#a-bal'), { x: 'time', y, series: [{ label: 'balance', color: '--accent', kind: 'step', csv: 'balance_sats' }], readout: $('#a-bal-ro'), emptyText: 'No confirmed transactions' });
  const flow = createChart($('#a-flow'), {
    x: 'time', months: true, y: { ...y, zero: true }, readout: $('#a-flow-ro'), emptyText: 'No confirmed transactions',
    series: [{ label: 'raised', color: '--pos', kind: 'bar', csv: 'raised_sats' }, { label: 'lowered', color: '--neg', kind: 'bar', csv: 'lowered_sats' }],
  });
  return { bal, flow };
}

/** Draws both charts and records what they cover on the canvases. */
function drawCharts(box, store, charts) {
  const bs = balanceSeries(store.rows, store.scan.complete ? store.info.confirmed.balance : null, Date.now() / 1000);
  const mf = monthlyFlows(store.rows);
  charts.bal.setData(bs.xs, [bs.ys]);
  charts.flow.setData(mf.xs, [mf.received, Array.from(mf.sent, (v) => -v)]);
  const b = box.querySelector('#a-bal').dataset;
  Object.assign(b, { n: bs.xs.length, first: bs.xs[0], last: bs.xs[bs.xs.length - 1], final: bs.ys[bs.ys.length - 1] });
  box.querySelector('#a-flow').dataset.months = mf.xs.length;
  box.querySelector('#a-bal-cap').textContent = coverage(store);
}

function fillBuckets(box, id, buckets) {
  const total = buckets.reduce((sum, b) => sum + b.value, 0);
  box.querySelector(`#${id}-body`).innerHTML = buckets.map((b) => {
    const share = total ? ((b.value / total) * 100).toFixed(1) : '0.0';
    return html`<tr data-count="${b.count}" data-value="${b.value}" class="${b.count ? '' : 'faint'}">
      <td>${b.label}</td><td class="r num">${f.int(b.count)}</td><td class="r num">${f.amount(b.value)}</td><td class="r num"> ${share}%</td></tr>`.s;
  }).join('');
}

async function drawUtxos(box, store) {
  const cap = box.querySelector('#a-utxo-cap');
  try {
    const utxos = await store.loadUtxos();
    const { byValue, byAge } = utxoBuckets(utxos, getTip().height);
    fillBuckets(box, 'a-utxo-value', byValue);
    fillBuckets(box, 'a-utxo-age', byAge);
    cap.hidden = true;
  } catch (e) {
    if (e.name === 'AbortError') return;
    cap.textContent = `Could not load the unspent outputs: ${e.message}`;
    cap.hidden = false;
  }
}

/** Wires the tab; returns { destroy }. */
export function mount(box, store) {
  const charts = makeCharts(box);
  let timer = 0;
  const paintText = () => {
    box.querySelector('#a-facts').innerHTML = facts(store.info).s;
    box.querySelector('#a-newest').innerHTML = newest(store.rows).s;
  };
  const redraw = () => { timer = 0; drawCharts(box, store, charts); paintText(); };
  const off = store.subscribe((what) => {
    if (what !== 'scan' && !timer) timer = setTimeout(redraw, REDRAW_MS);
    if (what === 'summary') drawUtxos(box, store);
    if (what === 'scan') drawCharts(box, store, charts);
  });
  redraw();
  drawUtxos(box, store);
  store.loadHistory();
  const offExport = mountExport(box, {
    // The first and last points only draw the step: no block has their times.
    'bal-csv': () => charts.bal.exportCsv(`${store.address}-balance.csv`, (i, n) => i > 0 && i < n - 1),
    'bal-png': () => charts.bal.exportPng(`${store.address}-balance.png`),
    'flow-csv': () => charts.flow.exportCsv(`${store.address}-monthly.csv`),
    'flow-png': () => charts.flow.exportPng(`${store.address}-monthly.png`),
  });
  const goto = (ev) => {
    const b = ev.target.closest('[data-goto]');
    if (b) document.getElementById(`tab-${b.dataset.goto}`).click();
  };
  box.addEventListener('click', goto);
  return {
    destroy: () => {
      off();
      offExport();
      clearTimeout(timer);
      charts.bal.destroy();
      charts.flow.destroy();
    },
  };
}
