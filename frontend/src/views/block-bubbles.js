// Block page, Visualize tab: the block's transactions as bubbles, with lines from a transaction to
// the ones that spend its outputs in the same block.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, errorState, loadingState, layingOut } from '../lib/ui.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';
import { decodeAbtx, exactRate } from '../lib/abtx.js';
import { rateBucket, RATE_EDGES } from '../lib/txgrid.js';
import { feePalette } from '../lib/gridthumb.js';
import { watchTheme } from '../graph/theme.js';
import { bandsOf } from '../lib/bands.js';
import { drawBubbleLabels } from '../lib/bubblelabels.js';
import * as side from '../lib/mapside.js';
import { COINBASE_COLOR, legendHtml } from '../lib/gridpanel.js';
import { download, toCsv, downloadCanvas } from '../lib/export.js';
import { METRICS, choose, arrange, metricOf } from '../lib/bubbledata.js';

const PENDING = 202;
const RETRY_MS = 1500;
const MAX_TRIES = 30;
// Drawn once and kept as a bitmap, so hovering costs the same for any count.
const WIDE = { limit: 5000, height: 640 };
const NARROW = { limit: 2500, height: 400, below: 700 };

const body = () => html`<p class="ms-read" id="bb-read"></p>
  <div class="map-cols"><div class="map-main"><div class="map-legend" id="bb-leg"></div>
  <p class="sk-readout" id="bb-ro" aria-live="polite">${matchMedia('(pointer: coarse)').matches ? 'Tap a bubble for its figures.' : 'Point at a bubble, or focus the picture and use the arrow keys.'}</p>
  <div id="bb-box"><div id="bb-state"></div><canvas id="bb-canvas" tabindex="0" role="application" aria-label="Transaction bubbles: arrow keys select, Enter opens" hidden></canvas></div>
  <p class="caption" id="bb-cap"></p></div>${side.mapSide('bb-side')}</div>`;

const unitText = (metric) => `area = ${METRICS[metric]}, colour = fee rate`;

const shell = () => panel({
  title: 'Transaction bubbles', unit: unitText('value'), id: 'bb',
  controls: html`${seg({ id: 'bb-metric', label: 'Bubble size', options: [['value', 'Value'], ['fee', 'Fee'], ['vsize', 'vsize']], value: 'value' })}${exportMenu([{ kind: 'csv' }, { kind: 'png' }])}`,
  body: body(),
});

class Bubbles {
  constructor(root, url, ctx) {
    Object.assign(this, { root, url, ctx, sel: null, pool: '', metric: 'value', abtx: null, plan: null, cursor: -1, width: 0 });
    this.canvas = root.querySelector('#bb-canvas');
    this.base = document.createElement('canvas');
  }

  state(content) {
    const el = this.root.querySelector('#bb-state');
    el.hidden = !content;
    el.innerHTML = content ? String(content) : '';
    this.canvas.hidden = !!content;
  }

  async fetchPack(attempt = 0) {
    const r = await fetch(this.url, { signal: this.ctx.signal });
    if (r.status === PENDING && attempt < MAX_TRIES) {
      this.state(html`<p class="caption" role="status">The server is resolving this block’s values… attempt ${attempt + 1}</p>`);
      await new Promise((resolve) => { this.timer = setTimeout(resolve, RETRY_MS); });
      return this.fetchPack(attempt + 1);
    }
    if (!r.ok || r.status === PENDING) throw Object.assign(new Error(`HTTP ${r.status}`), { status: r.status });
    return decodeAbtx(await r.arrayBuffer());
  }

  async load() {
    this.state(loadingState(360));
    try {
      this.abtx = await this.fetchPack();
      if (!this.abtx.value) throw new Error('This server does not send transaction values.');
    } catch (e) {
      if (e.name !== 'AbortError') this.state(errorState({ error: e, height: 360 }));
      return;
    }
    this.state(null);
    this.rebuild();
  }

