// /labels: search the labelled addresses and see which files the labels come from.
import { html } from '../lib/html.js';
import { navigate } from '../lib/router.js';
import * as api from '../lib/api.js';
import { labelChips, CATEGORIES } from '../lib/labels.js';
import { errorPanel, panel, skelBlock } from '../lib/ui.js';
import { exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv } from '../lib/export.js';
import { absTime, int } from '../lib/fmt.js';
import { stylesheet } from '../lib/css.js';

await stylesheet('labels.css');

const PER_PAGE = 50;
const DEBOUNCE_MS = 250;
const FILTERS = ['q', 'category', 'source'];

const pager = (id, page, off, text) => html`<button class="btn" id="${id}" type="button" data-page="${page}" ${off ? 'disabled' : ''}>${text}</button>`;
const pageOf = (query) => Math.max(0, parseInt(query.get('page'), 10) || 0);
const pageHref = (query) => (query.toString() ? `/labels?${query}` : '/labels');
const catName = (c) => c.replace('_', ' ');

function apiUrl(query) {
  const out = new URLSearchParams({ page: pageOf(query), per_page: PER_PAGE });
  for (const k of FILTERS) if (query.get(k)) out.set(k, query.get(k));
  return `/api/labels?${out}`;
}

const row = (it) => html`<tr><td class="wrapping" data-label="Address"><a class="mono" href="/address/${encodeURIComponent(it.address)}">${it.address}</a></td>
  <td data-label="Labels"><span class="labels">${labelChips(it.labels)}</span></td>
  <td class="wrapping" data-label="Source">${[...new Set(it.labels.map((l) => l.source))].join(', ')}</td></tr>`;

function results(found, page) {
  const last = (page + 1) * PER_PAGE >= found.total;
  const table = html`<table class="t cards" id="l-results"><thead><tr><th>Address</th><th>Labels</th><th>Source</th></tr></thead><tbody>${found.items.map(row)}</tbody></table>`;
  return html`<p class="src" id="l-total">${int(found.total)} labelled addresses</p>
    ${found.items.length ? table : html`<p class="dim">No labelled address matches.</p>`}
    <div class="label-toolbar">${pager('l-prev', page - 1, page === 0, 'Prev')}${pager('l-next', page + 1, last, 'Next')}</div>`;
}

function toolbar(sources, query) {
  const [q, category, source] = FILTERS.map((k) => query.get(k) || '');
  const buttons = ['', ...CATEGORIES].map((c) => html`<button type="button" data-cat="${c || 'All'}" aria-pressed="${String(c === category)}">${c ? catName(c) : 'All'}</button>`);
  const options = sources.map((s) => html`<option value="${s.name}" ${s.name === source ? 'selected' : ''}>${s.name}</option>`);
  return html`<div class="label-toolbar">
    <input id="l-q" type="search" placeholder="Label name or address" aria-label="Label name or address" value="${q}">
    <select id="l-src" aria-label="Label source"><option value="">All sources</option>${options}</select></div>
    <div class="seg wrap-seg" id="l-cats" role="group" aria-label="Category">${buttons}</div>`;
}

function sourceRow(s) {
  const errors = s.errors || [];
  const skipped = s.skipped || errors.length
    ? html`<details><summary>${int(s.skipped || errors.length)} skipped lines</summary>${errors.map((e) => html`<div>${e}</div>`)}</details>`
    : 'none';
  const counts = Object.entries(s.categories).map(([c, n]) => `${catName(c)} ${int(n)}`).join(', ');
  return html`<tr class="l-source" data-source="${s.name}"><td class="wrapping" data-label="Source"><b>${s.name}</b><div class="dim">${s.title || ''}</div></td>
    <td class="wrapping mono" data-label="File">${s.file || 'built in'}</td>
    <td class="wrapping" data-label="Addresses">${int(s.addresses)}<div class="dim">${counts}</div></td>
    <td class="wrapping" data-label="Loaded">${absTime(s.loaded_at)}</td>
    <td class="wrapping" data-label="Errors">${skipped}</td></tr>`;
}

