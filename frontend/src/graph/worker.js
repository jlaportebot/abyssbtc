// Module worker: owns the wasm GraphView (layout + WebGL2 on the transferred OffscreenCanvas) and
// the label canvas above it. Protocol: see client.js. Positions never leave wasm memory.
const FRAME_MS = 16;
const STATS_EVERY_MS = 500;
const CLICK_SLOP_PX = 4;
const WHEEL_ZOOM_PER_PX = 0.0015;
const WHEEL_LINE_PX = 16;
const WHEEL_PAGE_PX = 400;
const MODE_BUBBLE = 2;
const RESTORE_AFTER_MS = 300;
const LEGEND = { pad: 12, row: 18, dot: 5, font: 12 };

const raf = typeof self.requestAnimationFrame === 'function'
  ? (fn) => self.requestAnimationFrame(fn)
  : (fn) => setTimeout(fn, FRAME_MS);

let view = null;
let labels = null;
let draw = null;
let scheduled = false;
let lost = false;
let frames = 0;
let drawn = 0;
/** The page is told once, when the first picture with bubbles in it is on screen. */
let framed = false;
let statsSince = 0;
let lastFrame = 0;
const state = { text: [], theme: null, mode: 0, hover: -1, selected: -1, width: 1, height: 1, dpr: 1 };
let drag = null;
/** The reader panned, zoomed or selected: from then on the view moves only when asked to. */
let touched = false;

const post = (msg) => self.postMessage(msg);
const fail = (e, phase) => post({ type: 'error', message: String(e && e.message ? e.message : e), phase });

function schedule() {
  if (scheduled || !view || lost) return;
  scheduled = true;
  raf(tick);
}

function paintLabels() {
  labels.getContext('2d').setTransform(state.dpr, 0, 0, state.dpr, 0, 0);
  state.report = draw.drawLabels(labels.getContext('2d'), {
    candidates: view.label_candidates(draw.MAX_CANDIDATES),
    text: state.text,
    bubbles: state.mode === MODE_BUBBLE,
    focus: state.hover >= 0 ? state.hover : state.selected,
    theme: state.theme,
    width: state.width,
    height: state.height,
  });
}

function postStats(now, active) {
  const secs = (now - statsSince) / 1000;
  post({
    type: 'stats',
    nodes: view.node_count(),
    edges: view.edge_count(),
    fps: active && secs > 0 ? Math.round((frames / secs) * 10) / 10 : 0,
    alpha: view.alpha(),
    frames: drawn,
    moving: active,
  });
  frames = 0;
  statsSince = now;
}

function tick(now) {
  scheduled = false;
  if (!view || lost) return;
  const t = now || performance.now();
  if (frames === 0) statsSince = t;
  let more = false;
  try {
    more = view.frame(lastFrame ? t - lastFrame : 0);
    lastFrame = more ? t : 0;
    paintLabels();
  } catch (e) {
    fail(e);
    return;
  }
  frames++;
  drawn++;
  if (!framed && view.node_count()) { framed = true; post({ type: 'frame' }); }
  if (t - statsSince >= STATS_EVERY_MS || !more) postStats(t, more);
  if (more) schedule();
}

function setHover(id, x, y) {
  if (id === state.hover) return;
  state.hover = id;
  view.set_highlight(id);
  post({ type: 'hover', id, x, y });
  schedule();
}

/** The renderer follows a growing map until a pan, even one of no length. */
function takeOver() {
  touched = true;
  view.pan(0, 0);
}

function fit() {
  touched = false;
  view.fit();
}

function select(id, centre) {
  if (id >= 0) takeOver();
  state.selected = id;
  view.set_selected(id);
  if (centre && id >= 0) view.centre_on(id);
  schedule();
}

function onDown(m) {
  drag = { x: m.x, y: m.y, moved: false, node: view.pick(m.x, m.y) };
}

function onMove(m) {
  if (!drag) { setHover(view.pick(m.x, m.y), m.x, m.y); return; }
  if (!drag.moved && Math.hypot(m.x - drag.x, m.y - drag.y) <= CLICK_SLOP_PX) return;
  if (!drag.moved && drag.node >= 0) view.drag_start(drag.node);
  drag.moved = true;
  touched = true;
  if (drag.node >= 0) view.drag_to(m.x, m.y);
  else view.pan(m.dx, m.dy);
  schedule();
}

function onUp(m) {
  if (drag && !drag.moved) {
    const id = view.pick(m.x, m.y);
    select(id, false);
    post({ type: 'select', id });
  }
  view.drag_end();
  drag = null;
}

function onWheel(m) {
  const unit = m.deltaMode === 1 ? WHEEL_LINE_PX : m.deltaMode === 2 ? WHEEL_PAGE_PX : 1;
  touched = true;
  view.zoom(Math.exp(-m.deltaY * unit * WHEEL_ZOOM_PER_PX), m.x, m.y);
  schedule();
}

function onLeave(m) {
  view.drag_end();
  drag = null;
  setHover(-1, m.x, m.y);
}

const POINTER = { wheel: onWheel, down: onDown, move: onMove, up: onUp, leave: onLeave, cancel: () => { view.drag_end(); drag = null; } };