  async rebuild() {
    const width = this.root.querySelector('#bb-box').clientWidth;
    if (!this.abtx || !width) return;
    this.width = width;
    const size = width < NARROW.below ? NARROW : WIDE;
    this.height = size.height;
    const run = this.run = (this.run || 0) + 1;
    const plan = choose(this.abtx, this.metric, size.limit);
    if (!this.plan) this.state(layingOut(plan.bubbles.length));
    await arrange(plan.bubbles, width, size.height);
    if (run !== this.run || this.ctx.signal.aborted) return;
    this.plan = plan;
    this.ordered = [...this.plan.bubbles].sort((a, b) => b.m - a.m);
    this.cursor = -1;
    this.state(null);
    this.draw();
    this.caption();
    this.legend();
    this.words();
    this.select(this.sel);
  }

  colorOf(b) {
    if (b.i === 0) return COINBASE_COLOR;
    return this.palette[b.band ?? rateBucket(this.abtx.rate[b.i])];
  }

  lines() {
    const out = [];
    const { links } = this.abtx;
    for (let k = 0; k < links.length; k += 2) {
      const a = this.plan.at[links[k]];
      const b = this.plan.at[links[k + 1]];
      if (a && b) out.push([a, b]);
    }
    return out;
  }

  sizeCanvas(canvas) {
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.round(this.width * dpr);
    canvas.height = Math.round(this.height * dpr);
    const g = canvas.getContext('2d');
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    return g;
  }

  /** One path per colour: thousands of single fills would take far longer. */
  fill(g) {
    const paths = new Map();
    for (const b of this.plan.bubbles) {
      const color = this.colorOf(b);
      if (!paths.has(color)) paths.set(color, new Path2D());
      const r = Math.max(0.5, b.r - 0.5);
      paths.get(color).moveTo(b.x + r, b.y);
      paths.get(color).arc(b.x, b.y, r, 0, 2 * Math.PI);
    }
    for (const [color, path] of paths) { g.fillStyle = color; g.fill(path); }
  }

  outlineBands(g) {
    g.setLineDash([3, 3]);
    g.strokeStyle = getComputedStyle(this.root).color;
    for (const b of this.plan.bubbles.filter((x) => x.count)) {
      g.beginPath();
      g.arc(b.x, b.y, b.r, 0, 2 * Math.PI);
      g.stroke();
    }
    g.setLineDash([]);
  }

  drawBase() {
    // Read at every drawing: the legend's swatches follow the theme by themselves.
    this.palette = feePalette();
    const g = this.sizeCanvas(this.base);
    this.fill(g);
    this.outlineBands(g);
    this.drawn = this.lines();
    this.stroke(g, this.drawn, 0.75, 1);
    this.labelled = drawBubbleLabels(g, this.plan.bubbles, (b) => this.textOf(b), this.root);
  }

  textOf(b) {
    const figure = side.measureShort(this.metric, b.m);
    if (b.count) return { names: [`${f.int(b.count)} txs`], figure };
    const id = this.abtx.txidHex(b.i);
    const names = [f.short(id, 6), f.short(id, 4)];
    return { names: b.i === 0 ? [this.pool, 'coinbase'].filter(Boolean) : names, figure };
  }

  stroke(g, lines, alpha, width) {
    g.strokeStyle = getComputedStyle(this.root).color;
    g.globalAlpha = alpha;
    g.lineWidth = width;
    g.beginPath();
    for (const [a, b] of lines) { g.moveTo(a.x, a.y); g.lineTo(b.x, b.y); }
    g.stroke();
    g.globalAlpha = 1;
  }

  draw() {
    this.drawBase();
    this.canvas.style.height = `${this.height}px`;
    this.paintFrame();
    Object.assign(this.canvas.dataset, { n: String(this.abtx.n), bubbles: String(this.plan.bubbles.length), aggregated: String(this.plan.aggregated), lines: String(this.drawn.length), labelled: String(this.labelled), metric: this.metric, largest: [this.ordered[0].x, this.ordered[0].y, this.ordered[0].r].map(Math.round).join() });
  }

  ring(g, b, width) {
    g.strokeStyle = getComputedStyle(this.root).color;
    g.lineWidth = width;
    g.beginPath();
    g.arc(b.x, b.y, b.r + 1.5, 0, 2 * Math.PI);
    g.stroke();
  }

