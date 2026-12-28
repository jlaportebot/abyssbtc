// /blocks: the chain as a table, a page of heights at a time, with its totals, chart and strip.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { chartAmount } from '../lib/chart-scale.js';
import * as api from '../lib/api.js';
import { kpiGrid, panel, mountTable, emptyState, skelBlock, skelRows } from '../lib/ui.js';
import { tabs, mountTabs, activeTab, exportMenu, mountExport } from '../lib/frame.js';
import { createChart } from '../lib/chart.js';
import { getTip } from '../lib/events.js';
import { onVisible } from '../lib/visible.js';
import { PAGE, WEIGHT_MAX, fromParam, pageUrl, totals, blockRecord, seriesRecords, save, rangeProblem, blockForDate } from './blocks-data.js';
import { shownColumns, columnMenu, mountColumnMenu } from './blocks-table.js';
import { strip, mountStrip } from './blocks-strip.js';

const TABS = ['overview', 'visualize'];
const AUDITS_AT_ONCE = 6;
/** A phone starts with this many rows; app.css hides the others until asked. */
const PHONE_ROWS = 15;
const STATS_WAIT_MS = 8000;
/** Room for a block's fees written out in satoshis, the same for both charts. */
const PAD_L = 80;

function kpis(blocks) {
  const t = totals(blocks);
  return kpiGrid([
    { label: 'Blocks shown', value: f.int(t.count), sub: `${f.int(t.from)} – ${f.int(t.to)}` },
    { label: 'Time span', value: f.duration(t.span), sub: 'oldest to newest header time' },
    { label: 'Average interval', value: f.duration(t.interval), sub: 'target 10 min' },
    { label: `Fees (${f.unitLabel()})`, value: f.amount(t.fees), sub: t.withStats < t.count ? `${f.int(t.withStats)} of ${f.int(t.count)} blocks known` : 'all blocks shown' },
    { label: 'Average fullness', value: t.fullness == null ? '–' : (t.fullness * 100).toFixed(1), unit: t.fullness == null ? '' : '%', sub: 'of 4 MWU' },
  ]);
}

const chartMenu = exportMenu([{ kind: 'csv', key: 'chart-csv' }, { kind: 'png', key: 'fees-png', label: 'PNG fees' }, { kind: 'png', key: 'full-png', label: 'PNG fullness' }]);
const chartBox = () => panel({
  title: 'Fees and fullness', unit: `per block: fees ${f.unitLabel()}, fullness %`, id: 'bl-chart', controls: chartMenu,
  body: html`<canvas id="bl-fees" class="chart bl-mini" aria-label="Fees per block, ${f.unitLabel()}"></canvas><span class="readout" id="bl-fees-ro"></span>
    <div class="band-legend" id="bl-unread" hidden><span><i class="hatch"></i>not read yet</span></div>
    <canvas id="bl-full" class="chart bl-mini" aria-label="Block fullness, percent"></canvas><span class="readout" id="bl-full-ro"></span>`,
});

const overview = () => html`${chartBox()}<section class="panel flush"><div id="bl-table"></div>
  <button class="btn bl-more" id="bl-more" type="button">Show ${PAGE - PHONE_ROWS} more blocks</button></section>`;

const rangeRow = (t) => html`<div class="bl-range"><label>From <input id="bl-x-from" type="number" min="0" value="${t.from}"></label>
  <label>To <input id="bl-x-to" type="number" min="0" value="${t.to}"></label></div>`;

const exportBox = (t) => html`<details class="menu" id="bl-export"><summary class="btn">Export</summary><div class="menu-list">${rangeRow(t)}
  ${['csv', 'ndjson', 'json'].map((k) => html`<button class="btn" type="button" data-export="${k}">${k.toUpperCase()}</button>`)}</div></details>`;

const pager = (from, t) => html`<a class="btn" href="/blocks" id="bl-newest">Newest</a>
  ${from == null ? html`<span class="btn off">← Newer</span>` : html`<a class="btn" id="bl-newer" href="${from + PAGE >= getTip().height && getTip().height ? '/blocks' : `/blocks?from=${from + PAGE}`}">← Newer</a>`}
  ${t.from > 0 ? html`<a class="btn" id="bl-older" href="/blocks?from=${t.from - 1}">Older →</a>` : html`<span class="btn off">Older →</span>`}`;

