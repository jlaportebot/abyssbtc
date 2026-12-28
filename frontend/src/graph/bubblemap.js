// Reusable bubble map / graph component. Any page can use it:
//
//   const map = createBubbleMap(el, { nodes, links, mode: 'bubble', onSelect });
//   map.update({ nodes, links }); map.setMode('flow'); map.fit(); map.exportPng(); map.destroy();
//   map.highlight(id|null) lights a node up. Options `onHover(node|null)` and `openOnDoubleClick`
//   are off unless given.
//
// nodes: {id, label, sub, inside, value, group, color, href, kind, address, focus, detail, flags, taint,
//   cluster, outline, risk, quiet, change, tiny}
// links: {source, target, value, change, cospend, key}
// `inside` replaces `sub` in the bubble itself ('' = label only); `sub` stays in tooltip and table.
// `snug` draws a label only where it fits inside the circle, never cut and never over the rim.
// `address` makes a different `label` a name (never cut while the short address fits). `risk` (a
// word) adds a warning mark; `change` adds a "c" mark; `tiny` labels even a small bubble; `quiet` draws a dashed placeholder; `cluster` keeps members of one
// side together, `outline` draws one dashed outline around equal keys, and `cospend` links are
// dashed lines, not payments.
// `focus: true` also gives the node a neutral look and at most 1.3 times the radius of the rest.
// A node with `focus: true` makes the map directed (unless nodes are grouped or `direction: false`):
// senders gather left of it, receivers right (top and bottom on a tall stage). `legend: false`
// hides the legend. `value` sets the area of a node, `group` clusters and colours it, `color` (any CSS colour,
// including var(--x)) overrides that, `href` opens on Enter. `el` needs a height.
import { GraphClient, graphSupport } from './client.js';
import { GraphModel, SIDE, encodeLinks, labelOf } from './model.js';
import { buildStage, fillLegend, fillTable, safeHref, showTip } from './chrome.js';
import { layingOutText } from '../lib/ui.js';
import { colorReader, fontFaces, readTheme, watchTheme } from './theme.js';

export const MODES = { organic: 0, flow: 1, bubble: 2 };
const COLOR_KIND = 0;
const COLOR_GROUP = 2;
const PAN_STEP_PX = 60;
const ZOOM_STEP = 1.3;
const GROUP_HUES = 3;
const TABLE_REFRESH_MS = 400;
const DIRECTIONS = [
  [SIDE.in, 'var(--g-in)', 'Received from'],
  [SIDE.out, 'var(--g-out)', 'Sent to'],
  [SIDE.both, 'var(--g-both)', 'Both ways'],
];
const MARKS = [
  [(m) => m.visible().some((n) => n.risk), { color: 'var(--warn)', label: 'Flagged: sanctioned, scam or darknet', mark: 'warn' }],
  [(m) => m.links.some((l) => l.cospend), { color: 'var(--dim)', label: 'Spent together', mark: 'dashed' }],
  [(m) => m.visible().some((n) => n.change), { color: 'var(--dim)', label: 'c = change', mark: 'change' }],
];
const KINDS = [['tx', 'Transaction'], ['utxo', 'Unspent output'], ['address', 'Address'], ['entity', 'Entity']];
const KEY_PAN = { ArrowLeft: [1, 0], ArrowRight: [-1, 0], ArrowUp: [0, 1], ArrowDown: [0, -1] };

function download(blob, name) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 0);
}

class BubbleMap {
  constructor(el, options) {
    this.el = el;
    this.options = options;
    this.mode = MODES[options.mode] ?? MODES.bubble;
    this.colorMode = options.colorMode ?? null;
    this.customLegend = options.legend || null;
    this.selected = -1;
    this.sides = null;
    this.client = null;
    this.live = false;
    this.cleanups = [];
    this.model = new GraphModel();
    this.build();
    this.add(options);
    this.ready = this.start();
  }

  build() {
    this.ui = buildStage(this.el, this.options.ariaLabel || 'Bubble map');
    this.listen('keydown', (ev) => this.onKey(ev));
    this.listen('click', (ev) => this.onButton(ev));
  }

  listen(type, fn) {
    this.el.addEventListener(type, fn);
    this.cleanups.push(() => this.el.removeEventListener(type, fn));
  }

