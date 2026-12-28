// /transfers: the large transfers of the newest blocks and of the mempool, live, as a table or as
// bubbles. Rows that arrive while the reader is at the list wait behind a button.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { panel, txLink, blockHref, mountTable, bar, skelBlock, howLink } from '../lib/ui.js';
import { seg, mountSeg, tabs, mountTabs, activeTab, exportMenu, mountExport } from '../lib/frame.js';
import { onVisible } from '../lib/visible.js';
import { download, toCsv } from '../lib/export.js';
import { stylesheet } from '../lib/css.js';
import { mountMap } from './transfers-map.js';

await stylesheet('transfers.css');

const SATS_PER_BTC = 1e8;
const LIMIT = 200;
/** The order of the server, which the table starts with. */
const NEWEST_FIRST = { key: 'age', dir: -1 };
/** Seconds added to an unconfirmed row's time when sorting, more than any block time. */
const AHEAD_OF_BLOCKS = 1e11;
const UPPER_LIMIT = 'includes change: what goes back to the sender is known once it is mined';
const REFRESH_MIN_MS = 4000;
const TXID_CHARS = 8;
const PRESETS = [100, 500, 1000, 10000];
const DEFAULT_BTC = 100;
/** Table rows shown at first, and added by each "Show more". */
const PAGE_ROWS = { phone: 25, desk: 50 };
const pageRows = () => (matchMedia('(max-width: 760px)').matches ? PAGE_ROWS.phone : PAGE_ROWS.desk);
/** The server takes no smaller minimum than 1 BTC. */
const MIN_BTC = 1;
const MAX_BTC = 21e6;
const SCOPES = [['all', 'All'], ['mempool', 'Unconfirmed'], ['blocks', 'In blocks']];
const TABS = ['table', 'visual'];

export function readQuery(query) {
  const min = Number(query.get('min'));
  const scope = query.get('scope');
  return {
    min: min >= MIN_BTC && min <= MAX_BTC ? min : DEFAULT_BTC,
    scope: SCOPES.some(([id]) => id === scope) ? scope : 'all',
  };
}

const listUrl = ({ min, scope }) => `/api/transfers?min_value=${Math.round(min * SATS_PER_BTC)}&scope=${scope}&limit=${LIMIT}`;

const controls = ({ min, scope }) => html`<div class="toolbar tr-controls">
  <span class="tr-label">Moved at least</span>
  ${seg({ id: 'tr-min', label: 'Minimum moved, BTC', options: PRESETS.map((v) => [String(v), `${f.int(v)} BTC`]), value: String(min) })}
  <form id="tr-own" class="inline-form" novalidate><label class="filter">or<input id="tr-typed" type="number" min="${MIN_BTC}" step="any" inputmode="decimal" aria-label="Minimum moved in BTC" value="${PRESETS.includes(min) ? '' : min}">BTC</label><button class="btn">Set</button></form>
  ${seg({ id: 'tr-scope', label: 'Where', options: SCOPES, value: scope })}
  <span class="tr-error" id="tr-error" role="alert"></span></div>`;

const state = (t) => (t.height == null
  ? html`<span class="badge warn">unconfirmed</span>`
  : html`<a class="badge" href="${blockHref(t.height)}">block ${f.int(t.height)}</a>`);

/** An unconfirmed transaction's change is not told apart yet: its "moved" is at most this. */
const isUpperLimit = (t) => t.height == null;

const movedCell = (t, largest) => html`${isUpperLimit(t) ? html`<span title="${UPPER_LIMIT}">≤ ${f.amount(t.moved)}</span>` : f.amount(t.moved)}${bar(t.moved / largest)}`;

/** Newest first, as the server lists them: what waits comes before any block, whose time may be later. */
const recency = (t) => (isUpperLimit(t) ? AHEAD_OF_BLOCKS : 0) + t.time;

const column = (key, label, value, cell) => ({ key, label, value, cell, num: true });
function columns(rows) {
  const largest = Math.max(1, ...rows.map((t) => t.moved));
  return [
    { key: 'txid', label: 'Transaction', cell: (t) => txLink(t.txid, TXID_CHARS) },
    column('moved', `Moved (${f.unitLabel()})`, (t) => t.moved, (t) => movedCell(t, largest)),
    column('out', `Total out (${f.unitLabel()})`, (t) => t.value_out, (t) => f.amount(t.value_out)),
    column('rate', 'Fee rate (sat/vB)', (t) => t.fee_rate, (t) => f.rate(t.fee_rate)),
    column('age', 'Age', recency, (t) => f.time(t.time)),
    { key: 'state', label: 'State', cell: state },
  ];
}
const SORT_NAMES = { moved: 'moved', out: 'total out', rate: 'fee rate', age: 'age' };

