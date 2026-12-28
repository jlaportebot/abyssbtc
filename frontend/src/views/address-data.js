// Data tab of the address page: every transaction, every unspent output, and the balance at a
// date or block height.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { VList } from '../lib/vlist.js';
import { panel, blockHref, txLink, kv, emptyState, errorState, loadingState } from '../lib/ui.js';
import { exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv } from '../lib/export.js';
import { addrUrl, MAX_ROWS } from './address-store.js';

const ROW_H = 30;
const NEAR_END = 40;
/** Characters of a txid kept at each end: fewer where the column is narrow. */
const narrow = () => matchMedia('(max-width: 760px)').matches;
const idChars = () => (narrow() ? 6 : 14);
/** Unspent outputs keep their index in sight: the txid gives way. */
const NARROW_CHARS = 4;

const heightCell = (h) => (h == null ? html`<span class="tag">mempool</span>` : html`<a href="${blockHref(h)}">${f.int(h)}</a>`);

const histRow = (t) => html`<div class="vr" style="height:${ROW_H}px">
  <span class="c-h num">${heightCell(t.height)}</span>
  <span class="c-t dim hide-sm">${t.time ? f.time(t.time) : ''}</span>
  <span class="c-id">${txLink(t.txid, idChars())}</span>
  <span class="num r c-d ${t.delta < 0 ? 'neg' : 'pos'}">${f.signed(t.delta)}</span></div>`;

const utxoRow = (u) => html`<div class="vr" style="height:${ROW_H}px">
  <span class="c-h num">${heightCell(u.height)}</span>
  <span class="c-id vrow">${txLink(u.txid, narrow() ? NARROW_CHARS : idChars())}<span class="faint num vout">:${u.vout}</span></span>
  <span class="num r c-d">${f.amount(u.value)}</span></div>`;

const balanceForm = html`<form id="a-at" class="inline-form" autocomplete="off">
  <label>Date (UTC, end of day) <input type="date" name="date" min="2009-01-03"></label>
  <span class="dim">or</span>
  <label>Block height <input type="number" name="height" min="0" step="1"></label>
  <button class="btn" type="submit">Show balance</button></form>
  <div id="a-at-out" aria-live="polite">${emptyState({ title: 'Balance after any block', hint: 'Pick a date or a height. Confirmed transactions only.', height: 90 })}</div>`;

export const render = () => html`
  ${panel({ title: 'Balance at a date or height', body: balanceForm })}
  ${panel({ title: html`Transactions <span class="dim num" id="a-n"></span>`, id: 'p-hist', flush: true, controls: html`<span class="caption" id="a-hist-cap"></span>`, body: html`<div class="vh"><span class="c-h">Block</span><span class="c-t hide-sm">Time</span><span class="c-id">Txid</span><span class="r c-d">Change ${f.unitLabel()}</span></div><div class="vlist" id="a-list"></div>` })}
  ${panel({ title: html`Unspent outputs <span class="dim num" id="a-u-n"></span>`, id: 'p-utxo', flush: true, body: html`<div class="vh"><span class="c-h">Block</span><span class="c-id">Output</span><span class="r c-d">Value ${f.unitLabel()}</span></div><div class="vlist" id="u-list">${loadingState(120)}</div>` })}`;

/** End of the chosen day in UTC, or the height; null when neither is given. */
function atQuery(form) {
  const height = form.height.value.trim();
  if (height !== '') return { query: `height=${encodeURIComponent(height)}` };
  if (!form.date.value) return null;
  const time = Math.floor(Date.parse(`${form.date.value}T23:59:59Z`) / 1000);
  return { query: `time=${time}`, time };
}

function balanceAnswer(a, asked) {
  const beyond = asked.time && asked.time > Date.now() / 1000;
  return html`${beyond ? html`<p class="warnline">That date is in the future: this is the balance at the newest block.</p>` : ''}
    ${a.scan.complete ? '' : html`<p class="warnline">The history scan is not finished: this covers the scanned part only.</p>`}
    ${kv([
    [`Balance ${f.unitLabel()}`, html`<span class="num strong" id="a-at-bal">${f.amount(a.balance)}</span>`],
    ['After block', html`<a class="num" href="${blockHref(a.height)}">${f.int(a.height)}</a>`],
    ['Block time', f.absTime(a.time)],
    ['Received', html`<span class="num">${f.amount(a.funded_sum)}</span>`],
    ['Sent', html`<span class="num">${f.amount(a.spent_sum)}</span>`],
    ['Transactions', html`<span class="num">${f.int(a.tx_count)}</span>`],
  ])}${exportMenu([{ kind: 'csv', key: 'at-csv' }, { kind: 'json', key: 'at-json' }])}`;
}

