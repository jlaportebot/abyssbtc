import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { VList, PRINT_ROWS } from '../lib/vlist.js';
import { txHref, skelBlock, panel } from '../lib/ui.js';
import { tabs, mountTabs, activeTab, mountExport } from '../lib/frame.js';
import { onVisible } from '../lib/visible.js';
import { downloadCanvas } from '../lib/export.js';
import { mountAudit } from './blockaudit.js';
import { header, kpis, overview, confirmations } from './block-summary.js';
import { visualize, mountVisualize, gridCaption } from './block-visualize.js';
import { mountComposition } from './block-composition.js';
import { printLoaders } from '../lib/print.js';

const PER_PAGE = 100;
const ROW_H = 30;
const SKELETON_ROWS = 10;
/** How long a block without statistics waits before it asks again. */
const STATS_RETRY_MS = 2000;
const TABS = ['overview', 'visualize', 'composition', 'data'];

const enc = encodeURIComponent;
const txsUrl = (id, page) => `/api/block/${enc(id)}/txs?page=${page}&per_page=${PER_PAGE}`;

function txRow(t, i) {
  return html`<div class="vr" style="height:${ROW_H}px">
    <span class="dim num c-idx">${f.int(i)}</span>
    <a class="mono c-id" href="${txHref(t.txid)}" title="${t.txid}">${f.short(t.txid, 12)}${t.coinbase ? html` <span class="tag">coinbase</span>` : ''}</a>
    <span class="num r c-rate">${t.fee_rate == null ? '–' : f.rate(t.fee_rate)}</span>
    <span class="num r c-fee hide-sm">${t.fee == null ? '–' : f.amount(t.fee)}</span>
    <span class="num r c-vs hide-sm">${f.int(t.vsize)}</span>
    <span class="num r c-out">${f.amount(t.value_out)}</span>
    <span class="num r c-io">${t.n_in}→${t.n_out}</span>
  </div>`;
}

const placeholder = html`<div class="vr dim" style="height:${ROW_H}px"><span class="c-idx"></span><span class="c-id">…</span></div>`;

const txTable = (total) => panel({
  title: html`Transactions <span class="dim num">${f.int(total)}</span>`,
  flush: true,
  body: html`<div class="vh"><span class="c-idx">#</span><span class="c-id">Txid</span><span class="r c-rate">sat/vB</span><span class="r c-fee hide-sm">Fee (${f.unitLabel()})</span><span class="r c-vs hide-sm">vsize</span><span class="r c-out">Output (${f.unitLabel()})</span><span class="r c-io">In→out</span></div>
    <div class="vlist" id="b-list"></div>`,
});

// Paged transaction list; `onPage` runs for every page that arrives.
function txList(root, d, id, ctx, onPage) {
  const pages = new Map([[0, d.txs.txs]]);
  const loading = new Map();
  let list = null;
  function load(p) {
    if (pages.has(p)) return null;
    if (loading.has(p)) return loading.get(p);
    const request = api.get(txsUrl(id, p), { signal: ctx.signal })
      .then((r) => { pages.set(p, r.txs); list.refresh(); onPage(r.txs); })
      .catch((e) => { if (e.name !== 'AbortError') console.warn('block txs', e.message); })
      .finally(() => loading.delete(p));
    loading.set(p, request);
    return request;
  }
  const row = (i) => {
    const t = pages.get(Math.floor(i / PER_PAGE))?.[i % PER_PAGE];
    return t ? txRow(t, i) : placeholder;
  };
  const onRange = (s, e) => {
    for (let p = Math.floor(s / PER_PAGE); p <= Math.floor((e - 1) / PER_PAGE); p++) load(p);
  };
  list = new VList(root.querySelector('#b-list'), { rowH: ROW_H, total: d.txs.total, row, onRange });
  list.loadForPrint = () => Promise.all(Array.from({ length: Math.ceil(Math.min(d.txs.total, PRINT_ROWS) / PER_PAGE) }, (_, p) => load(p)));
  return list;
}

