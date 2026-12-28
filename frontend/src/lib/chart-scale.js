// Pure scale maths for chart.js: nice ticks, y domain, x labels.
import { amount } from './fmt.js';
import { prefs } from './prefs.js';

const SATS_PER_BTC = 1e8;
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const MAX_Y_TICKS = 6;
const MIN_LOG_TICKS = 3;
const MAX_LOG_TICKS = 8;
const NICE = [1, 2, 5];
const LOG_SETS = [[1], [1, 2, 5], [1, 1.5, 2, 3, 5, 7]];
const DAY = 86400;
const CLOCK_STEPS = [60, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200];
const MAX_CLOCK_TICKS = 6;
const SECOND_STEPS = [1, 5, 10, 15, 30];
const MIN_X_TICKS = 2;
const LOG_PAD_CAP = 1.4;
const PAD_FRAC = 0.05;
const X_STRIDES = [1, 2, 3, 4, 6, 12, 24];
const X_GAP = 8;

/** An axis tick of small values: at most 3 significant digits, no trailing zeros. */
export const tick = (n) => (n == null ? '–' : String(Number(n.toPrecision(3))));

/** A chart's axis and readout for satoshi data, in the reader's unit; BTC to 3 significant digits. */
export const chartAmount = (sats) => {
  if (sats == null) return '–';
  return prefs.unit === 'btc' ? tick(sats / SATS_PER_BTC) : amount(Math.round(sats));
};

export function lowerBound(a, v) {
  let lo = 0, hi = a.length;
  while (lo < hi) { const m = (lo + hi) >> 1; if (a[m] < v) lo = m + 1; else hi = m; }
  return lo;
}
export function upperBound(a, v) {
  let lo = 0, hi = a.length;
  while (lo < hi) { const m = (lo + hi) >> 1; if (a[m] <= v) lo = m + 1; else hi = m; }
  return lo;
}

export const isGap = (v, log) => v == null || v !== v || (log && v <= 0);

/** The arrays to plot: each 'stack' series is raised by the stack series before it. */
export function stackTops(series, yys) {
  let yi = 0;
  let below = null;
  const out = [];
  for (const spec of series) {
    if (spec.kind !== 'stack') {
      below = null;
      for (let k = spec.kind === 'band' ? 2 : 1; k > 0; k--) out.push(yys[yi++]);
      continue;
    }
    const own = yys[yi++];
    below = below && own ? own.map((v, i) => v + below[i]) : own;
    out.push(below);
  }
  return out;
}

/** Index runs [first, last] with values, split where x jumps by more than maxGap. */
export function runs(xs, ys, i0, i1, maxGap) {
  const out = [];
  let run = null;
  for (let i = i0; i <= i1; i++) {
    if (isGap(ys[i])) { run = null; continue; }
    if (run && maxGap && xs[i] - xs[i - 1] > maxGap) run = null;
    if (run) run[1] = i;
    else out.push(run = [i, i]);
  }
  return out;
}

const tickCount = (lo, hi, step) => Math.floor(hi / step + 1e-9) - Math.ceil(lo / step - 1e-9) + 1;

// Smallest 1-2-5 step that puts at most MAX_Y_TICKS ticks inside [lo, hi].
function linearStep(lo, hi) {
  const span = hi - lo;
  if (!(span > 0)) return 1;
  for (let mag = 10 ** Math.floor(Math.log10(span / MAX_Y_TICKS)); ; mag *= 10) {
    const m = NICE.find((n) => tickCount(lo, hi, n * mag) <= MAX_Y_TICKS);
    if (m) return m * mag;
  }
}

// Multiples of the step inside [lo, hi]; computed as k * step so values do not drift.
export function linearTicks(lo, hi) {
  const step = linearStep(lo, hi);
  const out = [];
  const last = Math.floor(hi / step + 1e-9);
  for (let k = Math.ceil(lo / step - 1e-9); k <= last; k++) out.push(k * step);
  return out;
}

function decadeTicks(lo, hi, multipliers) {
  const out = [];
  for (let k = Math.floor(Math.log10(lo)); k <= Math.floor(Math.log10(hi)); k++) {
    for (const m of multipliers) {
      const t = m * 10 ** k;
      if (t >= lo && t <= hi) out.push(t);
    }
  }
  return out;
}

function thinToMax(ticks) {
  let out = ticks;
  while (out.length > MAX_LOG_TICKS) {
    const kept = out.filter((_, i) => i % 2 === 0);
    if (kept[kept.length - 1] !== out[out.length - 1]) kept.push(out[out.length - 1]);
    out = kept;
  }
  return out;
}

export function yTickValues(lo, hi, log) {
  if (!log) return linearTicks(lo, hi);
  for (const set of LOG_SETS) {
    const ticks = decadeTicks(lo, hi, set);
    if (ticks.length >= MIN_LOG_TICKS) return thinToMax(ticks);
  }
  return thinToMax(linearTicks(lo, hi).filter((v) => v > 0));
}

function paddedDomain(minV, maxV, log) {
  if (!log) {
    const pad = (maxV - minV) * PAD_FRAC || 1;
    return { minV, maxV, domainLo: minV - pad, domainHi: maxV + pad };
  }
  let lo = Math.log10(minV), hi = Math.log10(maxV);
  if (hi === lo) { lo -= 0.1; hi += 0.1; }
  const pad = Math.min(PAD_FRAC * (hi - lo), Math.log10(LOG_PAD_CAP));
  return { minV, maxV, domainLo: 10 ** (lo - pad), domainHi: 10 ** (hi + pad) };
}

