// Canvas drawing for chart.js. `ch` is the chart state, `p` the computed plot.
import { isGap, xLabelBoxes, runs } from './chart-scale.js';

export const TICK_FONT = '11px "Plex Mono", "Plex Mono Fallback", monospace';
const MIN_WIDTH = 1.5;
const MAX_WIDTH = 2;
const AREA_ALPHA = 0.12;
const BAND_ALPHA = 0.22;
const STACK_ALPHA = 0.82;
const STACK_MIN_PX = 1.5;
const BAR_FILL = 0.85;
/** A lone month or block is not drawn as wide as the chart. */
const MAX_BAR_PX = 48;
const LABEL_LINE_PX = 12;
const BIN_PX = 3;
/** More points than this share of the plot width are binned instead of drawn one by one. */
const BIN_DIVISOR = 3;
/** A hole narrower than this cannot be seen, so a chart that marks holes does not break there. */
const SEEN_PX = 1.5;
const HATCH_STEP = 6;
const HATCH_PAD = 6;

export const css = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
export const colorOf = (c) => (c && c.startsWith('--') ? css(c) : c) || css('--accent');

export const xp = (p, v) => p.padL + (v - p.xLo) / (p.xHi - p.xLo) * p.pw;
const frac = (p, v) => (p.log ? Math.log10(v / p.domainHi) / Math.log10(p.domainLo / p.domainHi) : (v - p.domainHi) / (p.domainLo - p.domainHi));
export const yp = (p, v) => p.padT + frac(p, v) * p.ph;

export function medianGap(xs, i0, i1) {
  if (i1 < i0 + 1) return 0;
  const gaps = [];
  for (let i = i0; i < i1; i++) gaps.push(xs[i + 1] - xs[i]);
  gaps.sort((a, b) => a - b);
  return gaps[gaps.length >> 1];
}

function rule(g, x0, y0, x1, y1, color) {
  g.beginPath();
  g.moveTo(x0, y0);
  g.lineTo(x1, y1);
  g.strokeStyle = color;
  g.lineWidth = 1;
  g.stroke();
}

function drawGridY(ch, g, p) {
  const bottom = p.padT + p.ph - 8;
  const line = css('--line');
  const dim = css('--dim');
  const drawn = [], pairs = [];
  g.textAlign = 'right';
  g.textBaseline = 'middle';
  p.yTicks.forEach((v, t) => {
    const py = Math.round(yp(p, v)) + 0.5;
    if (py > bottom) return; // keep clear of the x labels
    rule(g, p.padL, py, p.padL + p.pw, py, line);
    g.fillStyle = dim;
    g.fillText(p.yLabels[t], p.padL - 6, py);
    drawn.push(p.yLabels[t]);
    pairs.push([v, py]);
  });
  ch.canvas.dataset.yticks = JSON.stringify(drawn);
  ch.canvas.dataset.ygrid = JSON.stringify(pairs);
}

const widestLine = (g, s) => Math.max(...s.split('\n').map((line) => g.measureText(line).width));

/** Says once, at the start of a time axis, which clock it reads. */
function drawZone(ch, g, p) {
  if (ch.x !== 'time') return;
  g.fillStyle = css('--faint');
  g.textAlign = 'right';
  g.fillText('UTC', p.padL - 6, p.padT + p.ph + 5);
  ch.canvas.dataset.zone = 'UTC';
}

function drawGridX(ch, g, p) {
  const items = p.xTicks.map((v, i) => {
    const s = p.xFmt(v, i);
    return { s, w: widestLine(g, s), cx: Math.round(xp(p, v)) + 0.5 };
  });
  const base = p.padT + p.ph;
  const boxes = xLabelBoxes(items, p.padL + 2, p.padL + p.pw - 2, p.anchor);
  g.textBaseline = 'top';
  rule(g, p.padL, Math.round(base) + 0.5, p.padL + p.pw, Math.round(base) + 0.5, css('--line2'));
  for (const b of boxes) {
    rule(g, b.px, base, b.px, base + 3, css('--line2'));
    g.fillStyle = css('--dim');
    g.textAlign = b.align;
    b.s.split('\n').forEach((line, i) => g.fillText(line, b.tx, base + 5 + i * LABEL_LINE_PX));
  }
  drawZone(ch, g, p);
  g.textAlign = 'center';
  ch.canvas.dataset.xgrid = JSON.stringify(boxes.map((b) => [b.s, b.cx, b.w]));
}

const REF_GAP = 4;
const REF_HEIGHT = 12;

