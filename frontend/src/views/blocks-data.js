// /blocks: the figures of a range of blocks, and the rows its exports write.
import { download, toCsv, toNdjson } from '../lib/export.js';

export const PAGE = 50;
export const WEIGHT_MAX = 4e6;
/** The most heights /api/blocks/stats answers in one call. */
export const EXPORT_MAX = 4032;

export const HEADER = ['height', 'time', 'time_utc', 'pool', 'tx_count', 'size', 'weight', 'fees_sats', 'subsidy_sats', 'reward_sats',
  'fee_rate_avg', 'fee_rate_p10', 'fee_rate_p50', 'fee_rate_p90', 'fee_rate_min', 'fee_rate_max', 'match_rate', 'exact'];

const utc = (t) => new Date(t * 1000).toISOString();

/** The height in `?from=`, or null for the newest page. */
export function fromParam(query) {
  const text = query.get('from');
  return /^\d+$/.test(text || '') ? Number(text) : null;
}

export const pageUrl = (from) => `/api/blocks?limit=${PAGE}${from == null ? '' : `&start=${from}`}`;

/** Totals over the listed blocks (newest first); `withStats` says how many the fees cover. A
 *  block without transactions is only a header so far and counts in no average. */
export function totals(blocks) {
  const known = blocks.filter((b) => b.stats);
  const loaded = blocks.filter((b) => b.tx_count);
  const newest = blocks[0];
  const oldest = blocks[blocks.length - 1];
  const span = blocks.length > 1 ? newest.time - oldest.time : 0;
  return {
    count: blocks.length, from: oldest.height, to: newest.height, span,
    interval: blocks.length > 1 ? span / (blocks.length - 1) : null,
    fees: known.reduce((sum, b) => sum + b.stats.fees, 0), withStats: known.length,
    fullness: loaded.length ? loaded.reduce((sum, b) => sum + b.weight, 0) / loaded.length / WEIGHT_MAX : null,
  };
}

function statsFields(s) {
  if (!s) return {};
  const [p10, , p50, , p90] = s.fee_rate_percentiles;
  return {
    fees_sats: s.fees, subsidy_sats: s.subsidy, reward_sats: s.subsidy + s.fees, fee_rate_avg: s.fee_rate_avg,
    fee_rate_p10: p10, fee_rate_p50: p50, fee_rate_p90: p90, fee_rate_min: s.fee_rate_min, fee_rate_max: s.fee_rate_max,
    exact: Boolean(s.exact),
  };
}

/** One export row of a listed block; `match` is its audit's match rate. */
export const blockRecord = (b, match) => ({
  height: b.height, time: b.time, time_utc: utc(b.time), pool: b.pool, tx_count: b.tx_count || undefined, size: b.size || undefined, weight: b.weight || undefined,
  match_rate: match ?? undefined, ...statsFields(b.stats),
});

/** Export rows of /api/blocks/stats, newest first. The series has no minimum, maximum or audit. */
export function seriesRecords(d) {
  return d.height.map((height, i) => ({
    height, time: d.time[i], time_utc: utc(d.time[i]), pool: d.pools[d.pool[i]], tx_count: d.tx_count[i], size: d.size[i],
    weight: d.weight[i], fees_sats: d.fees[i], subsidy_sats: d.subsidy[i], reward_sats: d.fees[i] + d.subsidy[i],
    fee_rate_avg: d.fee_rate_avg[i], fee_rate_p10: d.fee_rate_p10[i], fee_rate_p50: d.fee_rate_p50[i],
    fee_rate_p90: d.fee_rate_p90[i], exact: d.exact[i],
  })).reverse();
}

/** CSV column names that differ from the record's key: they add the unit. */
const CSV_NAMES = {
  size: 'size_bytes', weight: 'weight_wu', match_rate: 'match_rate_pct',
  ...Object.fromEntries(['avg', 'p10', 'p50', 'p90', 'min', 'max'].map((k) => [`fee_rate_${k}`, `fee_rate_${k}_sat_vb`])),
};

const toBlocksCsv = (rows) => toCsv(HEADER.map((k) => CSV_NAMES[k] || k), rows.map((r) => HEADER.map((k) => r[k])));

const WRITERS = {
  csv: [toBlocksCsv, 'text/csv'],
  json: [(rows) => JSON.stringify(rows, null, 2), 'application/json'],
  ndjson: [toNdjson, 'application/x-ndjson'],
};

/** Download `rows` (newest first) as `kind`, named after the heights they cover. */
export function save(kind, rows) {
  const [write, type] = WRITERS[kind];
  download(`blocks-${rows[rows.length - 1].height}-${rows[0].height}.${kind}`, write(rows), type);
}

/** Why a chosen export range cannot be written, or ''. */
export function rangeProblem(from, to, tip) {
  if (!Number.isInteger(from) || !Number.isInteger(to) || from < 0) return 'Enter two block heights.';
  if (from > to) return 'The first height is above the last.';
  if (to > tip) return `The chain ends at block ${tip}.`;
  if (to - from >= EXPORT_MAX) return `At most ${EXPORT_MAX} blocks in one export.`;
  return '';
}

const DAY_S = 86400;

/** The block a date stands for: the last one of that UTC day, from /api/network/days.
 *  `from` null means the newest blocks (the day is not complete yet). */
export function blockForDate(days, date) {
  const day = Math.floor(Date.parse(`${date}T00:00:00Z`) / 1000 / DAY_S);
  if (!days.length || day > days[days.length - 1].day) return { from: null };
  const found = days.filter((d) => d.day <= day).pop();
  return { from: found ? found.first_height + found.blocks - 1 : 0 };
}