const sortValue = { moved: (t) => t.moved, out: (t) => t.value_out, rate: (t) => t.fee_rate, age: recency };

/** The listed rows in the table's order, which is what the exports hold. */
export const sorted = (rows, { key, dir }) => rows.slice().sort((a, b) => (sortValue[key](a) - sortValue[key](b)) * dir);

const HEADER = ['txid', 'moved_sats', 'moved_is_upper_limit', 'value_out_sats', 'to_self_sats', 'fee_sats', 'fee_rate_sat_vb', 'vsize_vb', 'time_unix', 'height'];
const csvRow = (t) => [t.txid, t.moved, isUpperLimit(t), t.value_out, t.to_self, t.fee, t.fee_rate, t.vsize, t.time, t.height];

const MEANING = 'Moved is what a transaction pays to scripts it does not spend from. For unconfirmed rows that part is not known yet, so their “moved” still includes the change.';

function page(d, ctx) {
  const chosen = readQuery(ctx.query);
  const body = {
    table: panel({ flush: true, cls: 'tr-panel', body: html`<div id="tr-table"></div><p class="tr-rest"><button type="button" class="btn" id="tr-more" hidden></button></p>` }),
    visual: panel({ title: 'Transfers as bubbles', body: html`<div id="tr-map" class="bubbles"></div><p class="src">Click a bubble to open its transaction; n and p step through them, Enter opens.</p>` }),
  };
  return html`<header class="eh"><h1>Large transfers</h1><div class="eh-actions">${howLink('method-moved')}${exportMenu([{ kind: 'csv' }, { kind: 'json' }])}</div></header>
    <p class="tr-meaning">${MEANING}</p>${controls(chosen)}
    <div class="tr-status"><p class="src" id="tr-cap" role="status">&nbsp;</p><button type="button" class="btn" id="tr-new" hidden></button></div>
    ${tabs({ items: [{ id: 'table', label: 'Table', body: body.table }, { id: 'visual', label: 'Visual', body: body.visual }], active: activeTab(ctx.query, TABS) })}`;
}

function caption(d, shown, sort) {
  const blocks = d.scope === 'mempool' ? '' : `Blocks ${f.int(d.blocks_from)}–${f.int(d.blocks_to)}, ${f.int(d.blocks_known)} of ${f.int(d.blocks_to - d.blocks_from + 1)} read, at most 20 per block. `;
  const full = shown === LIMIT ? `The newest ${f.int(LIMIT)} are listed.` : `${f.int(shown)} listed.`;
  const byAge = sort.key === NEWEST_FIRST.key && sort.dir === NEWEST_FIRST.dir;
  const order = byAge ? '' : ` Sorted by ${SORT_NAMES[sort.key]}${sort.dir > 0 ? `, ${sort.key === 'age' ? 'oldest' : 'smallest'} first,` : ''} among the ${f.int(shown)} listed.`;
  return `${blocks}${full}${order}`;
}

const emptyText = (d) => `No transfer of at least ${f.int(d.min_value / SATS_PER_BTC)} BTC ${d.scope === 'mempool' ? 'is waiting' : 'found'}`;

class Transfers {
  constructor(root, data, ctx) {
    Object.assign(this, { root, ctx, data, held: null, sort: NEWEST_FIRST, chosen: readQuery(ctx.query), fetchedAt: performance.now(), request: 0 });
  }

  $(selector) {
    return this.root.querySelector(selector);
  }

  paint(data) {
    this.data = data;
    this.held = null;
    this.$('#tr-new').hidden = true;
    this.say();
    this.table?.destroy();
    const onSort = (sort) => this.resort(sort);
    this.table = mountTable(this.$('#tr-table'), { columns: columns(data.transfers), rows: this.page(), sort: this.sort, empty: emptyText(data), onSort });
    this.offerMore();
    this.map.update(data.transfers);
  }

  /** The rows the table holds: the first of all the listed ones in its order. */
  page() {
    return sorted(this.data.transfers, this.sort).slice(0, this.limit);
  }

  offerMore() {
    const left = this.data.transfers.length - this.limit;
    const button = this.$('#tr-more');
    button.hidden = left <= 0;
    button.textContent = `Show more (${f.int(left)} left)`;
  }

  /** A new order picks its rows from all of them, not only from those on screen. */
  resort(sort) {
    this.sort = sort;
    this.table.update(this.page());
    this.$(`#tr-table button[data-sort="${sort.key}"]`)?.focus();
    this.say();
  }

