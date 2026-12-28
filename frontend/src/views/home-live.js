// Live behaviour of the home page: every value updates in place.
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { html } from '../lib/html.js';
import { mountTable } from '../lib/ui.js';
import { getMempool } from '../lib/events.js';
import { onVisible } from '../lib/visible.js';
import { drawThumb, mountThumbHover } from '../lib/gridthumb.js';
import { BLOCKS_LIMIT, ribbon, projectedTiles, blockColumns, thumbCaption, netCells, mempoolSubs } from './home.js';
import { watchTheme } from '../graph/theme.js';

const FEE_REFRESH_MS = 8000; // refetch latest blocks this long after a new block arrives
const THUMB_REFRESH_MS = 10000; // minimum gap between next-block refetches
const SHARE_WINDOW = 1008;
const STATS_RETRIES = 8; // polls for blocks whose fee statistics are still being computed
const HOUR_S = 3600;
const NEAR_HOUR_S = 600; // how far from one hour old the compared sample may be
const THUMB_URL = '/api/mempool/blocks/0/txs.bin?only=rates'; // the picture needs no txids
const quiet = (what) => (e) => { if (e.name !== 'AbortError') console.warn(what, e.message); };

function paintBlocks(s, entering) {
  s.table.update(s.blocks);
  s.$('h-ribbon').innerHTML = ribbon(s.mempool, s.blocks, entering).s;
}

function paintStats(s) {
  const m = getMempool();
  if (!m) return;
  s.$('h-count').textContent = f.int(m.count);
  s.$('h-vsize').textContent = f.mvb(m.vsize);
  s.$('h-fees').textContent = f.amount(m.total_fee);
  s.$('h-min').textContent = f.rate(m.purge_fee_rate ?? s.mempool.purge_fee_rate);
  const subs = mempoolSubs({ ...s.mempool, ...m, projected_blocks: s.mempool.projected_blocks });
  for (const key of ['vsize', 'fees', 'min']) s.$(`h-${key}-sub`).textContent = subs[key];
  paintHourChange(s, m);
}

// Transactions gained or lost over the last hour, when the history reaches back that far.
function paintHourChange(s, m) {
  const target = Date.now() / 1000 - HOUR_S;
  let best = null;
  for (const p of s.points) if (!best || Math.abs(p[0] - target) < Math.abs(best[0] - target)) best = p;
  const known = best && Math.abs(best[0] - target) <= NEAR_HOUR_S;
  const change = known ? m.count - best[1] : 0;
  s.$('h-count-sub').textContent = known ? `${change < 0 ? '−' : '+'}${f.int(Math.abs(change))} in the last hour` : '';
}

// Caption and next-block tile, both from the first projected block.
function paintNext(s) {
  const p0 = s.mempool.projected_blocks[0];
  s.$('h-grid-cap').textContent = thumbCaption(s.thumbN, p0 ? p0.median_fee_rate : 0);
  s.$('h-next').textContent = f.amount(p0 ? p0.total_fees : 0);
  s.$('h-next-sub').textContent = mempoolSubs(s.mempool).next;
}

// Coalesces live updates into one frame.
function queue(s, what) {
  s.dirty.add(what);
  if (s.queued) return;
  s.queued = true;
  requestAnimationFrame(() => {
    s.queued = false;
    if (s.signal.aborted) return; // left home since this frame was requested
    if (s.dirty.has('blocks')) paintBlocks(s, s.entering);
    if (s.dirty.has('net') && s.net) s.$('h-net').innerHTML = netCells(s.net, { ...s.mempool, ...getMempool() }).s;
    if (s.dirty.has('stats')) { paintStats(s); paintNext(s); }
    s.dirty.clear();
    s.entering = 0;
  });
}

const fetchNetwork = (s) => api.get('/api/network', { signal: s.signal, force: true })
  .then((n) => { s.net = n; queue(s, 'net'); })
  .catch(quiet('home network'));

const fetchShares = (s) => api.get(`/api/pools?blocks=${SHARE_WINDOW}`, { signal: s.signal })
  .then((w) => {
    for (const p of w.pools) s.shares.set(p.name, p.share);
    s.table.update(s.blocks);
  })
  .catch(quiet('home pool shares'));

async function loadThumb(s) {
  const headers = s.etag ? { 'If-None-Match': s.etag } : {};
  try {
    const r = await fetch(THUMB_URL, { signal: s.signal, headers });
    if (r.status === 304) return;
    s.etag = r.headers.get('etag');
    s.buffer = await r.arrayBuffer();
    const drawn = drawThumb(s.canvas, s.buffer);
    s.thumbN = drawn.n;
    s.thumbHover?.update(drawn.abtx, drawn.grid);
    paintNext(s);
  } catch (e) {
    quiet('home grid')(e);
  }
}

const redrawThumb = (s) => {
  if (!s.buffer) return;
  const drawn = drawThumb(s.canvas, s.buffer);
  s.thumbHover?.update(drawn.abtx, drawn.grid);
};

function scheduleThumb(s) {
  clearTimeout(s.thumbTimer);
  if (document.visibilityState !== 'visible' || s.signal.aborted) return;
  s.thumbTimer = setTimeout(() => refreshNext(s), THUMB_REFRESH_MS);
}

