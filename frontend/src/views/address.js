// Address page: header, scan status, KPI row and the four tabs. The tabs share one store.
import { html, raw } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { kpiGrid, scriptBadge, skelBlock, blockHref, txHref } from '../lib/ui.js';
import { entityHeader, exportMenu, mountExport, tabs, mountTabs, activeTab } from '../lib/frame.js';
import { labelChips, sanctionedEntry, sanctionBanner } from '../lib/labels.js';
import { download } from '../lib/export.js';
import { onVisible } from '../lib/visible.js';
import { createStore, addrUrl, txsUrl } from './address-store.js';
import * as overview from './address-overview.js';

const TABS = [['overview', 'Overview'], ['visualize', 'Visualize'], ['exposure', 'Exposure'], ['data', 'Data']];
const LAZY_TABS = {
  visualize: () => import('./address-map.js'),
  exposure: () => import('./address-exposure.js'),
  data: () => import('./address-data.js'),
};
const PERCENT = 100;
/** The most waiting transactions the server resolves for one address (docs/API.md). */
const MEMPOOL_RESOLVED = 100;

/** What the unconfirmed figures leave out, or '' when they cover everything. */
function mempoolNote({ complete, tx_count: waiting }) {
  if (complete !== false) return '';
  const counted = waiting > MEMPOOL_RESOLVED
    ? `Newest ${MEMPOOL_RESOLVED} of ${f.int(waiting)} waiting transactions counted`
    : `Not all ${f.int(waiting)} waiting transactions could be read`;
  return `${counted}: the unconfirmed amounts and rows leave the others out.`;
}

/** "so far" marks a figure read from an unfinished scan, "behind the list" one the rows have passed. */
function soFar(store, text) {
  const mark = store.behind ? 'behind the list' : !store.scan.complete && 'so far';
  return mark ? html`<span class="sofar">${mark}</span> ${text}` : text;
}

const behindLine = (store) => (store.behind ? html`<span class="warnline" id="a-behind">The list holds rows that the figures above it do not count yet.</span>` : '');

const mempoolLine = (note) => (note ? html`<span class="warnline" id="a-mempool-note">${note}</span>` : '');

function statusLine(store) {
  return html`${scanLine(store)} ${behindLine(store)} ${mempoolLine(mempoolNote(store.info.mempool))}`;
}

function scanLine(store) {
  const s = store.scan;
  if (s.complete) return html`<span class="dim">Complete history${s.as_of_height ? html` as of block <a class="num" href="${blockHref(s.as_of_height)}">${f.int(s.as_of_height)}</a>` : ''}</span>`;
  const share = s.total_heights ? (s.scanned_heights / s.total_heights) * PERCENT : 0;
  return html`<span class="scanbar" aria-hidden="true"><i style="width:${share.toFixed(1)}%"></i></span>
    <span class="num">Scanning history: ${f.int(s.scanned_heights)} of ${f.int(s.total_heights)} heights (${share.toFixed(0)} %)</span>
    <span class="dim">figures below are not final</span>`;
}

const pendingSub = (value, sign) => (value ? html`<span class="num">${sign}${f.amount(value)}</span> unconfirmed` : null);

function activity(store, firstTime) {
  const { info, rows } = store;
  const first = info.first_seen_height;
  const since = first == null ? '' : html`first <a class="num" href="${blockHref(first)}">${f.int(first)}</a>${firstTime ? html` · ${f.absTime(firstTime).slice(0, 10)}` : ''}`;
  return {
    label: 'Last activity', id: 'k-last',
    value: rows.length ? (rows[0].time ? f.time(rows[0].time) : 'unconfirmed') : '–',
    sub: soFar(store, since),
  };
}

function kpis(store, firstTime) {
  const { confirmed: c, mempool: m } = store.info;
  const unit = f.unitLabel();
  return kpiGrid([
    { label: `Balance (${unit})`, id: 'k-balance', value: f.amount(c.balance), sub: soFar(store, pendingSub(m.balance, m.balance > 0 ? '+' : '') || 'confirmed') },
    { label: `Received (${unit})`, id: 'k-received', value: f.amount(c.funded_sum), sub: soFar(store, pendingSub(m.funded_sum, '+') || 'all outputs paid to it') },
    { label: `Sent (${unit})`, id: 'k-sent', value: f.amount(c.spent_sum), sub: soFar(store, pendingSub(m.spent_sum, '+') || 'all outputs it spent') },
    { label: 'Transactions', id: 'k-txs', value: f.int(c.tx_count), sub: soFar(store, m.tx_count ? `${f.int(m.tx_count)} unconfirmed` : 'confirmed') },
    { label: 'Unspent outputs', id: 'k-utxos', value: f.int(c.funded_count - c.spent_count), sub: soFar(store, `of ${f.int(c.funded_count)} received`) },
    activity(store, firstTime),
  ]);
}

const traceButton = (rows) => (rows.length
  ? html`<a class="btn" id="a-trace" href="/trace/${rows[0].txid}" title="Trace the newest transaction of this address">Trace latest tx</a>`
  : '');

