// Canvas 2D time-series chart. No dependencies.
//
//   const c = createChart(canvas, {
//     x: 'time',              // 'time' (unix seconds) | 'number'
//     y: { log: false, fmt, zero },  // zero defaults to true for bar and area
//     series: [{ label, color: '--accent', kind: 'line'|'step'|'area'|'bar'|'band'|'stack', csv }],
//              (csv = the column name with its unit, two for a band; the label if not given)
//              (consecutive 'stack' series pile up from zero; pass each layer's own values)
//     refs: [{ y: 600, label: '10 min' }],
//     readout: el,            // hover and keyboard readout
//     sync: 'time',           // charts sharing a key share the crosshair (default for x: 'time')
//     maxGap: 180,            // do not join points further apart than this on x
//     holes: 'not read yet',  // hatch and name the breaks maxGap makes (sub-pixel ones are joined)
//     minPadL: 64, xPad: 600, // fixed left margin and x padding, so stacked charts line up
//     xName: 'height',        // CSV name of a numeric x
//     months: true,           // each point is a month: labelled and read as `Dec 2026`
//   })
//   c.setData(xs, ys, times)  // xs ascending, ys one array per series (NaN = gap); a band takes two
//   c.setMaxGap(n)            // the step between points changed
//   c.setSeries(series)       // other series; follow with setData
//   c.setRange(x0, x1)        // null = whole series
//   c.exportPng('name.png'); c.exportCsv('name.csv')   // exactly what is shown
//   c.exportCsv('name.csv', (i, n) => keep)             // without points that only shape the drawing
//   c.destroy()
import { lowerBound, upperBound, isGap, yDomain, yTickValues, xTicks, stackTops, zeroBased, tick, monthAxis, monthName } from './chart-scale.js';
import { TICK_FONT, css, xp, yp, medianGap, drawStatic, drawCrosshair, drawEmpty } from './chart-draw.js';
import { toCsv, download, downloadCanvas } from './export.js';

const PAD_T = 10, PAD_B = 24, PAD_R = 8;
/** Room under the plot for a label of two lines, and left of it for the zone of a time axis. */
const PAD_B_TWO = 34, ZONE_PAD = 30;
const MIN_TICK_GAP = 18;
const TALL_PLOT = 100;
const MIN_TALL_TICKS = 4;
const PAGE_STEP = 10;
const peers = new Set();

const stamp = (t) => `${new Date(t * 1000).toISOString().slice(0, 16).replace('T', ' ')} UTC`;

function defaultYFmt(v, log) {
  if (v == null || v !== v) return '';
  if (log) return tick(v);
  return v % 1 === 0 ? String(v) : v.toFixed(2).replace(/^-(?=0\.00$)/, '');
}

// Drop y ticks closer than MIN_TICK_GAP, keeping at least `minKeep`.
function thinByGap(ticks, toPx, minKeep) {
  let keep = ticks;
  for (let changed = true; changed && keep.length > minKeep;) {
    const next = [keep[0]];
    for (const v of keep.slice(1)) if (Math.abs(toPx(next[next.length - 1]) - toPx(v)) >= MIN_TICK_GAP) next.push(v);
    changed = next.length !== keep.length;
    keep = next;
  }
  return keep;
}

/** The x range around a lone bar, which has no neighbour to take a width from: a month, or one. */
const LONE_SLOT = { time: 30 * 86400, number: 1 };

const isBarred = (ch) => ch.series.some((s) => s.kind === 'bar');

/** The one tick under a lone bar: its own value. */
const loneTick = (x, type) => ({ ticks: [x], fmt: type === 'time' ? (v) => new Date(v * 1000).toISOString().slice(0, 10) : String });

function visibleSpan(ch) {
  const { xs, range } = ch;
  if (!xs.length) return null;
  const lo = range[0] != null ? range[0] : xs[0];
  const hi = range[1] != null ? range[1] : xs[xs.length - 1];
  const i0 = lowerBound(xs, lo);
  const i1 = upperBound(xs, hi) - 1;
  return (hi > lo || (hi === lo && isBarred(ch))) && i1 >= i0 ? { lo, hi, i0, i1 } : null;
}

function yAxis(ch, p, g) {
  const ph = p.ph;
  const toPx = (v) => yp(p, v);
  const ticks = thinByGap(yTickValues(p.domainLo, p.domainHi, p.log), toPx, ph >= TALL_PLOT ? MIN_TALL_TICKS : 1);
  const seen = new Map();
  for (const v of ticks) if (!seen.has(ch.yFmt(v))) seen.set(ch.yFmt(v), v);
  p.yTicks = [...seen.values()];
  p.yLabels = [...seen.keys()];
  g.font = TICK_FONT;
  p.padL = Math.max(ch.minPadL, ch.x === 'time' ? ZONE_PAD : 0, Math.ceil(8 + Math.max(0, ...p.yLabels.map((s) => g.measureText(s).width))));
}

