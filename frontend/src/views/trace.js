import { html, raw } from '../lib/html.js';
import { layingOut } from '../lib/ui.js';
import { entityHeader, exportMenu, mountExport } from '../lib/frame.js';
import { download } from '../lib/export.js';
import { int, unitLabel } from '../lib/fmt.js';

const DEFAULTS = { dir: 'both', depth: 3, max: 500, min: 0, color: 0, layout: 'flow' };
const SATS_PER_BTC = 1e8;
const LAYOUTS = [['flow', 'Flow'], ['organic', 'Organic'], ['bubble', 'Bubble']];
const COLOR_MODES = [['Kind / flags', 0], ['Taint', 1], ['Cluster', 2]];

const count = (n, noun) => `${int(n)} ${noun}${n === 1 ? '' : 's'}`;

const clampInt = (v, lo, hi, dflt) => {
  const n = Number.parseInt(v, 10);
  return Number.isFinite(n) ? Math.min(hi, Math.max(lo, n)) : dflt;
};

/** Non-negative integer where `0` or blank means unlimited; `null` (absent) uses `dflt`. */
const nonNegInt = (v, dflt) => {
  if (v == null) return dflt;
  if (String(v).trim() === '') return 0;
  const n = Number.parseInt(v, 10);
  return Number.isFinite(n) && n >= 0 ? n : dflt;
};

function readParams(query) {
  const dir = query.get('dir');
  const layout = query.get('layout');
  return {
    dir: ['forward', 'backward', 'both'].includes(dir) ? dir : DEFAULTS.dir,
    depth: nonNegInt(query.get('depth'), DEFAULTS.depth),
    max: nonNegInt(query.get('max'), DEFAULTS.max),
    min: Math.max(0, Number.parseFloat(query.get('min')) || DEFAULTS.min),
    color: clampInt(query.get('color'), 0, 2, DEFAULTS.color),
    layout: LAYOUTS.some(([k]) => k === layout) ? layout : DEFAULTS.layout,
  };
}

/** The minimum value is kept in BTC in the address bar and shown in the page's unit. */
const inSats = () => unitLabel() === 'sats';
const shownMin = (btc) => (inSats() ? Math.round(btc * SATS_PER_BTC) : btc);
const limitText = (max) => `stopped at the limit of ${int(max)} nodes; totals are partial`;
/** The server ends a trace after this long, closing the stream without a `done` event. */
const SERVER_LIMIT_MS = 5 * 60 * 1000;
/** The server's clock starts a little before ours. */
const LIMIT_SLACK_MS = 5000;

const saveParams = (p) => history.replaceState(history.state, '', `${location.pathname}?${new URLSearchParams(p)}`);

const opt = (value, label, cur) => html`<option value="${value}" ${String(cur) === String(value) ? raw('selected') : ''}>${label}</option>`;

const controls = (p) => html`<details class="tr-filters"${matchMedia('(max-width: 760px)').matches ? '' : raw(' open')}><summary class="btn tr-filters-sum">Filters</summary><form id="g-form" class="gform panel" autocomplete="off">
  <label>Direction <select name="dir">${['forward', 'backward', 'both'].map((d) => opt(d, d, p.dir))}</select></label>
  <label>Depth <input name="depth" type="number" min="0" placeholder="∞" title="Hops from root (0 or blank = unlimited)" value="${p.depth || ''}"></label>
  <label>Max nodes <input name="max" type="number" min="0" placeholder="∞" title="Node limit (0 or blank = unlimited)" value="${p.max || ''}"></label>
  <label>Min value (${unitLabel()}) <input name="min" type="number" min="0" step="any" value="${shownMin(p.min)}"></label>
  <label>Colour <select name="color">${COLOR_MODES.map(([l, v]) => opt(v, l, p.color))}</select></label>
  <button class="btn" type="submit">Trace</button>
</form></details>`;

