// Shared canvas fee-rate grid panel for the mempool and block views.
// Layout + drawing + hover + click; the caller owns canvas/tip/container and
// supplies the tx order plus an onOpen(txid) callback. Canvas.dataset.n and
// dataset.hover are maintained here for both pages.
import { html } from './html.js';
import { layoutGrid, layoutToBox, drawGrid, drawMarks, COLS, UNIT_VSIZE } from './txgrid.js';
import { bandLabel, bandsOf } from './bands.js';
import { short, vb, exact, rate as rateText } from './fmt.js';
import { feePalette } from './gridthumb.js';
import { watchTheme } from '../graph/theme.js';

// A coinbase pays no fee, so it is in no band and has a neutral colour of its own.
export const COINBASE_COLOR = '#8a93a6';

const legendRow = (color, label) => html`<div class="legend-row"><div class="grid-swatch" style="background:${color}"></div><span class="legend-label">${label}</span></div>`;

const markRow = ([cls, label]) => html`<div class="legend-row"><div class="grid-swatch ${cls}"></div><span class="legend-label">${label}</span></div>`;

/** Legend of the bands `bands` (those that occur in the picture), of the coinbase if it is drawn,
 *  and of `marks`: [swatch class, label] pairs for what else the picture shows. */
export function legendHtml(bands = [], coinbase = false, marks = []) {
  return html`<div class="legend-title">fee rate (sat/vB)</div>${bands.map((b) => legendRow(`var(--fee-${b})`, bandLabel(b)))}${coinbase ? legendRow(COINBASE_COLOR, 'coinbase') : ''}${marks.map(markRow)}`;
}

function cacheBase(s) {
  const { canvas, off } = s;
  if (!canvas.clientWidth || !canvas.clientHeight) return;
  off.width = canvas.width;
  off.height = canvas.height;
  off.getContext('2d').drawImage(canvas, 0, 0);
}

// Outlines and subtly highlights the hovered transaction over the cached base image.
function outline(s, idx) {
  const { canvas } = s;
  const grid = s.current.grid;
  const cell = canvas.clientWidth / grid.cols;
  const gap = cell >= 4 ? 1 : 0;
  const side = grid.s[idx] * cell - gap;
  if (side <= 0) return;
  const x = grid.x[idx] * cell + gap / 2;
  const y = grid.y[idx] * cell + gap / 2;
  const dpr = window.devicePixelRatio || 1;
  const g = canvas.getContext('2d');
  g.save();
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.fillStyle = 'rgba(255,255,255,0.22)';
  g.fillRect(x, y, side, side);
  g.strokeStyle = getComputedStyle(document.documentElement).getPropertyValue('--fg').trim() || '#ffffff';
  g.lineWidth = side >= 6 ? 2 : 1.5;
  const inset = g.lineWidth / 2;
  g.strokeRect(x + inset, y + inset, Math.max(0.5, side - g.lineWidth), Math.max(0.5, side - g.lineWidth));
  g.restore();
}

function drawHover(s) {
  s.hoverRaf = 0;
  if (!s.current) return;
  const g = s.canvas.getContext('2d');
  g.save();
  g.setTransform(1, 0, 0, 1, 0, 0);
  g.clearRect(0, 0, s.canvas.width, s.canvas.height);
  g.drawImage(s.off, 0, 0);
  g.restore();
  if (s.hoverIdx < 0) { delete s.canvas.dataset.hover; return; }
  s.canvas.dataset.hover = String(s.hoverIdx);
  outline(s, s.hoverIdx);
}

function scheduleHover(s, idx) {
  if (s.hoverIdx === idx) return;
  s.hoverIdx = idx;
  if (s.hoverRaf) cancelAnimationFrame(s.hoverRaf);
  s.hoverRaf = requestAnimationFrame(() => drawHover(s));
}

function hideTip(s) {
  s.tip.hidden = true;
  scheduleHover(s, -1);
}

// Pointer position inside the canvas, or null when outside it.
function local(s, ev) {
  const rect = s.canvas.getBoundingClientRect();
  const x = ev.clientX - rect.left;
  const y = ev.clientY - rect.top;
  return x < 0 || y < 0 || x > rect.width || y > rect.height ? null : { x, y, rect };
}

function txAt(s, { x, y, rect }) {
  const { grid } = s.current;
  const col = Math.min(grid.cols - 1, Math.max(0, Math.floor(x / (rect.width / grid.cols))));
  const cellHeight = s.current.unused ? rect.width / grid.cols : rect.height / grid.rows;
  const row = Math.max(0, Math.floor(y / cellHeight));
  if (s.current.unused && row >= grid.rows) return -1;
  return grid.cellOwner[Math.min(grid.rows - 1, row) * grid.cols + col];
}

