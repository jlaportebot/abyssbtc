// "Position in the mempool" of an unconfirmed transaction: the rate the projection takes it at,
// where that puts it, and its unconfirmed ancestors and descendants.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, txLink, dataTable } from '../lib/ui.js';

/** Rates closer than the two decimals shown are the same rate. */
const SAME_RATE = 0.005;
/** Boxes of one column of the drawing; the table below it has them all. */
const DRAWN = 6;
const ID_CHARS = 6;
const ORDINAL = { 2: '2nd', 3: '3rd' };

/** The projected block in words; `block` counts from 0 and is absent beyond the projected ones. */
export function blockWords(block) {
  if (block == null) return 'beyond the projected blocks';
  if (block === 0) return 'in the next block';
  return `about the ${ORDINAL[block + 1] || `${block + 1}th`} block`;
}

/** Why the effective rate differs from the transaction's own, in a sentence. */
export function why(own, m) {
  const gap = m.effective_fee_rate - own;
  if (gap > SAME_RATE) {
    return m.descendants.count ? 'Higher than its own rate because a child pays for it: a miner gets the child’s fee only by mining both.'
      : 'Higher than its own rate because it is taken together with its package.';
  }
  if (gap < -SAME_RATE) return 'Lower than its own rate because it pays for its unconfirmed parents, which pay less: it can only be mined with them or after them.';
  return m.package_total ? 'The same as its own rate: its package does not change where it stands.' : 'The same as its own rate: nothing unconfirmed hangs on it.';
}

const fact = (label, value, unit = '') => html`<div class="pos-fact"><span class="k">${label}</span><span class="v num">${value}${unit ? html` <span class="unit">${unit}</span>` : ''}</span></div>`;

const box = (row) => html`<a class="pkg-node" href="/tx/${row.txid}" title="${row.txid}"><span class="mono">${f.short(row.txid, ID_CHARS)}</span><span class="num">${f.rate(row.fee_rate)} sat/vB</span></a>`;

function column(title, rows, total) {
  const shown = rows.slice(0, DRAWN);
  const more = total - shown.length;
  return html`<div class="pkg-col"><h3>${title}</h3>${shown.length ? shown.map(box) : html`<span class="dim">none</span>`}${more > 0 ? html`<span class="dim">+${f.int(more)} more</span>` : ''}</div>`;
}

function drawing(t, m) {
  const of = (relation) => m.package.filter((r) => r.relation === relation);
  return html`<div class="pkg" role="group" aria-label="Package: ${f.int(m.ancestors.count)} ancestors, ${f.int(m.descendants.count)} descendants">
    ${column('Ancestors', of('ancestor'), m.ancestors.count)}<span class="pkg-arrow" aria-hidden="true">→</span>
    <div class="pkg-col"><h3>This one</h3><span class="pkg-node self"><span class="mono">${f.short(t.txid, ID_CHARS)}</span><span class="num">${f.rate(t.fee_rate)} sat/vB</span></span></div>
    <span class="pkg-arrow" aria-hidden="true">→</span>${column('Descendants', of('descendant'), m.descendants.count)}</div>`;
}

const columns = () => [
  { key: 'txid', label: 'Transaction', cell: (r) => txLink(r.txid, ID_CHARS) },
  { key: 'relation', label: 'Relation', cell: (r) => r.relation },
  { key: 'fee', label: `Fee (${f.unitLabel()})`, num: true, cell: (r) => f.amount(r.fee) },
  { key: 'vsize', label: 'vsize (vB)', num: true, cell: (r) => f.int(r.vsize) },
  { key: 'rate', label: 'Own rate (sat/vB)', num: true, cell: (r) => f.rate(r.fee_rate) },
];

const totals = (name, s) => `${name}: ${f.int(s.count)}, ${f.int(s.vsize)} vB, ${f.exact(s.fees)} in fees`;

function packagePart(t, m) {
  if (!m.package_total) return html`<p class="src">No unconfirmed parent or child.</p>`;
  const cut = m.package_total > m.package.length ? ` The first ${f.int(m.package.length)} of ${f.int(m.package_total)} are listed.` : '';
  return html`${drawing(t, m)}<p class="src">${totals('Ancestors', m.ancestors)} · ${totals('Descendants', m.descendants)}.${cut}</p>
    ${dataTable({ columns: columns(), rows: m.package, cls: 'pkg-table' })}`;
}

/** The panel of a transaction that has `mempool`; '' otherwise. */
export function positionPanel(t) {
  const m = t.mempool;
  if (!m || t.status.confirmed) return '';
  const body = html`<div id="t-position" data-block="${m.block == null ? '' : m.block + 1}">
    <div class="pos-facts">${fact('Own fee rate', f.rate(t.fee_rate), 'sat/vB')}${fact('Effective fee rate', f.rate(m.effective_fee_rate), 'sat/vB')}
      ${fact('Expected', blockWords(m.block))}${fact('Picked before it', m.vsize_ahead == null ? '–' : f.int(m.vsize_ahead), m.vsize_ahead == null ? '' : 'vB')}</div>
    <p class="pos-why">${why(t.fee_rate, m)} <span class="dim">A projection of the mempool as it is now, not a time.</span></p>
    ${packagePart(t, m)}</div>`;
  return panel({ title: 'Position in the mempool', how: 'method-effective-rate', body });
}
