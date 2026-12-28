// Composition tab of the block page: what the block's inputs and outputs are made of, how old the
// spent coins were and which transactions moved the most.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, kpiGrid, bar, txLink, mountTable, errorState, emptyState, loadingState, howLink } from '../lib/ui.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv } from '../lib/export.js';
import { AGE_BANDS, AGE_SHORT, AGE_COLORS } from '../lib/coin-age.js';
import { typeColor } from '../lib/script-types.js';
import { share } from '../lib/percent.js';
import { stylesheet } from '../lib/css.js';
import { whenReady } from '../lib/pending.js';

const TXID_CHARS = 8;
const MEASURES = [['count', 'Count'], ['value', 'Value']];
const SIDES = [['outputs', 'Outputs'], ['inputs', 'Inputs']];
const EXPORTS = [{ kind: 'csv' }, { kind: 'json' }];

const sum = (rows, key) => rows.reduce((total, row) => total + row[key], 0);
const shown = (measure, v) => (measure === 'value' ? f.amount(v) : f.int(v));
const measureUnit = (measure) => (measure === 'value' ? f.unitLabel() : 'count');

function figures(p) {
  const plain = p.tx_count - 1;
  const ofPlain = (n) => `${f.int(n)} of ${f.int(plain)} transactions, coinbase left out`;
  return kpiGrid([
    { label: 'Coin days destroyed', value: f.int(Math.round(p.coin_days_destroyed)), unit: 'coin days', sub: html`BTC spent × days it had rested. ${howLink('method-coin-days')}` },
    { label: 'Spending with SegWit', value: plain ? ((p.segwit_txs / plain) * 100).toFixed(1) : '–', unit: '%', sub: ofPlain(p.segwit_txs) },
    { label: 'Signalling replacement (RBF)', value: plain ? ((p.rbf_txs / plain) * 100).toFixed(1) : '–', unit: '%', sub: ofPlain(p.rbf_txs) },
    { label: 'OP_RETURN data', value: f.int(p.op_return_bytes), unit: 'B', sub: 'script bytes of all OP_RETURN outputs' },
  ]);
}

/** Outputs and inputs side by side, one row per script type that occurs in either. */
export function typeRows(p) {
  const types = [...new Set([...p.outputs, ...p.inputs].map((r) => r.script_type))];
  const of = (side, type) => p[side].find((r) => r.script_type === type) || { count: 0, value: 0 };
  return types.map((type) => ({ type, outputs: of('outputs', type), inputs: of('inputs', type) }));
}

function stacked(label, rows, side, measure) {
  const total = sum(rows.map((r) => r[side]), measure);
  const parts = rows.filter((r) => r[side][measure] > 0);
  const text = parts.map((r) => `${r.type} ${share(r[side][measure], total)}`).join(', ');
  return html`<div class="stk-row"><span class="stk-name">${label}</span>
    <div class="stk" role="img" aria-label="${label} by ${measure}: ${text || 'none'}">${parts.map((r) => html`<i style="flex-grow:${r[side][measure] / total};background:var(${typeColor(r.type)})" title="${r.type}: ${share(r[side][measure], total)}"></i>`)}</div></div>`;
}

const swatch = (color, text) => html`<span><i style="background:var(${color})"></i>${text}</span>`;

function typeColumns(rows, measure) {
  const side = (key, word, short) => {
    const total = sum(rows.map((r) => r[key]), measure);
    return [
      { key: `${key}-count`, label: word, num: true, cell: (r) => f.int(r[key].count), value: (r) => r[key].count },
      { key: `${key}-value`, label: `${short} (${f.unitLabel()})`, num: true, cell: (r) => f.amount(r[key].value), value: (r) => r[key].value },
      { key: `${key}-share`, label: `${short} share`, num: true, cell: (r) => share(r[key][measure], total), value: (r) => r[key][measure] },
    ];
  };
  return [{ key: 'type', label: 'Script type', cell: (r) => swatch(typeColor(r.type), r.type), value: (r) => r.type },
    ...side('outputs', 'Outputs', 'Out'), ...side('inputs', 'Inputs', 'In')];
}

const typesPanel = () => panel({
  title: 'By script type', cls: 'c12', id: 'b-types', how: 'method-composition',
  controls: html`${seg({ id: 'b-measure', label: 'Measure', options: MEASURES, value: 'count' })}${exportMenu(EXPORTS)}`,
  body: html`<div id="b-stacks"></div><div id="b-type-table"></div>`,
});

