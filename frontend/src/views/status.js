// /status: the page to open when a number looks odd. Refreshes every 5 s while it is visible.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { panel, kpiGrid, kv, mountTable, bar, skelBlock } from '../lib/ui.js';
import { problems, lateIndex, sourceRows, diagnostics, entries } from './status-data.js';

const REFRESH_MS = 5000;
const BACKFILL_S = 2;
const AUDIT_WINDOW = 1008;
const AT_ONCE = 4;
const US_PER_MS = 1000;
const URLS = { health: '/api/health', stats: '/api/stats', tip: '/api/tip', labels: '/api/labels/sources' };
const NOT_REPORTED = 'not reported by this server';
const NO_FIGURE = '–'; // an older server's /api/stats does not count them

const micros = (us) => (us < US_PER_MS * US_PER_MS ? `${(us / US_PER_MS).toFixed(2)} ms` : `${f.dec2(us / US_PER_MS / US_PER_MS)} s`);
const col = (key, label, value, cell = value, extra = {}) => ({ key, label, value, cell: (r) => cell(r) ?? '–', num: true, ...extra });
const text = (key, label, value, cell) => col(key, label, value, cell, { num: false });

/** Nothing for a source that is not checked. */
function stateBadge(r) {
  if (r.ok == null) return null;
  return r.ok ? html`<span class="badge ok">ok</span>` : html`<span class="badge warn">down</span>`;
}

const SOURCE_COLS = [
  text('name', 'Source', (r) => r.name),
  text('state', 'State', (r) => (r.ok == null ? -1 : Number(r.ok)), stateBadge),
  col('height', 'Height', (r) => r.height, (r) => (r.height == null ? null : f.int(r.height))),
  col('lag', 'Behind tip', (r) => r.lag, (r) => (r.lag == null ? null : f.int(r.lag))),
  col('latency', 'Latency', (r) => r.latency, (r) => (r.latency == null ? null : `${f.dec2(r.latency)} ms`)),
  text('detail', 'Detail', (r) => r.detail, (r) => r.detail && html`<span title="${r.detail}">${r.detail}</span>`),
];
const timeCols = [col('p50', 'p50', (r) => r.p50_us, (r) => micros(r.p50_us)), col('p99', 'p99', (r) => r.p99_us, (r) => micros(r.p99_us))];
const nameCol = (label) => text('name', label, (r) => r.name, (r) => html`<span class="mono" title="${r.name}">${r.name}</span>`);
const ROUTE_COLS = [nameCol('Route'), col('count', 'Requests', (r) => r.count, (r) => f.int(r.count)), ...timeCols, col('bytes', 'Sent', (r) => r.bytes_out, (r) => f.bytes(r.bytes_out), { sm: true })];
const PHASE_COLS = [nameCol('Engine phase'), col('count', 'Count', (r) => r.count, (r) => f.int(r.count)), ...timeCols, col('total', 'Total', (r) => r.total_ms, (r) => micros(r.total_ms * US_PER_MS), { sm: true })];
const LABEL_COLS = [
  text('name', 'Label set', (r) => r.name),
  col('addresses', 'Addresses', (r) => r.addresses, (r) => f.int(r.addresses)),
  col('skipped', 'Skipped lines', (r) => r.skipped, (r) => f.int(r.skipped)),
  col('loaded', 'Loaded', (r) => r.loaded_at, (r) => f.time(r.loaded_at)),
  text('errors', 'Errors', (r) => String(r.errors || ''), (r) => (r.errors?.length ? html`<span title="${String(r.errors)}">${String(r.errors)}</span>` : 'none')),
];

const named = (map) => Object.entries(map || {}).map(([name, v]) => ({ name, ...v }));
const shownError = 'The server does not answer: nothing below is current.';

function verdict(s) {
  if (s.failed) return html`<h2><span class="badge warn">check</span> ${shownError}</h2>`;
  const found = problems(s.health, s.tip, s.labels, s.late);
  if (!found.length) return html`<h2><span class="badge ok">ok</span> Everything is in order: every source answers and the address index keeps up with the tip.</h2>`;
  return found.map((p) => html`<h2><span class="badge warn">check</span> ${p}</h2>`);
}