/** The x ticks and their labels: a monthly chart names the months its points stand for. */
function xAxis(ch, span) {
  if (ch.months) return monthAxis(Array.from(ch.xs.slice(span.i0, span.i1 + 1)));
  return span.hi > span.lo ? xTicks(span.lo, span.hi, ch.x) : loneTick(span.lo, ch.x);
}

function buildPlot(ch, w, h, g) {
  const span = visibleSpan(ch);
  const dom = span && yDomain(ch.plotys, span.i0, span.i1, ch);
  if (!dom) return null;
  if (ch.series.some((s) => s.kind === 'stack')) dom.domainLo = 0;
  const axis = xAxis(ch, span);
  const xFmt = ch.xFmt || axis.fmt;
  const padB = axis.ticks.some((v, i) => xFmt(v, i).includes('\n')) ? PAD_B_TWO : PAD_B;
  const p = { ...span, ...dom, log: ch.log, zero: ch.zero, padT: PAD_T, ph: h - PAD_T - padB, anchor: axis.anchor };
  yAxis(ch, p, g);
  p.pw = w - p.padL - PAD_R;
  p.slot = medianGap(ch.xs, p.i0, p.i1) || LONE_SLOT[ch.x] || 1;
  const half = ch.xPad ?? (isBarred(ch) ? p.slot / 2 : 0);
  p.xLo = p.lo - half;
  p.xHi = p.hi + half;
  p.xTicks = axis.ticks;
  p.xFmt = xFmt;
  return p;
}

// Indexes where series `spec` (starting at y array `yi`) has a value.
function countPoints(ch, p, spec, yi) {
  let n = 0;
  for (let i = p.i0; i <= p.i1; i++) {
    const gap = isGap(ch.yys[yi][i], p.log) || (spec.kind === 'band' && isGap(ch.yys[yi + 1][i], p.log));
    if (!gap) n++;
  }
  return n;
}

function setHooks(ch, p) {
  const d = ch.canvas.dataset;
  d.xrange = `${p.lo},${p.hi}`;
  d.yrange = `${p.domainLo},${p.domainHi}`;
  d.ticks = JSON.stringify(p.yLabels);
  d.visible = String(upperBound(ch.xs, p.hi) - lowerBound(ch.xs, p.lo));
  d.plot = `${p.padL},${p.padT},${p.pw},${p.ph}`;
  let yi = 0;
  d.series = JSON.stringify(ch.series.map((spec) => {
    const n = countPoints(ch, p, spec, yi);
    yi += spec.kind === 'band' ? 2 : 1;
    return { label: spec.label, kind: spec.kind || 'line', n };
  }));
}

function xLabel(ch, i) {
  const v = ch.xs[i];
  if (ch.months) return monthName(v);
  if (ch.x === 'time') return stamp(v);
  if (ch.times) return `${v} · ${stamp(ch.times[i])}`;
  return ch.xFmt ? ch.xFmt(v) : String(v);
}

// A stack reads as its total followed by the layers that are not empty.
function stackText(ch, i) {
  // A hole in the data is not a total of zero.
  if (ch.yys.every((ys) => !Number.isFinite(ys[i]))) return `${xLabel(ch, i)} · ${ch.holes || 'no data'}`;
  const layers = ch.series.map((spec, s) => [spec.label, ch.yys[s][i]]).filter(([, v]) => v > 0);
  const total = layers.reduce((sum, [, v]) => sum + v, 0);
  return [xLabel(ch, i), `total ${ch.yFmt(total)}`, ...layers.map(([label, v]) => `${label}: ${ch.yFmt(v)}`)].join(' · ');
}

function readoutText(ch, i) {
  if (ch.series.length && ch.series.every((s) => s.kind === 'stack')) return stackText(ch, i);
  const fmt = (v) => ch.yFmt(v == null || v !== v ? null : v);
  let yi = 0;
  const parts = ch.series.map((spec) => {
    const label = spec.label || 'value';
    const a = ch.yys[yi++][i];
    if (spec.kind !== 'band') return `${label}: ${fmt(a)}`;
    const b = ch.yys[yi++][i];
    return `${label}: ${a === a && b === b ? `${fmt(a)}–${fmt(b)}` : '–'}`;
  });
  const extra = ch.extraReadout && ch.extraReadout(i);
  return [xLabel(ch, i), ...parts, ...(extra ? [extra] : [])].join(' · ');
}

