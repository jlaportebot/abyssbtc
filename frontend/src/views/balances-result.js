// The report as shown and as exported.
import { html } from '../lib/html.js';
import { absTime, amount, int, unitLabel } from '../lib/fmt.js';
import { addrHref, copyBtn, kpiGrid, mountTable, panel } from '../lib/ui.js';
import { exportMenu } from '../lib/frame.js';
import { download, toCsv, toNdjson } from '../lib/export.js';

// The names of POST /api/balances.csv (docs/API.md).
const HEADER = ['address', 'balance_sats', 'funded_sats', 'spent_sats', 'tx_count', 'height', 'block_hash', 'time_utc'];
const iso = (t) => new Date(t * 1000).toISOString();

const scanned = (scan) => (scan.complete ? 'complete' : `scanning ${int(scan.scanned_heights)}/${int(scan.total_heights)}`);
// A function: the unit can change between two reports.
const columns = () => [
  { key: 'n', label: '#', num: true, sm: true, cell: (r) => r.n, value: (r) => r.n },
  { key: 'address', label: 'Address', cls: 'wrapping', value: (r) => r.address, cell: (r) => html`<a class="mono" href="${addrHref(r.address)}" target="_blank" rel="noopener">${r.address}</a>` },
  { key: 'balance', label: `Balance (${unitLabel()})`, num: true, value: (r) => r.balance, cell: (r) => amount(r.balance) },
  { key: 'funded', label: `Received (${unitLabel()})`, num: true, value: (r) => r.funded_sum, cell: (r) => amount(r.funded_sum) },
  { key: 'spent', label: `Spent (${unitLabel()})`, num: true, value: (r) => r.spent_sum, cell: (r) => amount(r.spent_sum) },
  { key: 'txs', label: 'Txs', num: true, value: (r) => r.tx_count, cell: (r) => int(r.tx_count) },
  { key: 'scan', label: 'History', value: (r) => Number(r.scan.complete), cell: (r) => scanned(r.scan) },
];

function csvOf(a) {
  return toCsv(HEADER, a.items.map((i) => [i.address, i.balance, i.funded_sum, i.spent_sum, i.tx_count, a.height, a.hash, iso(a.time)]));
}

function jsonOf(a, asked, excluded) {
  const report = {
    height: a.height, block_hash: a.hash, block_time: a.time, block_time_utc: iso(a.time),
    requested: asked, total_sat: a.total, excluded_lines: excluded.map((x) => x.line),
    items: a.items.map(({ n, scan, ...item }) => item),
  };
  return `${JSON.stringify(report, null, 2)}\n`;
}

const ndjsonOf = (a) => toNdjson(a.items.map(({ n, scan, ...item }) => ({ ...item, height: a.height, hash: a.hash, time: a.time })));

/** Download the finished report as `kind` (csv, json, ndjson). */
export function exportReport(kind, { answer, asked, excluded }) {
  if (!answer?.complete) return;
  const make = { csv: () => csvOf(answer), json: () => jsonOf(answer, asked, excluded), ndjson: () => ndjsonOf(answer) };
  download(`abyss-balances-${answer.height}.${kind}`, make[kind]());
}

/** A sentence when the newest block answers for a later date, else ''. */
export function newestNote(answer, asked, tip) {
  const later = asked.time != null && asked.time > answer.time && answer.height >= tip;
  return later ? 'The date is later than the newest block, so the newest block was used.' : '';
}

function summary(a, excluded) {
  const done = a.items.filter((i) => i.scan.complete).length;
  return kpiGrid([
    { label: a.complete ? 'Total balance' : 'Total so far', value: amount(a.total), unit: unitLabel(), sub: a.complete ? 'all histories complete' : 'partial: do not rely on it yet', id: 'bl-total' },
    { label: 'Addresses', value: int(a.items.length), sub: `${int(done)} read completely`, id: 'bl-count' },
    { label: 'Block', value: int(a.height), sub: absTime(a.time), id: 'bl-height' },
    { label: 'Lines left out', value: int(excluded.length), sub: excluded.length ? 'listed above' : 'none' },
  ]);
}

const controls = (a) => (a.complete
  ? exportMenu([{ kind: 'csv' }, { kind: 'json' }, { kind: 'ndjson' }, { kind: 'print' }])
  : html`<button class="btn" type="button" disabled>Export after scans finish</button>`);

/** Paint the report into `host`; returns `update(state)` that keeps the sort order. */
export function reportPainter(host) {
  let table = null;
  return ({ answer: a, note, excluded }) => {
    const rows = a.items.map((item, i) => ({ ...item, n: i + 1 }));
    host.querySelector('#bl-note').textContent = note;
    host.querySelector('#bl-sum').innerHTML = summary(a, excluded).s;
    host.querySelector('#bl-hash').innerHTML = html`Block hash <span class="mono">${a.hash}</span> ${copyBtn(a.hash)}`.s;
    host.querySelector('#bl-ctl').innerHTML = controls(a).s;
    if (table) table.update(rows);
    else table = mountTable(host.querySelector('#bl-rows'), { columns: columns(), rows });
  };
}

export const reportFrame = () => html`<p class="src" id="bl-note" role="status"></p><div id="bl-sum"></div>
  ${panel({ title: 'Balances', how: 'method-balances', controls: html`<span id="bl-ctl"></span>`, body: html`<p class="src" id="bl-hash"></p><div id="bl-rows"></div>`, id: 'bl-box' })}`;