/** How far the background statistics are, and when they should be complete. */
function backfill(s) {
  if (!s.coverage) return NO_FIGURE;
  const total = s.coverage.to - s.coverage.from + 1;
  const left = total - s.coverage.known;
  if (left <= 0) return 'Complete';
  return html`${bar(s.coverage.known / total)} ${f.int(left)} blocks still without statistics; about ${f.duration(left * BACKFILL_S)} at the default of one block every ${BACKFILL_S} s`;
}

function coverage(s) {
  const c = s.coverage;
  const audited = s.audited;
  return kv([
    ['Full statistics', c ? `${f.int(c.known)} of the newest ${f.int(c.to - c.from + 1)} blocks, ${f.int(c.exact)} exact` : NO_FIGURE, { wide: true }],
    ['Background work', backfill(s), { wide: true }],
    ['Blocks audited', audited == null ? '…' : audited < 0 ? NOT_REPORTED : `${f.int(audited)} of the newest ${f.int(Math.min(AUDIT_WINDOW, s.tip.height + 1))} (blocks of unidentified miners not counted)`, { wide: true }],
    ['Mempool history', s.since === undefined ? '…' : s.since ? html`recording since ${f.absTime(s.since)} (${f.time(s.since)})` : 'nothing recorded yet', { wide: true }],
  ]);
}

function speedKpis({ stats, health }) {
  const c = stats.cache;
  return kpiGrid([
    { label: 'Cache hit rate', value: (c.hit_rate * 100).toFixed(1), unit: '%', sub: `${entries(c.entries)}, ${f.bytes(c.weighted_bytes)}` },
    { label: 'Requests', value: f.int(stats.requests), sub: `${f.bytes(stats.bytes_out)} sent` },
    { label: 'Refused (busy)', value: f.int(stats.shed), sub: 'since start' },
    { label: 'Timed out', value: f.int(stats.timeouts), sub: 'since start' },
    { label: 'Uptime', value: f.duration(stats.uptime_s), sub: `version ${health.version}` },
  ]);
}

const sum = (o) => Object.values(o).reduce((a, b) => a + b, 0);

function memory({ stats, health }) {
  const m = stats.memory;
  const disk = ['Store on disk', `${f.bytes(health.store_bytes)}, ${entries(health.store_entries)}`];
  if (!m?.components) return kv([disk, ['Process memory', NOT_REPORTED]]);
  const databases = Object.entries(m.databases).map(([name, d]) => [`Database: ${name}`, f.bytes(sum(d))]);
  const parts = Object.entries(m.components).map(([name, v]) => [name.replaceAll('_', ' '), f.bytes(v)]);
  const process = [['Process (anonymous)', f.bytes(m.rss_anon_bytes)], ['Process (mapped files)', f.bytes(m.rss_file_bytes)], ['Swapped out', f.bytes(m.swap_bytes)]];
  return html`${kv([disk, ...process, ...databases])}<p class="src">Held in memory, by part:</p>${kv(parts)}`;
}

const box = (id) => html`<div id="${id}"></div>`;
const scroll = (id) => html`<div id="${id}" class="st-scroll"></div>`;

function render() {
  return html`<header class="eh"><h1>Status</h1><div class="eh-actions"><span class="dim" id="st-age"></span><button class="btn" type="button" id="st-copy" data-copy="">Copy diagnostics</button></div></header>
    <section class="panel st-verdict" id="st-verdict" aria-live="polite"></section>
    ${panel({ title: 'Sources', body: box('st-sources') })}
    ${panel({ title: 'Data coverage', body: html`${box('st-coverage')}${box('st-labels')}` })}
    <div id="st-kpis"></div>
    <div class="cols st-cols">${panel({ title: 'Requests by route', cls: 'c6', body: scroll('st-routes') })}
      ${panel({ title: 'Engine phases', cls: 'c6', body: scroll('st-phases') })}</div>
    ${panel({ title: 'Memory and disk', body: box('st-memory') })}`;
}

