// Visualize tab of the address page: the counterparty bubble map (GET /api/address/:addr/flows),
// what the picture adds up to, the selected counterparty and the sortable table, linked both ways.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { prefs } from '../lib/prefs.js';
import { panel, loadingState, emptyState, errorState, mountTable, layingOut } from '../lib/ui.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';
import { download } from '../lib/export.js';
import { filterFlows, reconcile, counterpartiesCsv } from '../lib/flowview.js';
import { addrUrl } from './address-store.js';
import { sidePanel, coverText, peerColumns, groupNames } from './address-peers.js';

const POLL_MS = 1500;
const RETRY_MS = 4000;
const TOP = 60;
const SATS_PER_BTC = 1e8;
/** Below this width the bubbles carry their table row numbers instead of names. */
const PHONE = '(max-width: 600px)';

/** Row numbers by amount moved, the same in the table and on a phone's bubbles. */
const rowNumbers = (counterparties) => new Map([...counterparties]
  .sort((a, b) => b.received_from + b.sent_to - (a.received_from + a.sent_to))
  .map((c, i) => [c.address, i + 1]));

const controls = () => html`
  ${seg({ id: 'm-txs', label: 'Transactions covered', options: [['100', 'Newest 100'], ['200', 'Newest 200']], value: '100' })}
  ${seg({ id: 'm-dir', label: 'Direction', options: [['both', 'Both'], ['received', 'Received'], ['sent', 'Sent']], value: 'both' })}
  <label class="field">Min ${f.unitLabel()} <input id="m-min" type="number" min="0" step="any" inputmode="decimal" placeholder="0"></label>
  <label class="field check"><input id="m-change" type="checkbox"> Hide change</label>
  ${seg({ id: 'm-mode', label: 'Layout', options: [['bubble', 'Bubble'], ['flow', 'Flow'], ['organic', 'Organic']], value: 'bubble' })}
  ${exportMenu([{ kind: 'png', label: 'Map PNG' }, { kind: 'csv', label: 'Counterparties CSV' }, { kind: 'json', label: 'Flows JSON' }])}`;

export const render = () => html`
  <section class="panel mapcard">
    <div class="toolbar">${controls()}</div>
    <p class="caption" id="m-cover" role="status">Reading the newest transactions…</p>
    <div class="mapgrid"><div class="mapwrap"><div id="m-map" class="addrmap">${layingOut()}</div><div id="m-over">${loadingState(420)}</div></div>
      <aside id="m-side" aria-live="polite"></aside></div>
  </section>
  ${panel({ title: html`Counterparties <span class="dim num" id="m-n"></span>`, cls: 'peers', flush: true, how: 'method-flows', body: html`<div id="m-peers" class="peerlist"></div>` })}`;

class AddressMap {
  constructor(box, store) {
    Object.assign(this, { box, store, txs: 100, dir: 'both', min: 0, hideChange: false, mode: 'bubble' });
    Object.assign(this, { flows: null, view: null, selected: null, map: null, loading: null, table: null, shownGraph: '', failure: '' });
    this.ctrl = new AbortController();
    this.timer = 0;
  }

  $(selector) {
    return this.box.querySelector(selector);
  }

  /** Stops the running poll and starts one for the current coverage. */
  restart() {
    this.stop();
    this.ctrl = new AbortController();
    this.poll();
  }

  stop() {
    this.ctrl.abort();
    clearTimeout(this.timer);
  }

  async poll() {
    const { signal } = this.ctrl;
    try {
      const flows = await api.get(`${addrUrl(this.store.address)}/flows?txs=${this.txs}&top=${TOP}`, { signal, force: true });
      this.flows = flows;
      this.failure = '';
      this.apply();
      if (!flows.complete) this.timer = setTimeout(() => this.poll(), POLL_MS);
    } catch (e) {
      if (e.name !== 'AbortError' && !signal.aborted) this.fail(e);
    }
  }

  fail(e) {
    if (e.status === 404) {
      this.over(emptyState({ title: 'Not available on this server', hint: 'This Abyss server has no address flows route.', height: 420 }));
      this.$('#m-cover').textContent = 'No counterparty data.';
      return;
    }
    this.failure = e.message;
    if (this.flows) this.apply();
    else this.over(errorState({ error: e, height: 420 }));
    this.timer = setTimeout(() => this.poll(), RETRY_MS);
  }

  /** Shows a state over the map's box, or the map itself. */
  over(content) {
    const layer = this.$('#m-over');
    layer.innerHTML = content ? content.s : '';
    layer.hidden = !content;
  }

  apply() {
    this.view = filterFlows(this.flows, { dir: this.dir, min: this.min, hideChange: this.hideChange });
    const cover = this.$('#m-cover');
    cover.textContent = coverText(this.flows, this.store.total) + (this.failure ? ` Update failed (${this.failure}), retrying.` : '');
    cover.dataset.resolved = this.flows.resolved;
    cover.dataset.complete = this.flows.complete;
    this.paintSide();
    this.paintTable();
    this.paintMap();
  }

  paintMap() {
    const { flows, view } = this;
    if (!flows.resolved && !flows.complete) return this.over(loadingState(420));
    if (!(view.received + view.sent)) {
      return this.over(emptyState({ title: flows.complete ? 'No value moved' : 'Nothing to draw yet', hint: 'No coins moved between this address and others in the transactions read.', height: 420 }));
    }
    this.over(null);
    if (this.map) return this.redraw();
    if (!this.loading) this.loading = this.create();
    return null;
  }