const jumpForm = html`<form id="bl-jump" class="bl-jump"><input id="bl-to" aria-label="Jump to a height or a date" placeholder="Height or YYYY-MM-DD" autocomplete="off"><button class="btn" type="submit">Jump</button></form>`;

function note(query, from, oldest) {
  const date = query.get('date');
  if (date && from === 0 && date < new Date(oldest.time * 1000).toISOString().slice(0, 10)) return `The chain starts after ${date}: showing block 0.`;
  if (date && from != null) return `Showing from block ${f.int(from)}: the last block of ${date} (UTC, by header timestamps).`;
  if (date) return `${date} is not a complete day yet, so these are the newest blocks.`;
  return from == null ? 'Newest blocks first; new ones appear as they are mined.' : `Blocks from height ${f.int(from)} downwards.`;
}

function render({ blocks }, _p, { query }) {
  if (!blocks.length) return html`<header class="eh"><h1>Blocks</h1></header>${emptyState({ title: 'No blocks yet', hint: 'The chain headers are still loading.', height: 200 })}`;
  const from = fromParam(query);
  const t = totals(blocks);
  const items = [{ id: 'overview', label: 'Overview', body: overview() }, { id: 'visualize', label: 'Visualize', body: strip() }];
  return html`<header class="eh"><h1>Blocks</h1><div class="eh-actions bl-actions">${pager(from, t)}${jumpForm}${columnMenu()}${exportBox(t)}</div></header>
    <p class="src" id="bl-note">${note(query, from, blocks[blocks.length - 1])}</p><div id="bl-kpis">${kpis(blocks)}</div>
    ${tabs({ items, active: activeTab(query, TABS) })}`;
}

function createCharts(root) {
  const make = (id, label, csv, fmt, holes) => createChart(root.querySelector(`#${id}`), {
    x: 'number', xName: 'height', sync: 'bl', xFmt: (v) => f.int(Math.round(v)), minPadL: PAD_L,
    readout: root.querySelector(`#${id}-ro`), y: { zero: true, fmt }, series: [{ label, kind: 'bar', csv }], ...holes,
  });
  return {
    // One point per height: a wider step, or none, is a block whose statistics are not read.
    fees: make('bl-fees', `fees ${f.unitLabel()}`, 'fees_sats', chartAmount, { maxGap: 1, holes: 'not read yet' }),
    full: make('bl-full', 'fullness %', 'fullness_pct', (v) => `${Math.round(v)} %`),
  };
}

function paintCharts(s) {
  const asc = s.blocks.slice().reverse();
  s.heights = asc.map((b) => b.height);
  const times = asc.map((b) => b.time);
  s.charts.fees.setData(s.heights, [asc.map((b) => (b.stats ? b.stats.fees : NaN))], times);
  s.root.querySelector('#bl-unread').hidden = asc.every((b) => b.stats);
  s.charts.full.setData(s.heights, [asc.map((b) => (b.weight ? (b.weight / WEIGHT_MAX) * 100 : NaN))], times);
}

const rowOf = (s, height) => s.host.querySelector(`a[data-h="${height}"]`)?.closest('tr');

/** A repaint replaces the rows: the keyboard stays on the block it was on. */
function keepFocus(s, paint) {
  const at = s.host.contains(document.activeElement) && document.activeElement.dataset.h;
  paint();
  if (at) s.host.querySelector(`a[data-h="${at}"]`)?.focus({ preventScroll: true });
}

/** Repaints the table; a reader who has scrolled into it keeps looking at the same row. */
function paintTable(s, entering) {
  const top = Math.max(0, document.querySelector('body > header').getBoundingClientRect().bottom);
  const scrolled = s.host.getBoundingClientRect().top < top;
  const anchor = scrolled && [...s.host.querySelectorAll('a[data-h]')].find((a) => a.getBoundingClientRect().top >= top);
  const before = anchor && anchor.getBoundingClientRect().top;
  s.table?.destroy();
  keepFocus(s, () => { s.table = mountTable(s.host, { columns: shownColumns(s.matches), rows: s.blocks, cls: 'bl', sort: s.sort }); });
  if (entering) rowOf(s, entering)?.classList.add('enter');
  const after = anchor && rowOf(s, anchor.dataset.h)?.querySelector('a[data-h]');
  if (after) window.scrollBy(0, after.getBoundingClientRect().top - before);
}

