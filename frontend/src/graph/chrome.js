// The DOM around the canvases: stage, tooltip, legend, zoom buttons and the accessible table.
import { html } from '../lib/html.js';
import { int } from '../lib/fmt.js';
import { layingOut } from '../lib/ui.js';
import { labelOf } from './model.js';

export const TABLE_ROWS = 20;
const TOOLTIP_GAP_PX = 14;

/** Only same-origin paths and http(s) URLs are followed; anything else is dropped. */
export function safeHref(href) {
  if (typeof href !== 'string') return null;
  return /^(\/(?![/\\])|https?:\/\/)/i.test(href) ? href : null;
}

const shell = (label) => html`${layingOut()}<canvas class="gcanvas" aria-hidden="true"></canvas>
  <canvas class="glabels" aria-hidden="true"></canvas>
  <ul class="bm-legend" hidden></ul>
  <div class="bm-zoom">
    <button type="button" class="btn" data-bm="in" aria-label="Zoom in">+</button>
    <button type="button" class="btn" data-bm="out" aria-label="Zoom out">−</button>
    <button type="button" class="btn" data-bm="fit" aria-label="Fit to view">Fit</button>
  </div>
  <div class="gtip" hidden></div>
  <p class="bm-sr" aria-live="polite" data-bm-live></p>
  <div class="bm-sr" data-bm-table></div>
  <p class="bm-sr">${label}. Keys: plus and minus zoom, 0 fits, arrows pan, N and P select the next or previous node by size, Enter opens it, Escape clears.</p>`.s;

/** Fills `el` with a fresh stage; returns its parts. */
export function buildStage(el, label) {
  el.classList.add('bm');
  el.tabIndex = 0;
  el.setAttribute('role', 'group');
  el.setAttribute('aria-label', label);
  el.innerHTML = shell(label);
  const part = (sel) => el.querySelector(sel);
  return {
    canvas: part('.gcanvas'), labels: part('.glabels'), tip: part('.gtip'), legend: part('.bm-legend'),
    wait: part('.bm-wait'), live: part('[data-bm-live]'), table: part('[data-bm-table]'),
  };
}

export function showTip(tip, node, x, y, width, height) {
  if (!node) { tip.hidden = true; return; }
  const value = node.sub ?? (node.value != null ? int(node.value) : '');
  const warning = node.risk ? html`<br><span class="warn">⚠ Flagged: ${node.risk}</span>` : '';
  tip.innerHTML = html`<b>${labelOf(node, node.id)}</b>${warning}${value ? html`<br><span>${value}</span>` : ''}${node.detail ? html`<br><span class="dim">${node.detail}</span>` : ''}`.s;
  tip.hidden = false;
  const flipX = x + TOOLTIP_GAP_PX + tip.offsetWidth > width;
  const flipY = y + TOOLTIP_GAP_PX + tip.offsetHeight > height;
  const left = flipX ? x - TOOLTIP_GAP_PX - tip.offsetWidth : x + TOOLTIP_GAP_PX;
  const top = flipY ? y - TOOLTIP_GAP_PX - tip.offsetHeight : y + TOOLTIP_GAP_PX;
  tip.style.transform = `translate(${Math.max(0, left)}px, ${Math.max(0, top)}px)`;
}

export function fillLegend(list, items) {
  list.hidden = !items.length;
  list.innerHTML = items.map((i) => html`<li><i data-color="${i.color}" class="${i.mark || ''}"></i>${i.label}</li>`.s).join('');
  // Set through the CSSOM so that a colour string can never break out of an attribute.
  list.querySelectorAll('i:not([class]), i[class=""]').forEach((dot) => { dot.style.background = dot.dataset.color; });
}

const row = (n, i) => {
  const href = safeHref(n.href);
  const name = labelOf(n, i);
  return html`<tr><th scope="row">${href ? html`<a href="${href}" tabindex="-1">${name}</a>` : name}${n.risk ? ` (flagged: ${n.risk})` : ''}</th>
    <td>${n.sub ?? ''}</td><td>${n.value != null ? int(n.value) : ''}</td><td>${n.group ?? ''}</td></tr>`;
};

/** The largest nodes as a table: the text alternative of the picture. */
export function fillTable(box, model) {
  const top = model.top(TABLE_ROWS);
  box.innerHTML = html`<table class="t"><caption>Largest ${top.length} of ${model.visible().length} nodes</caption>
    <thead><tr><th>Node</th><th>Detail</th><th>Value</th><th>Group</th></tr></thead>
    <tbody>${top.map((i) => row(model.nodes[i], i))}</tbody></table>`.s;
}
