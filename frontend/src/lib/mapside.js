// What the block's and the mempool's bubble maps say in words: a one-line reading of the data,
// the ten largest transactions beside the map, and the details of the selected one.
import { html } from './html.js';
import * as f from './fmt.js';
import { txHref } from './ui.js';

export const TOP_ROWS = 10;
const SATS_PER_BTC = 1e8;
const HALF = 0.5;
const PERCENT = 100;
const SHORT_ID = 6;
const SIGNIFICANT = new Intl.NumberFormat('en-US', { maximumSignificantDigits: 3 });
const COMPACT = new Intl.NumberFormat('en-US', { notation: 'compact', maximumSignificantDigits: 3 });
/** Per measure: what the largest transactions do with it. */
const READING = { value: ['move', 'the value'], fee: ['pay', 'the fees'], vsize: ['take', 'the block space'] };
const HEADING = { value: 'output value', fee: 'fee', vsize: 'virtual size' };

/** An amount short enough for a bubble, always in the page's unit. */
export const unitShort = (sats) => (f.unitLabel() === 'BTC'
  ? `${SIGNIFICANT.format(sats / SATS_PER_BTC)} BTC` : `${COMPACT.format(sats)} sats`);

export const measureShort = (metric, v) => (metric === 'vsize' ? `${COMPACT.format(v)} vB` : unitShort(v));
export const measureText = (metric, v) => (metric === 'vsize' ? f.vb(v) : f.exact(v));
export const shortId = (txid) => f.short(txid, SHORT_ID);

const percent = (part, total) => `${SIGNIFICANT.format(total ? (part / total) * PERCENT : 0)} %`;

/** "4 of 2,965 transactions move 61 % of the value": the fewest that make up half of the total.
 *  `noun` names what is counted; '' when there is nothing to measure. */
export function reading(values, metric, noun = 'transactions') {
  const sorted = [...values].sort((a, b) => b - a);
  const total = sorted.reduce((s, v) => s + v, 0);
  if (!total) return '';
  let sum = 0;
  let k = 0;
  while (sum < total * HALF) sum += sorted[k++];
  const [verb, what] = READING[metric];
  return `${f.int(k)} of ${f.int(sorted.length)} ${noun} ${verb} ${percent(sum, total)} of ${what}`;
}

export const mapSide = (id) => html`<aside class="ms" id="${id}"><h3 class="ms-title">Ten largest</h3>
  <ol class="ms-list"></ol><div class="ms-detail" aria-live="polite"></div>
  <p class="ms-hint">Click selects; double click or Enter opens the transaction.</p></aside>`;

const rateText = (tx) => (tx.coinbase ? 'coinbase' : `${f.rate(tx.rate)} sat/vB`);

const row = (tx, i, metric, total) => html`<li><button type="button" data-id="${tx.id}">
  <span class="ms-n">${i + 1}</span><span class="mono">${shortId(tx.id)}</span><span class="num">${measureText(metric, tx[metric])}</span>
  <span class="num dim">${rateText(tx)}</span><span class="num dim">${percent(tx[metric], total)}</span></button></li>`;

/** `rows` are the largest by `metric`, largest first; `total` is the whole set's. A transaction is
 *  { id, value, fee, vsize, rate, coinbase, name }. */
export function paintSide(el, { rows, metric, total }) {
  el.querySelector('.ms-title').textContent = `Ten largest by ${HEADING[metric]}`;
  el.querySelector('.ms-list').innerHTML = html`${rows.map((tx, i) => row(tx, i, metric, total))}`.s;
}

/** The selected transaction in full, or nothing. */
export function paintDetail(el, tx) {
  const box = el.querySelector('.ms-detail');
  if (!tx) { box.innerHTML = ''; return; }
  const facts = [['Output value', f.exact(tx.value)], ['Fee', tx.coinbase ? 'none (coinbase)' : f.exact(tx.fee)],
    ['Fee rate', rateText(tx)], ['Virtual size', f.vb(tx.vsize)]];
  box.innerHTML = html`<h4>Selected${tx.name ? html`: ${tx.name}` : ''}</h4><p class="mono ms-id">${tx.id}</p>
    <dl>${facts.map(([k, v]) => html`<div><dt>${k}</dt><dd class="num">${v}</dd></div>`)}</dl>
    <a href="${txHref(tx.id)}">Open transaction</a>`.s;
}

/** Marks the rows of the transaction pointed at and of the selected one. */
export function markRows(el, hot, selected) {
  for (const b of el.querySelectorAll('.ms-list button')) {
    b.classList.toggle('hot', b.dataset.id === hot);
    b.setAttribute('aria-pressed', String(b.dataset.id === selected));
  }
}

/** The list drives the map: `hover(id|null)`, `select(id)`, `open(id)`. Returns the cleanup. */
export function wireSide(el, { hover, select, open }) {
  const list = el.querySelector('.ms-list');
  const id = (ev) => ev.target.closest('button[data-id]')?.dataset.id;
  const on = {
    // Not pointerover: that also fires when a scroll slides a row under a pointer at rest.
    pointermove: (ev) => hover(id(ev) ?? null),
    pointerleave: () => hover(null),
    focusin: (ev) => hover(id(ev) ?? null),
    focusout: () => hover(null),
    click: (ev) => { if (id(ev)) select(id(ev)); },
    dblclick: (ev) => { if (id(ev)) open(id(ev)); },
    keydown: (ev) => { if (ev.key === 'Enter' && id(ev)) { ev.preventDefault(); open(id(ev)); } },
  };
  for (const [type, fn] of Object.entries(on)) list.addEventListener(type, fn);
  return () => { for (const [type, fn] of Object.entries(on)) list.removeEventListener(type, fn); };
}