// Sizes the visible and offscreen canvases in device pixels.
function sizeCanvas(ch, w, h) {
  const dpr = window.devicePixelRatio || 1;
  const pw = Math.round(w * dpr), ph = Math.round(h * dpr);
  for (const c of [ch.canvas, ch.off]) {
    if (c.width !== pw || c.height !== ph) { c.width = pw; c.height = ph; }
  }
  return dpr;
}

function context(canvas, dpr, w, h) {
  const g = canvas.getContext('2d');
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, w, h);
  return g;
}

function paintBase(ch, dpr, w, h) {
  const g = context(ch.off, dpr, w, h);
  ch.plot = buildPlot(ch, w, h, g);
  if (ch.plot) {
    drawStatic(ch, g, ch.plot);
    setHooks(ch, ch.plot);
    delete ch.canvas.dataset.empty;
  } else {
    drawEmpty(g, w, h, ch.emptyText);
    ch.canvas.dataset.empty = '1';
  }
  ch.dirty = false;
}

function render(ch) {
  const w = ch.canvas.clientWidth, h = ch.canvas.clientHeight;
  if (!w || !h) return;
  const dpr = sizeCanvas(ch, w, h);
  if (ch.dirty) paintBase(ch, dpr, w, h);
  const g = context(ch.canvas, dpr, w, h);
  g.drawImage(ch.off, 0, 0, w, h);
  if (!ch.plot) return;
  if (ch.hover >= 0) drawCrosshair(ch, g, ch.plot, ch.hover);
  if (ch.readout) ch.readout.textContent = ch.hover >= 0 ? readoutText(ch, ch.hover) : '';
}

function request(ch, dirty = false) {
  ch.dirty = ch.dirty || dirty;
  cancelAnimationFrame(ch.raf);
  ch.raf = requestAnimationFrame(() => render(ch));
}

function setHover(ch, i) {
  if (i === ch.hover) return;
  ch.hover = i;
  if (i >= 0) ch.canvas.dataset.hover = String(i);
  else delete ch.canvas.dataset.hover;
  request(ch);
}

// Index of the visible point nearest to x value `v`, or -1.
function nearest(ch, v) {
  const span = visibleSpan(ch);
  if (!span) return -1;
  const at = Math.min(span.i1, Math.max(span.i0, lowerBound(ch.xs, v)));
  if (at > span.i0 && Math.abs(ch.xs[at - 1] - v) <= Math.abs(ch.xs[at] - v)) return at - 1;
  return at;
}

// Shows index `i` here and the same x value on every chart sharing the sync key.
function point(ch, i) {
  setHover(ch, i);
  if (!ch.sync) return;
  for (const other of peers) {
    if (other === ch || other.sync !== ch.sync) continue;
    const span = i >= 0 && visibleSpan(other);
    const v = ch.xs[i];
    setHover(other, span && v >= span.lo && v <= span.hi ? nearest(other, v) : -1);
  }
}

function onPointer(ch, ev) {
  const p = ch.plot;
  if (!p) return;
  const px = ev.clientX - ch.canvas.getBoundingClientRect().left;
  point(ch, nearest(ch, p.xLo + (px - p.padL) / p.pw * (p.xHi - p.xLo)));
}

function keyTarget(ch, key, shift) {
  const span = visibleSpan(ch);
  if (!span) return null;
  if (key === 'Home') return span.i0;
  if (key === 'End') return span.i1;
  if (key === 'Escape') return -1;
  const step = { ArrowLeft: -1, ArrowRight: 1 }[key];
  if (!step) return null;
  const from = ch.hover >= 0 ? ch.hover + step * (shift ? PAGE_STEP : 1) : span.i1;
  return Math.min(span.i1, Math.max(span.i0, from));
}

function onKey(ch, ev) {
  const i = keyTarget(ch, ev.key, ev.shiftKey);
  if (i == null) return;
  ev.preventDefault();
  point(ch, i);
}

function ownReadout(canvas) {
  const el = document.createElement('span');
  el.className = 'sr';
  canvas.after(el);
  return el;
}

function describe(ch) {
  const c = ch.canvas;
  c.tabIndex = 0;
  c.setAttribute('role', 'img');
  if (!c.hasAttribute('aria-label')) c.setAttribute('aria-label', `Chart: ${ch.series.map((s) => s.label || 'value').join(', ')}. Arrow keys read values.`);
  if (!ch.readout) ch.readout = ch.made = ownReadout(c);
  ch.readout.setAttribute('aria-live', 'polite');
}