  async start() {
    const support = graphSupport();
    if (!support.ok) { this.unsupported(support.reason); return false; }
    this.client = new GraphClient(this.ui.canvas, this.ui.labels, {
      hover: (m) => this.onHover(m),
      select: (m) => this.onSelect(m.id),
      open: (m) => this.onDoubleClick(m.id),
      stats: (s) => this.options.onStats?.(s),
      frame: () => this.ui.wait.remove(),
      context: (m) => { this.el.dataset.context = m.lost ? 'lost' : 'ok'; },
      error: (m) => this.options.onError?.(m.message),
    });
    const client = this.client;
    try {
      await client.start({
        theme: readTheme(this.el),
        fonts: fontFaces(),
        mode: this.mode,
        colorMode: this.effectiveColorMode(),
        reducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches,
      });
    } catch (e) {
      if (this.client === client) this.unsupported(e.message || String(e));
      return false;
    }
    if (this.client !== client) return false;
    this.live = true;
    this.cleanups.push(watchTheme(() => this.retheme()));
    const sizes = new ResizeObserver(() => this.reserve());
    sizes.observe(this.el);
    this.cleanups.push(() => sizes.disconnect());
    this.inset = 0;
    this.send(this.model.nodes.map((_, i) => i), [], this.model.links);
    // An empty map has no first frame to wait for, unless its nodes are still to come.
    if (!this.model.nodes.length && !this.options.streams) this.ui.wait.remove();
    if (this.textTimer) this.flushText();
    this.reserve();
    return true;
  }

  unsupported(reason) {
    this.ui.wait.remove();
    this.client?.destroy();
    this.client = null;
    this.el.classList.add('bm-off');
    this.ui.canvas.remove();
    this.ui.labels.remove();
    const note = document.createElement('p');
    note.className = 'gmsg';
    note.textContent = `The map cannot be drawn: ${reason}`;
    this.el.prepend(note);
    this.ui.table.classList.remove('bm-sr');
    this.options.onError?.(reason, { unsupported: true });
  }

  effectiveColorMode() {
    if (this.colorMode != null) return this.colorMode;
    return this.model.groups.size ? COLOR_GROUP : COLOR_KIND;
  }

  /** Merges `part` into the graph: known node ids are updated, new ones and new links appended. */
  add(part) {
    const { fresh, changed, added } = this.model.add(part);
    if (this.live) this.send(fresh, changed, added);
    this.ui.wait.textContent = layingOutText(this.model.visible().length);
    this.refreshText();
  }

  send(fresh, changed, links) {
    const nodes = this.model.nodes;
    if (fresh.length) this.client.send('nodes', this.model.packNodes(fresh, links));
    const styled = fresh.filter((i) => nodes[i].taint != null || nodes[i].cluster != null || nodes[i].group != null);
    const updates = changed.concat(styled);
    if (updates.length) this.client.send('update', this.model.packUpdates(updates));
    if (links.length) this.client.send('edges', encodeLinks(links));
    const turned = this.direct();
    this.sendColors([...new Set(fresh.concat(changed, turned))]);
    if (this.colorMode == null && this.model.groups.size) this.client.send('color', { mode: COLOR_GROUP });
  }

  /** Tells the worker which side each node belongs to; returns the ids whose side changed. */
  direct() {
    if (this.options.direction === false) return [];
    const sides = this.model.sides() ?? (this.sides && this.model.nodes.map(() => SIDE.none));
    if (!sides) return [];
    const turned = sides.map((s, i) => i).filter((i) => sides[i] !== (this.sides?.[i] ?? SIDE.none));
    this.sides = sides;
    if (turned.length) this.client.send('sides', { ids: Uint32Array.from(turned), sides: Uint8Array.from(turned, (i) => sides[i]) });
    return turned;
  }

  /** A node's own colour, else the colour of its direction; '' = the renderer's choice. */
  colorOf(i) {
    const node = this.model.nodes[i];
    if (node.color) return node.color;
    if (node.quiet) return 'var(--g-neutral)';
    const side = this.sides?.[i];
    return DIRECTIONS.find(([s]) => s === side)?.[1] || '';
  }

  sendColors(ids) {
    if (!ids.length) return;
    const read = colorReader(this.el);
    const rgba = new Uint8Array(ids.length * 4);
    ids.forEach((id, k) => rgba.set(read(this.colorOf(id)), k * 4));
    read.done();
    this.client.send('colors', { ids: Uint32Array.from(ids), rgba });
  }

  retheme() {
    this.client.send('theme', readTheme(this.el));
    this.sendColors(this.model.nodes.map((_, i) => i));
    this.paintLegend();
  }