function showTip(s, ev, idx) {
  const { rate, vsize, txidHex } = s.current;
  const txid = txidHex(idx);
  const r = rate[idx];
  s.tip.hidden = false;
  s.tip.textContent = idx === s.coinbase
    ? `${short(txid, 10)} · coinbase · ${vb(vsize[idx])}`
    : `${short(txid, 10)} · ${rateText(r)} sat/vB · ${vb(vsize[idx])} · fee ≈ ${exact(Math.round(r * vsize[idx]))}`;
  s.tip.dataset.txid = txid;
  const pad = 8;
  const w = s.tip.offsetWidth || 240;
  const h = s.tip.offsetHeight || 26;
  const left = Math.max(pad, Math.min(window.innerWidth - w - pad, ev.clientX + 12));
  const top = ev.clientY + 14 + h > window.innerHeight - pad ? Math.max(pad, ev.clientY - h - 10) : ev.clientY + 12;
  s.tip.style.left = `${left}px`;
  s.tip.style.top = `${top}px`;
}

function hitTest(s, ev) {
  const at = s.current && local(s, ev);
  const idx = at ? txAt(s, at) : -1;
  if (idx < 0) { hideTip(s); return; }
  showTip(s, ev, idx);
  scheduleHover(s, idx);
}

function onGridClick(s, ev) {
  if (s.current && s.tip.dataset.txid && local(s, ev)) s.onOpen(s.tip.dataset.txid);
}

// Moves to the transaction `step` places along the drawn order and shows its readout.
function step(s, by) {
  const { order, grid } = s.current;
  const at = s.hoverIdx < 0 ? -1 : order.indexOf(s.hoverIdx);
  const idx = order[Math.min(order.length - 1, Math.max(0, at + by))];
  const rect = s.canvas.getBoundingClientRect();
  const cell = rect.width / grid.cols;
  showTip(s, { clientX: rect.left + grid.x[idx] * cell, clientY: rect.top + grid.y[idx] * cell }, idx);
  scheduleHover(s, idx);
}

const KEY_STEP = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: 10, ArrowUp: -10 };

// Arrows walk the transactions, Enter opens the one shown, Escape clears it.
function onKey(s, ev) {
  if (!s.current || !s.current.n) return;
  if (ev.key === 'Escape') hideTip(s);
  if (ev.key === 'Enter' && s.hoverIdx >= 0) s.onOpen(s.tip.dataset.txid);
  if (!KEY_STEP[ev.key]) return;
  ev.preventDefault();
  step(s, KEY_STEP[ev.key]);
}

// Sizes the canvas to whole cells: the box when filling it, else the panel width capped in height.
function sizeCanvas(s, grid) {
  const width = s.container ? s.container.clientWidth : 0;
  const tall = grid.rows * (width / grid.cols || 1);
  const max = s.fill ? s.container.clientHeight : s.maxHeight;
  s.canvas.style.height = `${s.current.unused ? max : Math.min(tall, max)}px`;
}

function layout(s, vsize, order) {
  const box = s.fill && s.container;
  if (box && box.clientWidth && box.clientHeight) return layoutToBox(vsize, order, box.clientWidth, box.clientHeight);
  return layoutGrid(vsize, order, COLS, UNIT_VSIZE);
}

const BLOCK_VSIZE = 1e6;
/** Below this share of a block the rest is packing slack, not worth a legend entry. */
const UNUSED_SHOWN = 0.01;
const HATCH_PX = 7;

function unusedShare(vsize) {
  let used = 0;
  for (const v of vsize) used += v;
  return Math.max(0, 1 - used / BLOCK_VSIZE);
}

// The first free row of each column, in cells.
function skyline(grid) {
  const top = new Uint32Array(grid.cols);
  grid.x.forEach((x, i) => {
    for (let c = x; c < x + grid.s[i]; c++) top[c] = Math.max(top[c], grid.y[i] + grid.s[i]);
  });
  return top;
}

// Hatches what lies below the last transaction of each column: the block's unused space.
function paintUnused(canvas, grid) {
  const cell = canvas.clientWidth / grid.cols;
  const { clientWidth: w, clientHeight: h } = canvas;
  const g = canvas.getContext('2d');
  g.save();
  g.beginPath();
  skyline(grid).forEach((row, c) => g.rect(c * cell, row * cell, cell, Math.max(0, h - row * cell)));
  g.clip();
  g.strokeStyle = getComputedStyle(canvas).getPropertyValue('--line2').trim() || '#666';
  g.beginPath();
  for (let x = -h; x < w; x += HATCH_PX) { g.moveTo(x, h); g.lineTo(x + h, 0); }
  g.stroke();
  g.restore();
}

