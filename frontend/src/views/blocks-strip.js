// /blocks, Visualize: one tile per block, filled as high as the block was full, coloured by median fee.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { blockHref, emptyState, errorState, loadingState } from '../lib/ui.js';
import { seg, mountSeg } from '../lib/frame.js';
import { rateBucket } from '../lib/txgrid.js';
import { bandLabel, bandsOf } from '../lib/bands.js';
import { WEIGHT_MAX } from './blocks-data.js';

const DEFAULT_BLOCKS = 1008;
const WINDOWS = [['144', '1 day'], [String(DEFAULT_BLOCKS), '1 week']];
const HINT = 'Point at a tile, or focus the strip and use the arrow keys. Enter opens the block.';

const swatch = (band) => html`<span><i style="background:var(--fee-${band})"></i>${bandLabel(band)}</span>`;

export const strip = () => html`<section class="panel"><header class="ph"><h2>Block strip</h2><span class="unit">newest first</span>
  <div class="ph-ctl">${seg({ id: 'bs-win', label: 'Window', options: WINDOWS, value: DEFAULT_BLOCKS })}</div></header>
  <p class="src">Fill height = weight of 4 MWU. Colour = median fee rate, sat/vB:</p><div class="band-legend" id="bs-legend"></div>
  <p class="bs-read" id="bs-read" aria-live="polite">${HINT}</p><div id="bs-tiles">${loadingState(200)}</div></section>`;

/** Tiles for every height of from..to, newest first; heights without statistics are hatched. */
export function tiles(d, from, to) {
  const at = new Map(d.height.map((h, i) => [h, i]));
  const out = [];
  for (let h = to; h >= from; h--) {
    const i = at.get(h);
    const fill = i == null ? '' : html`<i style="height:${((d.weight[i] / WEIGHT_MAX) * 100).toFixed(1)}%;background:var(--fee-${rateBucket(d.fee_rate_p50[i])})"></i>`;
    out.push(html`<a class="bt${i == null ? ' none' : ''}" href="${blockHref(h)}" data-h="${h}" tabindex="${h === to ? 0 : -1}" aria-label="Block ${h}">${fill}</a>`);
  }
  return out;
}

function describe(d, h) {
  const i = d.height.indexOf(h);
  if (i < 0) return `Block ${f.int(h)}: not read yet`;
  const median = f.feeRate(d.fee_rate_p50[i], d.exact[i]);
  return html`Block ${f.int(h)} · ${f.absTime(d.time[i])} · ${d.pools[d.pool[i]] || 'Unknown'} · ${f.int(d.tx_count[i])} txs · ${((d.weight[i] / WEIGHT_MAX) * 100).toFixed(1)} % full · median ${median} sat/vB`;
}

const STEPS = { ArrowLeft: -1, ArrowRight: 1 };

function onKey(box, ev) {
  const step = STEPS[ev.key];
  const tile = ev.target.closest('.bt');
  if (!step || !tile) return;
  const next = step < 0 ? tile.previousElementSibling : tile.nextElementSibling;
  if (!next) return;
  ev.preventDefault();
  tile.tabIndex = -1;
  next.tabIndex = 0;
  next.focus();
}

const UNREAD = html`<span><i class="hatch"></i>not read yet</span>`;

/** The legend lists the bands of the tiles shown, and the hatch when some of `asked` are unread. */
function paintLegend(s, d, asked) {
  s.legend.innerHTML = html`${bandsOf(d.fee_rate_p50).map(swatch)}${d.height.length < asked ? UNREAD : ''}`.s;
}

async function load(s) {
  const size = s.size;
  const from = Math.max(0, s.to - size + 1);
  try {
    const d = await api.get(`/api/blocks/stats?from=${from}&to=${s.to}`, { signal: s.signal });
    if (size !== s.size || s.signal.aborted) return;
    s.data = d;
    paintLegend(s, d, s.to - from + 1);
    s.box.innerHTML = d.height.length ? html`<div class="strip">${tiles(d, from, s.to)}</div>`.s : emptyState({ title: 'No block statistics in this range', height: 200 }).s;
  } catch (e) {
    if (e.name !== 'AbortError') s.box.innerHTML = errorState({ error: e, height: 200 }).s;
  }
}

/** Wires the strip; it loads on the first `show()`. */
export function mountStrip(root, to, signal) {
  const s = { to, signal, size: DEFAULT_BLOCKS, shown: false, data: null, box: root.querySelector('#bs-tiles'), legend: root.querySelector('#bs-legend') };
  const read = (ev) => {
    const tile = ev.target.closest('.bt');
    if (tile) root.querySelector('#bs-read').innerHTML = html`${describe(s.data, Number(tile.dataset.h))}`.s;
  };
  s.box.addEventListener('pointerover', read);
  s.box.addEventListener('focusin', read);
  s.box.addEventListener('keydown', (ev) => onKey(s.box, ev));
  const off = mountSeg(root.querySelector('#bs-win'), (v) => { s.size = Number(v); load(s); });
  return {
    show: () => { if (!s.shown) { s.shown = true; load(s); } },
    move: (next) => { s.to = next; if (s.shown) load(s); },
    destroy: off,
  };
}