  paintFrame(hot) {
    const g = this.sizeCanvas(this.canvas);
    g.drawImage(this.base, 0, 0, this.width, this.height);
    const chosen = this.bubbleOf(this.sel);
    if (chosen) this.ring(g, chosen, 3.5);
    if (!hot) return;
    this.stroke(g, this.drawn.filter((l) => l.includes(hot)), 1, 2.5);
    this.ring(g, hot, 2);
  }

  /** Coinbase, then the colour of each band the block's other transactions are in. */
  legend() {
    const marks = [['sw-area', `area = ${METRICS[this.metric]}`], ['sw-line', 'lines = spent in the same block']];
    if (this.plan.aggregated) marks.push(['sw-dash', 'dashed = smaller ones summed per band']);
    this.root.querySelector('#bb-leg').innerHTML = legendHtml(bandsOf(this.abtx.rate.subarray(1)), true, marks).s;
  }

  /** A transaction of the block, as the side panel reads it. */
  txAt(i) {
    const a = this.abtx;
    const [value, fee, vsize] = ['value', 'fee', 'vsize'].map((m) => metricOf(a, m, i));
    return { id: a.txidHex(i), value, fee, vsize, rate: a.rate[i], coinbase: i === 0, name: i === 0 ? this.pool : '' };
  }

  words() {
    const values = Array.from({ length: this.abtx.n }, (_, i) => metricOf(this.abtx, this.metric, i));
    const spenders = new Set(Array.from(this.abtx.links).filter((_, k) => k % 2 === 1)).size;
    const lead = side.reading(values, this.metric);
    this.root.querySelector('#bb-read').textContent = `${lead}${lead ? '; ' : ''}${f.int(spenders)} spend an output of the same block.`;
    const top = values.map((_, i) => i).sort((a, b) => values[b] - values[a]).slice(0, side.TOP_ROWS);
    this.topAt = new Map(top.map((i) => [this.abtx.txidHex(i), i]));
    const total = values.reduce((s, v) => s + v, 0);
    side.paintSide(this.aside, { rows: top.map((i) => this.txAt(i)), metric: this.metric, total });
    side.markRows(this.aside, null, this.sel);
  }

  idOf(b) {
    return b && !b.count ? this.abtx.txidHex(b.i) : null;
  }

  /** A transaction's position, for one in the list or with a bubble that was picked. */
  position(id) {
    if (id == null) return -1;
    return this.topAt.get(id) ?? this.plan.bubbles.find((b) => this.idOf(b) === id)?.i ?? -1;
  }

  bubbleOf(id) {
    const i = this.position(id);
    return i < 0 ? null : this.plan.at[i];
  }

  select(id) {
    this.sel = id;
    const i = this.position(id);
    side.paintDetail(this.aside, i < 0 ? null : this.txAt(i));
    side.markRows(this.aside, this.idOf(this.hot), id);
    this.canvas.dataset.selected = id || '';
    this.paintFrame(this.hot);
  }

  caption() {
    const { aggregated, bubbles } = this.plan;
    const spends = this.abtx.links.length / 2;
    const bands = bubbles.filter((b) => b.count).length;
    this.root.querySelector('.ph .unit').textContent = unitText(this.metric);
    this.root.querySelector('#bb-cap').textContent = `${f.int(this.abtx.n)} transactions, bubble area = ${METRICS[this.metric]} (very small ones are drawn at a minimum size). `
      + (aggregated ? `The smallest ${f.int(aggregated)} are summed into ${bands} dashed bubbles, one per fee band. ` : '')
      + `${f.int(this.drawn.length)} of ${f.int(spends)} in-block spends drawn as lines.`;
  }

  describe(b) {
    if (b.count) return `${f.int(b.count)} smaller transactions, fee band ${b.band + 1} of ${RATE_EDGES.length + 1}: ${side.measureText(this.metric, b.m)} together`;
    const a = this.abtx;
    const value = `${f.amount(a.value[b.i])} ${f.unitLabel()}`;
    const rate = b.i === 0 ? 'coinbase' : `${f.rate(a.rate[b.i])} sat/vB, fee ${f.exact(metricOf(a, 'fee', b.i))}`;
    return `${f.short(a.txidHex(b.i), 8)} · value ${value} · ${rate} · ${f.int(a.vsize[b.i])} vB`;
  }