  flushText() {
    clearTimeout(this.textTimer);
    this.textTimer = 0;
    fillTable(this.ui.table, this.model);
    this.paintLegend();
  }

  /** The table and legend are refreshed at most a few times a second while data streams in. */
  refreshText() {
    if (this.textTimer) return;
    this.textTimer = setTimeout(() => this.flushText(), this.model.nodes.length ? TABLE_REFRESH_MS : 0);
  }

  /** The groups the renderer gives a hue: the largest first, ties by first appearance. */
  groupLegend() {
    const count = new Map();
    for (const n of this.model.visible()) if (n.group != null) count.set(n.group, (count.get(n.group) || 0) + 1);
    const code = (name) => this.model.groupCode(name);
    const names = [...count.keys()].sort((a, b) => count.get(b) - count.get(a) || code(a) - code(b));
    const items = names.slice(0, GROUP_HUES).map((name, i) => ({ color: `var(--g-c${i + 1})`, label: String(name) }));
    const rest = names.slice(GROUP_HUES);
    if (rest.length) {
      const label = rest.length === 1 ? String(rest[0]) : `${rest.length} other groups`;
      items.push({ color: 'var(--g-neutral)', label });
    }
    return items;
  }

  directionLegend(sides) {
    return DIRECTIONS.filter(([side]) => sides.includes(side)).map(([, color, label]) => ({ color, label }));
  }

  legendItems() {
    if (this.options.legend === false) return [];
    if (this.customLegend) return this.customLegend;
    const marks = MARKS.filter(([shown]) => shown(this.model)).map(([, item]) => item);
    const area = this.options.areaLabel ? [{ color: 'var(--dim)', label: `area = ${this.options.areaLabel}`, mark: 'area' }] : [];
    return [...this.colourLegend(), ...marks, ...area];
  }

  colourLegend() {
    const sides = this.options.direction === false ? null : this.model.sides();
    if (sides) return this.directionLegend(sides);
    if (this.model.groups.size) return this.groupLegend();
    const present = new Set(this.model.visible().filter((n) => !n.color).map((n) => n.kind || 'tx'));
    return present.size > 1 ? KINDS.filter(([k]) => present.has(k)).map(([k, label]) => ({ color: `var(--g-${k})`, label })) : [];
  }

  paintLegend() {
    fillLegend(this.ui.legend, this.legendItems());
    this.reserve();
  }

  /** Tells the renderer how much of the stage's bottom is covered by the legend, the buttons or a
   *  status bar (only what a page has put in the lower half counts). */
  reserve() {
    if (!this.live) return;
    const height = this.el.clientHeight;
    const covering = [this.ui.legend, this.el.querySelector('.bm-zoom'), this.el.querySelector('.gstat')]
      .filter((o) => o && !o.hidden && o.offsetTop > height / 2);
    const bottom = covering.length ? height - Math.min(...covering.map((o) => o.offsetTop)) : 0;
    if (bottom === this.inset) return;
    this.inset = bottom;
    this.client.send('inset', { bottom });
  }

  onHover({ id, x, y }) {
    const node = this.model.nodes[id];
    showTip(this.ui.tip, node, x, y, this.el.clientWidth, this.el.clientHeight);
    this.options.onHover?.(node ?? null);
  }

  /** Lights up a node by the caller's id, as pointing at it does (null clears). */
  highlight(nodeId) {
    const id = nodeId == null ? -1 : (this.model.byId.get(nodeId) ?? -1);
    this.client?.send('highlight', { id });
  }

  onSelect(id) {
    this.selected = id;
    const node = id >= 0 ? this.model.nodes[id] : null;
    this.ui.live.textContent = node ? `Selected ${labelOf(node, id)} ${node.sub ?? ''}` : '';
    this.options.onSelect?.(node);
  }

  /** Selects a node by the caller's id (null clears) and brings it into view. */
  select(nodeId, centre = true) {
    const id = nodeId == null ? -1 : (this.model.byId.get(nodeId) ?? -1);
    this.client?.send('select', { id, centre });
    this.onSelect(id);
  }

  step(direction) {
    const order = this.model.top(this.model.nodes.length);
    if (!order.length) return;
    const at = order.indexOf(this.selected);
    const next = at < 0 ? 0 : (at + direction + order.length) % order.length;
    this.client?.send('select', { id: order[next], centre: true });
    this.onSelect(order[next]);
  }