  async create() {
    try {
      const [{ createBubbleMap }, { flowsToGraph }] = await Promise.all([import('../graph/bubblemap.js'), import('../graph/flows.js')]);
      if (this.destroyed) return;
      this.toGraph = flowsToGraph;
      const graph = this.graph();
      this.shownGraph = JSON.stringify(graph);
      this.map = createBubbleMap(this.$('#m-map'), {
        ...graph, mode: this.mode, openOnDoubleClick: true, areaLabel: 'amount moved', ariaLabel: 'Counterparties of this address',
        onSelect: (node) => this.onSelect(node?.id ?? null),
        onHover: (node) => this.markRow('hot', node?.id),
      });
      this.$('#m-map').__map = this.map;
    } catch (e) {
      this.loading = null;
      this.over(errorState({ error: e, height: 420 }));
    }
  }

  graph() {
    return this.toGraph(this.view, matchMedia(PHONE).matches ? this.numbers : null);
  }

  /** Updates the picture in place, so that what the reader looks at stays where it is. */
  redraw() {
    const graph = this.graph();
    const text = JSON.stringify(graph);
    if (text === this.shownGraph) return;
    this.shownGraph = text;
    this.map.update(graph);
  }

  onSelect(id) {
    if (id === this.selected) return;
    this.selected = id;
    this.paintSide();
    this.markRow('sel', id);
  }

  choose(id) {
    this.map?.select(id, true);
    this.onSelect(id);
  }

  paintSide() {
    this.$('#m-side').innerHTML = sidePanel(this.flows, this.view, reconcile(this.flows, this.view), this.selected, this.dir).s;
  }

  paintTable() {
    const rows = this.view.counterparties;
    this.$('#m-n').textContent = f.int(rows.length);
    this.groups = groupNames(this.flows.counterparties);
    this.numbers = rowNumbers(this.flows.counterparties);
    if (!this.table) {
      this.table = mountTable(this.$('#m-peers'), {
        columns: peerColumns(() => this.groups, () => this.numbers), rows, sort: { key: 'total', dir: -1 }, cls: 'peertable',
        empty: 'No counterparties match',
      });
    } else this.table.update(rows);
    this.markRow('sel', this.selected);
  }

  markRow(cls, id) {
    for (const tr of this.box.querySelectorAll('#m-peers tbody tr')) {
      tr.classList.toggle(cls, tr.querySelector('[data-peer]')?.dataset.peer === id);
    }
  }

  /** The rows in the order the table shows them. */
  shownRows() {
    const byId = new Map(this.view.counterparties.map((c) => [c.address, c]));
    return [...this.box.querySelectorAll('#m-peers [data-peer]')].map((el) => byId.get(el.dataset.peer));
  }

  exportAll() {
    const name = `${this.store.address}-counterparties`;
    return {
      png: () => this.map?.exportPng(`${name}.png`),
      csv: () => this.view && download(`${name}.csv`, counterpartiesCsv(this.shownRows()), 'text/csv'),
      json: () => this.flows && download(`${name}.json`, JSON.stringify({
        filters: { direction: this.dir, min_sats: this.min, hide_change: this.hideChange }, flows: this.flows,
      }, null, 2), 'application/json'),
    };
  }

  destroy() {
    this.destroyed = true;
    this.stop();
    this.map?.destroy();
    this.table?.destroy();
  }
}

/** The minimum in satoshis, from the reader's unit. */
const minSats = (text) => {
  const v = Number.parseFloat(text);
  if (!(v > 0)) return 0;
  return Math.round(prefs.unit === 'btc' ? v * SATS_PER_BTC : v);
};

function wireControls(view) {
  const change = (patch) => { Object.assign(view, patch); if (view.flows) view.apply(); };
  const offs = [
    mountSeg(view.$('#m-txs'), (v) => { view.txs = Number(v); view.restart(); }),
    mountSeg(view.$('#m-dir'), (dir) => change({ dir })),
    mountSeg(view.$('#m-mode'), (mode) => { view.mode = mode; view.map?.setMode(mode); }),
    mountExport(view.$('.mapcard'), view.exportAll()),
  ];
  view.$('#m-min').addEventListener('input', (ev) => change({ min: minSats(ev.target.value) }));
  view.$('#m-change').addEventListener('change', (ev) => change({ hideChange: ev.target.checked }));
  return offs;
}

/** Table rows and the side panel light up and select bubbles. */
function wireLinks(view) {
  const peerOf = (el) => el.closest('tr, li')?.querySelector('[data-peer]')?.dataset.peer;
  const card = view.box;
  const light = (ev) => { const id = peerOf(ev.target); if (id) view.map?.highlight(id); };
  card.addEventListener('pointerover', light);
  card.addEventListener('focusin', light);
  card.addEventListener('pointerout', () => view.map?.highlight(null));
  card.addEventListener('click', (ev) => {
    const b = ev.target.closest('[data-peer]');
    if (b) view.choose(b.dataset.peer);
    else if (ev.target.closest('button[data-sort]')) view.markRow('sel', view.selected);
  });
}

/** Wires the tab; returns { destroy }. */
export function mount(box, store) {
  const view = new AddressMap(box, store);
  const offs = wireControls(view);
  wireLinks(view);
  offs.push(store.subscribe((what) => { if (what === 'summary') view.restart(); }));
  view.poll();
  return { destroy: () => { offs.forEach((off) => off()); view.destroy(); } };
}