const fetchBlock = (id, ctx) => api.get(`/api/block/${enc(id)}`, { signal: ctx.signal, force: true });

const warnStats = (e) => { if (e.name !== 'AbortError') console.warn('block stats', e.message); };

/** Puts a newer summary of the block in the places that show its statistics. */
function repaintStats(root, b) {
  const sum = root.querySelector('#b-sum');
  if (!sum) return;
  root.querySelector('#b-kpi').outerHTML = kpis(b).s;
  const map = root.querySelector('.b-mini');
  sum.outerHTML = overview(b).s;
  root.querySelector('.b-mini').replaceWith(map);
  root.querySelector('#b-grid-cap').textContent = gridCaption(b);
}

// A not-exact summary comes from Core's whole-number rates. Once a resolved tx page
// arrives, refetch the block once to show the exact numbers.
function exactRefresher(root, d, id, ctx) {
  let exact = d.block.stats?.exact ?? false;
  return (txs) => {
    if (exact || !txs.some((t) => t.fee != null)) return;
    exact = true;
    fetchBlock(id, ctx).then((b) => repaintStats(root, b)).catch(warnStats);
  };
}

/** A block without statistics asks again by itself, after a moment and then on each new tip,
 *  until it has them. Returns the cleanup. */
function awaitStats(root, block, id, ctx, onStats) {
  if (block.stats) return () => {};
  let offTip = () => {};
  const ask = () => fetchBlock(id, ctx).then((b) => {
    if (!b.stats || block.stats || ctx.signal.aborted) return;
    Object.assign(block, b);
    offTip();
    repaintStats(root, b);
    onStats();
  }).catch(warnStats);
  const timer = setTimeout(ask, STATS_RETRY_MS);
  offTip = onVisible('tip', ask);
  return () => { clearTimeout(timer); offTip(); };
}

const tabItems = (d) => [
  { id: 'overview', label: 'Overview', body: overview(d.block) },
  { id: 'visualize', label: 'Visualize', body: visualize(d.block) },
  { id: 'composition', label: 'Composition', body: html`<div id="b-comp"></div>` },
  { id: 'data', label: 'Data', body: txTable(d.txs.total) },
];

export default {
  urls: ([id]) => ({ block: `/api/block/${enc(id)}`, txs: txsUrl(id, 0) }),
  title: (d) => `Block ${f.int(d.block.height)}`,
  skeleton: () => html`<div class="skel-page">${skelBlock(34)}${skelBlock(70)}${skelBlock(SKELETON_ROWS * ROW_H)}</div>`,
  render: (d, _p, ctx) => html`${header(d.block)}${kpis(d.block)}
    ${tabs({ items: tabItems(d), active: activeTab(ctx.query, TABS) })}`,
  mount(root, d, [id], ctx) {
    const viz = mountVisualize(root, id, ctx);
    const list = txList(root, d, id, ctx, exactRefresher(root, d, id, ctx));
    const audit = mountAudit(root, d.block, ctx, viz.panel, viz.pack);
    const composition = mountComposition(root.querySelector('#b-comp'), d.block.height, ctx.signal);
    const show = (tab) => { if (tab === 'composition') composition.load(); };
    show(activeTab(ctx.query, TABS));
    printLoaders.add(composition.load);
    const offs = [
      onVisible('tip', () => { root.querySelector('#b-conf').textContent = confirmations(d.block); }),
      mountTabs(root, show),
      mountExport(root.querySelector('.eh'), { png: () => downloadCanvas(viz.canvas, `block-${d.block.height}.png`, getComputedStyle(document.body).backgroundColor) }),
      audit.destroy,
      awaitStats(root, d.block, id, ctx, audit.refresh),
    ];
    return () => {
      printLoaders.delete(composition.load);
      offs.forEach((off) => off());
      list.destroy(); viz.destroy(); composition.destroy();
    };
  },
};
