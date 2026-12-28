// Turns the /api/trace fragments into component data, side-panel rows, legends and CSV.
import { html } from '../lib/html.js';
import { amount, exact, int, short, unitLabel } from '../lib/fmt.js';
import { unitShort } from '../lib/mapside.js';
import { kv, txLink, addrHref, blockHref, txHref, copyBtn } from '../lib/ui.js';
import { toCsv } from './model.js';

const SHORT_HASH = 4;

const pctText = (v) => `${(v * 100).toFixed(1)}%`;

/** What a reader can tell nodes apart by: the value of an unspent output, else a short hash. */
function naming(n) {
  if (n.kind === 'utxo' && n.value != null) {
    const label = unitShort(n.value);
    // On a narrow bubble the unit goes to a second line; it is never dropped.
    return { label, short: [label.replace(' ', '\n')], sub: 'unspent' };
  }
  const hash = n.txid || n.address;
  const amounts = n.value != null ? { sub: exact(n.value), inside: unitShort(n.value) } : { sub: '' };
  if (hash) return { label: short(hash, SHORT_HASH), short: hash.slice(-SHORT_HASH), ...amounts };
  return { label: n.label || `#${n.id}`, ...amounts };
}

/** A wire GraphNode as a component node. `known` keeps fields a later fragment leaves out. */
export function toNode(wire, known) {
  const n = { ...known, ...wire };
  for (const key of ['taint', 'cluster']) if (n[key] == null) n[key] = known?.[key] ?? null;
  const flags = (n.flags || []).join(' · ').replace('frontier', 'not followed further').replace(/_/g, ' ');
  // Elsewhere the amount is already the node's `sub`.
  const value = n.kind === 'utxo' && n.value != null ? exact(n.value) : '';
  return {
    ...n,
    ...naming(n),
    detail: [value, flags].filter(Boolean).join(' · '),
    href: n.txid ? txHref(n.txid) : n.address ? addrHref(n.address) : null,
  };
}

export const toLink = (e) => ({
  source: e.source, target: e.target, value: e.value, change: e.change,
  key: `${e.kind}:${e.vout}:${e.address ?? ''}`, wire: e,
});

/** A `graph` fragment as component data; fresh ids must continue the dense sequence. */
export function toPart(fragment, model) {
  const nodes = [...(fragment.nodes || [])].sort((a, b) => a.id - b.id)
    .map((n) => toNode(n, model.nodes[model.byId.get(n.id)]));
  return { nodes, links: (fragment.edges || []).map(toLink) };
}

const KIND_ITEMS = [['tx', 'Transaction'], ['utxo', 'Unspent output'], ['coinjoin', 'CoinJoin'],
  ['exchange', 'Exchange-like'], ['coinbase', 'Coinbase'], ['source', 'Traced transaction (ring)']];

/** Legend of each colour mode: 0 kind, 1 taint, 2 cluster. */
export function legendFor(mode, nodes) {
  if (mode === 1) {
    return [{ color: 'var(--g-tainted)', label: 'Fully from the source' }, { color: 'var(--g-neutral)', label: 'No share / unknown' }];
  }
  if (mode === 2) {
    const clusters = ['c1', 'c2', 'c3'].map((c, i) => ({ color: `var(--g-${c})`, label: ['Largest cluster', 'Second', 'Third'][i] }));
    return [...clusters, { color: 'var(--g-neutral)', label: 'Other / none' }];
  }
  const has = (flag) => nodes.some((n) => (n.flags || []).includes(flag));
  const shown = {
    tx: true, source: true, utxo: nodes.some((n) => n.kind === 'utxo'),
    coinjoin: has('coinjoin'), exchange: has('exchange_like'), coinbase: has('coinbase'),
  };
  return KIND_ITEMS.filter(([k]) => shown[k]).map(([k, label]) => ({ color: `var(--g-${k})`, label, mark: k === 'source' ? 'ring' : '' }));
}

const txRow = (n) => (n.txid ? html`${txLink(n.txid, 8)} ${copyBtn(n.txid)}` : null);

const help = html`<details class="ghelp"><summary class="btn" aria-label="Help">?</summary>
  <ul class="dim"><li>Drag the background to pan, scroll or pinch to zoom.</li>
  <li>Drag a node to pin it, double-click to release it.</li>
  <li>Keys: + − zoom, 0 fit, arrows pan, N / P step through nodes, Enter opens, Esc clears.</li></ul></details>`;

const KIND_NAMES = { tx: 'Transactions', utxo: 'Unspent outputs', address: 'Addresses', entity: 'Entities' };
const FLAG_ROWS = [['coinjoin', 'CoinJoins'], ['exchange_like', 'Exchange-like'], ['coinbase', 'Coinbase'], ['frontier', 'Not followed further']];

const flagged = (n, flag) => (n?.flags || []).includes(flag);
const sum = (list) => list.reduce((total, x) => total + (x.value || 0), 0);

/** The value of the flows drawn into nodes carrying `flag`. */
const into = (model, flag) => sum(model.links.filter((l) => flagged(model.nodes[l.to], flag)));

