import { html, raw } from './html.js';
import { short, amount, int } from './fmt.js';

const enc = encodeURIComponent;
export const blockHref = (id) => `/block/${enc(id)}`;
export const txHref = (id) => `/tx/${enc(id)}`;
export const addrHref = (a) => `/address/${enc(a)}`;

export const copyBtn = (text) => html`<button class="copy" type="button" data-copy="${text}" aria-label="Copy">copy</button>`;

export function hashLink(href, id, n = 10) {
  return html`<a class="mono" href="${href}" title="${id}">${short(id, n)}</a>`;
}
export const txLink = (id, n) => hashLink(txHref(id), id, n);
export const fullHash = (id, href) => html`<span class="hash mono">${href ? html`<a href="${href}">${id}</a>` : id}</span> ${copyBtn(id)}`;

export function scriptBadge(t) {
  const type = t || 'unknown';
  return html`<span class="st st-${type.replace(/[^a-z0-9_]/g, '')}">${type}</span>`;
}

export function addrCell(address, scriptType, hex) {
  if (address) return html`<a class="mono addr" href="${addrHref(address)}" title="${address}">${short(address, 12)}</a>`;
  if (scriptType === 'op_return') return html`<span class="mono dim">OP_RETURN${hex ? html` <span class="faint">${short(hex, 10)}</span>` : ''}</span>`;
  return html`<span class="mono dim">${hex ? short(hex, 12) : 'non-standard'}</span>`;
}

export const amt = (sats) => html`<span class="num">${amount(sats)}</span>`;

/** Definition grid; rows are [label, value, {wide}]; a null value drops the row.
 *  kv([['Size', '1 MB'], ['Hash', hash, { wide: true }]]) */
export function kv(rows) {
  const out = rows.filter((r) => r[1] != null).map(([k, v, o]) => html`<div class="${o && o.wide ? 'kv wide' : 'kv'}"><dt>${k}</dt><dd>${v}</dd></div>`);
  return html`<dl class="kvgrid">${out}</dl>`;
}

export const skelBlock = (h, w = '100%') => raw(`<div class="skel" style="height:${h}px;width:${w}"></div>`);
export const skelRows = (n, h = 28) => raw(Array.from({ length: n }, () => `<div class="skel row" style="height:${h}px"></div>`).join(''));

const ELSEWHERE = html`<a href="/blocks">Latest blocks</a> · <a href="/search">Search</a>`;
const noRetry = (e) => e?.status === 404 || e?.status === 400 || e?.code === 'bad_request';
const errorAction = (e) => (noRetry(e) ? ELSEWHERE : html`<a href="">Retry</a>`);
export const errorPanel = (e) => html`<div class="panel err"><h2>${e.status === 404 ? 'Not found' : 'Error'}</h2><p class="dim">${e.message || String(e)}</p><p>${errorAction(e)}</p></div>`;

/* States keep a fixed height so the page does not move when data replaces them. */
const stateBox = (title, hint, height, extra = '') => html`<div class="state" style="min-height:${height}px"><b>${title}</b>${hint ? html`<span>${hint}</span>` : ''}${extra}</div>`;
/** emptyState({ title: 'No UTXOs', hint: 'Nothing unspent.', height: 160 }) */
export const emptyState = ({ title, hint, height = 120 }) => stateBox(title, hint, height);
/** errorState({ error, height: 160 }); the Retry link reloads the route. */
export const errorState = ({ error, height = 120 }) => stateBox('Could not load', error.message || String(error), height, errorAction(error));
/** What a bubble picture says until its first frame; 0 = how many is not known yet. */
export const layingOutText = (n) => `Laying out ${n ? `${n.toLocaleString('en-US')} ` : ''}bubble${n === 1 ? '' : 's'}…`;
export const layingOut = (n = 0) => html`<p class="bm-wait" role="status">${layingOutText(n)}</p>`;

/** loadingState(160) */
export const loadingState = (height = 120) => skelBlock(height);

export function pct(n) { return `${Math.max(0, Math.min(100, n * 100)).toFixed(1)}%`; }
export const bar = (frac) => raw(`<span class="bar"><i style="width:${pct(frac)}"></i></span>`);

/** How many monospace characters a tile's figure takes; app.css shrinks the type until they fit. */
export function figureChars(value, unit = '') {
  const text = String(value?.s ?? value ?? '').replace(/<[^>]*>/g, '');
  return text.length + (unit ? unit.length + 1 : 0);
}