/** The sort the reader clicked, so that a repaint keeps it. */
function keepSort(s, ev) {
  const key = ev.target.closest('button[data-sort]')?.dataset.sort;
  if (key) s.sort = { key, dir: s.sort?.key === key ? -s.sort.dir : -1 };
}

async function loadMatches(s) {
  const todo = s.blocks.map((b) => b.height).filter((h) => !s.matches.has(h));
  const one = async (h) => {
    try {
      const audit = await api.get(`/api/block/${h}/audit`, { signal: s.signal });
      s.matches.set(h, audit ? audit.match_rate : null);
    } catch (e) {
      if (e.name !== 'AbortError') s.matches.set(h, null);
    }
  };
  for (let i = 0; i < todo.length; i += AUDITS_AT_ONCE) await Promise.all(todo.slice(i, i + AUDITS_AT_ONCE).map(one));
  if (todo.length && !s.signal.aborted) paintTable(s);
}

function repaint(s, entering) {
  s.root.querySelector('#bl-kpis').innerHTML = kpis(s.blocks).s;
  const t = totals(s.blocks);
  const set = (id, v) => { const el = s.root.querySelector(id); if (document.activeElement !== el) el.value = v; };
  if (s.from == null) { set('#bl-x-from', t.from); set('#bl-x-to', t.to); }
  paintTable(s, entering);
  paintCharts(s);
  loadMatches(s);
  awaitLoad(s);
}

/** Asks again while a listed block is only a header: it has no transactions yet. */
function awaitLoad(s) {
  if (s.signal.aborted || s.blocks.every((b) => b.tx_count)) return;
  clearTimeout(s.timer);
  s.timer = setTimeout(() => refetch(s), STATS_WAIT_MS);
}

/** Statistics of a block that just arrived follow a little later. */
async function refetch(s) {
  try {
    const list = await api.get(pageUrl(s.from), { signal: s.signal, force: true });
    s.blocks = list.slice();
    repaint(s);
  } catch (e) {
    if (e.name === 'AbortError') return;
    console.warn('blocks refresh', e.message);
    awaitLoad(s);
  }
}

function arrived(s, block) {
  if (s.blocks.some((b) => b.height === block.height && b.hash === block.hash)) return;
  // Blocks that arrived while the tab was hidden are missing: ask for the list at once.
  const gap = s.blocks.length && block.height > s.blocks[0].height + 1;
  s.blocks = [block, ...s.blocks.filter((b) => b.height < block.height)].slice(0, PAGE);
  s.matches.delete(block.height);
  repaint(s, block.height);
  s.strip.move(block.height);
  clearTimeout(s.timer);
  s.timer = setTimeout(() => refetch(s), gap ? 0 : STATS_WAIT_MS);
}

/** Crosshair and row under the pointer follow each other. */
function linkRows(s) {
  const mark = (height) => {
    s.host.querySelector('tr.hot')?.classList.remove('hot');
    if (height != null) rowOf(s, height)?.classList.add('hot');
  };
  const show = (h) => { s.charts.fees.show(h); mark(h); };
  s.host.addEventListener('pointerover', (ev) => {
    const a = ev.target.closest('tbody tr')?.querySelector('a[data-h]');
    if (a) show(Number(a.dataset.h));
  });
  s.host.addEventListener('pointerleave', () => show(null));
  for (const id of ['#bl-fees', '#bl-full']) {
    const canvas = s.root.querySelector(id);
    const follow = () => mark(canvas.dataset.hover == null ? null : s.heights[canvas.dataset.hover]);
    for (const type of ['pointermove', 'pointerleave', 'keyup', 'blur']) canvas.addEventListener(type, follow);
  }
}

function openRow(s, ev) {
  if (ev.target.closest('a, button')) return;
  const a = ev.target.closest('tbody tr')?.querySelector('a[data-h]');
  if (a) s.navigate(a.getAttribute('href'));
}