// Attaches every listener and observer; returns the function that removes them.
function listen(ch) {
  const c = ch.canvas;
  const leave = () => point(ch, -1);
  const on = { pointermove: (ev) => onPointer(ch, ev), pointerleave: leave, keydown: (ev) => onKey(ch, ev), blur: leave };
  for (const [type, fn] of Object.entries(on)) c.addEventListener(type, fn);
  const redraw = () => request(ch, true);
  const ro = new ResizeObserver(redraw);
  ro.observe(c);
  const theme = new MutationObserver(redraw);
  theme.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
  const scheme = matchMedia('(prefers-color-scheme: light)');
  scheme.addEventListener('change', redraw);
  document.fonts.ready.then(redraw);
  return () => {
    for (const [type, fn] of Object.entries(on)) c.removeEventListener(type, fn);
    ro.disconnect();
    theme.disconnect();
    scheme.removeEventListener('change', redraw);
  };
}

const typed = (a) => (a instanceof Float64Array ? a : new Float64Array(a));

function setData(ch, xs, ys, times) {
  ch.xs = typed(xs);
  ch.yys = (ys || []).map(typed);
  ch.plotys = stackTops(ch.series, ch.yys);
  ch.times = times ? typed(times) : null;
  ch.range = [null, null];
  setHover(ch, -1);
  request(ch, true);
}

/** A series' CSV columns: its `csv` names (two for a band), which carry the unit, else its label. */
function csvNames(s) {
  if (s.csv) return [s.csv].flat();
  return s.kind === 'band' ? [`${s.label} low`, `${s.label} high`] : [s.label || 'value'];
}

function csvHeader(ch) {
  const names = ch.series.flatMap(csvNames);
  return [ch.x === 'time' ? 'time_utc' : ch.xName, ...(ch.times ? ['time_utc'] : []), ...names];
}

function exportCsv(ch, name, keep = () => true) {
  const span = visibleSpan(ch);
  const rows = [];
  const iso = (t) => new Date(t * 1000).toISOString();
  for (let i = span ? span.i0 : 0; span && i <= span.i1; i++) {
    if (!keep(i, ch.xs.length)) continue;
    rows.push([ch.x === 'time' ? iso(ch.xs[i]) : ch.xs[i], ...(ch.times ? [iso(ch.times[i])] : []), ...ch.yys.map((a) => a[i])]);
  }
  download(name, toCsv(csvHeader(ch), rows), 'text/csv');
}

function destroy(ch, unlisten) {
  unlisten();
  peers.delete(ch);
  cancelAnimationFrame(ch.raf);
  delete ch.canvas.dataset.hover;
  if (ch.readout) ch.readout.textContent = '';
  if (ch.made) ch.made.remove();
  ch.plot = null;
}

function newState(canvas, { x = 'time', y = {}, series = [], refs = [], readout = null, xFmt, extraReadout, sync, maxGap = 0, holes = '', emptyText = 'No data', minPadL = 0, xPad, xName = 'x', months = false }) {
  const { log = false, fmt } = y;
  const zero = zeroBased(series, y.zero);
  return {
    canvas, x, months, series, refs, readout, xFmt, extraReadout, log, zero, emptyText, maxGap, holes, minPadL, xPad, xName,
    sync: sync !== undefined ? sync : (x === 'time' ? 'time' : null),
    yFmt: (v) => (fmt ? fmt(v) : defaultYFmt(v, log)),
    xs: new Float64Array(0), yys: [], plotys: [], times: null, range: [null, null],
    hover: -1, raf: 0, plot: null, dirty: true, made: null, off: document.createElement('canvas'),
  };
}

export function createChart(canvas, options = {}) {
  const ch = newState(canvas, options);
  describe(ch);
  const unlisten = listen(ch);
  peers.add(ch);
  return {
    setData: (xs, ys, times) => setData(ch, xs, ys, times),
    setSeries: (series) => { ch.series = series; },
    setMaxGap: (gap) => { ch.maxGap = gap; request(ch, true); },
    setRange: (lo, hi) => { ch.range = [lo, hi]; request(ch, true); },
    redraw: () => request(ch, true),
    show: (x) => point(ch, x == null ? -1 : nearest(ch, x)),
    exportPng: (name) => downloadCanvas(canvas, name, css('--panel')),
    exportCsv: (name, keep) => exportCsv(ch, name, keep),
    destroy: () => destroy(ch, unlisten),
  };
}