/** How many points of the curves lie under a label in `box`. */
function hitsIn(ch, p, box) {
  let hits = 0;
  for (const ys of ch.plotys) {
    for (let i = p.i0; i <= p.i1; i++) {
      const px = xp(p, ch.xs[i]);
      if (isGap(ys[i], p.log) || px < box.x || px > box.x + box.w) continue;
      const py = yp(p, ys[i]);
      if (py >= box.y - 1 && py <= box.y + REF_HEIGHT + 1) hits++;
    }
  }
  return hits;
}

/** Above or below the line, at either end: wherever the curve crosses least. */
function labelPlace(ch, g, p, label, py) {
  const w = g.measureText(label).width;
  const places = [py - REF_HEIGHT - 1, py + 3].flatMap((y) => [p.padL + p.pw - w - REF_GAP, p.padL + REF_GAP].map((x) => ({ x, y, w })));
  return places.map((box) => ({ ...box, hits: hitsIn(ch, p, box) })).reduce((best, box) => (box.hits < best.hits ? box : best));
}

function drawRefs(ch, g, p) {
  g.textBaseline = 'top';
  for (const ref of ch.refs) {
    if (ref.y == null || ref.y < p.domainLo || ref.y > p.domainHi) continue;
    const py = Math.round(yp(p, ref.y)) + 0.5;
    g.setLineDash([4, 4]);
    rule(g, p.padL, py, p.padL + p.pw, py, css('--faint'));
    g.setLineDash([]);
    if (!ref.label) continue;
    const at = labelPlace(ch, g, p, ref.label, py);
    g.fillStyle = css('--dim');
    g.textAlign = 'left';
    g.fillText(ref.label, at.x, at.y);
    ch.canvas.dataset.refHits = at.hits;
  }
}

function collect(ch, p, yi) {
  const ys = ch.plotys[yi];
  const pts = [];
  for (let i = p.i0; i <= p.i1; i++) {
    const v = ys[i];
    if (!isGap(v, p.log)) pts.push({ px: xp(p, ch.xs[i]), py: yp(p, v), v, x: ch.xs[i] });
  }
  return pts;
}

function path(g, pts, step) {
  g.moveTo(pts[0].px, pts[0].py);
  for (let k = 1; k < pts.length; k++) {
    if (step) g.lineTo(pts[k].px, pts[k - 1].py);
    g.lineTo(pts[k].px, pts[k].py);
  }
}

function fillUnder(g, pts, baseline, step) {
  g.beginPath();
  path(g, pts, step);
  g.lineTo(pts[pts.length - 1].px, baseline);
  g.lineTo(pts[0].px, baseline);
  g.globalAlpha = AREA_ALPHA;
  g.fill();
  g.globalAlpha = 1;
}

function stroke(g, pts, step) {
  g.beginPath();
  path(g, pts, step);
  g.stroke();
}

function drawBand(g, lo, hi) {
  g.beginPath();
  path(g, lo, false);
  for (let k = hi.length - 1; k >= 0; k--) g.lineTo(hi[k].px, hi[k].py);
  g.closePath();
  g.globalAlpha = BAND_ALPHA;
  g.fill();
  g.globalAlpha = 1;
}

// One bucket per BIN_PX columns: the extremes, the mean and the largest magnitude.
function binPoints(p, pts) {
  const bins = [];
  let cur = null;
  for (const pt of pts) {
    const k = Math.floor((pt.px - p.padL) / BIN_PX);
    if (!cur || cur.k !== k) {
      cur = { k, px: p.padL + k * BIN_PX + BIN_PX / 2, min: pt.v, max: pt.v, sum: 0, n: 0, peak: pt.v };
      bins.push(cur);
    }
    cur.min = Math.min(cur.min, pt.v);
    cur.max = Math.max(cur.max, pt.v);
    if (Math.abs(pt.v) > Math.abs(cur.peak)) cur.peak = pt.v;
    cur.sum += pt.v;
    cur.n++;
  }
  return bins;
}

const binAt = (p, bins, value) => bins.map((b) => ({ px: b.px, py: yp(p, value(b)) }));

function drawBinned(g, p, bins, kind, baseline) {
  const mean = binAt(p, bins, (b) => b.sum / b.n);
  if (kind === 'area' || kind === 'bar') fillUnder(g, mean, baseline, false);
  drawBand(g, binAt(p, bins, (b) => b.min), binAt(p, bins, (b) => b.max));
  stroke(g, mean, false);
}

function drawBars(g, p, items, width, spec, baseline) {
  for (const it of items) {
    g.fillStyle = spec.color ? colorOf(spec.color) : css(it.v < 0 ? '--neg' : '--pos');
    g.fillRect(it.px - width / 2, Math.min(it.py, baseline), width, Math.abs(it.py - baseline));
  }
}