const toolbar = (p) => html`<div class="gbar-top">
  <div class="seg" role="group" aria-label="Layout">${LAYOUTS.map(([k, l]) => html`<button type="button" data-layout="${k}" aria-pressed="${k === p.layout ? 'true' : 'false'}">${l}</button>`)}</div>
  <div class="gactions">
    <button class="btn" type="button" id="g-stop" hidden>Stop</button>
    <button class="btn" type="button" id="g-full">Fullscreen</button>
  </div>
</div>`;

const EXPORTS = [
  { kind: 'png', label: 'Graph PNG' },
  { kind: 'csv', label: 'Nodes CSV', key: 'nodes' },
  { kind: 'csv', label: 'Edges CSV', key: 'edges' },
  { kind: 'csv', label: 'Summary CSV', key: 'summary' },
];

const header = (id) => entityHeader({
  type: 'Trace',
  id: html`<span class="ent-id"><a href="/tx/${id}">${id}</a></span>`,
  copy: id,
  actions: html`<a class="btn" href="/tx/${id}">Open transaction</a>${exportMenu(EXPORTS)}`,
});

export default {
  title: (d, [id]) => `Trace ${id.slice(0, 8)}`,
  render: (d, [id], ctx) => html`<div class="tracepage">
    ${header(id)}
    ${controls(readParams(ctx.query))}
    <div id="g-stage">
      ${toolbar(readParams(ctx.query))}
      <p id="g-limit" class="gnotice" role="status" hidden></p>
      <div class="tracebox">
        <div id="graph" class="graph panel flush">${layingOut()}</div>
        <aside id="g-side" class="panel gside"></aside>
      </div>
    </div></div>`,
  mount(root, d, [id], ctx) {
    const session = new TraceSession(root, id);
    const begin = (p) => session.begin(p).catch((e) => session.fail(e.message || String(e)));
    session.params = readParams(ctx.query);
    begin(session.params);
    wireForm(root, session, begin);
    wireLimit(root, session, begin);
    wireToolbar(root, session);
    const save = (what) => () => session.export(what);
    const offExport = mountExport(root.querySelector('.eh'), { png: save('png'), nodes: save('nodes'), edges: save('edges'), summary: save('summary') });
    return () => { offExport(); session.close(); };
  },
};

function wireForm(root, session, begin) {
  const form = root.querySelector('#g-form');
  form.addEventListener('submit', (ev) => {
    ev.preventDefault();
    const data = new URLSearchParams(new FormData(form));
    if (inSats()) data.set('min', String(Number(data.get('min')) / SATS_PER_BTC));
    const p = { ...readParams(data), layout: session.params.layout };
    saveParams(p);
    begin(p);
  });
  form.color.addEventListener('change', () => session.setColor(Number(form.color.value)));
}

/** The notice's button traces again: with twice as many nodes, unlimited, or as before. */
function wireLimit(root, session, begin) {
  root.querySelector('#g-limit').addEventListener('click', (ev) => {
    const b = ev.target.closest('button[data-max], button[data-again]');
    if (!b) return;
    const max = b.dataset.max !== undefined ? Number(b.dataset.max) : session.params.max;
    root.querySelector('#g-form').max.value = max || '';
    const p = { ...session.params, max };
    saveParams(p);
    begin(p);
  });
}

function wireToolbar(root, session) {
  const stage = root.querySelector('#g-stage');
  const full = root.querySelector('#g-full');
  const stop = root.querySelector('#g-stop');
  full.hidden = !stage.requestFullscreen;
  full.addEventListener('click', () => {
    const request = document.fullscreenElement ? document.exitFullscreen() : stage.requestFullscreen();
    request.catch((e) => console.warn('fullscreen unavailable', e));
  });
  stop.addEventListener('click', () => session.stop());
  stage.addEventListener('click', (ev) => {
    const layout = ev.target.closest('[data-layout]');
    if (layout) session.setLayout(layout.dataset.layout);
  });
}