/** KPI tiles of equal width; up to six per row, more split into two even rows.
 *  kpiGrid([{ label: 'Size', value: '1.2', unit: 'MB', sub: 'of 4 MB', id: 'k-size' }]) */
export function kpiGrid(items) {
  const MAX_PER_ROW = 6;
  const cols = items.length <= MAX_PER_ROW ? items.length : Math.ceil(items.length / 2);
  return html`<section class="cells" style="--cols:${cols}">${items.map((k) => html`<div class="cell">
    <div class="k">${k.label}</div>
    <div class="v num" style="--n:${figureChars(k.value, k.unit)}"><span id="${k.id || ''}">${k.value}</span>${k.unit ? html`<span class="unit">${k.unit}</span>` : ''}</div>
    ${k.sub != null ? html`<div class="sub">${k.sub}</div>` : ''}</div>`)}</section>`;
}

/** The link from a figure to its definition; `id` is a heading of the Methodology tab of /docs. */
export const howLink = (id) => html`<a class="how" href="/docs?tab=method#${id}">How is this computed?</a>`;

/** A surface with one header line. panel({ title: 'Fees', unit: 'sat/vB', controls, body, id, cls, flush }) */
export function panel({ title, unit, controls, body, id, cls = '', flush = false, how }) {
  const head = title ? html`<header class="ph"><h2>${title}</h2>${unit ? html`<span class="unit">${unit}</span>` : ''}${controls ? html`<div class="ph-ctl">${controls}</div>` : ''}${how ? howLink(how) : ''}</header>` : '';
  return html`<section class="panel ${flush ? 'flush ' : ''}${cls}" id="${id || ''}">${head}${body}</section>`;
}

const cellClass = (c) => [c.num ? 'r num' : '', c.sm ? 'hide-sm' : '', c.cls || ''].join(' ').trim();

function sortRows(rows, column, dir) {
  if (!column) return rows;
  const missing = (v) => v == null || v !== v;
  return rows.slice().sort((a, b) => {
    const x = column.value(a);
    const y = column.value(b);
    if (missing(x) || missing(y)) return missing(x) - missing(y);
    return (x < y ? -1 : x > y ? 1 : 0) * dir;
  });
}

function headCell(c, sort) {
  const active = sort && sort.key === c.key;
  const aria = active ? raw(` aria-sort="${sort.dir > 0 ? 'ascending' : 'descending'}"`) : '';
  return html`<th class="${cellClass(c)}"${aria}>${c.value ? html`<button type="button" data-sort="${c.key}">${c.label}</button>` : c.label}</th>`;
}

/** Data table; a column is { key, label, cell(row), value(row) to sort, num, sm (hidden on phones), cls }.
 *  On phones each row becomes a card. dataTable({ columns, rows, sort: { key, dir }, cls, empty }) */
export function dataTable({ columns, rows, sort, cls = '', empty: none = 'Nothing to show' }) {
  if (!rows.length) return emptyState({ title: none });
  const column = sort && columns.find((c) => c.key === sort.key);
  return html`<table class="t cards ${cls}"><thead><tr>${columns.map((c) => headCell(c, sort))}</tr></thead>
    <tbody>${sortRows(rows, column, sort && sort.dir).map((r) => html`<tr>${columns.map((c) => html`<td class="${cellClass(c)}" data-label="${c.label}">${c.cell(r)}</td>`)}</tr>`)}</tbody></table>`;
}

/** A sortable dataTable in `host`; the sort survives updates and `onSort(sort)` hears of it.
 *  mountTable(el, { columns, rows }) -> { update, destroy } */
export function mountTable(host, config) {
  let { rows, sort = null } = config;
  const paint = () => { host.innerHTML = dataTable({ ...config, rows, sort }).s; };
  const click = (ev) => {
    const b = ev.target.closest('button[data-sort]');
    if (!b) return;
    const key = b.dataset.sort;
    sort = { key, dir: sort && sort.key === key ? -sort.dir : -1 };
    paint();
    host.querySelector(`button[data-sort="${key}"]`).focus();
    config.onSort?.(sort);
  };
  host.addEventListener('click', click);
  paint();
  return { update: (next) => { rows = next; paint(); }, destroy: () => host.removeEventListener('click', click) };
}
