// Inputs and outputs of a transaction, side by side: the main element of the page.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { txHref, addrCell, scriptBadge, panel } from '../lib/ui.js';
import { labelChips } from '../lib/labels.js';

export const MAX_ROWS = 100;

const changeTag = () => html`<span class="tag-change" title="likely change: returned to sender">change?</span>`;

function inputRow(i, n) {
  if (i.is_coinbase) {
    return html`<li class="io"><span class="idx num">${n}</span><span class="who"><span class="aline"><span class="tag">coinbase</span> <span>newly mined coins</span></span><span class="sub"><span class="mono faint">${f.short(i.coinbase_hex || '', 14)}</span></span></span></li>`;
  }
  return html`<li class="io"><span class="idx num">${n}</span>
    <span class="who"><span class="aline">${addrCell(i.address, i.script_type)}</span><span class="sub"><a class="mono faint" href="${txHref(i.txid)}" title="the output it spends">${f.short(i.txid, 6)}:${i.vout}</a> ${scriptBadge(i.script_type)}</span></span>
    <span class="val num">${f.amount(i.value)}</span></li>`;
}

export function marker(o) {
  if (o.spent_by) return html`<a class="sp spent" href="${txHref(o.spent_by.txid)}" title="spent in ${o.spent_by.txid}:${o.spent_by.vin}">spent →</a>`;
  if (o.spent === 'spent') return html`<span class="sp spent">spent</span>`;
  if (o.spent === 'unspent') return html`<span class="sp unspent">unspent</span>`;
  return html`<span class="sp unknown">${o.spent === 'unspendable' || o.script_type === 'op_return' ? 'unspendable' : 'spent state unknown'}</span>`;
}

const outputRow = (changeVout) => (o) => html`<li class="io" data-vout="${o.n}"><span class="idx num">${o.n}</span>
  <span class="who"><span class="aline">${addrCell(o.address, o.script_type, o.script_hex)}</span><span class="sub">${scriptBadge(o.script_type)} ${o.n === changeVout ? changeTag() : ''} <span id="sp-${o.n}">${marker(o)}</span></span></span>
  <span class="val num">${f.amount(o.value)}</span></li>`;

function side(title, items, row, id, total, all) {
  const shown = all ? items : items.slice(0, MAX_ROWS);
  const more = items.length > shown.length ? html`<li class="io more"><button class="btn" type="button" data-more="${id}">Show all ${f.int(items.length)}</button></li>` : '';
  return html`<div class="side"><h3>${title} <span class="dim num">${f.int(items.length)}</span><span class="side-total num">${total}</span></h3><ul id="${id}">${shown.map(row)}${more}</ul></div>`;
}

/** `state`: {tx, changeVout, all: Set of 'ins'|'outs' shown in full}. */
export function flowPanel({ tx, changeVout, all }) {
  const unit = f.unitLabel();
  const total = (v) => `${f.amount(v)} ${unit}`;
  return panel({
    title: 'Inputs and outputs', unit, cls: 'flowpanel',
    body: html`<div class="flow">
      ${side('Inputs', tx.inputs, inputRow, 'ins', tx.coinbase ? 'mined' : total(tx.value_in), all.has('ins'))}
      <div class="arrow" aria-hidden="true">›</div>
      ${side('Outputs', tx.outputs, outputRow(changeVout), 'outs', total(tx.value_out), all.has('outs'))}
    </div>`,
  });
}

/** Appends chips to every address line that has labels and none yet. */
export function addChips(root, marks) {
  for (const a of root.querySelectorAll('.flow .aline > a.addr')) {
    const labels = marks.get(a.getAttribute('title'));
    if (!labels || a.parentElement.querySelector('.labels')) continue;
    a.insertAdjacentHTML('afterend', html`<span class="labels">${labelChips(labels)}</span>`.s);
  }
}