function mark(marks, first, last) {
  marks[0] = Math.min(marks[0], first);
  marks[1] = Math.max(marks[1], last);
}

// Signed bars keep their peaks; coloured series become a min/max band and a mean line.
function drawDense(g, p, pts, spec, baseline, marks) {
  const bins = binPoints(p, pts);
  mark(marks, bins[0].px - BIN_PX / 2, bins[bins.length - 1].px + BIN_PX / 2);
  if (spec.kind === 'bar' && !spec.color) {
    drawBars(g, p, bins.map((b) => ({ px: b.px, v: b.peak, py: yp(p, b.peak) })), BIN_PX - 1, spec, baseline);
  } else {
    drawBinned(g, p, bins, spec.kind, baseline);
  }
  return bins.length;
}

function drawSparseBars(ch, g, p, pts, spec, baseline, marks) {
  const width = Math.min(MAX_BAR_PX, Math.max(1, p.slot / (p.xHi - p.xLo) * p.pw * BAR_FILL));
  drawBars(g, p, pts, width, spec, baseline);
  mark(marks, pts[0].px - width / 2, pts[pts.length - 1].px + width / 2);
}

// The widest x step still joined.
function gapLimit(ch, p) {
  return ch.holes ? Math.max(ch.maxGap, SEEN_PX * (p.xHi - p.xLo) / p.pw) : ch.maxGap;
}

function hatch(g, x0, x1, top, height) {
  g.save();
  g.beginPath();
  g.rect(x0, top, x1 - x0, height);
  g.clip();
  g.beginPath();
  for (let x = x0 - height; x < x1; x += HATCH_STEP) {
    g.moveTo(x, top + height);
    g.lineTo(x + height, top);
  }
  g.strokeStyle = css('--line2');
  g.lineWidth = 1;
  g.stroke();
  g.restore();
}

// The x of every point shown that has a value in some series, with one step added past each end of
// the view, so that values missing at an edge make a hole too.
function readXs(ch, p) {
  const read = [ch.xs[p.i0] - ch.maxGap];
  for (let i = p.i0; i <= p.i1; i++) {
    if (ch.yys.some((ys) => Number.isFinite(ys[i]))) read.push(ch.xs[i]);
  }
  read.push(ch.xs[p.i1] + ch.maxGap);
  return read;
}

// Hatches every hole wide enough to see, and names it where the name fits.
function drawHoles(ch, g, p) {
  const limit = gapLimit(ch, p);
  const xs = readXs(ch, p);
  let holes = 0;
  for (let i = 1; i < xs.length; i++) {
    if (xs[i] - xs[i - 1] <= limit) continue;
    const x0 = xp(p, xs[i - 1] + ch.maxGap / 2), x1 = xp(p, xs[i] - ch.maxGap / 2);
    hatch(g, x0, x1, p.padT, p.ph);
    holes++;
    if (g.measureText(ch.holes).width + HATCH_PAD > x1 - x0) continue;
    g.fillStyle = css('--dim');
    g.textAlign = 'center';
    g.textBaseline = 'top';
    g.fillText(ch.holes, (x0 + x1) / 2, p.padT + 2);
  }
  ch.canvas.dataset.holes = String(holes);
}

// Runs of points no further apart than maxGap; a hole in the data is never joined.
function segments(pts, maxGap) {
  if (!maxGap) return [pts];
  const out = [[pts[0]]];
  for (let k = 1; k < pts.length; k++) {
    if (pts[k].x - pts[k - 1].x > maxGap) out.push([]);
    out[out.length - 1].push(pts[k]);
  }
  return out;
}

function drawSegments(ch, g, p, pts, spec, marks) {
  const dense = pts.length > p.pw / BIN_DIVISOR;
  return segments(pts, gapLimit(ch, p)).reduce((n, run) => n + drawPlain(ch, g, p, run, spec, marks, dense), 0);
}

function drawPlain(ch, g, p, pts, spec, marks, dense) {
  const kind = spec.kind || 'line';
  const baseline = yp(p, p.zero && !p.log ? 0 : p.domainLo);
  if (dense) return drawDense(g, p, pts, spec, baseline, marks);
  if (kind === 'bar') { drawSparseBars(ch, g, p, pts, spec, baseline, marks); return 0; }
  mark(marks, pts[0].px, pts[pts.length - 1].px);
  if (ch.maxGap && pts.length === 1) g.fillRect(pts[0].px - SEEN_PX / 2, pts[0].py - SEEN_PX / 2, SEEN_PX, SEEN_PX);
  if (kind === 'area') fillUnder(g, pts, baseline, false);
  stroke(g, pts, kind === 'step');
  return 0;
}

