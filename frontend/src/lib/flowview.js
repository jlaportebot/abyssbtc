// What the address map and its table show of an AddressFlows answer: filtering that keeps every
// sat accounted for, the reconciliation with the totals, and the CSV of the rows on screen.
import { toCsv } from './export.js';

const sum = (items, key) => items.reduce((total, c) => total + c[key], 0);

/** The counterparty as the direction filter sees it: the other side counts as zero. */
const oneSide = (c, dir) => ({
  ...c,
  received_from: dir === 'sent' ? 0 : c.received_from,
  sent_to: dir === 'received' ? 0 : c.sent_to,
});

/** `flows` with the filters applied. Amounts hidden by a filter move into `filtered`. */
export function filterFlows(flows, { dir = 'both', min = 0, hideChange = false } = {}) {
  const sided = flows.counterparties.map((c) => oneSide(c, dir)).filter((c) => c.received_from + c.sent_to > 0);
  const keeps = (c) => c.received_from + c.sent_to >= min && !(hideChange && c.change);
  const shown = sided.filter(keeps);
  const hidden = sided.filter((c) => !keeps(c));
  return {
    ...flows,
    received: dir === 'sent' ? 0 : flows.received,
    sent: dir === 'received' ? 0 : flows.sent,
    counterparties: shown,
    others: oneSide(flows.others, dir),
    coinbase: dir === 'sent' ? 0 : flows.coinbase,
    unattributed: { received: dir === 'sent' ? 0 : flows.unattributed.received, sent: dir === 'received' ? 0 : flows.unattributed.sent },
    filtered: { count: hidden.length, received_from: sum(hidden, 'received_from'), sent_to: sum(hidden, 'sent_to') },
  };
}

/** Rows [label, received, sent] that add up to the totals of `flows`; `view` is its filtered form. */
export function reconcile(flows, view) {
  const listed = sum(view.counterparties, 'received_from');
  const paid = sum(view.counterparties, 'sent_to');
  return [
    ['Listed counterparties', listed, paid],
    ['Hidden by filters', sum(flows.counterparties, 'received_from') - listed, sum(flows.counterparties, 'sent_to') - paid],
    [`Smaller counterparties (${flows.others.count})`, flows.others.received_from, flows.others.sent_to],
    ['Newly mined', flows.coinbase, 0],
    ['Unattributed', flows.unattributed.received, flows.unattributed.sent],
  ];
}

/** The counterparties co-spent with `address`, most shared transactions first. */
export const spentWith = (flows, address) => flows.links
  .filter((l) => l.a === address || l.b === address)
  .map((l) => ({ address: l.a === address ? l.b : l.a, txs: l.txs }))
  .sort((a, b) => b.txs - a.txs);

const HEADER = ['address', 'label', 'label_category', 'script_type', 'received_from_sats', 'sent_to_sats',
  'txs', 'first_time_unix', 'first_time_utc', 'last_time_unix', 'last_time_utc', 'spent_together_group', 'change'];

const isoTime = (t) => (t == null ? '' : new Date(t * 1000).toISOString());

/** The table's rows as CSV, in the order given. */
export const counterpartiesCsv = (rows) => toCsv(HEADER, rows.map((c) => [
  c.address, c.labels.map((l) => l.name).join('; '), c.labels.map((l) => l.category).join('; '), c.script_type,
  c.received_from, c.sent_to, c.txs, c.first_time, isoTime(c.first_time), c.last_time, isoTime(c.last_time), c.group, c.change ? 1 : 0,
]));