function exportItems(address) {
  const api_ = addrUrl(address);
  return [
    { kind: 'csv', label: 'History CSV', href: `${api_}/txs.csv`, filename: `${address}-txs.csv` },
    { kind: 'csv', label: 'UTXOs CSV', href: `${api_}/utxos.csv`, filename: `${address}-utxos.csv` },
    { kind: 'json', label: 'Summary JSON', key: 'summary' },
    { kind: 'print' },
  ];
}

function header(info, rows) {
  const labels = info.labels || [];
  return entityHeader({
    type: 'Address',
    id: html`<span class="ent-id" id="a-id">${info.address}</span>`,
    copy: info.address,
    chips: html`${scriptBadge(info.script_type)}${labels.length ? html`<span class="labels" id="a-labels">${labelChips(labels)}</span>` : ''}`,
    actions: html`${traceButton(rows)}${exportMenu(exportItems(info.address))}`,
  });
}

function banner(labels) {
  const entry = labels && sanctionedEntry(labels);
  return entry ? html`<div id="a-banner">${sanctionBanner([entry])}</div>` : '';
}

const tabBody = (id) => html`<div id="a-${id}" class="tabbody">${id === 'overview' ? overview.render() : skelBlock(420)}</div>`;

/** The summary as shown, with how final it is. */
function summaryJson(store, firstTime) {
  return JSON.stringify({
    ...store.info, scan: store.scan, first_seen_time: firstTime || undefined,
    last_activity_time: store.rows[0]?.time, unit_note: 'amounts are satoshis', mempool_note: mempoolNote(store.info.mempool) || undefined,
  }, null, 2);
}

/** Loads a tab's module when it is first shown and keeps it until the page goes. */
function tabMounter(root, store, ctx) {
  const mounted = new Map();
  async function show(id) {
    if (mounted.has(id)) { mounted.get(id)?.shown?.(); return; }
    mounted.set(id, null);
    const box = root.querySelector(`#a-${id}`);
    const module = id === 'overview' ? overview : await LAZY_TABS[id]().catch((e) => {
      box.textContent = `Could not load this tab: ${e.message}`;
      mounted.delete(id);
      return null;
    });
    if (!module || ctx.signal.aborted) return;
    if (id !== 'overview') box.innerHTML = module.render(store).s;
    mounted.set(id, module.mount(box, store, ctx));
  }
  return { show, destroy: () => mounted.forEach((tab) => tab?.destroy()) };
}

/** Keeps the header parts that live data changes: KPIs, status and the first-seen date. */
function headPainter(root, store, ctx) {
  let firstTime = 0;
  const paint = () => {
    root.querySelector('#a-kpi').innerHTML = kpis(store, firstTime).s;
    root.querySelector('#a-status').innerHTML = statusLine(store).s;
    root.querySelector('#a-status').dataset.complete = String(store.scan.complete);
  };
  const first = store.info.first_seen_height;
  if (first != null) {
    api.get(`/api/block/${first}`, { signal: ctx.signal })
      .then((b) => { firstTime = b.time; paint(); })
      .catch((e) => { if (e.name !== 'AbortError') console.warn('first block', e.message); });
  }
  return { paint, firstTime: () => firstTime };
}

export default {
  urls: ([a]) => ({ addr: addrUrl(a), txs: txsUrl(a) }),
  title: (d) => `Address ${f.short(d.addr.address, 6)}`,
  skeleton: () => html`<div class="skel-page">${skelBlock(34)}${skelBlock(70)}${skelBlock(420)}</div>`,
  render: (d, _p, ctx) => {
    const store = createStore(d.addr.address, d, ctx.signal);
    return html`${header(d.addr, store.rows)}${banner(d.addr.labels)}
      <div id="a-status" class="statusline" role="status" data-complete="${store.scan.complete}">${statusLine(store)}</div>
      <div id="a-kpi">${kpis(store, 0)}</div>
      ${tabs({ items: TABS.map(([id, label]) => ({ id, label, body: tabBody(id) })), active: activeTab(ctx.query, TABS.map(([id]) => id)) })}`;
  },
  mount(root, d, _params, ctx) {
    const store = createStore(d.addr.address, d, ctx.signal);
    const head = headPainter(root, store, ctx);
    const views = tabMounter(root, store, ctx);
    const offs = [
      store.subscribe((what) => { if (what !== 'rows' || !store.scan.complete) head.paint(); }),
      mountTabs(root, views.show),
      mountExport(root.querySelector('.eh'), {
        summary: () => download(`${store.address}-summary.json`, summaryJson(store, head.firstTime()), 'application/json'),
      }),
      onVisible('tip', () => { if (store.scan.complete) store.refresh(); }),
      () => { views.destroy(); store.close(); },
    ];
    views.show(root.querySelector('[role="tab"][aria-selected="true"]').dataset.tab);
    store.follow();
    return () => offs.forEach((off) => off());
  },
};