  more() {
    this.limit += pageRows();
    this.table.update(this.page());
    this.offerMore();
  }

  say() {
    this.$('#tr-cap').textContent = caption(this.data, this.data.transfers.length, this.sort);
  }

  /** The reader is at the list: the pointer or the focus is in it, or it is scrolled into. */
  reading() {
    const list = this.$('#tp-table').hidden ? this.$('#tr-map') : this.$('#tr-table');
    return list.matches(':hover') || list.contains(document.activeElement) || list.getBoundingClientRect().top < 0;
  }

  /** New rows are shown at once, or offered when showing them would move what is being read. */
  offer(data) {
    const known = new Set(this.data.transfers.map((t) => `${t.txid}:${t.height ?? ''}`));
    const fresh = data.transfers.filter((t) => !known.has(`${t.txid}:${t.height ?? ''}`)).length;
    if (!fresh || !this.reading()) { this.paint(data); return; }
    this.held = data;
    const button = this.$('#tr-new');
    button.textContent = `Show ${f.int(fresh)} new`;
    button.hidden = false;
  }

  async load(live) {
    const request = ++this.request;
    this.fetchedAt = performance.now();
    try {
      const data = await api.get(listUrl(this.chosen), { signal: this.ctx.signal, force: true });
      if (request !== this.request) return;
      if (live) this.offer(data);
      else this.paint(data);
    } catch (e) {
      if (e.name !== 'AbortError') this.$('#tr-cap').textContent = `Transfers unavailable: ${e.message}`;
    }
  }

  choose(change) {
    Object.assign(this.chosen, change);
    const url = new URL(location.href);
    url.searchParams.set('min', this.chosen.min);
    url.searchParams.set('scope', this.chosen.scope);
    history.replaceState(history.state, '', url.pathname + url.search);
    this.$('#tr-error').textContent = '';
    this.$('#tr-min').querySelectorAll('button').forEach((b) => b.setAttribute('aria-pressed', Number(b.dataset.v) === this.chosen.min));
    this.load(false);
  }

  typed(ev) {
    ev.preventDefault();
    const min = Number(this.$('#tr-typed').value);
    if (min >= MIN_BTC && min <= MAX_BTC) { this.choose({ min }); return; }
    this.$('#tr-error').textContent = `Type ${MIN_BTC} BTC or more.`;
  }

  save(kind) {
    const rows = sorted(this.data.transfers, this.sort);
    const name = `transfers-${this.chosen.scope}.${kind}`;
    if (kind === 'csv') download(name, toCsv(HEADER, rows.map(csvRow)), 'text/csv');
    else download(name, JSON.stringify(rows.map((t) => ({ ...t, moved_is_upper_limit: isUpperLimit(t) })), null, 2), 'application/json');
  }

  live() {
    if (performance.now() - this.fetchedAt >= REFRESH_MIN_MS) this.load(true);
  }

  start() {
    this.limit = pageRows();
    this.map = mountMap(this.$('#tr-map'));
    this.$('#tr-more').addEventListener('click', () => this.more());
    this.paint(this.data);
    this.map.show(!this.$('#tp-visual').hidden);
    const own = this.$('#tr-own');
    const submit = (ev) => this.typed(ev);
    own.addEventListener('submit', submit);
    this.$('#tr-new').addEventListener('click', () => this.paint(this.held));
    const offs = [
      mountSeg(this.$('#tr-min'), (v) => { this.$('#tr-typed').value = ''; this.choose({ min: Number(v) }); }),
      mountSeg(this.$('#tr-scope'), (scope) => this.choose({ scope })),
      mountExport(this.$('.eh'), { csv: () => this.save('csv'), json: () => this.save('json') }),
      mountTabs(this.root, (tab) => this.map.show(tab === 'visual')),
      onVisible('mempool', () => this.live()),
      onVisible('block', () => this.load(true)),
    ];
    return () => { offs.forEach((off) => off()); own.removeEventListener('submit', submit); this.table.destroy(); this.map.destroy(); };
  }
}

export default {
  urls: (_p, query) => ({ list: listUrl(readQuery(query)) }),
  title: () => 'Large transfers',
  skeleton: () => html`<div class="skel-page">${skelBlock(34)}${skelBlock(80)}${skelBlock(400)}</div>`,
  render: ({ list }, _p, ctx) => page(list, ctx),
  mount: (root, { list }, _p, ctx) => new Transfers(root, list, ctx).start(),
};
