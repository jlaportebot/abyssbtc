import { html, raw } from './html.js';
import { prefs } from './prefs.js';

const INT = new Intl.NumberFormat('en-US');
const DEC2 = new Intl.NumberFormat('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const DEC1 = new Intl.NumberFormat('en-US', { minimumFractionDigits: 1, maximumFractionDigits: 1 });
const SATS_PER_BTC = 1e8;
const MINUS = '\u2212';

/** A zero has no sign: drops the minus of "-0" and "-0.00". */
const unsignedZero = (text) => text.replace(/^[-\u2212](?=[0.,]*$)/, '');

/** A block's miner; a block without transactions is only a header so far, its miner not read yet. */
export const miner = (b) => b.pool || (b.tx_count ? 'Unknown' : '–');

export const int = (n) => (n == null ? '–' : unsignedZero(INT.format(n)));
export const dec2 = (n) => (n == null ? '–' : unsignedZero(DEC2.format(n)));
const SIG3 = new Intl.NumberFormat('en-US', { minimumSignificantDigits: 3, maximumSignificantDigits: 3 });
/** A fee rate (sat/vB): 2 decimals from 1 up, 3 significant digits below (`0.205`, `0.0123`). */
export const rate = (n) => {
  if (n == null) return '–';
  return n !== 0 && Math.abs(n) < 1 ? SIG3.format(n) : unsignedZero(DEC2.format(n));
};

const UNDER_ONE = raw(`<span title="Below 1 sat/vB; this block's transactions have not been read yet">&lt;1</span>`);
/** A block's fee rate. Without `exact` it is Core's whole number: 0 means below 1. */
export const feeRate = (v, exact) => {
  if (exact) return rate(v);
  return v < 1 ? UNDER_ONE : `≈${int(v)}`;
};
/** A block's average: exact even without `exact`, unless it is still Core's 0. */
export const avgRate = (v, exact) => (exact || v !== 0 ? rate(v) : UNDER_ONE);

export function amount(sats, unit = prefs.unit) {
  if (sats == null) return '–';
  if (unit !== 'btc') return unsignedZero(INT.format(sats)).replace('-', MINUS);
  const a = Math.round(Math.abs(sats));
  const neg = sats < 0 && a > 0;
  const whole = Math.floor(a / SATS_PER_BTC);
  const frac = String(a % SATS_PER_BTC).padStart(8, '0');
  return `${neg ? MINUS : ''}${INT.format(whole)}.${frac}`;
}
export const unitLabel = () => (prefs.unit === 'btc' ? 'BTC' : 'sats');
/** The exact amount with its unit, in the reader's unit. */
export const exact = (sats) => `${amount(sats)} ${unitLabel()}`;

/** From 0.01 BTC on (after rounding) a short amount is in BTC. */
const SHORT_BTC_FROM = 1e6;
const three = (n) => Number(n.toPrecision(3));
const STEPS = [[1e6, 'M'], [1e3, 'k'], [1, '']];
function kilo(n) {
  const [size, mark] = STEPS.find(([from]) => three(n) >= from) || STEPS.at(-1);
  return `${three(three(n) / size)}${mark}`;
}

/** The short form for pictures, whatever the reader's unit: `75.4 BTC`, `1.2k BTC`, `846k sats`. */
export const shortAmount = (sats) => (three(sats) >= SHORT_BTC_FROM
  ? `${kilo(three(sats) / SATS_PER_BTC)} BTC` : `${kilo(sats)} sats`);

/** Forms of a short amount for small bubbles. BTC keeps its unit (on a second line if need be);
 *  only sats may lose theirs. */
export function shortValues(text) {
  const [figure, symbol] = text.split(' ');
  if (symbol !== 'BTC') return [figure];
  const rounded = String(Number(parseFloat(figure).toPrecision(2))) + figure.replace(/[0-9.]/g, '');
  return [`${figure}\nBTC`, `${rounded.replace(/^0\./, '.')}\nBTC`];
}
export const signed = (sats) => (sats > 0 ? '+' : '') + amount(sats);

export function bytes(n) {
  if (n == null) return '–';
  if (n < 1000) return `${n} B`;
  if (n < 1e6) return `${DEC1.format(n / 1e3)} kB`;
  return `${DEC2.format(n / 1e6)} MB`;
}
/** e.g. `3.78 MvB` */
export const mvb = (n) => (n == null ? '–' : `${DEC2.format(n / 1e6)} MvB`);
export const vb = (n) => (n == null ? '–' : `${int(n)} vB`);

export function bigNum(n) {
  const units = [[1e18, 'E'], [1e15, 'P'], [1e12, 'T'], [1e9, 'G'], [1e6, 'M']];
  for (const [d, u] of units) if (n >= d) return `${DEC2.format(n / d)} ${u}`;
  return INT.format(n);
}

/** Past this many days an age is read in years and months. */
const DAYS_AS_MONTHS = 60;
const DAYS_PER_MONTH = 365.25 / 12;

/** `3 mo ago`, `2 y ago`, `11 y 2 mo ago`. */
function longAge(days) {
  const months = Math.floor(days / DAYS_PER_MONTH);
  const parts = [[Math.floor(months / 12), 'y'], [months % 12, 'mo']].filter(([n]) => n);
  return `${parts.map(([n, unit]) => `${n} ${unit}`).join(' ')} ago`;
}

export function age(ts, now = Date.now() / 1000) {
  const d = Math.max(0, Math.round(now - ts));
  if (d < 5) return 'just now';
  if (d < 60) return `${d} s ago`;
  if (d < 3600) return `${Math.floor(d / 60)} min ago`;
  if (d < 86400) return `${Math.floor(d / 3600)} h ${Math.floor((d % 3600) / 60)} min ago`;
  const days = Math.floor(d / 86400);
  return days > DAYS_AS_MONTHS ? longAge(days) : `${days} d ago`;
}

export const absTime = (ts) => `${new Date(ts * 1000).toISOString().slice(0, 19).replace('T', ' ')} UTC`;

/** The date (UTC) with the full time on hover: for First / Last columns. */
export const date = (ts) => (ts == null
  ? html`<span class="dim">–</span>`
  : html`<span title="${absTime(ts)}">${absTime(ts).slice(0, 10)}</span>`);

/** Relative time span refreshed by the global ticker. */
export const time = (ts) => (ts == null
  ? html`<span class="dim">–</span>`
  : html`<span data-t="${ts}" title="${absTime(ts)}">${age(ts)}</span>`);

export const short = (h, n = 8) => (h && h.length > n * 2 + 1 ? `${h.slice(0, n)}…${h.slice(-n)}` : h || '');

const HASHRATE_UNITS = ['H/s', 'kH/s', 'MH/s', 'GH/s', 'TH/s', 'PH/s', 'EH/s', 'ZH/s'];

/** 3 significant digits with an SI unit, e.g. `1.04 ZH/s`. */
export function hashrate(hps) {
  if (hps == null) return '–';
  let v = Math.abs(hps);
  let i = 0;
  while (i < HASHRATE_UNITS.length - 1 && v >= 1000) {
    v /= 1000;
    i++;
  }
  let s;
  if (v >= 100) s = Math.round(v).toString();
  else if (v >= 10) s = DEC1.format(v);
  else s = DEC2.format(v);
  return `${s} ${HASHRATE_UNITS[i]}`;
}

/** `9m 58s`, `3h 05m`, `9.6 d`. */
export function duration(seconds) {
  if (seconds == null) return '–';
  const s = Math.max(0, seconds);
  const d = s / 86400;
  if (d >= 1) return `${DEC1.format(d)} d`;
  const h = Math.floor(s / 3600);
  if (h >= 1) return `${h}h ${Math.floor((s % 3600) / 60).toString().padStart(2, '0')}m`;
  const m = Math.floor(s / 60);
  if (m >= 1) return `${m}m ${Math.floor(s % 60).toString().padStart(2, '0')}s`;
  return `${Math.round(s)}s`;
}

/** Signed percentage with U+2212 minus, 2 decimals, e.g. `+0.49 %` / `−3.10 %`; zero has no sign. */
export const pctSigned = (f) => {
  if (f == null) return '–';
  const figure = DEC2.format(Math.abs(f) * 100);
  const sign = Number(figure) === 0 ? '' : f > 0 ? '+' : '−';
  return `${sign}${figure} %`;
};

/** Difficulty in the existing big-number style, e.g. `145.09 T`. */
export const difficulty = (d) => (d == null ? '–' : bigNum(d));

/** URL id of a pool name: ASCII letters/digits lowercased, every other run of
 *  characters -> one `-`, no `-` at either end ("Foundry USA" -> "foundry-usa"). */
export function poolSlug(name) {
  let slug = '';
  for (const c of name) {
    if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9')) {
      slug += c.toLowerCase();
    } else if (slug !== '' && slug.slice(-1) !== '-') {
      slug += '-';
    }
  }
  while (slug.slice(-1) === '-') {
    slug = slug.slice(0, -1);
  }
  return slug;
}
