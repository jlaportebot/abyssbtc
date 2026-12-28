// Main-thread side of the graph worker: lifecycle, messages and pointer input.
//
// main -> worker: init {canvas, labels, wasmJs, wasmBin, labelsJs, width, height, dpr, theme, mode,
//   colorMode, reducedMotion}, nodes {kinds, flags, values, near, text}, update {ids, flags, taint,
//   cluster, text}, colors {ids, rgba}, sides {ids, sides}, edges {src, dst, values, change}, theme {palette, text},
//   hold, unlink, inset {bottom}, resize {width, height, dpr}, pointer {kind: move|down|up|wheel|leave|cancel, x, y, dx, dy,
//   deltaY, deltaMode}, unpin {x, y}, fit, zoom {factor}, pan {dx, dy}, mode {mode}, color {mode},
//   select {id, centre}, highlight {id}, export {legend}, locate {id} (debug: node screen position), report (debug: label ids), lose (debug: drop and
//   restore the GL context).
// worker -> main: ready, hover {id, x, y}, select {id}, open {id} (double click), stats {nodes, edges, fps, alpha, frames,
//   moving}, frame (the first with nodes), context {lost}, exported {blob}, reported {report}, located {id, xy}, error {message, phase}.
const INIT_TIMEOUT_MS = 15000;

/** False when the page was built without the wasm package or the browser lacks the APIs. */
export function graphSupport() {
  if (typeof OffscreenCanvas === 'undefined' || typeof Worker === 'undefined') {
    return { ok: false, reason: 'This browser has no OffscreenCanvas / module worker support.' };
  }
  const meta = document.querySelector('meta[name="abyss-graph"]');
  if (meta && meta.content === '0') return { ok: false, reason: 'Graph renderer not installed.', missing: true };
  try {
    const probe = new OffscreenCanvas(1, 1);
    if (!probe.getContext('webgl2')) return { ok: false, reason: 'WebGL2 is not available in this browser.' };
  } catch (_) {
    return { ok: false, reason: 'WebGL2 is not available in this browser.' };
  }
  return { ok: true };
}

const moduleUrls = () => ({
  worker: import.meta.resolve('./worker.js'),
  labelsJs: import.meta.resolve('./labels.js'),
  wasmJs: import.meta.resolve('./pkg/abyss_webgl.js'),
  wasmBin: import.meta.resolve('./pkg/abyss_webgl_bg.wasm'),
});

const sizeOf = (el) => {
  const r = el.getBoundingClientRect();
  return { width: Math.max(1, r.width), height: Math.max(1, r.height), dpr: window.devicePixelRatio || 1 };
};

export class GraphClient {
  constructor(canvas, labels, handlers = {}) {
    this.canvas = canvas;
    this.labels = labels;
    this.on = handlers;
    this.worker = null;
    this.pending = new Map();
    this.exports = [];
    this.reports = [];
    this.cleanups = [];
    this.pointers = new Map();
  }