class TraceSession {
  constructor(root, txid) {
    this.root = root;
    this.txid = txid;
    this.el = root.querySelector('#graph');
    this.side = root.querySelector('#g-side');
    this.run = 0;
    this.partial = '';
    this.map = null;
    this.stream = null;
  }

  message(text) {
    this.el.innerHTML = html`<p class="gmsg dim">${text}</p>`.s;
  }

  async begin(params) {
    this.close();
    const run = ++this.run;
    this.params = params;
    const [component, data] = await Promise.all([import('../graph/bubblemap.js'), import('../graph/tracedata.js')]);
    if (run !== this.run) return;
    this.data = data;
    this.selected = null;
    this.paintPartial('');
    this.buildMap(component.createBubbleMap);
    this.paintSide();
    if (!(await this.map.ready) || run !== this.run) return;
    this.open(params);
  }

  buildMap(createBubbleMap) {
    this.el.replaceChildren();
    this.counts = { nodes: 0, edges: 0, frontier: 0, errors: 0 };
    this.fps = 0;
    this.state = 'tracing';
    this.map = createBubbleMap(this.el, {
      mode: this.params.layout,
      streams: true,
      colorMode: this.params.color,
      legend: this.data.legendFor(this.params.color, []),
      ariaLabel: 'Transaction flow graph',
      onSelect: (node) => { this.selected = node?.id ?? null; this.paintSide(); },
      onStats: (s) => this.onStats(s),
      onError: (text, info) => { if (!info?.unsupported) this.fail(text); },
    });
    // The component's own button is the page's "Fit".
    this.el.querySelector('[data-bm="fit"]').id = 'g-fit';
    this.el.__client = this.map;
    this.el.__store = this.map.model.nodes;
    this.el.insertAdjacentHTML('beforeend', '<div class="gstat"><span class="gtext">connecting…</span>'
      + '<span class="bar gbar"><i style="width:0%"></i></span></div>');
    this.statText = this.el.querySelector('.gtext');
    this.barFill = this.el.querySelector('.gbar i');
  }

  /** The selected node's details, else the graph's summary. */
  paintSide() {
    const model = this.map.model;
    const node = this.selected == null ? null : model.nodes[model.byId.get(this.selected)];
    this.side.innerHTML = this.data.sidePanel(node, this.txid, model).s;
  }

  fail(text) {
    if (this.state !== 'done') this.message(`Graph error: ${text}`);
  }

  open(params) {
    const q = new URLSearchParams({
      txid: this.txid, dir: params.dir, depth: params.depth, max_nodes: params.max,
      min_value: Math.round(params.min * SATS_PER_BTC),
    });
    this.started = Date.now();
    const es = new EventSource(`/api/trace?${q}`);
    this.stream = es;
    const on = (type, fn) => es.addEventListener(type, (ev) => {
      try { fn(JSON.parse(ev.data)); } catch (e) { console.warn('bad trace event', e); }
    });
    on('graph', (frag) => this.onGraph(frag));
    on('progress', (p) => { this.counts = p; this.paintStatus(); });
    on('done', () => this.finish('done'));
    // Closing on the first error keeps the browser from reconnecting and tracing all over again.
    es.addEventListener('error', () => { if (this.state === 'tracing') this.finish('cut'); });
  }

  stop() {
    if (this.state !== 'tracing') return;
    this.state = 'done';
    this.stream?.close();
    this.paintPartial('stopped early; totals are partial', html`<button class="btn" type="button" data-again>Run again</button>`);
    this.paintStatus();
    this.paintLegend();
    this.paintSide();
    this.map?.follow();
  }

  finish(state) {
    this.state = state;
    this.stream.close();
    if (state === 'cut') this.paintCut();
    else this.paintLimit();
    this.paintStatus();
    this.paintLegend();
    this.paintSide();
    this.map.follow();
  }

  /** The stream closed before `done`: what is drawn stays, and can be traced again. */
  paintCut() {
    const timedOut = Date.now() - this.started >= SERVER_LIMIT_MS - LIMIT_SLACK_MS;
    const why = timedOut ? 'stopped after 5 minutes' : 'the stream ended early';
    this.paintPartial(`${why}; totals are partial`, html`<button class="btn" type="button" data-again>Run again</button>`);
  }

