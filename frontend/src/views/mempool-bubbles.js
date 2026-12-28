// Mempool Visualize: the newest transactions as live bubbles. New ones drift in, the oldest
// leave, and after a new block so do the ones the pool no longer names.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, emptyState, layingOut } from '../lib/ui.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';
import { rateBucket } from '../lib/txgrid.js';
import { bandLabel, bandsOf } from '../lib/bands.js';
import { download, toCsv } from '../lib/export.js';
import * as side from '../lib/mapside.js';

export const BUBBLE_CAP = 200;
/** Most arrivals taken per update, so that most of the picture stays where it was. */
const ARRIVALS_MAX = 50;
const NEWEST_URL = `/api/mempool/recent?limit=${BUBBLE_CAP}`; // 200 is the route's maximum
const METRICS = [['value', 'Value'], ['fee', 'Fee'], ['vsize', 'vsize']];
const FIELD = { value: 'value_out', fee: 'fee', vsize: 'vsize' };
const NAMES = { value: 'output value', fee: 'fee', vsize: 'virtual size' };

export const bubbles = () => panel({
  title: 'Newest transactions', id: 'm-bub-box',
  controls: html`${seg({ id: 'm-size', label: 'Bubble size', options: METRICS, value: 'value' })}
    <button type="button" class="btn" id="m-pause" aria-pressed="false">Pause</button>${exportMenu([{ kind: 'csv' }, { kind: 'png' }])}`,
  body: html`<p class="ms-read" id="m-read"></p><p class="src" id="m-bub-src">&nbsp;</p>
    <div class="map-cols"><div class="map-main"><div class="band-legend" id="m-bub-leg"></div>
    <div id="m-bubbles" class="bubbles">${layingOut()}</div></div>${side.mapSide('m-side')}</div>`,
});

/** Adds the unseen of `recent` (newest first) to `held` and drops the oldest beyond the cap. */
export function absorb(held, recent) {
  const fresh = recent.filter((t) => !held.has(t.txid)).slice(0, held.size ? ARRIVALS_MAX : BUBBLE_CAP);
  for (const t of fresh.reverse()) held.set(t.txid, t);
  while (held.size > BUBBLE_CAP) held.delete(held.keys().next().value);
  return fresh.length;
}

/** The figure that sizes a bubble, short and in the page's unit. */
export const figure = (t, metric) => side.measureShort(metric, t[FIELD[metric]]);

// The label is the txid, which the map shortens to what fits; the figure goes under it.
const node = (t, metric) => ({
  id: t.txid, kind: 'tx', label: t.txid, inside: figure(t, metric),
  value: t[FIELD[metric]], color: `var(--fee-${rateBucket(t.fee_rate)})`, href: `/tx/${t.txid}`,
  sub: `${f.rate(t.fee_rate)} sat/vB`,
  detail: `${side.shortId(t.txid)} · ${f.exact(t.value_out)} out · fee ${f.exact(t.fee)} · ${f.vb(t.vsize)}`,
});

const txOf = (t) => t && ({ id: t.txid, value: t.value_out, fee: t.fee, vsize: t.vsize, rate: t.fee_rate });

/** The reading and the ten largest of what is held, and the selected one's details. */
function words(s) {
  const held = [...s.held.values()].map(txOf);
  const values = held.map((t) => t[s.metric]);
  s.root.querySelector('#m-read').textContent = side.reading(values, s.metric, 'newest transactions');
  const rows = held.sort((a, b) => b[s.metric] - a[s.metric]).slice(0, side.TOP_ROWS);
  side.paintSide(s.aside, { rows, metric: s.metric, total: values.reduce((a, v) => a + v, 0) });
  if (s.sel && !s.held.has(s.sel)) s.sel = null;
  side.paintDetail(s.aside, txOf(s.held.get(s.sel)));
  side.markRows(s.aside, null, s.sel);
}

function select(s, id) {
  s.sel = id;
  side.paintDetail(s.aside, txOf(s.held.get(id)));
  side.markRows(s.aside, null, id);
}

const graph = (s) => ({ nodes: [...s.held.values()].map((t) => node(t, s.metric)), links: [] });

function status(s) {
  const state = s.paused ? 'Paused.' : 'Live.';
  s.root.querySelector('#m-bub-src').textContent = `${state} ${f.int(s.held.size)} transactions seen since this view opened (at most ${BUBBLE_CAP}). Confirmed ones leave with their block.`;
  s.root.querySelector('#m-bubbles').dataset.count = String(s.held.size);
  const bands = bandsOf([...s.held.values()].map((t) => t.fee_rate));
  s.root.querySelector('#m-bub-leg').innerHTML = html`<b>sat/vB</b>${bands.map((b) => html`<span><i style="background:var(--fee-${b})"></i>${bandLabel(b)}</span>`)}<span>area = ${NAMES[s.metric]}</span>`.s;
  words(s);
}

