// What a wallet holds: the figures, the balance over time and the two chains. The frame is painted
// before the first answer, with dashes, so that nothing moves when it arrives.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { copyBtn, howLink, kpiGrid, panel } from '../lib/ui.js';
import { exportMenu, tabs } from '../lib/frame.js';
import { createChart } from '../lib/chart.js';
import { prefs } from '../lib/prefs.js';

const SATS_PER_BTC = 1e8;
const BTC_PLACES = 8;
const CHAIN_NAMES = { receive: 'Receive', change: 'Change' };
const CHAIN_BRANCH = { receive: 0, change: 1 };
const SCRIPT_FROM = { key: 'as the key says', request: 'as chosen', history: 'the one with history' };

const stillRead = (a) => a.addresses.filter((x) => !x.scan.complete).length;

/** The sentence above the figures. */
export function statusText(a) {
  if (a.complete) return `Complete as of block ${f.int(a.height)}, mined ${f.absTime(a.time)}.`;
  return `Still reading: ${f.int(stillRead(a))} of the ${f.int(a.addresses.length)} addresses found so far are not read to the end. The figures are partial.`;
}

const noteLine = (a) => html`Script type <b>${a.script}</b> (${SCRIPT_FROM[a.script_from]}) · key fingerprint <span class="mono">${a.fingerprint}</span> · depth ${a.depth} · gap limit ${a.gap}${(a.other_scripts || []).map(
  (s) => html` · also has history as ${s} <button type="button" class="btn" data-script="${s}">Show ${s}</button>`)}`;

function figures(a) {
  const t = a?.totals;
  const sats = (v) => (t ? f.amount(v) : '–');
  const count = (v) => (t ? f.int(v) : '–');
  const unit = f.unitLabel();
  const partial = a && !a.complete ? 'partial: still reading' : '';
  return kpiGrid([
    { label: 'Balance', value: sats(t?.balance), unit, sub: partial || (a ? `as of block ${f.int(a.height)}` : ' '), id: 'wl-balance' },
    { label: 'Received', value: sats(t?.funded_sum), unit, sub: 'change included', id: 'wl-funded' },
    { label: 'Spent', value: sats(t?.spent_sum), unit, sub: 'change included', id: 'wl-spent' },
    { label: 'Transactions', value: count(t?.tx_count), sub: 'confirmed', id: 'wl-txs' },
    { label: 'Used addresses', value: count(t?.used_addresses), sub: a ? pendingNote(a) : ' ', id: 'wl-used' },
  ]);
}

function pendingNote(a) {
  const n = a.addresses.filter((x) => x.pending).length;
  return n ? `${f.int(n)} only in the mempool` : 'receive and change';
}

const indexRange = (c) => `0–${f.int(c.scanned - 1)}`;

function chain(c) {
  const used = c.used ? html`${f.int(c.used)} used, highest index ${f.int(c.last_used)}` : 'none used';
  return html`<section class="wl-chain" data-chain="${c.chain}"><h3>${CHAIN_NAMES[c.chain]} <span class="dim">m/${CHAIN_BRANCH[c.chain]}</span></h3>
    <p class="dim">Next unused address, index ${f.int(c.next_unused)}</p>
    <p class="wl-next"><span class="mono">${c.next_address}</span> ${copyBtn(c.next_address)}</p>
    <p class="src">${used}. Looked at indices ${indexRange(c)}.</p></section>`;
}

const noChain = (name) => html`<section class="wl-chain"><h3>${CHAIN_NAMES[name]}</h3><p class="dim">Next unused address</p><p class="wl-next">–</p><p class="src">–</p></section>`;

const chartControls = () => exportMenu([{ kind: 'png', label: 'PNG', key: 'chart-png' }, { kind: 'csv', label: 'CSV', key: 'chart-csv' }]);

const tabItems = () => [
  { id: 'addresses', label: 'Addresses', body: panel({ flush: true, body: html`<div class="toolbar wl-tools"><label class="filter"><input type="checkbox" id="wl-funded-only"> With balance only</label><span class="src" id="wl-addr-count"></span></div><div id="wl-addresses"></div><p class="wl-more"><button type="button" class="btn" id="wl-all" hidden></button></p>` }) },
  { id: 'transactions', label: 'Transactions', body: panel({ flush: true, body: html`<p class="src wl-tools" id="wl-tx-count"></p><div id="wl-transactions"></div>` }) },
  { id: 'map', label: 'Map', body: panel({ title: 'Addresses by balance', body: html`<div id="wl-map" class="bubbles"></div><p class="src">One bubble per address that holds something. Click opens the address in a new tab; n and p step through them, Enter opens.</p>` }) },
];