async function jump(s, text) {
  const input = s.root.querySelector('#bl-to');
  const fail = (why) => { s.root.querySelector('#bl-note').textContent = why; input.focus(); };
  if (/^\d{4}-\d{2}-\d{2}$/.test(text) && !Number.isNaN(Date.parse(text))) {
    try {
      const { from } = blockForDate(await api.get('/api/network/days', { signal: s.signal }), text);
      s.navigate(from == null ? `/blocks?date=${text}` : `/blocks?from=${from}&date=${text}`);
    } catch (e) {
      if (e.name !== 'AbortError') fail(`Could not look up the date: ${e.message}`);
    }
    return;
  }
  const height = Number(text.replaceAll(',', ''));
  if (!/^[\d,]+$/.test(text)) return fail('Enter a block height, or a date as YYYY-MM-DD.');
  const tip = Math.max(getTip().height, s.blocks[0].height);
  if (height > tip) return fail(`The chain ends at block ${f.int(tip)}.`);
  s.navigate(`/blocks?from=${height}`);
}

async function exportRange(s, kind) {
  const [from, to] = ['#bl-x-from', '#bl-x-to'].map((id) => Number(s.root.querySelector(id).value || NaN));
  const say = (text) => { s.root.querySelector('#bl-note').textContent = text; };
  const problem = rangeProblem(from, to, Math.max(getTip().height, s.blocks[0].height));
  if (problem) return say(problem);
  const t = totals(s.blocks);
  if (from >= t.from && to <= t.to) {
    return save(kind, s.blocks.filter((b) => b.height >= from && b.height <= to).map((b) => blockRecord(b, s.matches.get(b.height))));
  }
  try {
    const rows = seriesRecords(await api.get(`/api/blocks/stats?from=${from}&to=${to}`, { signal: s.signal }));
    if (!rows.length) return say('No statistics are held for that range.');
    say(`${f.int(rows.length)} of ${f.int(to - from + 1)} heights exported; only blocks with statistics are held. Minimum, maximum and match are empty.`);
    save(kind, rows);
  } catch (e) {
    if (e.name !== 'AbortError') say(`Export failed: ${e.message}`);
  }
}

function wire(s) {
  s.root.querySelector('#bl-jump').addEventListener('submit', (ev) => { ev.preventDefault(); jump(s, s.root.querySelector('#bl-to').value.trim()); });
  s.root.querySelector('.bl-range').addEventListener('click', (ev) => ev.stopPropagation());
  s.host.addEventListener('click', (ev) => { keepSort(s, ev); openRow(s, ev); }, true);
  mountColumnMenu(s.root, () => { paintTable(s); loadMatches(s); });
  s.root.querySelector('#bl-more').addEventListener('click', (ev) => ev.target.closest('section').classList.add('all'));
  const csv = () => s.charts.fees.exportCsv('blocks-fees.csv');
  return [
    mountExport(s.root.querySelector('#bl-export'), Object.fromEntries(['csv', 'json', 'ndjson'].map((k) => [k, () => exportRange(s, k)]))),
    mountExport(s.root.querySelector('#bl-chart'), { 'chart-csv': csv, 'fees-png': () => s.charts.fees.exportPng('blocks-fees.png'), 'full-png': () => s.charts.full.exportPng('blocks-fullness.png') }),
    mountTabs(s.root, (tab) => { if (tab === 'visualize') s.strip.show(); }),
  ];
}

function mount(root, data, _p, { query, navigate, signal }) {
  if (!data.blocks.length) return null;
  const s = {
    root, signal, navigate, blocks: data.blocks.slice(), matches: new Map(), sort: null, table: null, timer: 0,
    from: fromParam(query), host: root.querySelector('#bl-table'), charts: createCharts(root),
  };
  s.strip = mountStrip(root, s.blocks[0].height, signal);
  const offs = wire(s);
  paintTable(s);
  paintCharts(s);
  linkRows(s);
  loadMatches(s);
  awaitLoad(s);
  if (activeTab(query, TABS) === 'visualize') s.strip.show();
  if (s.from == null) offs.push(onVisible('block', (b) => arrived(s, b)));
  return () => {
    clearTimeout(s.timer);
    offs.forEach((off) => off());
    s.table.destroy();
    s.strip.destroy();
    Object.values(s.charts).forEach((c) => c.destroy());
  };
}

export default {
  urls: (_, q) => ({ blocks: pageUrl(fromParam(q)) }),
  title: () => 'Blocks',
  skeleton: () => html`<header class="eh"><h1>Blocks</h1></header>${skelBlock(70)}${skelBlock(230)}${skelRows(12, 32)}`,
  render,
  mount,
};