const atCsv = (a) => toCsv(
  ['address', 'height', 'block_hash', 'block_time_unix', 'balance_sats', 'received_sats', 'sent_sats', 'tx_count', 'complete'],
  [[a.address, a.height, a.hash, a.time, a.balance, a.funded_sum, a.spent_sum, a.tx_count, a.scan.complete ? 1 : 0]],
);

const atError = (e) => (e.status === 404
  ? emptyState({ title: 'Not available on this server', hint: 'This Abyss server has no point-in-time balance route.', height: 90 })
  : errorState({ error: e, height: 90 }));

function mountBalance(box, store) {
  const form = box.querySelector('#a-at');
  const out = box.querySelector('#a-at-out');
  let answer = null;
  const ask = async (ev) => {
    ev.preventDefault();
    const asked = atQuery(form);
    if (!asked) return;
    out.innerHTML = loadingState(90).s;
    try {
      answer = await api.get(`${addrUrl(store.address)}/balance?${asked.query}`, { signal: store.signal });
      out.innerHTML = balanceAnswer(answer, asked).s;
    } catch (e) {
      if (e.name !== 'AbortError') out.innerHTML = atError(e).s;
    }
  };
  form.addEventListener('submit', ask);
  // One of the two inputs counts: typing in one clears the other.
  form.addEventListener('input', (ev) => { (ev.target.name === 'date' ? form.height : form.date).value = ''; });
  return mountExport(out, {
    'at-csv': () => download(`${store.address}-balance-at-${answer.height}.csv`, atCsv(answer), 'text/csv'),
    'at-json': () => download(`${store.address}-balance-at-${answer.height}.json`, JSON.stringify(answer, null, 2), 'application/json'),
  });
}

function historyCaption(store) {
  if (!store.scan.complete) return 'found so far';
  if (store.historyError) return `older rows failed to load: ${store.historyError}`;
  if (store.cursor != null && store.rows.length >= MAX_ROWS) return `newest ${f.int(store.rows.length)} listed; the CSV export has all`;
  return '';
}

function historyList(box, store) {
  const list = new VList(box.querySelector('#a-list'), {
    rowH: ROW_H, total: store.rows.length,
    row: (i) => histRow(store.rows[i]),
    onRange: (_s, e) => { if (e >= store.rows.length - NEAR_END) store.loadHistory(); },
  });
  const paint = () => {
    list.setTotal(store.rows.length);
    box.querySelector('#a-n').textContent = f.int(store.total);
    box.querySelector('#a-hist-cap').textContent = historyCaption(store);
  };
  paint();
  return { list, paint };
}

function utxoList(box, store) {
  let list = null;
  const host = box.querySelector('#u-list');
  const paint = async () => {
    try {
      const utxos = await store.loadUtxos();
      box.querySelector('#a-u-n').textContent = f.int(utxos.length);
      list?.destroy();
      list = null;
      if (!utxos.length) { host.innerHTML = emptyState({ title: 'Nothing unspent' }).s; return; }
      list = new VList(host, { rowH: ROW_H, total: utxos.length, row: (i) => utxoRow(utxos[i]) });
    } catch (e) {
      if (e.name !== 'AbortError') host.innerHTML = errorState({ error: e }).s;
    }
  };
  paint();
  return { paint, destroy: () => list?.destroy() };
}

/** Wires the tab; returns { destroy, shown }. */
export function mount(box, store) {
  const history = historyList(box, store);
  const utxos = utxoList(box, store);
  const offExport = mountBalance(box, store);
  const off = store.subscribe((what) => {
    history.paint();
    if (what === 'summary') utxos.paint();
  });
  store.loadHistory();
  return {
    shown: () => history.list.refresh(),
    destroy: () => { off(); offExport(); history.list.destroy(); utxos.destroy(); },
  };
}