export const frame = (tab) => html`<p class="src wl-status" id="wl-status" role="status">Asking…</p>
  <p class="src" id="wl-note">&nbsp;</p><div id="wl-sum">${figures(null)}</div>
  <div class="cols wl-cols">${panel({ title: 'Balance over time', unit: f.unitLabel(), cls: 'c8', how: 'method-wallet', controls: chartControls(), body: html`<canvas class="chart" id="wl-chart"></canvas>` })}
  ${panel({ title: 'Chains', cls: 'c4', body: html`<div id="wl-chains">${noChain('receive')}${noChain('change')}</div>` })}</div>
  ${tabs({ items: tabItems(), active: tab })}`;

const SCRIPTS = ['p2wpkh', 'p2tr', 'p2sh-p2wpkh', 'p2pkh'];
const MAX_GAP = 100;

/** Nothing was ever paid to the key: there is nothing to draw, only what to try. */
export const unused = (a) => a.complete && !a.addresses.length;

const looked = (c) => `${c.chain} indices ${indexRange(c)}`;

const otherScripts = (a) => (a.script_from === 'key' ? '' : html`<li>Another script type: ${SCRIPTS.filter((s) => s !== a.script).map(
  (s) => html`<button type="button" class="btn" data-script="${s}">${s}</button> `)}</li>`);

const nextAddress = (c) => html`<li>${CHAIN_NAMES[c.chain]}, index ${f.int(c.next_unused)}: <span class="mono">${c.next_address}</span> ${copyBtn(c.next_address)}</li>`;

/** The whole report of a key nothing was ever paid to. */
export const emptyReport = (a, past) => panel({ cls: 'wl-none', body: html`<h2>No address of this key ${past ? 'had been used by then' : 'has been used'}</h2>
  <p>${statusText(a)} Looked at ${a.script} addresses (${SCRIPT_FROM[a.script_from]}), ${a.chains.map(looked).join(' and ')}, with a gap limit of ${a.gap}.</p>
  <h3>To try</h3><ul>${otherScripts(a)}${a.gap < MAX_GAP ? html`<li>A higher gap limit, under Options, if addresses were skipped.</li>` : ''}</ul>
  <h3>Next unused addresses${past ? ', as of now' : ''}</h3><ul>${a.chains.map(nextAddress)}</ul>` });

const AS_OF_NOW = '<p class="src" id="wl-chains-now">As of now, not of the date above: they name addresses nobody has used yet.</p>';

export function paintFigures(host, a, past) {
  host.querySelector('#wl-status').textContent = statusText(a);
  host.querySelector('#wl-note').innerHTML = noteLine(a).s;
  host.querySelector('#wl-sum').innerHTML = figures(a).s;
  const chains = host.querySelector('#wl-chains');
  const markup = (past ? AS_OF_NOW : '') + a.chains.map(chain).join('');
  // Unchanged chains keep the focus on their copy buttons.
  if (chains.dataset.shown !== markup) { chains.innerHTML = markup; chains.dataset.shown = markup; }
}

const trimmed = (btc) => btc.toFixed(BTC_PLACES).replace(/\.?0+$/, '');

/** Times ascending (header times are not), one more point at the block the answer is for. */
function series(a) {
  const xs = [];
  const ys = [];
  const scale = prefs.unit === 'btc' ? SATS_PER_BTC : 1;
  for (const p of a.balance_history) {
    xs.push(Math.max(p.time, xs.at(-1) ?? p.time));
    ys.push(p.balance / scale);
  }
  if (xs.length && a.time > xs.at(-1)) { xs.push(a.time); ys.push(ys.at(-1)); }
  return { xs, ys };
}

/** { update(answer), png(), csv(), destroy() } */
export function balanceChart(canvas) {
  const unit = f.unitLabel();
  const fmt = (v) => (v == null ? '–' : prefs.unit === 'btc' ? trimmed(v) : f.int(v));
  const chart = createChart(canvas, { x: 'time', y: { fmt, zero: true }, emptyText: 'No balance yet', series: [{ label: `Balance (${unit})`, color: '--accent', kind: 'step', csv: `balance_${unit.toLowerCase()}` }] });
  let points = 0;
  let height = 0;
  return {
    update(a) {
      const { xs, ys } = series(a);
      points = a.balance_history.length;
      height = a.height;
      chart.setData(xs, [ys]);
    },
    png: () => chart.exportPng(`abyss-wallet-balance-h${height}.png`),
    csv: () => chart.exportCsv(`abyss-wallet-balance-h${height}.csv`, (i) => i < points),
    destroy: () => chart.destroy(),
  };
}