/** Figures of the graph shown. No sum here counts an outpoint twice. */
export function summarize(model) {
  const kinds = new Map();
  for (const n of model.nodes) kinds.set(n.kind, (kinds.get(n.kind) || 0) + 1);
  const flags = FLAG_ROWS.map(([flag, label]) => [label, model.nodes.filter((n) => flagged(n, flag)).length]);
  let largest = null;
  for (const l of model.links) if (!largest || l.value > largest.value) largest = l;
  return {
    kinds: [...kinds],
    flags: flags.filter(([, count]) => count),
    traced: model.nodes.find((n) => flagged(n, 'source'))?.value ?? null,
    unspent: sum(model.nodes.filter((n) => n.kind === 'utxo')),
    coinjoin: into(model, 'coinjoin'),
    exchange: into(model, 'exchange_like'),
    largest,
  };
}

/** The value figures with the one line that says what each counts. */
const FIGURES = [
  ['traced', 'Traced transaction', 'The total of its outputs.'],
  ['unspent', 'Reached, still unspent', 'Unspent outputs drawn here. It can exceed the traced value: it includes coins from other inputs that joined on the way.'],
  ['coinjoin', 'Into coinjoins', 'Flows drawn into coinjoin transactions, which are not followed further.'],
  ['exchange', 'Into exchange-like', 'Flows drawn into transactions with more than 100 inputs or outputs.'],
];

const money = (sats) => html`<span class="num">${amount(sats)}</span> ${unitLabel()}`;

function figures(totals) {
  return html`<dl class="gfigures">${FIGURES.map(([key, label, counts]) => html`<div data-figure="${key}" data-sats="${totals[key] ?? ''}">
    <dt>${label}</dt><dd>${totals[key] == null ? '–' : money(totals[key])}</dd><dd class="dim">${counts}</dd></div>`)}</dl>`;
}

function overview(model) {
  const totals = summarize(model);
  const { kinds, flags, largest } = totals;
  const end = (i) => model.nodes[i].label;
  return html`<div class="ghead"><h3>Summary</h3>${help}</div>${figures(totals)}${kv([
    ...kinds.map(([kind, count]) => [KIND_NAMES[kind] || kind, int(count)]),
    ...flags.map(([label, count]) => [label, int(count)]),
    ['Flows', int(model.links.length)],
    ['Largest flow', largest ? html`${money(largest.value)}<br><span class="dim">${end(largest.from)} → ${end(largest.to)}</span>` : null],
  ])}<p class="dim">Select a node for its details.</p>`;
}

/** The summary as CSV: one row per figure shown. */
export function summaryCsv(model, partial) {
  const totals = summarize(model);
  return toCsv(['figure', 'value', 'unit'], [
    ...FIGURES.map(([key, label]) => [label, totals[key], 'sats']),
    ...totals.kinds.map(([kind, count]) => [KIND_NAMES[kind] || kind, count, 'count']),
    ...totals.flags.map(([label, count]) => [label, count, 'count']),
    ['Flows', model.links.length, 'count'],
    ['Largest flow', totals.largest?.value, 'sats'],
    ...(partial ? [[partial, '', '']] : []),
  ]);
}

function nodeDetails(n, root) {
  return html`<div class="ghead"><h3>${n.kind} #${n.id}</h3>${help}</div>${kv([
    ['Txid', txRow(n)],
    ['Address', n.address ? html`<a class="mono" href="${addrHref(n.address)}" title="${n.address}">${short(n.address, 10)}</a>` : null],
    ['Value', n.value != null ? money(n.value) : null],
    ['Height', n.height != null ? html`<a href="${blockHref(n.height)}">${int(n.height)}</a>` : null],
    ['Flags', n.flags && n.flags.length ? n.flags.map((x) => (x === 'frontier' ? 'not followed further' : x.replace(/_/g, ' '))).join(', ') : null],
    ['Cluster', n.cluster != null ? `#${n.cluster}` : null],
    ['Taint', n.taint != null ? pctText(n.taint) : null],
  ])}<p class="glinks">${n.txid ? html`<a class="btn" href="${txHref(n.txid)}">Open transaction</a>
    ${n.txid !== root ? html`<a class="btn" href="/trace/${n.txid}">Trace from here</a>` : ''}` : ''}
    ${n.address ? html`<a class="btn" href="${addrHref(n.address)}">Open address</a>` : ''}</p>`;
}

/** The selected node's details, or a summary of the whole graph. */
export const sidePanel = (n, root, model) => (n ? nodeDetails(n, root) : overview(model));

export function nodesCsv(model) {
  return toCsv(
    ['id', 'kind', 'txid', 'address', 'value_sats', 'height', 'flags', 'cluster', 'taint'],
    model.nodes.map((n) => [n.id, n.kind, n.txid, n.address, n.value, n.height, (n.flags || []).join(' '), n.cluster, n.taint]),
  );
}

export function edgesCsv(model) {
  return toCsv(
    ['source', 'target', 'value_sats', 'kind', 'vout', 'address', 'change'],
    model.links.map(({ wire: e }) => [e.source, e.target, e.value, e.kind, e.vout, e.address, e.change ? 1 : 0]),
  );
}