  point(b) {
    this.hot = b;
    this.paintFrame(b);
    side.markRows(this.aside, this.idOf(b), this.sel);
    if (!b) return;
    this.root.querySelector('#bb-ro').textContent = this.describe(b);
    this.canvas.dataset.hover = b.count ? '' : this.abtx.txidHex(b.i);
  }

  pick(ev) {
    const box = this.canvas.getBoundingClientRect();
    const x = ev.clientX - box.left;
    const y = ev.clientY - box.top;
    return this.plan?.bubbles.find((b) => (b.x - x) ** 2 + (b.y - y) ** 2 <= Math.max(b.r, 3) ** 2);
  }

  open(id) {
    if (id) this.ctx.navigate(`/tx/${id}`);
  }

  onKey(ev) {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[ev.key];
    if (step && this.ordered) {
      ev.preventDefault();
      this.cursor = (this.cursor + step + this.ordered.length) % this.ordered.length;
      this.point(this.ordered[this.cursor]);
      this.select(this.idOf(this.ordered[this.cursor]));
    }
    if (ev.key === 'Enter') this.open(this.sel);
  }

  csv() {
    const a = this.abtx;
    const fee = (i) => (i === 0 ? ['', 'coinbase'] : [metricOf(a, 'fee', i), exactRate(a.rate[i])]);
    const rows = Array.from({ length: a?.n || 0 }, (_, i) => [i, a.txidHex(i), a.value[i], ...fee(i), a.vsize[i], this.plan?.at[i] ? 0 : 1]);
    return toCsv(['position', 'txid', 'output_value_sats', 'fee_sats', 'fee_rate_sat_vb', 'vsize_vb', 'summed_into_band'], rows);
  }

  /** The server reads the whole block for values and links, so ask only once the tab is shown. */
  onSize() {
    const { clientWidth } = this.root.querySelector('#bb-box');
    if (!clientWidth) return;
    if (!this.started) { this.started = true; this.load(); return; }
    if (clientWidth !== this.width) this.rebuild();
  }

  wireMap() {
    this.canvas.addEventListener('pointermove', (ev) => this.point(this.pick(ev)));
    this.canvas.addEventListener('pointerleave', () => this.plan && this.point(null));
    this.canvas.addEventListener('click', (ev) => this.plan && this.select(this.idOf(this.pick(ev))));
    this.canvas.addEventListener('dblclick', (ev) => this.open(this.idOf(this.pick(ev))));
    this.canvas.addEventListener('keydown', (ev) => this.onKey(ev));
  }

  wire(name) {
    this.aside = this.root.querySelector('#bb-side');
    this.wireMap();
    const sizes = new ResizeObserver(() => this.onSize());
    sizes.observe(this.root.querySelector('#bb-box'));
    const offs = [
      watchTheme(() => this.plan && this.draw()),
      side.wireSide(this.aside, {
        hover: (id) => this.plan && this.point(this.bubbleOf(id)),
        select: (id) => this.select(id),
        open: (id) => this.open(id),
      }),
      mountSeg(this.root.querySelector('#bb-metric'), (metric) => { this.metric = metric; this.rebuild(); }),
      mountExport(this.root, {
        csv: () => download(`${name}-bubbles.csv`, this.csv(), 'text/csv'),
        png: () => downloadCanvas(this.canvas, `${name}-bubbles.png`, getComputedStyle(document.body).backgroundColor),
      }),
    ];
    return () => { clearTimeout(this.timer); sizes.disconnect(); offs.forEach((off) => off?.()); };
  }
}

/** Fills the bubbles slot; returns { destroy }. */
export function mountBubbles(slot, id, ctx) {
  slot.innerHTML = shell().s;
  slot.hidden = false;
  const view = new Bubbles(slot.querySelector('#bb'), `/api/block/${encodeURIComponent(id)}/txs.bin?with=values,links`, ctx);
  view.pool = slot.dataset.pool || '';
  return { destroy: view.wire(`block-${id}`) };
}