const agePanel = () => panel({
  title: 'Age of spent coins', cls: 'c6', id: 'b-ages', how: 'method-age-bands',
  controls: exportMenu(EXPORTS), body: html`<div id="b-age-chart" class="age-chart"></div><div id="b-age-table"></div>`,
});

/** Per band a pair of columns: its share of the value spent (solid) and of the number of coins
 *  (hatched), on one scale. */
function ageChart(rows) {
  const value = sum(rows, 'value');
  const count = sum(rows, 'count');
  const top = Math.max(...rows.map((r) => Math.max(value ? r.value / value : 0, count ? r.count / count : 0)));
  const column = (r, part, whole, cls) => html`<i class="${cls}" style="height:${whole && top ? (part / whole / top) * 100 : 0}%;--c:var(${AGE_COLORS[r.i]})"></i>`;
  const words = (r) => `${r.label}: ${f.exact(r.value)} (${share(r.value, value)}), ${f.int(r.count)} coins (${share(r.count, count)})`;
  return html`<div class="cols8" role="img" aria-label="Value and number of spent coins by age. ${rows.map(words).join('. ')}">${rows.map((r) => html`<span title="${words(r)}"><b>${column(r, r.value, value, 'of-value')}${column(r, r.count, count, 'of-count')}</b><small>${AGE_SHORT[r.i]}</small></span>`)}</div>
    <p class="src age-key"><i class="of-value"></i>share of value <i class="of-count"></i>share of coins</p>`;
}

const TOP_SHOWN = 10;

/** Shows the first ten transfers until asked for all; the report always has all of them. */
function moreButton(box, total) {
  const button = box.querySelector('#b-more');
  button.hidden = total <= TOP_SHOWN;
  const paint = (all) => {
    box.querySelector('#b-largest').classList.toggle('all', all);
    button.setAttribute('aria-expanded', all);
    button.textContent = all ? `Show ${TOP_SHOWN}` : `Show all ${total}`;
  };
  const click = () => paint(button.getAttribute('aria-expanded') !== 'true');
  button.addEventListener('click', click);
  paint(false);
  return () => button.removeEventListener('click', click);
}

const largestPanel = () => panel({
  title: 'Largest transfers', cls: 'c6', id: 'b-largest', how: 'method-moved',
  controls: exportMenu(EXPORTS), body: html`<p class="src">Moved = outputs that did not go back to a script the transaction spends from.</p><div id="b-large-table"></div><button type="button" class="btn" id="b-more"></button>`,
});

const ageRows = (p) => p.age_bands.map((band, i) => ({ i, label: AGE_BANDS[i], ...band }));

function ageColumns(rows) {
  const value = sum(rows, 'value');
  const count = sum(rows, 'count');
  return [
    { key: 'age', label: 'Coin age', cls: 'c-age', cell: (r) => swatch(AGE_COLORS[r.i], r.label) },
    { key: 'value', label: `Value (${f.unitLabel()})`, num: true, cell: (r) => f.amount(r.value) },
    { key: 'share', label: 'Share of value', num: true, cell: (r) => html`${share(r.value, value)} ${bar(value ? r.value / value : 0)}` },
    { key: 'count', label: 'Coins', num: true, cell: (r) => f.int(r.count) },
    { key: 'cshare', label: 'Share of coins', num: true, sm: true, cell: (r) => share(r.count, count) },
  ];
}

const largeColumns = () => [
  { key: 'txid', label: 'Transaction', cell: (t) => txLink(t.txid, TXID_CHARS) },
  { key: 'moved', label: `Moved (${f.unitLabel()})`, num: true, cell: (t) => f.amount(t.value_out - t.to_self), value: (t) => t.value_out - t.to_self },
  { key: 'self', label: `Back to itself (${f.unitLabel()})`, num: true, cell: (t) => f.amount(t.to_self), value: (t) => t.to_self },
  { key: 'fee', label: `Fee (${f.unitLabel()})`, num: true, cell: (t) => f.amount(t.fee), value: (t) => t.fee },
];