const sourceTable = (sources) => (sources.length
  ? html`<table class="t cards" id="l-sources"><thead><tr><th>Source</th><th>File</th><th>Addresses</th><th>Loaded</th><th>Errors</th></tr></thead><tbody>${sources.map(sourceRow)}</tbody></table>`
  : html`<p class="dim" id="l-sources">No label files are loaded.</p>`);

/** One line per label, of the addresses on screen. */
function exportPage(kind, found) {
  const rows = found.items.flatMap((it) => it.labels.map((l) => ({ address: it.address, name: l.name, category: l.category, source: l.source })));
  if (kind === 'json') download('abyss-labels.json', `${JSON.stringify(rows, null, 2)}\n`);
  else download('abyss-labels.csv', toCsv(['address', 'name', 'category', 'source'], rows.map((r) => Object.values(r))));
}

/** Applies a filter in place, so that the search box keeps its focus. */
function filters(root, s, signal) {
  const body = root.querySelector('#l-body');
  let timer = 0;
  let ctrl = null;
  const apply = async (key, value) => {
    clearTimeout(timer);
    if (value) s.params.set(key, value); else s.params.delete(key);
    s.params.delete('page');
    ctrl?.abort();
    ctrl = new AbortController();
    const stop = ctrl.signal;
    try {
      const found = await api.get(apiUrl(s.params), { signal: stop });
      if (stop.aborted) return;
      s.found = found;
      body.innerHTML = results(found, 0).s;
    } catch (e) {
      if (stop.aborted) return;
      body.innerHTML = errorPanel(e).s;
    }
    history.replaceState(history.state, '', pageHref(s.params));
  };
  signal.addEventListener('abort', () => { clearTimeout(timer); ctrl?.abort(); }, { once: true });
  const later = (q) => { clearTimeout(timer); timer = setTimeout(apply, DEBOUNCE_MS, 'q', q); };
  return { apply, later };
}

function onPage(s, ev) {
  const btn = ev.target.closest('[data-page]');
  if (!btn) return;
  const next = new URLSearchParams(s.params);
  next.set('page', btn.dataset.page);
  navigate(pageHref(next));
}

function wire(root, apply, later) {
  const input = root.querySelector('#l-q');
  input.addEventListener('input', () => later(input.value));
  input.addEventListener('keydown', (ev) => { if (ev.key === 'Enter') apply('q', input.value); });
  root.querySelector('#l-src').addEventListener('change', (ev) => apply('source', ev.target.value));
  const cats = root.querySelector('#l-cats');
  cats.addEventListener('click', (ev) => {
    const btn = ev.target.closest('[data-cat]');
    if (!btn) return;
    for (const b of cats.children) b.setAttribute('aria-pressed', String(b === btn));
    apply('category', btn.dataset.cat === 'All' ? '' : btn.dataset.cat);
  });
}

export default {
  urls: (_, query) => ({ labels: apiUrl(query), sources: '/api/labels/sources' }),
  title: () => 'Labels',
  skeleton: () => skelBlock(120),
  render: ({ labels, sources }, _p, { query }) => html`<header class="eh"><h1>Labels</h1></header>
    <p class="src">Labels come from files this server loaded: sanctions lists, exchange and mining pool lists, and the operator's own notes. Each one is a claim made by that file, not something the blockchain proves.</p>
    ${panel({ title: 'Labelled addresses', controls: exportMenu([{ kind: 'csv' }, { kind: 'json' }]), id: 'l-box', body: html`${toolbar(sources, query)}<div id="l-body">${results(labels, pageOf(query))}</div>` })}
    ${panel({ title: 'Sources', id: 'l-src-box', body: sourceTable(sources) })}`,
  mount(root, { labels }, _p, { query, signal }) {
    const s = { params: new URLSearchParams(query), found: labels };
    const { apply, later } = filters(root, s, signal);
    wire(root, apply, later);
    root.querySelector('#l-body').addEventListener('click', (ev) => onPage(s, ev));
    return mountExport(root.querySelector('#l-box'), { csv: () => exportPage('csv', s.found), json: () => exportPage('json', s.found) });
  },
};