// Repaints the coinbase's square, which drawGrid coloured as a rate of 0.
function paintCoinbase(canvas, grid, i) {
  const cell = canvas.clientWidth / grid.cols;
  const gap = cell >= 4 ? 1 : 0;
  const side = grid.s[i] * cell - gap;
  const g = canvas.getContext('2d');
  g.fillStyle = COINBASE_COLOR;
  if (side > 0) g.fillRect(grid.x[i] * cell + gap / 2, grid.y[i] * cell + gap / 2, side, side);
}

function paint(s) {
  const { canvas } = s;
  const { grid, rate, marks } = s.current;
  if (!canvas.clientWidth || !canvas.clientHeight) return;
  const dpr = window.devicePixelRatio || 1;
  canvas.width = Math.round(canvas.clientWidth * dpr);
  canvas.height = Math.round(canvas.clientHeight * dpr);
  const palette = feePalette();
  drawGrid(canvas, grid, rate, palette);
  if (s.coinbase >= 0) paintCoinbase(canvas, grid, s.coinbase);
  if (marks) drawMarks(canvas, grid, rate, marks, palette);
  if (s.current.unused) paintUnused(canvas, grid);
  cacheBase(s);
}

// Lays out and draws the cached payload at the panel width, height capped at
// maxHeight. `marks` (Uint8Array, 1 = marked tx) draws the audit highlight
// overlay. Safe to re-call on resize or order change; marks are kept.
function draw(s, abtx, order, marks = s.pendingMarks) {
  const { n, vsize, rate, txidHex } = abtx;
  const grid = layout(s, vsize, order);
  const unused = s.coinbase === 0 && s.fill && unusedShare(vsize) >= UNUSED_SHOWN;
  s.current = { grid, rate, vsize, txidHex, n, order, abtx, marks, unused };
  s.canvas.dataset.unused = String(Boolean(unused));
  s.canvas.dataset.n = String(n);
  s.canvas.dataset.marked = String(marks ? marks.reduce((c, m) => c + (m ? 1 : 0), 0) : 0);
  delete s.canvas.dataset.hover;
  s.hoverIdx = -1;
  s.tip.hidden = true;
  if (s.legend) s.legend.innerHTML = legendHtml(bandsOf(rate.subarray(s.coinbase + 1)), s.coinbase === 0, unused ? [['sw-unused', 'unused block space']] : []).s;
  sizeCanvas(s, grid);
  paint(s);
}

const redraw = (s) => { if (s.current) draw(s, s.current.abtx, s.current.order, s.current.marks); };

function setMarks(s, marks) {
  s.pendingMarks = marks;
  if (s.current) draw(s, s.current.abtx, s.current.order, marks);
}

// Attaches listeners and observers; returns the function that removes them.
function listen(s) {
  const on = { pointermove: (ev) => hitTest(s, ev), pointerleave: () => hideTip(s), click: (ev) => onGridClick(s, ev), keydown: (ev) => onKey(s, ev), blur: () => hideTip(s) };
  for (const [type, fn] of Object.entries(on)) s.canvas.addEventListener(type, fn);
  const resize = new ResizeObserver(() => redraw(s));
  resize.observe(s.canvas);
  const unwatch = watchTheme(() => redraw(s));
  return () => {
    for (const [type, fn] of Object.entries(on)) s.canvas.removeEventListener(type, fn);
    resize.disconnect();
    unwatch();
    if (s.hoverRaf) cancelAnimationFrame(s.hoverRaf);
  };
}

// `fill` chooses the column count so the whole block fills the container box;
// without it the grid has COLS columns and is cut off below maxHeight.
// `mined`: the transactions are a mined block's, so the first one is its coinbase.
export function createGridPanel({ canvas, tip, container, maxHeight, onOpen, fill = false, legend, mined = false }) {
  const s = {
    canvas, tip, container, maxHeight, onOpen, fill, legend, coinbase: mined ? 0 : -1,
    current: null, hoverIdx: -1, hoverRaf: 0, pendingMarks: null, off: document.createElement('canvas'),
  };
  canvas.tabIndex = 0;
  const unlisten = listen(s);
  return {
    draw: (abtx, order, marks) => draw(s, abtx, order, marks || s.pendingMarks),
    setMarks: (marks) => setMarks(s, marks),
    destroy: unlisten,
  };
}
