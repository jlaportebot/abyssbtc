// Mempool Data: the newest transactions, filtered by fee rate and value.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, txLink, mountTable } from '../lib/ui.js';
import { exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv, toNdjson } from '../lib/export.js';
import { prefs } from '../lib/prefs.js';

const SATS_PER_BTC = 1e8;
const TXID_CHARS = 6;

const column = (key, label, value, cell, extra = {}) => ({ key, label, value, cell, num: true, ...extra });
const COLUMNS = () => [
  { key: 'txid', label: 'Txid', cell: (t) => txLink(t.txid, TXID_CHARS) },
  column('rate', 'sat/vB', (t) => t.fee_rate, (t) => f.rate(t.fee_rate)),
  column('vsize', 'vsize (vB)', (t) => t.vsize, (t) => f.int(t.vsize)),
  column('fee', `Fee (${f.unitLabel()})`, (t) => t.fee, (t) => f.amount(t.fee)),
  column('value', `Value out (${f.unitLabel()})`, (t) => t.value_out, (t) => f.amount(t.value_out)),
  column('time', 'Seen', (t) => t.time, (t) => f.time(t.time)),
];

const input = (id, label) => html`<label class="filter">${label}<input id="${id}" type="number" min="0" step="any" inputmode="decimal"></label>`;

export const data = () => panel({
  title: 'Recent transactions', id: 'm-data-box',
  controls: html`${input('m-f-rate', 'Min sat/vB')}${input('m-f-value', `Min value (${f.unitLabel()})`)}
    ${exportMenu([{ kind: 'csv' }, { kind: 'json' }, { kind: 'ndjson' }])}`,
  body: html`<p class="src" id="m-data-src">&nbsp;</p><div id="m-recent"></div>`,
});

/** Transactions paying at least `rate` sat/vB and sending at least `value` sats. */
export const filtered = (rows, { rate = 0, value = 0 }) => rows.filter((t) => t.fee_rate >= rate && t.value_out >= value);

function filters(s) {
  const read = (id) => Number(s.root.querySelector(id).value) || 0;
  const scale = prefs.unit === 'btc' ? SATS_PER_BTC : 1;
  return { rate: read('#m-f-rate'), value: Math.round(read('#m-f-value') * scale) };
}

function paint(s) {
  s.shown = filtered(s.rows, filters(s));
  s.table.update(s.shown);
  s.root.querySelector('#m-data-src').textContent = `${f.int(s.shown.length)} of the newest ${f.int(s.rows.length)} transactions match. Filters apply to these only.`;
}

// Rows must not move under a reader's pointer or keyboard focus.
const reading = (host) => host.matches(':hover') || host.contains(document.activeElement);

function feed(s, rows) {
  if (reading(s.root.querySelector('#m-recent'))) return;
  s.rows = rows;
  paint(s);
}

const EXPORT_HEADER = ['txid', 'fee_rate_sat_vb', 'vsize_vb', 'fee_sats', 'value_out_sats', 'first_seen_unix'];
const exportRow = (t) => [t.txid, t.fee_rate, t.vsize, t.fee, t.value_out, t.time];

function exports(s) {
  return {
    csv: () => download('mempool-recent.csv', toCsv(EXPORT_HEADER, s.shown.map(exportRow)), 'text/csv'),
    json: () => download('mempool-recent.json', JSON.stringify(s.shown, null, 2), 'application/json'),
    ndjson: () => download('mempool-recent.ndjson', toNdjson(s.shown), 'application/x-ndjson'),
  };
}

/** Wires the Data tab; returns { feed(recent), destroy() }. */
export function mountData(root, recent) {
  const s = { root, rows: recent, shown: recent };
  s.table = mountTable(root.querySelector('#m-recent'), { columns: COLUMNS(), rows: recent, sort: { key: 'time', dir: -1 }, empty: 'No transaction matches these filters' });
  const box = root.querySelector('#m-data-box');
  const change = () => paint(s);
  box.addEventListener('input', change);
  const off = mountExport(box, exports(s));
  paint(s);
  return {
    feed: (rows) => feed(s, rows),
    destroy: () => { off(); box.removeEventListener('input', change); s.table.destroy(); },
  };
}