  /** Cut by the node limit: the server dropped something (`truncated`), or the graph is full with
   *  nodes left to follow. One that just fits is complete. */
  paintLimit() {
    const { max } = this.params;
    const { truncated, frontier } = this.counts;
    if (!max || (!truncated && !(this.map.model.nodes.length >= max && frontier > 0))) return;
    const next = max * 2;
    this.paintPartial(
      limitText(max),
      html`<button class="btn" type="button" data-max="${next}">Raise to ${int(next)}</button> <button class="btn" type="button" data-max="0">Unlimited</button>`,
    );
  }

  /** Says at the graph why its totals are partial ('' = they are not), with what can be done. */
  paintPartial(text, action = '') {
    this.partial = text;
    const note = this.root.querySelector('#g-limit');
    note.hidden = !text;
    note.innerHTML = text ? html`${text} ${action}`.s : '';
  }

  onGraph(frag) {
    this.map.add(this.data.toPart(frag, this.map.model));
    this.counts = { ...this.counts, nodes: this.map.model.nodes.length, edges: this.map.model.links.length };
    this.paintStatus();
  }

  onStats(s) {
    this.fps = s.fps;
    this.el.dataset.fps = String(s.fps);
    this.el.dataset.alpha = String(s.alpha);
    this.el.dataset.frames = String(s.frames);
    this.el.dataset.moving = s.moving ? '1' : '0';
    this.paintStatus();
  }

  paintStatus() {
    if (!this.statText) return;
    const c = this.counts;
    const ended = this.partial ? 'stopped at the limit' : 'done';
    const label = { tracing: 'tracing…', done: ended, cut: 'partial' }[this.state];
    const fps = this.fps ? ` · ${this.fps} fps` : '';
    this.statText.textContent = `${count(c.nodes, 'node')} · ${count(c.edges, 'edge')} · ${int(c.frontier || 0)} not followed further · ${label}${fps}`;
    const frac = this.state === 'tracing'
      ? (this.params.max > 0 ? Math.min(1, c.nodes / this.params.max) : c.nodes / (c.nodes + 250))
      : 1;
    this.barFill.style.width = `${(frac * 100).toFixed(0)}%`;
    const stop = this.root.querySelector('#g-stop');
    if (stop) stop.hidden = this.state !== 'tracing';
    this.el.dataset.state = this.state;
    this.el.dataset.nodes = String(c.nodes);
    this.el.parentElement.classList.toggle('busy', this.state === 'tracing');
  }

  paintLegend() {
    const note = this.partial ? [{ color: 'var(--warn)', label: this.partial, mark: 'note' }] : [];
    this.map?.setColorMode(this.params.color, [...this.data.legendFor(this.params.color, this.map.model.nodes), ...note]);
  }

  setColor(color) {
    this.params = { ...this.params, color };
    saveParams(this.params);
    this.paintLegend();
  }

  setLayout(layout) {
    this.params = { ...this.params, layout };
    saveParams(this.params);
    for (const b of this.root.querySelectorAll('[data-layout]')) b.setAttribute('aria-pressed', String(b.dataset.layout === layout));
    this.map?.setMode(layout);
  }

  export(what) {
    if (!this.map) return;
    const name = `abyss-trace-${this.txid.slice(0, 8)}${this.partial ? '-partial' : ''}`;
    if (what === 'png') { this.map.exportPng(`${name}.png`); return; }
    const csv = { nodes: 'nodesCsv', edges: 'edgesCsv', summary: 'summaryCsv' }[what];
    download(`${name}-${what}.csv`, this.data[csv](this.map.model, this.partial), 'text/csv');
  }

  close() {
    this.run++;
    if (this.stream) this.stream.close();
    this.map?.destroy();
    this.stream = null;
    this.map = null;
  }
}
