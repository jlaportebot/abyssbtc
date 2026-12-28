// /blocks: the table's columns and the reader's choice of which to hide.
import { html, raw } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { blockHref, bar } from '../lib/ui.js';
import { prefs, setPref } from '../lib/prefs.js';
import { WEIGHT_MAX } from './blocks-data.js';

const dash = (why) => html`<span class="faint" title="${why}">–</span>`;
const PENDING = 'Statistics are not computed yet';
const stat = (b, pick) => (b.stats ? pick(b.stats) : undefined);
const num = (key, label, value, cell, extra = {}) => ({ key, label, value, num: true, cell: (b) => (value(b) == null ? dash(PENDING) : cell(value(b), b)), ...extra });
const rate = (v, b) => f.feeRate(v, b.stats.exact);
const poolCell = (b) => (b.pool ? html`<a href="/pool/${f.poolSlug(b.pool)}">${b.pool}</a>` : html`<span class="dim" title="${b.tx_count ? 'Miner not identified' : PENDING}">${f.miner(b)}</span>`);

function matchCell(match) {
  if (match === undefined) return dash('Loading the audit');
  return match === null ? dash('Not audited: Abyss had no projection when this block arrived') : `${match.toFixed(1)} %`;
}

/** Every column; `matches` maps height to the audit's match rate (null = not audited). */
export const columns = (matches) => [
  { key: 'height', label: 'Height', value: (b) => b.height, cell: (b) => html`<a class="num" href="${blockHref(b.height)}" data-h="${b.height}">${f.int(b.height)}</a>` },
  { key: 'time', label: 'Age', value: (b) => b.time, cell: (b) => f.time(b.time) },
  { key: 'pool', label: 'Pool', value: (b) => b.pool, cell: poolCell },
  num('txs', 'Txs', (b) => b.tx_count || undefined, f.int),
  num('size', 'Size', (b) => b.size || undefined, f.bytes, { sm: true }),
  { key: 'weight', label: 'Fullness', value: (b) => b.weight, cell: (b) => (b.weight ? html`<span title="${f.int(b.weight)} WU">${bar(b.weight / WEIGHT_MAX)}</span>` : dash(PENDING)) },
  num('fees', `Fees (${f.unitLabel()})`, (b) => stat(b, (s) => s.fees), f.amount),
  num('reward', `Reward (${f.unitLabel()})`, (b) => stat(b, (s) => s.subsidy + s.fees), f.amount, { sm: true }),
  num('avg', 'Avg sat/vB', (b) => stat(b, (s) => s.fee_rate_avg), (v, b) => f.avgRate(v, b.stats.exact), { sm: true }),
  num('median', 'Median sat/vB', (b) => stat(b, (s) => s.fee_rate_percentiles[2]), rate),
  num('range', 'Min – max sat/vB', (b) => stat(b, (s) => s.fee_rate_max), (v, b) => html`${rate(b.stats.fee_rate_min, b)} – ${rate(v, b)}`, { sm: true }),
  { key: 'match', label: 'Match', num: true, value: (b) => matches.get(b.height), cell: (b) => matchCell(matches.get(b.height)) },
];

const hidden = () => new Set(Array.isArray(prefs.blocksHidden) ? prefs.blocksHidden : []);

/** The columns the reader has not hidden. */
export function shownColumns(matches) {
  const off = hidden();
  return columns(matches).filter((c) => !off.has(c.key));
}

/** The Columns menu; the height stays, it is how a row is opened. */
export const columnMenu = () => html`<details class="menu" id="bl-cols"><summary class="btn">Columns</summary><div class="menu-list">
  ${columns(new Map()).slice(1).map((c) => html`<label class="bl-opt"><input type="checkbox" value="${c.key}"${hidden().has(c.key) ? '' : raw(' checked')}> ${c.label}</label>`)}</div></details>`;

export function mountColumnMenu(root, onChange) {
  const menu = root.querySelector('#bl-cols .menu-list');
  // The menu stays open while boxes are ticked.
  menu.addEventListener('click', (ev) => ev.stopPropagation());
  menu.addEventListener('change', (ev) => {
    const off = hidden();
    if (ev.target.checked) off.delete(ev.target.value); else off.add(ev.target.value);
    setPref('blocksHidden', [...off]);
    onChange();
  });
}
