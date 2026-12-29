// Text and tables around the address map: the coverage line, the reconciliation with the totals,
// the selected counterparty and the columns of the counterparty table.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { addrHref, kv, fullHash } from '../lib/ui.js';
import { labelChips } from '../lib/labels.js';
import { spentWith } from '../lib/flowview.js';

const PARTNERS_SHOWN = 8;
const PERCENT = 100;

const PLACEHOLDERS = {
  '~others': 'Counterparties beyond the largest ones, summed.',
  '~filtered': 'Counterparties your filters hide, summed so the picture still adds up.',
  '~coinbase': 'Newly created coins: block rewards paid to this address.',
  '~unattributed-in': 'Received through coinjoins or from scripts without an address, so no sender can be named.',
  '~unattributed-out': 'Sent through coinjoins or to scripts without an address, so no receiver can be named.',
};

/** What exactly the map covers, in one paragraph. */
export function coverText(flows, total, hopInfo = null) {
  const unit = f.unitLabel();
  const n = f.int(flows.txs);
  const scope = !flows.scan.complete ? `the newest ${n} transactions; the history is still being read, so there may be more`
    : flows.txs >= total ? `all ${n} transactions` : `the newest ${n} of ${f.int(total)} transactions`;
  const progress = flows.complete ? '' : ` ${f.int(flows.resolved)} of ${f.int(flows.txs)} read so far.`;
  let hopLine = '';
  if (hopInfo && hopInfo.depth !== 1) {
    const target = hopInfo.depth === 0 ? '∞' : f.int(hopInfo.depth);
    const state = hopInfo.running ? ', expanding…' : hopInfo.stopped ? ', stopped early' : '';
    hopLine = `Depth ${target} (hop ${f.int(hopInfo.reached)}${state}): ${f.int(hopInfo.expanded)} wallets expanded · ${f.int(hopInfo.wallets)} addresses · ${f.int(hopInfo.flows)} flows. `;
    if (hopInfo.unread) hopLine += `${f.int(hopInfo.unread)} wallets could not be read and are missing. `;
    if (hopInfo.partial) hopLine += `${f.int(hopInfo.partial)} wallets are still being scanned, so some of their payments may be missing. `;
  }
  return `${hopLine}Covers ${scope}.${progress} Received ${f.amount(flows.received)}, sent ${f.amount(flows.sent)}, fees ${f.amount(flows.fees)} ${unit}. `
    + 'Amounts are net per transaction: change coming back counts in neither, so they can be smaller than the totals above.';
}

/** Letters for the groups with at least two listed members: group id -> "A", "B"… */
export function groupNames(counterparties) {
  const size = new Map();
  for (const c of counterparties) size.set(c.group, (size.get(c.group) || 0) + 1);
  const shared = [...size].filter(([, n]) => n > 1).map(([g]) => g);
  const letter = (i) => (i < 26 ? String.fromCharCode(65 + i) : `${i + 1}`);
  return new Map(shared.map((g, i) => [g, letter(i)]));
}

const nameOf = (c) => c.labels[0]?.name || f.short(c.address, 8);
const peerButton = (address, text) => html`<button type="button" class="linkish mono" data-peer="${address}" title="${address}">${text}</button>`;

export function peerColumns(groups, numbers) {
  const money = (v) => (v ? f.amount(v) : html`<span class="faint">0</span>`);
  const unit = f.unitLabel();
  return [
    { key: 'n', label: '#', num: true, value: (c) => numbers().get(c.address), cell: (c) => f.int(numbers().get(c.address)) },
    { key: 'peer', label: 'Counterparty', cls: 'c-peer', value: (c) => nameOf(c).toLowerCase(), cell: (c) => html`${peerButton(c.address, f.short(c.address, 8))} ${labelChips(c.labels.slice(0, 1))}${c.change ? html` <span class="tag" title="most of what was sent here looks like change">change</span>` : ''}` },
    { key: 'received', label: `Received ${unit}`, num: true, value: (c) => c.received_from, cell: (c) => money(c.received_from) },
    { key: 'sent', label: `Sent ${unit}`, num: true, value: (c) => c.sent_to, cell: (c) => money(c.sent_to) },
    { key: 'total', label: `Both ${unit}`, num: true, sm: true, value: (c) => c.received_from + c.sent_to, cell: (c) => f.amount(c.received_from + c.sent_to) },
    { key: 'txs', label: 'Txs', num: true, sm: true, value: (c) => c.txs, cell: (c) => f.int(c.txs) },
    { key: 'first', label: 'First', num: true, sm: true, value: (c) => c.first_time, cell: (c) => f.date(c.first_time) },
    { key: 'last', label: 'Last', num: true, sm: true, value: (c) => c.last_time, cell: (c) => f.date(c.last_time) },
    { key: 'group', label: 'Spent together', num: true, sm: true, value: (c) => groups().get(c.group), cell: (c) => (groups().has(c.group) ? html`group ${groups().get(c.group)}` : '') },
  ];
}