// One filled layer between the stack below (or zero) and this series' top, per run of data.
function drawStack(ch, g, p, s, yi, marks) {
  const top = ch.plotys[yi];
  const below = s > 0 && ch.series[s - 1].kind === 'stack' ? ch.plotys[yi - 1] : null;
  const spans = runs(ch.xs, top, p.i0, p.i1, ch.maxGap);
  g.globalAlpha = STACK_ALPHA;
  for (const [a, b] of spans) {
    g.beginPath();
    for (let i = a; i <= b; i++) g.lineTo(xp(p, ch.xs[i]), yp(p, top[i]));
    const lastX = Math.max(xp(p, ch.xs[b]), xp(p, ch.xs[a]) + STACK_MIN_PX);
    g.lineTo(lastX, yp(p, top[b]));
    g.lineTo(lastX, yp(p, below ? below[b] : 0));
    for (let i = b; i >= a; i--) g.lineTo(xp(p, ch.xs[i]), yp(p, below ? below[i] : 0));
    g.fill();
    mark(marks, xp(p, ch.xs[a]), lastX);
  }
  g.globalAlpha = 1;
  ch.canvas.dataset.runs = String(spans.length);
}

// One band per run of data, so a hole is not shaded over.
function drawBands(ch, g, p, lo, hi, marks) {
  for (const run of segments(lo, gapLimit(ch, p))) {
    const from = run[0].x, to = run[run.length - 1].x;
    drawBand(g, run, hi.filter((pt) => pt.x >= from && pt.x <= to));
  }
  mark(marks, lo[0].px, lo[lo.length - 1].px);
}

// Draws series `s`; returns [next y array index, bins used].
function drawSeries(ch, g, p, s, yi, marks) {
  const spec = ch.series[s];
  g.lineWidth = Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, spec.width || MIN_WIDTH));
  g.strokeStyle = g.fillStyle = colorOf(spec.color);
  if (spec.kind === 'stack') { drawStack(ch, g, p, s, yi, marks); return [yi + 1, 0]; }
  const pts = collect(ch, p, yi);
  if (spec.kind === 'band') {
    const hi = collect(ch, p, yi + 1);
    if (pts.length && hi.length) drawBands(ch, g, p, pts, hi, marks);
    return [yi + 2, 0];
  }
  return [yi + 1, pts.length ? drawSegments(ch, g, p, pts, spec, marks) : 0];
}

export function drawStatic(ch, g, p) {
  g.font = TICK_FONT;
  drawGridY(ch, g, p);
  drawGridX(ch, g, p);
  drawRefs(ch, g, p);
  if (ch.holes) drawHoles(ch, g, p);
  const marks = [Infinity, -Infinity];
  let yi = 0, binned = 0;
  for (let s = 0; s < ch.series.length; s++) {
    const [next, bins] = drawSeries(ch, g, p, s, yi, marks);
    yi = next;
    binned = Math.max(binned, bins);
  }
  if (binned) ch.canvas.dataset.binned = String(binned);
  else delete ch.canvas.dataset.binned;
  ch.canvas.dataset.marks = JSON.stringify(marks[0] === Infinity ? [p.padL, p.padL + p.pw] : marks);
}

function dot(g, px, py, color) {
  g.fillStyle = color;
  g.beginPath();
  g.arc(px, py, 3.5, 0, 2 * Math.PI);
  g.fill();
  g.strokeStyle = css('--panel');
  g.lineWidth = 1.5;
  g.stroke();
}

export function drawCrosshair(ch, g, p, idx) {
  const px = Math.round(xp(p, ch.xs[idx])) + 0.5;
  g.setLineDash([2, 3]);
  rule(g, px, p.padT, px, p.padT + p.ph, css('--dim'));
  g.setLineDash([]);
  let yi = 0;
  ch.series.forEach((spec, s) => {
    const arrays = spec.kind === 'band' ? [ch.plotys[yi], ch.plotys[yi + 1]] : [ch.plotys[yi]];
    yi += arrays.length;
    // Only the outline of a stack gets a dot, not every layer in it.
    if (spec.kind === 'stack' && ch.series[s + 1]?.kind === 'stack') return;
    for (const a of arrays) if (!isGap(a[idx], p.log)) dot(g, px, yp(p, a[idx]), colorOf(spec.color));
  });
}

export function drawEmpty(g, w, h, text) {
  g.font = TICK_FONT;
  g.fillStyle = css('--dim');
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  g.fillText(text, w / 2, h / 2);
}