function paint(s) {
  const set = (id, markup) => { s.root.querySelector(id).innerHTML = html`${markup}`.s; };
  s.late = lateIndex(s.health, s.tip, s.late);
  s.coverage = s.stats.block_stats;
  set('#st-verdict', verdict(s));
  set('#st-coverage', coverage(s));
  set('#st-kpis', speedKpis(s));
  set('#st-memory', memory(s));
  s.tables.sources.update(sourceRows(s.health, s.tip));
  s.tables.labels.update(s.labels);
  s.tables.routes.update(named(s.stats.routes));
  s.tables.phases.update(named(s.stats.phases));
  s.root.querySelector('#st-copy').dataset.copy = diagnostics(s);
}

const get = (s, url) => api.get(url, { signal: s.signal, force: true });
const quiet = (e) => { if (e.name !== 'AbortError') console.warn('status', e.message); };

function stamp(s) {
  s.root.querySelector('#st-age').textContent = `as of ${f.absTime(Date.now() / 1000).slice(11)}`;
}

async function refresh(s) {
  try {
    const keys = Object.keys(URLS);
    const values = await Promise.all(keys.map((k) => get(s, URLS[k])));
    keys.forEach((k, i) => { s[k] = values[i]; });
    s.failed = false;
    stamp(s);
  } catch (e) {
    if (e.name === 'AbortError') return;
    s.failed = true;
  }
  if (!s.signal.aborted) paint(s);
}

/** Audited blocks are counted by the pool pages; ask each pool of the window once. */
async function loadAudited(s) {
  try {
    const window = await get(s, `/api/pools?blocks=${AUDIT_WINDOW}`);
    const pools = window.pools.filter((p) => p.slug !== 'unknown');
    let total = 0;
    for (let i = 0; i < pools.length; i += AT_ONCE) {
      const part = await Promise.all(pools.slice(i, i + AT_ONCE).map((p) => get(s, `/api/pool/${p.slug}?limit=1`)));
      total += part.reduce((n, p) => n + (p.audited_blocks || 0), 0);
    }
    s.audited = total;
  } catch (e) {
    quiet(e);
    s.audited = -1;
  }
  if (!s.signal.aborted) paint(s);
}

async function loadSince(s) {
  try {
    const history = await get(s, '/api/mempool/history?range=30d');
    s.since = history.points[0]?.[0] ?? null;
    paint(s);
  } catch (e) { quiet(e); }
}

function tick(s) {
  if (document.visibilityState !== 'visible') return;
  refresh(s);
}

function tables(root) {
  const make = (id, columns, sort) => mountTable(root.querySelector(id), { columns, rows: [], sort, empty: 'Nothing yet' });
  const busiest = { key: 'count', dir: -1 };
  return { sources: make('#st-sources', SOURCE_COLS), labels: make('#st-labels', LABEL_COLS), routes: make('#st-routes', ROUTE_COLS, busiest), phases: make('#st-phases', PHASE_COLS, busiest) };
}

function mount(root, data, _p, { signal }) {
  const s = { root, signal, ...data, audited: null, since: undefined, failed: false, late: null, tables: tables(root) };
  paint(s);
  stamp(s);
  loadAudited(s);
  loadSince(s);
  const timer = setInterval(() => tick(s), REFRESH_MS);
  const visible = () => tick(s);
  document.addEventListener('visibilitychange', visible);
  return () => {
    clearInterval(timer);
    document.removeEventListener('visibilitychange', visible);
    Object.values(s.tables).forEach((t) => t.destroy());
  };
}

export default {
  urls: () => URLS,
  title: () => 'Status',
  skeleton: () => html`<header class="eh"><h1>Status</h1></header>${skelBlock(52)}${skelBlock(200)}${skelBlock(200)}`,
  render,
  mount,
};
