// Header, KPI row and Overview tab of the block page.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { blockHref, fullHash, copyBtn, bar, kv, panel, kpiGrid } from '../lib/ui.js';
import { entityHeader, exportMenu } from '../lib/frame.js';
import { getTip } from '../lib/events.js';

const BLOCK_WEIGHT_MAX = 4e6;
const PERCENTILE_LABELS = ['p10', 'p25', 'p50', 'p75', 'p90'];
const MEDIAN = 2;
const HEX_RADIX = 16;

export function confirmations(b) {
  const t = getTip();
  return t.height ? f.int(t.height - b.height + 1) : '…';
}

const navButton = (h, label, ok) => (ok ? html`<a class="btn" href="${blockHref(h)}">${label}</a>` : html`<span class="btn off">${label}</span>`);

export function header(b) {
  const api = `/api/block/${b.height}`;
  return entityHeader({
    type: 'Block',
    id: f.int(b.height),
    short: f.short(b.hash, 10),
    copy: b.hash,
    chips: b.pool ? html`<a class="badge" href="/pool/${f.poolSlug(b.pool)}">${b.pool}</a>` : '',
    status: html`<span class="badge ok"><span id="b-conf">${confirmations(b)}</span> conf.</span>
      <span class="dim num">${f.absTime(b.time)} · ${f.time(b.time)}</span>`,
    actions: html`${navButton(b.height - 1, '‹ prev', b.height > 0)}${navButton(b.height + 1, 'next ›', !!b.next_hash)}
      ${exportMenu([
    { kind: 'csv', href: `${api}/txs.csv`, filename: `block-${b.height}-txs.csv` },
    { kind: 'json', href: api, filename: `block-${b.height}.json` },
    { kind: 'png' },
    { kind: 'print' },
  ])}`,
  });
}

const pending = 'resolving…';
const median = (s) => (s ? f.feeRate(s.fee_rate_percentiles[MEDIAN], s.exact) : '–');

/** A block without a weight is only a header so far: it is not an empty one. */
const fullness = ({ weight }) => (weight
  ? { label: 'Fullness', value: ((weight / BLOCK_WEIGHT_MAX) * 100).toFixed(1), unit: '%', sub: bar(weight / BLOCK_WEIGHT_MAX) }
  : { label: 'Fullness', value: '–', sub: pending });

export function kpis(b) {
  const s = b.stats;
  const unit = f.unitLabel();
  return html`<div id="b-kpi">${kpiGrid([
    { label: 'Transactions', value: f.int(b.tx_count || null), sub: s ? `${f.int(s.inputs)} in · ${f.int(s.outputs)} out` : pending },
    { label: 'Size', value: f.bytes(b.size || null), sub: b.weight ? `${f.int(b.weight)} WU` : pending },
    fullness(b),
    { label: `Total fees (${unit})`, value: s ? f.amount(s.fees) : '–', sub: s ? `subsidy ${f.amount(s.subsidy)}` : pending },
    { label: 'Median fee rate', value: median(s), unit: 'sat/vB', sub: s ? html`average ${f.avgRate(s.fee_rate_avg, s.exact)}` : pending },
    { label: `Total output (${unit})`, value: s ? f.amount(s.total_out) : '–', sub: 'coinbase excluded' },
  ])}</div>`;
}

const blockLink = (hash) => html`<a class="mono hash" href="${blockHref(hash)}">${hash}</a>`;
const num = (v) => html`<span class="num">${v}</span>`;
const wide = { wide: true };

function headerRows(b) {
  return [
    ['Hash', fullHash(b.hash), wide],
    ['Previous', b.prev_hash ? blockLink(b.prev_hash) : null, wide],
    ['Next', b.next_hash ? blockLink(b.next_hash) : html`<span class="dim">chain tip</span>`, wide],
    ['Merkle root', html`<span class="mono hash">${b.merkle_root}</span> ${copyBtn(b.merkle_root)}`, wide],
    ['Time', num(f.absTime(b.time))],
    ['Median time', num(f.absTime(b.median_time))],
    ['Height', num(f.int(b.height))],
    ['Pool', f.miner(b)],
    ['Version', html`<span class="mono">0x${(b.version >>> 0).toString(HEX_RADIX).padStart(8, '0')}</span>`],
    ['Bits', html`<span class="mono">${b.bits}</span>`],
    ['Nonce', num(f.int(b.nonce))],
    ['Difficulty', num(f.bigNum(b.difficulty))],
  ];
}

function feeRows(s) {
  if (!s) return [['Fees', html`<span class="dim">resolving…</span>`]];
  const note = s.exact ? null : html`<span class="dim">whole sat/vB from Bitcoin Core until the transactions are resolved</span>`;
  return [
    ['Fee range', html`${num(html`${f.feeRate(s.fee_rate_min, s.exact)} – ${f.feeRate(s.fee_rate_max, s.exact)}`)} sat/vB`, wide],
    ...s.fee_rate_percentiles.map((p, i) => [`${PERCENTILE_LABELS[i]} fee rate`, num(f.feeRate(p, s.exact)), wide]),
    ['Source', note, wide],
  ];
}

const miniMap = html`<button type="button" class="thumbbtn" data-goto="visualize" title="Open the full map in Visualize">
  <canvas id="b-thumb" role="img" aria-label="Transactions of this block by fee rate; opens the Visualize tab"></canvas></button>`;

export const overview = (b) => html`<div class="cols" id="b-sum">
  ${panel({ title: 'Header', cls: 'c6', body: kv(headerRows(b)) })}
  ${panel({ title: 'Fee rates', unit: 'sat/vB', cls: 'c3', how: 'method-block-fee-stats', body: kv(feeRows(b.stats)) })}
  ${panel({ title: 'Transaction map', cls: 'c3 b-mini', body: miniMap })}
</div>`;