/** While transactions are still being read, the totals are partial and say so. */
const soFar = (flows) => (flows.complete ? ''
  : html`<tr><td colspan="3" id="m-sofar">so far, ${f.int(flows.resolved)} of ${f.int(flows.txs)} transactions</td></tr>`);

function addsUp(flows, rows, dir) {
  const column = (name, hiddenBy) => html`<th class="r">${name}${dir === hiddenBy ? html`<small> not drawn</small>` : ''}</th>`;
  const head = html`<tr><th>Adds up to</th>${column('Received', 'sent')}${column('Sent', 'received')}</tr>`;
  const line = ([label, a, b]) => html`<tr><td>${label}</td><td class="r num">${f.amount(a)}</td><td class="r num">${f.amount(b)}</td></tr>`;
  return html`<table class="t recon"><thead>${head}</thead><tbody>${rows.filter(([, a, b]) => a || b).map(line)}
    <tr class="sum"><td>Total ${f.unitLabel()}</td><td class="r num" id="m-received">${f.amount(flows.received)}</td><td class="r num" id="m-sent">${f.amount(flows.sent)}</td></tr>${soFar(flows)}</tbody></table>`;
}

const share = (part, whole) => (whole && part ? html` <span class="dim">${((part / whole) * PERCENT).toFixed(1)} %</span>` : '');

function partners(flows, address) {
  const list = spentWith(flows, address);
  if (!list.length) return '';
  const names = new Map(flows.counterparties.map((c) => [c.address, nameOf(c)]));
  const capped = flows.links_total > flows.links.length ? html`<p class="caption">The server lists ${f.int(flows.links.length)} of ${f.int(flows.links_total)} pairs.</p>` : '';
  return html`<h3>Spent together with ${f.int(list.length)}</h3>
    <ul class="rows">${list.slice(0, PARTNERS_SHOWN).map((p) => html`<li><span class="grow">${peerButton(p.address, names.get(p.address) ?? f.short(p.address, 8))}</span><span class="num dim">${f.int(p.txs)} tx</span></li>`)}</ul>
    <p class="caption">Their coins were inputs of one transaction, which usually means one owner.</p>${capped}`;
}

function peerDetail(flows, c) {
  const isDirect = !c.hop || c.hop === 1;
  return html`<h3>${isDirect ? 'Selected counterparty' : `Selected wallet (hop ${f.int(c.hop)})`}</h3><div class="peerhead">${labelChips(c.labels || [])}<div>${fullHash(c.address, addrHref(c.address))}</div></div>
    ${kv([
    ['Hop depth', c.hop > 1 ? f.int(c.hop) : null],
    [`Received from`, html`<span class="num">${f.amount(c.received_from)}</span>${isDirect ? share(c.received_from, flows.received) : ''}`],
    [`Sent to`, html`<span class="num">${f.amount(c.sent_to)}</span>${isDirect ? share(c.sent_to, flows.sent) : ''}`],
    ['Transactions', f.int(c.txs)],
    ['First', c.first_time ? f.absTime(c.first_time).slice(0, 16) : null],
    ['Last', c.last_time ? f.absTime(c.last_time).slice(0, 16) : null],
    ['Change', c.change ? 'Most of what was sent here looks like change.' : null],
  ])}<p><a class="btn" id="m-open" href="${addrHref(c.address)}">Open this address</a></p>${isDirect ? partners(flows, c.address) : ''}`;
}

function detail(flows, view, selected, extraPeers) {
  const peer = view.counterparties.find((c) => c.address === selected)
    || extraPeers?.find((c) => c.address === selected);
  if (peer) return peerDetail(flows, peer);
  if (PLACEHOLDERS[selected]) return html`<h3>Selected</h3><p>${PLACEHOLDERS[selected]}</p>`;
  return html`<p class="caption">Select a bubble or a row for details. Double click, or Enter, opens that address.</p>`;
}

/** The side panel: what the picture adds up to, then the selection. */
export const sidePanel = (flows, view, rows, selected, dir, extraPeers = null) => html`${addsUp(flows, rows, dir)}<div id="m-detail">${detail(flows, view, selected, extraPeers)}</div>`;