function draw(s) {
  status(s);
  s.map?.update(graph(s));
}

async function create(s) {
  if (s.map || s.creating) return;
  s.creating = true;
  const el = s.root.querySelector('#m-bubbles');
  try {
    const { createBubbleMap } = await import('../graph/bubblemap.js');
    if (s.signal.aborted) return;
    s.map = createBubbleMap(el, {
      ...graph(s), legend: false, direction: false, ariaLabel: 'Newest mempool transactions', openOnDoubleClick: true,
      onSelect: (n) => select(s, n?.id ?? null),
      onHover: (n) => side.markRows(s.aside, n?.id ?? null, s.sel),
    });
  } catch (e) {
    el.innerHTML = emptyState({ title: 'The bubble view could not be loaded', hint: e.message, height: 200 }).s;
  }
}

/** Drops the held transactions that the pool's newest (as many as are held) no longer name:
 *  much smaller than the block's whole list, and it covers replaced transactions too. */
async function dropGone(s) {
  const asked = [...s.held.keys()];
  if (!asked.length) return;
  try {
    const r = await fetch(NEWEST_URL, { signal: s.signal });
    if (!r.ok) return;
    const pool = new Set((await r.json()).map((t) => t.txid));
    s.latest = s.latest.filter((t) => pool.has(t.txid));
    const gone = asked.filter((id) => !pool.has(id) && s.held.delete(id));
    if (gone.length && !s.paused) draw(s);
  } catch (e) {
    if (e.name !== 'AbortError') console.warn('mined transactions', e.message);
  }
}

function mined(s) {
  s.recheck = true; // the pool may still name the mined ones just after the block event
  dropGone(s);
}

function moved(s) {
  if (!s.recheck) return;
  s.recheck = false;
  dropGone(s);
}

function exportCsv(s) {
  const rows = [...s.held.values()].map((t) => [t.txid, t.fee_rate, t.vsize, t.fee, t.value_out, t.time]);
  download('mempool-newest.csv', toCsv(['txid', 'fee_rate_sat_vb', 'vsize_vb', 'fee_sats', 'value_out_sats', 'first_seen_unix'], rows), 'text/csv');
}

function togglePause(s, button) {
  s.paused = !s.paused;
  button.setAttribute('aria-pressed', String(s.paused));
  button.textContent = s.paused ? 'Resume' : 'Pause';
  if (!s.paused) absorb(s.held, s.latest);
  draw(s);
}

function feed(s, recent) {
  s.latest = recent;
  if (s.paused || !s.shown()) return;
  absorb(s.held, recent);
  draw(s);
}

function wire(s) {
  const box = s.root.querySelector('#m-bub-box');
  const button = box.querySelector('#m-pause');
  const click = () => togglePause(s, button);
  button.addEventListener('click', click);
  const offs = [
    side.wireSide(s.aside, {
      hover: (id) => s.map?.highlight(id),
      select: (id) => { s.map?.select(id, false); select(s, id); },
      open: (id) => { s.map?.select(id, false); s.map?.openSelected(); },
    }),
    mountSeg(box.querySelector('#m-size'), (metric) => { s.metric = metric; draw(s); }),
    mountExport(box, { csv: () => exportCsv(s), png: () => s.map?.exportPng('mempool-bubbles.png') }),
  ];
  return () => { button.removeEventListener('click', click); offs.forEach((off) => off()); };
}

/** Wires the bubbles; the map (and its wasm) is loaded the first time they are on screen.
 *  Returns { feed(recent), mined(), moved(), show(), destroy() }; moved() is a mempool event. */
export function mountBubbles(root, recent, signal, shown) {
  const s = { root, signal, shown, held: new Map(), latest: recent, metric: 'value', paused: false, map: null, creating: false, sel: null, recheck: false };
  s.aside = root.querySelector('#m-side');
  absorb(s.held, recent);
  status(s);
  const off = wire(s);
  const show = () => { if (!s.paused) absorb(s.held, s.latest); status(s); if (s.map) draw(s); else create(s); };
  if (shown()) create(s);
  return {
    feed: (r) => feed(s, r),
    mined: () => mined(s),
    moved: () => moved(s),
    show,
    destroy: () => { off(); s.map?.destroy(); },
  };
}
