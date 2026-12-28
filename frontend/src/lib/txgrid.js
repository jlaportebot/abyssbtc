// Mempool "next block" canvas grid: skyline layout + batched canvas renderer.
// Pure (no DOM in layoutGrid); drawGrid owns the canvas context.
"use strict";

// One full block ≈ 64×64 cells.
export const COLS = 64;
export const UNIT_VSIZE = 1e6 / (COLS * COLS); // vsize per cell

// Fee-rate band edges (sat/vB), the server's history bands: 14 edges, 15 bands.
export const RATE_EDGES = [0.1, 0.2, 0.5, 1, 2, 3, 5, 8, 12, 20, 35, 60, 100, 200];

// One colour per band, cool to warm; app.css has the per-theme ramps (--fee-0 ..), these are the dark one.
export const PALETTE = [
  "#949df7", "#6c7cd3", "#61d7ff", "#29be9d", "#649e46",
  "#b3c25d", "#cdd36b", "#ebb245", "#e4a468", "#e68959",
  "#dd766b", "#d26d88", "#c16aa2", "#ad73c4", "#a065b4",
];

// Band of a fee rate (sat/vB): the count of edges <= rate.
export function rateBucket(r) {
  let b = 0;
  while (b < RATE_EDGES.length && r >= RATE_EDGES[b]) b++;
  return b;
}

const sideOf = (v, unitVsize) => Math.max(1, Math.round(Math.sqrt(v / unitVsize)));
const BLOCK_CELLS = 1e6 / UNIT_VSIZE;
const COLS_GROWTH = 1.03;
const FIT_TRIES = 20;

/** Lays out with as many columns as make the grid fill a width x height box.
 *  A block that is not full leaves the corresponding share of the box empty. */
export function layoutToBox(vsize, order, width, height) {
  let area = 0;
  for (const v of vsize) area += sideOf(v, UNIT_VSIZE) ** 2;
  let cols = Math.max(1, Math.ceil(Math.sqrt(Math.max(area, BLOCK_CELLS) * width / height)));
  let grid = layoutGrid(vsize, order, cols, UNIT_VSIZE);
  for (let tries = 0; tries < FIT_TRIES && grid.rows * width > height * cols; tries++) {
    cols = Math.ceil(cols * COLS_GROWTH);
    grid = layoutGrid(vsize, order, cols, UNIT_VSIZE);
  }
  return grid;
}

// Skyline placement, square side ~ sqrt(vsize): txs in `order` (rate, then vsize, descending)
// each go to the leftmost column with the lowest top.
export function layoutGrid(vsize, order, cols, unitVsize) {
  const n = vsize.length;
  const x = new Uint16Array(n);
  const y = new Uint16Array(n);
  const s = new Uint8Array(n);
  const top = new Uint32Array(cols); // first free row of each column, starts 0

  for (const i of order) {
    const side = Math.min(cols, sideOf(vsize[i], unitVsize));

    let bestC = 0;
    let bestTop = -1;
    for (let c = 0; c <= cols - side; c++) {
      let m = top[c];
      for (let k = c + 1; k < c + side; k++) if (top[k] > m) m = top[k];
      if (bestTop < 0 || m < bestTop) {
        bestTop = m;
        bestC = c;
      }
    }
    const c = bestC;
    const yy = bestTop;
    x[i] = c;
    y[i] = yy;
    s[i] = side;
    const topY = yy + side;
    for (let k = c; k < c + side; k++) top[k] = topY;
  }

  let rows = 0;
  for (let c = 0; c < cols; c++) if (top[c] > rows) rows = top[c];

  const cellOwner = new Int32Array(cols * rows);
  for (let i = 0; i < cols * rows; i++) cellOwner[i] = -1;
  for (let i = 0; i < n; i++) {
    for (let col = x[i]; col < x[i] + s[i]; col++) {
      for (let row = y[i]; row < y[i] + s[i]; row++) cellOwner[row * cols + col] = i;
    }
  }
  return { x, y, s, rows, cols, cellOwner };
}

// Draws the squares, one fillStyle per colour; DPR-aware, 1 px gaps from 4 px cells up.
export function drawGrid(canvas, grid, rate, palette = PALETTE) {
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth;
  const h = canvas.clientHeight;
  if (!w || !h) return;
  canvas.width = Math.round(w * dpr);
  canvas.height = Math.round(h * dpr);
  const g = canvas.getContext("2d");
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, w, h);
  g.globalAlpha = 1;

  const n = grid.x.length;
  const cell = w / (grid.cols || COLS);
  const gap = cell >= 4 ? 1 : 0;
  const half = gap / 2;

  // Bucket squares by colour bucket.
  const buckets = [];
  for (let b = 0; b < palette.length; b++) buckets[b] = [];
  for (let i = 0; i < n; i++) {
    buckets[rateBucket(rate[i])].push(i);
  }
  for (let b = 0; b < palette.length; b++) {
    const ids = buckets[b];
    if (!ids.length) continue;
    g.fillStyle = palette[b];
    for (const i of ids) {
      const cx = grid.x[i] * cell;
      const cy = grid.y[i] * cell;
      const cw = grid.s[i] * cell - gap;
      const ch = grid.s[i] * cell - gap;
      if (cw > 0 && ch > 0) g.fillRect(cx + half, cy + half, cw, ch);
    }
  }
}

// Block audit overlay: marked txs are outlined, the rest dimmed. Draws on top of the base
// grid; returns the number marked.
export function drawMarks(canvas, grid, rate, marks, palette = PALETTE) {
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth;
  const h = canvas.clientHeight;
  if (!w || !h || !marks) return 0;
  const g = canvas.getContext("2d");
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  const cell = w / (grid.cols || COLS);
  const gap = cell >= 4 ? 1 : 0;
  const half = gap / 2;
  const fg = getComputedStyle(document.documentElement)
    .getPropertyValue("--fg")
    .trim() || "#d5dbe2";
  const bg = getComputedStyle(document.documentElement)
    .getPropertyValue("--bg")
    .trim() || "#0b0d10";
  const n = grid.x.length;
  let marked = 0;
  for (let i = 0; i < n; i++) {
    const cx = grid.x[i] * cell + half;
    const cy = grid.y[i] * cell + half;
    const cw = grid.s[i] * cell - gap;
    const ch = grid.s[i] * cell - gap;
    if (cw <= 0 || ch <= 0) continue;
    if (marks[i]) {
      marked++;
      g.strokeStyle = fg;
      g.lineWidth = 1 * dpr;
      g.strokeRect(cx + 0.5, cy + 0.5, cw - 1, ch - 1);
    } else {
      g.globalAlpha = 0.65;
      g.fillStyle = bg;
      g.fillRect(cx + half, cy + half, cw, ch);
      g.globalAlpha = 1;
    }
  }
  return marked;
}
