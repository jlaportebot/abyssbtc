// The used addresses and the transactions of the wallet. Links open in a new tab: leaving the
// page would forget the key.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { addrHref, blockHref, mountTable, txLink } from '../lib/ui.js';
import { couldBeInside } from './wallet-inside.js';

const SHOWN_ADDRESSES = 100;
const ID_CHARS = 8;
const ADDRESS_CHARS = 12;
const INSIDE = html`<span class="badge">inside the wallet</span>`;

const badge = (x) => (x.pending ? html` <span class="badge warn">pending</span>`
  : x.scan.complete ? '' : html` <span class="badge warn">reading</span>`);

const height = (h) => (h == null ? '–' : html`<a href="${blockHref(h)}">${f.int(h)}</a>`);
const sats = (key, field, label) => ({ key, label: `${label} (${f.unitLabel()})`, num: true, value: (x) => x[field], cell: (x) => f.amount(x[field]) });
const column = (key, label, value, cell, cls) => ({ key, label, value, cell, num: true, cls });

const addressColumns = () => [
  { key: 'chain', label: 'Chain', cls: 'c-chain', value: (x) => x.chain, cell: (x) => x.chain },
  column('index', 'Index', (x) => x.index, (x) => f.int(x.index), 'c-index'),
  { key: 'address', label: 'Address', cls: 'c-addr', cell: (x) => html`<a class="mono" href="${addrHref(x.address)}" title="${x.address}">${f.short(x.address, ADDRESS_CHARS)}</a>${badge(x)}` },
  sats('balance', 'balance', 'Balance'),
  sats('funded', 'funded_sum', 'Received'),
  sats('spent', 'spent_sum', 'Spent'),
  column('txs', 'Txs', (x) => x.tx_count, (x) => f.int(x.tx_count)),
  column('first', 'First block', (x) => x.first_height, (x) => height(x.first_height)),
  column('last', 'Last block', (x) => x.last_height, (x) => height(x.last_height)),
];

const signedCell = (t) => html`<span class="${t.net < 0 ? 'neg' : 'pos'}">${f.signed(t.net)}</span>`;
const whereCell = (t, check) => {
  if (!couldBeInside(t)) return '';
  if (check.inside(t)) return INSIDE;
  return html`<span class="wl-check" data-check="${t.txid}"></span>`;
};

const txColumns = (check) => [
  { key: 'time', label: 'Time (UTC)', cls: 'c-time', value: (t) => t.time, cell: (t) => f.absTime(t.time).slice(0, -7) },
  { key: 'net', label: `Net (${f.unitLabel()})`, num: true, value: (t) => t.net, cell: signedCell },
  sats('funded', 'funded', 'Received'),
  sats('spent', 'spent', 'Spent'),
  column('block', 'Block', (t) => t.height, (t) => height(t.height)),
  { key: 'txid', label: 'Transaction', cls: 'c-txid', cell: (t) => txLink(t.txid, ID_CHARS) },
  { key: 'where', label: 'Note', cls: 'c-where', cell: (t) => whereCell(t, check) },
];

/** A mounted table that is repainted only when its rows change, keeping the focus on its head. */
function steadyTable(host, config) {
  let shown = JSON.stringify(config.rows);
  const table = mountTable(host, config);
  return {
    update(rows) {
      const next = JSON.stringify(rows);
      if (next === shown) return;
      shown = next;
      const sort = host.contains(document.activeElement) && document.activeElement.dataset.sort;
      table.update(rows);
      if (sort) host.querySelector(`button[data-sort="${sort}"]`)?.focus();
    },
    destroy: table.destroy,
  };
}

function addressTable(root) {
  const q = (s) => root.querySelector(s);
  const host = q('#wl-addresses');
  let all = [];
  let open = false;
  const rows = () => (q('#wl-funded-only').checked ? all.filter((x) => x.balance > 0) : all);
  const table = steadyTable(host, { columns: addressColumns(), rows: [], cls: 'wl-addr', empty: 'No address to list' });
  const say = () => {
    const n = rows().length;
    host.classList.toggle('wl-limit', !open);
    q('#wl-addr-count').textContent = `${f.int(n)} of ${f.int(all.length)} used addresses`;
    q('#wl-all').hidden = open || n <= SHOWN_ADDRESSES;
    q('#wl-all').textContent = `Show all ${f.int(n)}`;
  };
  const paint = () => { table.update(rows()); say(); };
  q('#wl-funded-only').addEventListener('change', paint);
  q('#wl-all').addEventListener('click', () => { open = true; say(); });
  return { update: (next) => { all = next; paint(); }, destroy: table.destroy };
}

const txCount = (a) => (a.transactions_total > a.transactions.length
  ? `The newest ${f.int(a.transactions.length)} of ${f.int(a.transactions_total)} are listed; the CSV export has all of them.`
  : `${f.int(a.transactions_total)} listed, newest first.`);

function txTable(root, check) {
  const host = root.querySelector('#wl-transactions');
  const table = steadyTable(host, { columns: txColumns(check), rows: [], cls: 'wl-tx', empty: 'No transaction yet', onSort: () => check.watch(host) });
  check.onKnown = (txid) => {
    const cell = host.querySelector(`[data-check="${txid}"]`);
    const row = cell && check.inside(table.rows.find((t) => t.txid === txid));
    if (row) cell.outerHTML = INSIDE.s;
  };
  table.rows = [];
  return {
    update(a) {
      table.rows = a.transactions;
      table.update(a.transactions);
      root.querySelector('#wl-tx-count').textContent = txCount(a);
      check.watch(host);
    },
    destroy: table.destroy,
  };
}

/** { update(answer), destroy() } over both tables of the frame. */
export function walletTables(root, check) {
  const addresses = addressTable(root);
  const txs = txTable(root, check);
  return {
    update(a) { addresses.update(a.addresses); txs.update(a); },
    destroy() { addresses.destroy(); txs.destroy(); },
  };
}