/** Bars and filled areas are read by their height, so their linear axis starts at zero. */
export const zeroBased = (series, zero) => zero ?? series.some((s) => s.kind === 'bar' || s.kind === 'area');

/** The y domain over indexes i0..i1 of every array, or null when all are gaps. */
export function yDomain(yys, i0, i1, { log, zero }) {
  let minV = Infinity, maxV = -Infinity;
  for (const arr of yys) {
    for (let i = i0; i <= i1; i++) {
      const v = arr[i];
      if (isGap(v, log)) continue;
      if (v < minV) minV = v;
      if (v > maxV) maxV = v;
    }
  }
  if (minV === Infinity) return null;
  if (zero && !log) minV = Math.min(minV, 0);
  if (minV === maxV) {
    if (!(zero && minV === 0)) minV -= 1;
    maxV += 1;
  }
  const dom = paddedDomain(minV, maxV, log);
  // No padding past zero: the fill starts on the axis, and no tick is below nothing.
  if (zero && !log && minV === 0) dom.domainLo = 0;
  return dom;
}

function yearTicks(lo, hi) {
  const ticks = [];
  for (let y = new Date(lo * 1000).getUTCFullYear(); y <= new Date(hi * 1000).getUTCFullYear(); y++) {
    const t = Date.UTC(y, 0, 1) / 1000;
    if (t >= lo && t <= hi) ticks.push(t);
  }
  return { ticks, fmt: (v) => String(new Date(v * 1000).getUTCFullYear()) };
}

function monthTicks(lo, hi) {
  const ticks = [];
  const start = new Date(lo * 1000);
  for (let m = 0; ; m++) {
    const t = Date.UTC(start.getUTCFullYear(), start.getUTCMonth() + m, 1) / 1000;
    if (t > hi) break;
    if (t >= lo) ticks.push(t);
  }
  return monthAxis(ticks);
}

export const monthName = (v) => `${MONTHS[new Date(v * 1000).getUTCMonth()]} ${new Date(v * 1000).getUTCFullYear()}`;

/** Ticks that stand for months. The year is a second line under January and the first tick;
 *  `anchor` is the first January, which thinning keeps. */
export function monthAxis(ticks) {
  const january = (v) => new Date(v * 1000).getUTCMonth() === 0;
  const fmt = (v, i) => (january(v) || i === 0 ? monthName(v).replace(' ', '\n') : MONTHS[new Date(v * 1000).getUTCMonth()]);
  return { ticks, fmt, anchor: Math.max(0, ticks.findIndex(january)) };
}

function stepTicks(lo, hi, step) {
  const ticks = [];
  for (let t = Math.ceil(lo / step) * step; t <= hi; t += step) ticks.push(t);
  return ticks;
}

const dayLabel = (v) => `${MONTHS[new Date(v * 1000).getUTCMonth()]} ${new Date(v * 1000).getUTCDate()}`;
// Midnight is named by its day: a row of clock times would not say which one it is.
const clockLabel = (v) => (v % DAY === 0 ? dayLabel(v) : new Date(v * 1000).toISOString().slice(11, 16));
const secondLabel = (v) => (v % DAY === 0 ? dayLabel(v) : new Date(v * 1000).toISOString().slice(11, 19));

const stepFor = (steps, span) => steps.find((s) => span / s <= MAX_CLOCK_TICKS) || steps[steps.length - 1];

// Hours and minutes; seconds when the span is too short to hold two of those.
function timeOfDayTicks(lo, hi) {
  const ticks = stepTicks(lo, hi, stepFor(CLOCK_STEPS, hi - lo));
  if (ticks.length >= MIN_X_TICKS) return { ticks, fmt: clockLabel };
  return { ticks: stepTicks(lo, hi, stepFor(SECOND_STEPS, hi - lo)), fmt: secondLabel };
}

/** X ticks and their formatter for a visible span. */
export function xTicks(lo, hi, type) {
  if (type !== 'time') return { ticks: linearTicks(lo, hi), fmt: (v) => String(Math.round(v * 100) / 100) };
  const span = hi - lo;
  if (span > 2 * 365 * DAY) {
    const years = yearTicks(lo, hi);
    return years.ticks.length >= MIN_X_TICKS ? years : monthTicks(lo, hi);
  }
  if (span > 2 * 31 * DAY) return monthTicks(lo, hi);
  if (span > 2 * DAY) return { ticks: stepTicks(lo, hi, DAY), fmt: dayLabel };
  return timeOfDayTicks(lo, hi);
}

const fits = (kept) => kept.every((b, j) => j === 0 || (b.cx - b.w / 2) - (kept[j - 1].cx + kept[j - 1].w / 2) >= X_GAP);

// Keep a label inside the plot, then drop any that would touch the previous one.
function clampBox({ s, w, cx }, left, right) {
  if (cx + w / 2 > right) return { s, w, px: cx, tx: right, align: 'right', cx: right - w / 2 };
  if (cx - w / 2 < left) return { s, w, px: cx, tx: left, align: 'left', cx: left + w / 2 };
  return { s, w, px: cx, tx: cx, align: 'center', cx };
}

/** Label boxes {s, w, px, tx, align, cx} of every k-th item, counted from `anchor`: the smallest
 *  k at which none touch, so that a row of labels is even. Too narrow for that: both ends. */
export function xLabelBoxes(items, left, right, anchor = 0) {
  const boxed = (list) => list.map((i) => clampBox(i, left, right));
  for (const k of X_STRIDES) {
    const kept = boxed(items.filter((_, i) => (i - anchor) % k === 0));
    if (kept.length >= 2 && fits(kept)) return kept;
  }
  return boxed(items.length < 2 ? items : [items[0], items[items.length - 1]]);
}