function drawLegend(ctx, legend) {
  const top = state.height - LEGEND.pad - (legend.length - 1) * LEGEND.row;
  ctx.font = `${LEGEND.font * state.dpr}px ${state.theme.font}`;
  ctx.textBaseline = 'middle';
  legend.forEach((item, i) => {
    const y = (top + i * LEGEND.row) * state.dpr;
    ctx.fillStyle = item.color;
    ctx.beginPath();
    ctx.arc(LEGEND.pad * state.dpr, y, LEGEND.dot * state.dpr, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = state.theme.dim;
    ctx.fillText(item.label, (LEGEND.pad + LEGEND.dot * 2) * state.dpr, y);
  });
}

async function exportPng(m) {
  view.draw();
  paintLabels();
  const gl = state.canvas;
  const out = new OffscreenCanvas(gl.width, gl.height);
  const ctx = out.getContext('2d');
  ctx.fillStyle = state.theme.bg;
  ctx.fillRect(0, 0, out.width, out.height);
  ctx.drawImage(gl, 0, 0);
  ctx.drawImage(labels, 0, 0);
  drawLegend(ctx, m.legend || []);
  post({ type: 'exported', blob: await out.convertToBlob({ type: 'image/png' }) });
}

function resize(m) {
  Object.assign(state, { width: m.width, height: m.height, dpr: m.dpr });
  view.resize(m.width, m.height, m.dpr);
  labels.width = Math.max(1, Math.round(m.width * m.dpr));
  labels.height = Math.max(1, Math.round(m.height * m.dpr));
}

function watchContext(canvas) {
  canvas.addEventListener('webglcontextlost', (ev) => {
    ev.preventDefault();
    lost = true;
    post({ type: 'context', lost: true });
  });
  canvas.addEventListener('webglcontextrestored', () => {
    try {
      view.restore();
    } catch (e) {
      fail(e);
      return;
    }
    lost = false;
    post({ type: 'context', lost: false });
    schedule();
  });
}

/** Loads the page's fonts for the label canvas; a font that fails leaves the fallback. */
const loadFonts = (faces) => Promise.all(faces.map(({ family, src, weight }) => {
  const face = new FontFace(family, src, { weight });
  self.fonts.add(face);
  return face.load().catch((e) => console.warn(`label font ${family} ${weight}`, e.message));
}));

async function init(m) {
  const [glue, drawing] = await Promise.all([import(m.wasmJs), import(m.labelsJs), loadFonts(m.fonts)]);
  await glue.default({ module_or_path: m.wasmBin });
  draw = drawing;
  labels = m.labels;
  Object.assign(state, { canvas: m.canvas, theme: m.theme.text, mode: m.mode });
  view = new glue.GraphView(m.canvas);
  watchContext(m.canvas);
  view.set_reduced_motion(m.reducedMotion);
  view.set_palette(m.theme.palette);
  view.set_mode(m.mode);
  view.set_color_mode(m.colorMode);
  resize(m);
  post({ type: 'ready' });
}

function setText(ids, text) {
  ids.forEach((id, i) => { state.text[id] = text[i]; });
}

const COMMANDS = {
  nodes: (m) => {
    m.text.forEach((t) => state.text.push(t));
    view.add_nodes(m.kinds, m.flags, m.values, m.near);
  },
  update: (m) => {
    setText(m.ids, m.text);
    view.update_nodes(m.ids, m.flags, m.taint, m.cluster);
    view.set_values(m.ids, m.values);
  },
  hold: () => view.hold(),
  unlink: () => view.clear_edges(),
  colors: (m) => view.set_node_colors(m.ids, m.rgba),
  sides: (m) => view.set_sides(m.ids, m.sides),
  edges: (m) => view.add_edges(m.src, m.dst, m.values, m.change),
  theme: (m) => { state.theme = m.text; view.set_palette(m.palette); },
  resize,
  mode: (m) => { state.mode = m.mode; touched = false; view.set_mode(m.mode); },
  color: (m) => view.set_color_mode(m.mode),
  fit,
  // Sent when a stream ends: one last fit, unless the reader has taken the view over.
  follow: () => { if (!touched) view.fit(); },
  inset: (m) => view.set_inset(m.bottom),
  zoom: (m) => { touched = true; view.zoom(m.factor, state.width / 2, state.height / 2); },
  pan: (m) => { touched = true; view.pan(m.dx, m.dy); },
  select: (m) => select(m.id, m.centre),
  highlight: (m) => { state.hover = m.id; view.set_highlight(m.id); },
  unpin: (m) => {
    const id = view.pick(m.x, m.y);
    view.unpin(id);
    if (id >= 0) post({ type: 'open', id });
  },
};

/** Test hook: drops the GL context and restores it shortly after. */
function loseContext() {
  const ext = state.canvas.getContext('webgl2')?.getExtension('WEBGL_lose_context');
  if (!ext) return;
  ext.loseContext();
  setTimeout(() => ext.restoreContext(), RESTORE_AFTER_MS);
}

function handle(m) {
  if (m.type === 'pointer') POINTER[m.kind](m);
  else if (m.type === 'locate') post({ type: 'located', id: m.id, xy: Array.from(view.node_screen_xy(m.id)) });
  else if (m.type === 'lose') loseContext();
  else if (m.type === 'report') post({ type: 'reported', report: state.report });
  else if (m.type === 'export') exportPng(m).catch((e) => fail(e, 'export'));
  else if (COMMANDS[m.type]) {
    COMMANDS[m.type](m);
    schedule();
  }
}

self.onmessage = async (ev) => {
  const m = ev.data;
  try {
    if (m.type === 'init') await init(m);
    else if (view) handle(m);
  } catch (e) {
    fail(e, m.type);
  }
};