  /** Spawns the worker, transfers the canvases and resolves when wasm + GL are ready. */
  start(settings) {
    const urls = moduleUrls();
    const canvas = this.canvas.transferControlToOffscreen();
    const labels = this.labels.transferControlToOffscreen();
    this.worker = new Worker(urls.worker, { type: 'module' });
    const ready = new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('graph worker did not start')), INIT_TIMEOUT_MS);
      this.initDone = (err) => { clearTimeout(timer); if (err) reject(err); else resolve(); };
    });
    this.worker.onmessage = (ev) => this.onMessage(ev.data);
    this.worker.onerror = (ev) => this.initDone(new Error(ev.message || 'graph worker failed'));
    this.bind();
    this.worker.postMessage({ type: 'init', canvas, labels, ...urls, ...sizeOf(this.canvas), ...settings }, [canvas, labels]);
    return ready;
  }

  onMessage(m) {
    if (m.type === 'ready') this.initDone();
    else if (m.type === 'error' && m.phase === 'init') this.initDone(new Error(m.message));
    else if (m.type === 'located') this.settle(m.id, m.xy);
    else if (m.type === 'reported') this.reports.shift()?.(m.report);
    else if (m.type === 'exported') this.exports.shift()?.(m.blob);
    else if (this.on[m.type]) this.on[m.type](m);
  }

  settle(id, xy) {
    const resolve = this.pending.get(id);
    this.pending.delete(id);
    resolve?.(xy);
  }

  send(type, data = {}) {
    if (!this.worker) return;
    const transfer = Object.values(data).filter((v) => ArrayBuffer.isView(v)).map((v) => v.buffer);
    this.worker.postMessage({ type, ...data }, transfer);
  }

  /** Screen position [x, y] (CSS px) of a worker node id, `[]` when unknown. */
  locate(id) {
    return new Promise((resolve) => { this.pending.set(id, resolve); this.send('locate', { id }); });
  }

  /** Debug/test hook: {eligible, drawn} node ids of the last label pass. */
  labelReport() {
    return new Promise((resolve) => { this.reports.push(resolve); this.send('report'); });
  }

  exportPng(legend) {
    return new Promise((resolve) => { this.exports.push(resolve); this.send('export', { legend }); });
  }

  listen(target, type, fn, options) {
    target.addEventListener(type, fn, options);
    this.cleanups.push(() => target.removeEventListener(type, fn, options));
  }

  pointer(kind, ev, extra = {}) {
    const r = this.canvas.getBoundingClientRect();
    const [x, y] = [ev.clientX - r.left, ev.clientY - r.top];
    const last = this.pointers.get(ev.pointerId) || [x, y];
    if (this.pointers.has(ev.pointerId)) this.pointers.set(ev.pointerId, [x, y]);
    this.send('pointer', { kind, x, y, dx: x - last[0], dy: y - last[1], deltaY: 0, deltaMode: 0, ...extra });
  }

  down(ev) {
    this.canvas.setPointerCapture(ev.pointerId);
    const r = this.canvas.getBoundingClientRect();
    this.pointers.set(ev.pointerId, [ev.clientX - r.left, ev.clientY - r.top]);
    if (this.pointers.size === 1) this.pointer('down', ev);
    else this.send('pointer', { kind: 'cancel', x: 0, y: 0 });
  }

  move(ev) {
    if (this.pointers.size < 2) { this.pointer('move', ev); return; }
    const before = spread([...this.pointers.values()]);
    const r = this.canvas.getBoundingClientRect();
    this.pointers.set(ev.pointerId, [ev.clientX - r.left, ev.clientY - r.top]);
    const after = spread([...this.pointers.values()]);
    if (before.distance > 0) {
      this.send('pointer', { kind: 'wheel', x: after.x, y: after.y, deltaMode: 0, deltaY: -Math.log(after.distance / before.distance) / PINCH_UNIT });
    }
  }

  up(kind, ev) {
    if (!this.pointers.has(ev.pointerId)) return;
    const single = this.pointers.size === 1;
    if (single) this.pointer(kind, ev);
    this.pointers.delete(ev.pointerId);
  }

  bind() {
    const c = this.canvas;
    this.listen(c, 'pointerdown', (ev) => this.down(ev));
    this.listen(c, 'pointermove', (ev) => this.move(ev));
    this.listen(c, 'pointerup', (ev) => this.up('up', ev));
    this.listen(c, 'pointercancel', (ev) => this.up('leave', ev));
    this.listen(c, 'pointerleave', (ev) => { if (ev.buttons === 0) this.pointer('leave', ev); });
    this.listen(c, 'dblclick', (ev) => {
      const r = c.getBoundingClientRect();
      this.send('unpin', { x: ev.clientX - r.left, y: ev.clientY - r.top });
    });
    this.listen(c, 'wheel', (ev) => {
      ev.preventDefault();
      this.pointer('wheel', ev, { deltaY: ev.deltaY, deltaMode: ev.deltaMode });
    }, { passive: false });
    const ro = new ResizeObserver(() => {
      const r = c.getBoundingClientRect();
      if (r.width >= 1 && r.height >= 1) this.send('resize', sizeOf(c));
    });
    ro.observe(c);
    this.cleanups.push(() => ro.disconnect());
  }

  destroy() {
    for (const fn of this.cleanups) fn();
    this.cleanups = [];
    if (this.worker) this.worker.terminate();
    this.worker = null;
  }
}

/** The wheel zoom factor per pixel used by the worker, inverted for pinch gestures. */
const PINCH_UNIT = 0.0015;

function spread([a, b]) {
  return { x: (a[0] + b[0]) / 2, y: (a[1] + b[1]) / 2, distance: Math.hypot(a[0] - b[0], a[1] - b[1]) };
}