  onDoubleClick(id) {
    if (!this.options.openOnDoubleClick) return;
    this.onSelect(id);
    this.openSelected();
  }

  openSelected() {
    const href = safeHref(this.model.nodes[this.selected]?.href);
    if (!href) return;
    // A real anchor click lets the app's router handle same-origin paths.
    const a = document.createElement('a');
    a.href = href;
    this.el.appendChild(a);
    a.click();
    a.remove();
  }

  command(name) {
    if (name === 'in') this.client?.send('zoom', { factor: ZOOM_STEP });
    else if (name === 'out') this.client?.send('zoom', { factor: 1 / ZOOM_STEP });
    else this.fit();
  }

  onButton(ev) {
    const button = ev.target.closest('[data-bm]');
    if (button) this.command(button.dataset.bm);
  }

  keyAction(key) {
    if (key === '+' || key === '=') return () => this.command('in');
    if (key === '-') return () => this.command('out');
    if (key === '0') return () => this.fit();
    if (key === 'n' || key === 'p') return () => this.step(key === 'n' ? 1 : -1);
    if (key === 'Escape') return () => this.select(null);
    if (key === 'Enter' && this.selected >= 0) return () => this.openSelected();
    const pan = KEY_PAN[key];
    return pan ? () => this.client?.send('pan', { dx: pan[0] * PAN_STEP_PX, dy: pan[1] * PAN_STEP_PX }) : null;
  }

  onKey(ev) {
    if (ev.target !== this.el || ev.ctrlKey || ev.metaKey || ev.altKey) return;
    const action = this.keyAction(ev.key);
    if (!action) return;
    ev.preventDefault();
    action();
  }

  /**
   * Makes the map show `data`. While most nodes stay, it changes in place: bubbles keep their
   * places, new ones grow in, sizes ease, and the selection and view stay. Else it starts over.
   */
  update(data) {
    if (!this.model.canReplace(data)) { this.restart(data); return; }
    const { fresh, changed } = this.model.replace(data);
    if (this.live) {
      this.client.send('hold');
      this.client.send('unlink');
      this.send(fresh, changed, this.model.links);
    }
    if (this.model.nodes[this.selected]?.hidden) this.select(null);
    this.refreshText();
  }

  restart(data) {
    this.teardown();
    this.model = new GraphModel();
    this.selected = -1;
    this.sides = null;
    this.build();
    this.add(data);
    this.ready = this.start();
  }

  setMode(mode) {
    this.mode = MODES[mode] ?? this.mode;
    this.client?.send('mode', { mode: this.mode });
  }

  setColorMode(mode, legend) {
    this.colorMode = mode;
    if (legend !== undefined) this.customLegend = legend;
    this.client?.send('color', { mode });
    this.paintLegend();
  }

  fit() {
    this.client?.send('fit');
  }

  /** Fits once more, as at the end of a stream, unless the reader has moved the view or selected. */
  follow() {
    this.client?.send('follow');
  }

  /** Saves what is on screen (and resolves with the PNG blob). */
  async exportPng(name = 'abyss-map.png') {
    if (!this.live || !this.client) return null;
    const read = colorReader(this.el);
    const legend = this.legendItems().map((i) => ({ label: i.label, color: `rgba(${read(i.color).slice(0, 3).join(',')},${i.mark === 'note' ? 0 : 1})` }));
    read.done();
    const blob = await this.client.exportPng(legend);
    download(blob, name);
    return blob;
  }

  /** Debug/test hook: {eligible, drawn} node ids of the last label pass. */
  labelReport() {
    return this.client ? this.client.labelReport() : Promise.resolve(null);
  }

  /** Debug/test hook: screen position [x, y] (CSS px) of a node, `[]` when unknown. */
  locate(nodeId) {
    const id = this.model.byId.get(nodeId);
    return id === undefined || !this.client ? Promise.resolve([]) : this.client.locate(id);
  }

  teardown() {
    clearTimeout(this.textTimer);
    this.textTimer = 0;
    for (const fn of this.cleanups) fn();
    this.cleanups = [];
    this.client?.destroy();
    this.client = null;
    this.live = false;
  }

  destroy() {
    this.teardown();
    this.el.replaceChildren();
    this.el.classList.remove('bm', 'bm-off');
  }
}

export function createBubbleMap(el, options = {}) {
  return new BubbleMap(el, options);
}
