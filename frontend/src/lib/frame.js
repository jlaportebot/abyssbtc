// Entity page frame: title row, tabs, segmented control, Export menu.
// Kept apart from ui.js so the home page does not load them.
import { html, raw } from './html.js';
import { copyBtn } from './ui.js';
import './print.js';

/** Title row of an entity page.
 *  entityHeader({ type: 'Block', id: '977,400', short, copy: hash, chips, status, actions }) */
export function entityHeader({ type, id, short: brief, copy, chips, status, actions }) {
  return html`<header class="eh"><div class="eh-title"><h1><span class="eh-type">${type}</span> <span class="num">${id}</span></h1>
    ${brief ? html`<span class="eh-short hide-sm">${brief}</span>` : ''}${copy ? copyBtn(copy) : ''}${chips}${status}</div>
    <div class="eh-actions">${actions}</div></header>`;
}

/** Segmented control. seg({ id: 'win', label: 'Window', options: [['144', '1 day']], value: '144' }) */
export const seg = ({ id, label, options, value }) => html`<div class="seg" id="${id}" role="group" aria-label="${label}">${options.map(([v, text]) => html`<button type="button" data-v="${v}" aria-pressed="${String(v) === String(value)}">${text}</button>`)}</div>`;

/** Wire a seg(): mountSeg(root.querySelector('#win'), (v) => redraw(v)) -> cleanup. */
export function mountSeg(el, onChange) {
  const click = (ev) => {
    const b = ev.target.closest('button[data-v]');
    if (!b || b.getAttribute('aria-pressed') === 'true') return;
    el.querySelectorAll('button[data-v]').forEach((x) => x.setAttribute('aria-pressed', x === b));
    onChange(b.dataset.v);
  };
  el.addEventListener('click', click);
  return () => el.removeEventListener('click', click);
}

const EXPORT_NAMES = { csv: 'CSV', json: 'JSON', ndjson: 'NDJSON', png: 'PNG' };
const exportItem = ({ kind, href, filename, label, key }) => {
  if (kind === 'print') return html`<button class="btn" type="button" data-print>Print / save as PDF</button>`;
  return href
    ? html`<a class="dl" href="${href}" download="${filename || ''}" data-kind="${kind}">${label || EXPORT_NAMES[kind]}</a>`
    : html`<button class="btn" type="button" data-export="${key || kind}">${label || EXPORT_NAMES[kind]}</button>`;
};

/** Export menu; list only what the page offers. With href it downloads, without it calls a handler;
 *  `{ kind: 'print' }` prints the page (lib/print.js).
 *  exportMenu([{ kind: 'csv', href, filename: 'a.csv' }, { kind: 'png' }])
 *  `label` names an entry and `key` its handler when a menu holds several of one kind. */
export const exportMenu = (items) => html`<details class="menu"><summary class="btn">Export</summary><div class="menu-list">${items.map(exportItem)}</div></details>`;

/** mountExport(root, { png: () => chart.exportPng('fees') }) -> cleanup. Closing is handled globally. */
export function mountExport(root, handlers) {
  const click = (ev) => {
    const b = ev.target.closest('[data-export]');
    if (b && handlers[b.dataset.export]) handlers[b.dataset.export]();
  };
  root.addEventListener('click', click);
  return () => root.removeEventListener('click', click);
}

/** The tab named by `?tab=`, else the first. */
export const activeTab = (query, ids) => (ids.includes(query.get('tab')) ? query.get('tab') : ids[0]);

/** Tabs with their panels. tabs({ items: [{ id: 'overview', label: 'Overview', body }], active }) */
export function tabs({ items, active }) {
  const list = items.map((t) => html`<button type="button" class="tab" role="tab" id="tab-${t.id}" data-tab="${t.id}" aria-controls="tp-${t.id}" aria-selected="${t.id === active}" tabindex="${t.id === active ? 0 : -1}">${t.label}</button>`);
  const panels = items.map((t) => html`<div role="tabpanel" id="tp-${t.id}" aria-labelledby="tab-${t.id}"${t.id === active ? '' : raw(' hidden')}>${t.body}</div>`);
  return html`<div class="tabs" role="tablist">${list}</div>${panels}`;
}

function selectTab(root, id) {
  for (const b of root.querySelectorAll('[role="tab"]')) {
    const on = b.dataset.tab === id;
    b.setAttribute('aria-selected', on);
    b.tabIndex = on ? 0 : -1;
    root.querySelector(`#tp-${b.dataset.tab}`).hidden = !on;
  }
}

function writeTab(root, id) {
  const url = new URL(location.href);
  if (id === root.querySelector('[role="tab"]').dataset.tab) url.searchParams.delete('tab');
  else url.searchParams.set('tab', id);
  history.replaceState(history.state, '', url.pathname + url.search);
}

const TAB_STEP = { ArrowLeft: -1, ArrowRight: 1 };

/** Wire tabs(): click and arrow keys, state kept in the URL. mountTabs(root, (id) => {}) -> cleanup. */
export function mountTabs(root, onShow) {
  const open = (b) => { selectTab(root, b.dataset.tab); writeTab(root, b.dataset.tab); if (onShow) onShow(b.dataset.tab); };
  const click = (ev) => { const b = ev.target.closest('[role="tab"]'); if (b) open(b); };
  const key = (ev) => {
    const b = ev.target.closest('[role="tab"]');
    const step = TAB_STEP[ev.key];
    if (!b || !step) return;
    const all = [...root.querySelectorAll('[role="tab"]')];
    const next = all[(all.indexOf(b) + step + all.length) % all.length];
    next.focus();
    open(next);
  };
  root.addEventListener('click', click);
  root.addEventListener('keydown', key);
  return () => { root.removeEventListener('click', click); root.removeEventListener('keydown', key); };
}