// Refreshes the projected blocks and the next-block grid, at most every THUMB_REFRESH_MS.
async function refreshNext(s) {
  if (document.visibilityState !== 'visible') return;
  if (performance.now() - s.thumbLast < THUMB_REFRESH_MS) { scheduleThumb(s); return; }
  s.thumbLast = performance.now();
  await api.get('/api/mempool', { signal: s.signal, force: true })
    .then((m) => { s.mempool = m; s.$('h-ribbon').querySelector('.future').innerHTML = projectedTiles(m).s; })
    .catch(quiet('home mempool'));
  await loadThumb(s);
  scheduleThumb(s);
}

// The history panel and chart.js are not part of the first load; fetched once the page has painted.
async function loadHistory(s) {
  const { mountHistory } = await import('./home-history.js');
  if (s.signal.aborted) return;
  const onPoints = (points) => { s.points = points; paintHourChange(s, getMempool() || s.mempool); };
  s.history = mountHistory(s.$('h-history'), { signal: s.signal, mempool: s.firstSample, onPoints });
}

function refetchBlocks(s) {
  api.get(`/api/blocks?limit=${BLOCKS_LIMIT}`, { signal: s.signal, force: true })
    .then((list) => { s.blocks = list.slice(); queue(s, 'blocks'); awaitStats(s); })
    .catch((e) => { quiet('home fees')(e); awaitStats(s); });
}

// Refetches while a listed block is only a header (no transactions yet), for as long as that
// takes, or still lacks statistics, a bounded number of times.
function awaitStats(s) {
  const done = s.statsTries >= STATS_RETRIES || s.blocks.every((b) => b.stats);
  if (s.signal.aborted || (done && s.blocks.every((b) => b.tx_count))) return;
  clearTimeout(s.feeTimer);
  s.feeTimer = setTimeout(() => {
    if (document.hidden) { awaitStats(s); return; } // a hidden tab waits, and keeps its tries
    s.statsTries++;
    refetchBlocks(s);
  }, FEE_REFRESH_MS);
}

function onBlock(s, b) {
  // Blocks that arrived while the tab was hidden are missing: ask for the list at once.
  const gap = s.blocks.length && b.height > s.blocks[0].height + 1;
  if (!s.blocks.some((x) => x.height === b.height)) {
    s.blocks = [b, ...s.blocks].slice(0, BLOCKS_LIMIT);
    s.entering = b.height;
    s.statsTries = 0;
  }
  queue(s, 'blocks');
  fetchNetwork(s);
  clearTimeout(s.feeTimer);
  s.feeTimer = setTimeout(() => refetchBlocks(s), gap ? 0 : FEE_REFRESH_MS);
  refreshNext(s);
}

function onMempool(s, m) {
  if (s.history) s.history.update(m);
  queue(s, 'stats');
  refreshNext(s);
}

function newState(root, d, ctx) {
  const $ = (id) => root.querySelector(`#${id}`);
  const shares = new Map();
  const table = mountTable($('h-blocks'), { columns: blockColumns(shares), rows: d.blocks, cls: 'blocks' });
  const p0 = d.mempool.projected_blocks[0];
  return {
    $, shares, table, signal: ctx.signal, blocks: d.blocks.slice(), mempool: d.mempool, canvas: $('h-grid'),
    thumbN: p0 ? p0.n_tx : 0, thumbLast: 0, etag: null, buffer: null, net: null, history: null, firstSample: d.mempool,
    dirty: new Set(), queued: false, entering: 0, feeTimer: 0, thumbTimer: 0, statsTries: 0, points: [],
  };
}

// Non-blocking: nothing here delays first paint. The network strip is filled before the
// thumbnail is drawn, so the thumbnail's dataset.n never leads an empty strip.
async function firstFetches(s) {
  await fetchNetwork(s);
  s.thumbLast = performance.now();
  await loadThumb(s);
  scheduleThumb(s);
  fetchShares(s);
  loadHistory(s).catch(quiet('home history'));
}

const FEE_KEYS = ['fastest', 'half_hour', 'hour', 'economy', 'minimum'];
function paintFeeFloor(root, fees, mp) {
  const row = root.querySelector('.fee-row');
  if (!row) return;
  const old = root.querySelector('#h-fee-floor');
  const flat = mp?.min_fee_rate > 0 && fees.minimum > mp.min_fee_rate && FEE_KEYS.every((k) => fees[k] === fees.minimum);
  if (!flat) { old?.remove(); return; }
  const text = `Floored at the node's current entry floor (${f.rate(fees.minimum)} sat/vB).`;
  if (old) old.textContent = text;
  else row.insertAdjacentHTML('afterend', html`<p class="src" id="h-fee-floor">${text}</p>`.s);
}

export function mountHome(root, d, _params, ctx) {
  const s = newState(root, d, ctx);
  s.thumbHover = mountThumbHover(s.canvas);
  paintFeeFloor(root, d.fees, d.mempool);
  requestAnimationFrame(() => firstFetches(s));
  awaitStats(s);
  const resize = new ResizeObserver(() => redrawThumb(s));
  resize.observe(s.canvas);
  const offTheme = watchTheme(() => redrawThumb(s));
  const visible = () => scheduleThumb(s);
  document.addEventListener('visibilitychange', visible);
  const offs = [onVisible('block', (b) => onBlock(s, b)), onVisible('mempool', (m) => onMempool(s, m))];
  return () => {
    clearTimeout(s.feeTimer);
    clearTimeout(s.thumbTimer);
    offs.forEach((off) => off());
    resize.disconnect();
    offTheme();
    document.removeEventListener('visibilitychange', visible);
    s.table.destroy();
    s.thumbHover?.destroy();
    if (s.history) s.history.destroy();
  };
}
