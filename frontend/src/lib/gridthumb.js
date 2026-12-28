// Next-block transaction grid thumbnail for the home page and block overview.
// Decodes an ABTX payload, lays out the grid and draws it at the canvas size,
// with optional clean hover highlight + fee/size readout (always clearRect before restore).
import { decodeAbtx } from './abtx.js';
import { layoutToBox, drawGrid, PALETTE } from './txgrid.js';
import { vb, exact, rate as rateText } from './fmt.js';

/** The fee-rate ramp of the current theme (CSS tokens --fee-0 .. --fee-13). */
export function feePalette() {
  const style = getComputedStyle(document.documentElement);
  return PALETTE.map((fallback, i) => style.getPropertyValue(`--fee-${i}`).trim() || fallback);
}

export function drawThumb(canvas, abtxBuffer) {
  const abtx = decodeAbtx(abtxBuffer);
  const grid = drawMap(canvas, abtx);
  return { abtx, grid, n: abtx.n };
}

/** The same picture from an already decoded payload; returns the layout grid. */
export function drawMap(canvas, abtx) {
  const order = [];
  for (let i = 0; i < abtx.n; i++) order.push(i);
  order.sort((a, b) => abtx.rate[b] - abtx.rate[a] || abtx.vsize[b] - abtx.vsize[a]);
  const grid = layoutToBox(abtx.vsize, order, canvas.clientWidth || 1, canvas.clientHeight || 1);
  canvas.dataset.n = String(abtx.n);
  drawGrid(canvas, grid, abtx.rate, feePalette());
  return grid;
}

function paintThumbHover(canvas, off, state, idx) {
  const g = canvas.getContext('2d');
  g.save();
  g.setTransform(1, 0, 0, 1, 0, 0);
  g.clearRect(0, 0, canvas.width, canvas.height);
  g.drawImage(off, 0, 0);
  g.restore();
  if (idx < 0) return;
  const { grid } = state;
  const cell = canvas.clientWidth / grid.cols;
  const gap = cell >= 4 ? 1 : 0;
  const side = grid.s[idx] * cell - gap;
  if (side <= 0) return;
  const x = grid.x[idx] * cell + gap / 2;
  const y = grid.y[idx] * cell + gap / 2;
  const dpr = window.devicePixelRatio || 1;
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

function showThumbTip(tip, ev, abtx, idx) {
  const r = abtx.rate[idx];
  const v = abtx.vsize[idx];
  tip.hidden = false;
  tip.textContent = `${rateText(r)} sat/vB · ${vb(v)} · fee ≈ ${exact(Math.round(r * v))}`;
  const pad = 8;
  const tw = tip.offsetWidth || 210;
  const th = tip.offsetHeight || 24;
  tip.style.left = `${Math.max(pad, Math.min(window.innerWidth - tw - pad, ev.clientX + 12))}px`;
  tip.style.top = `${ev.clientY + 14 + th > window.innerHeight - pad ? Math.max(pad, ev.clientY - th - 10) : ev.clientY + 12}px`;
}

function thumbIdxAt(canvas, state, ev) {
  if (!state || !canvas.clientWidth || !canvas.clientHeight) return -1;
  const rect = canvas.getBoundingClientRect();
  const x = ev.clientX - rect.left;
  const y = ev.clientY - rect.top;
  if (x < 0 || y < 0 || x > rect.width || y > rect.height) return -1;
  const { grid } = state;
  const cell = rect.width / grid.cols;
  const col = Math.min(grid.cols - 1, Math.max(0, Math.floor(x / cell)));
  const row = Math.max(0, Math.floor(y / cell));
  return row < grid.rows ? grid.cellOwner[row * grid.cols + col] : -1;
}

/** Attaches crisp hover highlight + small data tooltip on a thumbnail grid canvas. */
export function mountThumbHover(canvas) {
  const off = document.createElement('canvas');
  const tip = document.createElement('div');
  tip.id = 'h-grid-tip';
  tip.hidden = true;
  document.body.appendChild(tip);
  let state = null;
  let hoverIdx = -1;
  let raf = 0;

  const setHover = (idx) => {
    if (hoverIdx === idx) return;
    hoverIdx = idx;
    if (raf) cancelAnimationFrame(raf);
    raf = requestAnimationFrame(() => { raf = 0; if (state) paintThumbHover(canvas, off, state, hoverIdx); });
  };
  const hide = () => { tip.hidden = true; setHover(-1); };
  const onMove = (ev) => {
    const idx = thumbIdxAt(canvas, state, ev);
    if (idx < 0) { hide(); return; }
    showThumbTip(tip, ev, state.abtx, idx);
    setHover(idx);
  };
  canvas.addEventListener('pointermove', onMove);
  canvas.addEventListener('pointerleave', hide);

  return {
    update(abtx, grid) {
      state = { abtx, grid };
      hoverIdx = -1;
      tip.hidden = true;
      off.width = canvas.width;
      off.height = canvas.height;
      if (canvas.width && canvas.height) off.getContext('2d').drawImage(canvas, 0, 0);
    },
    destroy() {
      if (raf) cancelAnimationFrame(raf);
      canvas.removeEventListener('pointermove', onMove);
      canvas.removeEventListener('pointerleave', hide);
      tip.remove();
    },
  };
}