const csvOf = {
  'b-types': (p) => toCsv(['side', 'script_type', 'count', 'value_sats'],
    SIDES.flatMap(([side]) => p[side].map((r) => [side, r.script_type, r.count, r.value]))),
  'b-ages': (p) => toCsv(['age', 'count', 'value_sats'], ageRows(p).map((r) => [r.label, r.count, r.value])),
  'b-largest': (p) => toCsv(['txid', 'moved_sats', 'to_self_sats', 'value_out_sats', 'fee_sats', 'vsize_vb', 'n_in', 'n_out'],
    p.largest.map((t) => [t.txid, t.value_out - t.to_self, t.to_self, t.value_out, t.fee, t.vsize, t.n_in, t.n_out])),
};
const jsonOf = {
  'b-types': (p) => ({ height: p.height, outputs: p.outputs, inputs: p.inputs }),
  'b-ages': (p) => ({ height: p.height, age_bands: ageRows(p).map(({ label, count, value }) => ({ age: label, count, value })) }),
  'b-largest': (p) => ({ height: p.height, largest: p.largest }),
};
const FILE_NAMES = { 'b-types': 'script-types', 'b-ages': 'coin-ages', 'b-largest': 'largest' };

function exportsOf(box, p, id) {
  const file = `block-${p.height}-${FILE_NAMES[id]}`;
  return mountExport(box.querySelector(`#${id}`), {
    csv: () => download(`${file}.csv`, csvOf[id](p), 'text/csv'),
    json: () => download(`${file}.json`, JSON.stringify(jsonOf[id](p), null, 2), 'application/json'),
  });
}

function paintTypes(box, p, measure) {
  const rows = typeRows(p);
  const legend = html`<div class="band-legend">${rows.map((r) => swatch(typeColor(r.type), r.type))}</div>`;
  box.querySelector('#b-stacks').innerHTML = html`${SIDES.map(([side, label]) => stacked(label, rows, side, measure))}
    <p class="src">Bars show ${measure === 'value' ? `value (${measureUnit(measure)})` : 'the number of outputs and inputs'}: ${SIDES.map(([side, label]) => `${label.toLowerCase()} ${shown(measure, sum(p[side], measure))}`).join(', ')}. Outputs include the coinbase.</p>${legend}`.s;
  return rows;
}

function paint(box, p) {
  box.innerHTML = html`<div id="b-comp-kpi">${figures(p)}</div><div class="cols">${typesPanel()}${agePanel()}${largestPanel()}</div>`.s;
  let measure = 'count';
  const table = mountTable(box.querySelector('#b-type-table'), { columns: typeColumns(paintTypes(box, p, measure), measure), rows: typeRows(p), cls: 'types' });
  const offs = [table.destroy, mountSeg(box.querySelector('#b-measure'), (next) => {
    measure = next;
    const host = box.querySelector('#b-type-table');
    const rows = paintTypes(box, p, measure);
    offs[0]();
    offs[0] = mountTable(host, { columns: typeColumns(rows, measure), rows, cls: 'types' }).destroy;
  })];
  const ages = ageRows(p);
  box.querySelector('#b-age-chart').innerHTML = ageChart(ages).s;
  offs.push(moreButton(box, p.largest.length));
  offs.push(mountTable(box.querySelector('#b-age-table'), { columns: ageColumns(ages), rows: ages, cls: 'ages' }).destroy);
  offs.push(mountTable(box.querySelector('#b-large-table'), { columns: largeColumns(), rows: p.largest, cls: 'largest', empty: 'No transaction besides the coinbase' }).destroy);
  for (const id of Object.keys(csvOf)) offs.push(exportsOf(box, p, id));
  return () => offs.forEach((off) => off());
}

const waiting = html`<div class="comp-wait"><p class="src" role="status">Reading the coins this block spent…</p>${loadingState(520)}</div>`;

/** The tab's body; `load()` fetches once and fills it. Returns { load(), destroy() }. */
export function mountComposition(box, height, signal) {
  let request = null;
  let off = () => {};
  async function fill() {
    await stylesheet('composition.css');
    box.innerHTML = waiting.s;
    try {
      const p = await whenReady(`/api/block/${height}/profile`, signal);
      off = paint(box, p);
      box.closest('[role="tabpanel"]').classList.add('print-also');
    } catch (e) {
      if (e.name === 'AbortError') return;
      request = null;
      box.innerHTML = (e.status === 404
        ? emptyState({ title: 'Not available on this server', hint: 'This Abyss server does not serve block profiles.', height: 200 })
        : errorState({ error: e, height: 200 })).s;
    }
  }
  return { load: () => { request ||= fill(); return request; }, destroy: () => off() };
}
