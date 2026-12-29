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
const HOP_CONCURRENCY = 3;
const HOP_POLL_MAX = 3;
const RATE_WAIT_MS = 2000;
const INPUT_DEBOUNCE_MS = 350;
/** Below this width the bubbles carry their table row numbers instead of names. */
const PHONE = '(max-width: 600px)';

const sleep = (ms, signal) => new Promise((resolve) => {
  if (signal?.aborted) return resolve();
  const id = setTimeout(resolve, ms);
  signal?.addEventListener('abort', () => { clearTimeout(id); resolve(); }, { once: true });
});

/** Parse non-negative int input where empty or `0` means unlimited (`0`). */
const parseLimit = (raw, fallback) => {
  const s = String(raw ?? '').trim();
  if (s === '') return 0;
  const n = Number.parseInt(s, 10);
  return Number.isFinite(n) && n >= 0 ? n : fallback;
};

/** The asked-for transactions are analysed, even if the address history is still being scanned. */
const isWindowRead = (flows) => flows.complete || (flows.txs > 0 && flows.resolved >= flows.txs);

const idleHops = () => ({ running: false, stopped: false, done: false, reached: 1, wallets: 0, flows: 0, unread: 0, partial: 0 });

/** Row numbers by amount moved, the same in the table and on a phone's bubbles. */
const rowNumbers = (counterparties) => new Map([...counterparties]
  .sort((a, b) => b.received_from + b.sent_to - (a.received_from + a.sent_to))
  .map((c, i) => [c.address, i + 1]));

const controls = () => html`
  <label class="field">Txs <input id="m-txs" type="number" min="0" step="1" inputmode="numeric" placeholder="All" title="Transactions per wallet (0 or blank = all)" value="100"></label>
  <label class="field">Depth <input id="m-depth" type="number" min="0" step="1" inputmode="numeric" placeholder="∞" title="Wallet hops to expand (1 = direct, 0 or blank = unlimited)" value="1"></label>
  ${seg({ id: 'm-dir', label: 'Direction', options: [['both', 'Both'], ['received', 'Received'], ['sent', 'Sent']], value: 'both' })}
  <label class="field">Min ${f.unitLabel()} <input id="m-min" type="number" min="0" step="any" inputmode="decimal" placeholder="0"></label>
  <label class="field check"><input id="m-change" type="checkbox"> Hide change</label>
  ${seg({ id: 'm-mode', label: 'Layout', options: [['bubble', 'Bubble'], ['flow', 'Flow'], ['organic', 'Organic']], value: 'bubble' })}
  <button class="btn" type="button" id="m-stop" hidden>Stop</button>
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
    Object.assign(this, { box, store, txs: 100, depth: 1, dir: 'both', min: 0, hideChange: false, mode: 'bubble' });
    Object.assign(this, { flows: null, view: null, selected: null, map: null, loading: null, table: null, shownGraph: '', failure: '' });
    this.hopMap = new Map();
    this.extraPeers = [];
    this.hopState = idleHops();
    this.ctrl = new AbortController();
    this.hopCtrl = new AbortController();
    this.timer = 0;
  }

  $(selector) {
    return this.box.querySelector(selector);
  }

  /** Stops the running poll and multi-hop walk and starts fresh for the current settings. */
  restart() {
    this.stop();
    this.hopMap.clear();
    this.extraPeers = [];
    this.hopState = idleHops();
    this.syncStopBtn();
    this.ctrl = new AbortController();
    this.poll();
  }

  stop() {
    this.ctrl.abort();
    this.stopHops(false);
    clearTimeout(this.timer);
  }

  stopHops(markStopped = true) {
    this.hopCtrl.abort();
    this.hopCtrl = new AbortController();
    if (this.hopState.running) {
      this.hopState.running = false;
      if (markStopped) this.hopState.stopped = true;
      this.syncStopBtn();
      if (this.flows) this.paintCover();
    }
  }

  syncStopBtn() {
    const btn = this.$('#m-stop');
    if (btn) btn.hidden = !this.hopState.running;
  }

  async poll() {
    const { signal } = this.ctrl;
    try {
      const flows = await api.get(`${addrUrl(this.store.address)}/flows?txs=${this.txs}&top=${TOP}`, { signal, force: true });
      this.flows = flows;
      this.hopMap.set(this.store.address, { depth: 0, flows });
      this.failure = '';
      this.apply();
      if (!flows.complete) this.timer = setTimeout(() => this.poll(), POLL_MS);
      this.maybeExpand();
    } catch (e) {
      if (e.name !== 'AbortError' && !signal.aborted) this.fail(e);
    }
  }

  /** Starts the multi-hop walk once there is something to walk from. */
  maybeExpand() {
    const { running, stopped, done } = this.hopState;
    if (this.depth === 1 || running || stopped || done) return;
    if (this.flows && isWindowRead(this.flows)) this.expandHops();
  }

  /** Fetch one peer wallet's flows. A throttled request is waited out, not counted. */
  async fetchPeerFlows(address, signal) {
    const url = `${addrUrl(address)}/flows?txs=${this.txs}&top=${TOP}`;
    let last = null;
    let attempt = 0;
    while (attempt < HOP_POLL_MAX && !signal.aborted) {
      try {
        last = await api.get(url, { signal, force: true });
        if (isWindowRead(last)) return last;
      } catch (e) {
        if (e.status !== 429) return last;
        await sleep(RATE_WAIT_MS, signal);
        continue;
      }
      attempt++;
      await sleep(POLL_MS, signal);
    }
    return last;
  }

  /** Breadth-first expansion across counterparties to `this.depth` (`0` = unlimited). */
  async expandHops() {
    if (!this.flows || this.depth === 1) return;
    this.stopHops(false);
    const { signal } = this.hopCtrl;
    this.hopState = { ...idleHops(), running: true, wallets: this.hopMap.size };
    this.syncStopBtn();
    this.paintCover();

    const visited = new Set([this.store.address]);
    const nextPeersOf = (flows) => {
      const filtered = filterFlows(flows, { dir: this.dir, min: this.min, hideChange: this.hideChange });
      return filtered.counterparties
        .filter((c) => c.address && c.address !== flows.address && !visited.has(c.address))
        .sort((a, b) => (b.received_from + b.sent_to) - (a.received_from + a.sent_to))
        .map((c) => c.address);
    };

    let frontier = nextPeersOf(this.flows);
    for (const a of frontier) visited.add(a);

    let currentHop = 1;
    while (!signal.aborted && frontier.length && (this.depth === 0 || currentHop < this.depth)) {
      const nextFrontier = [];
      let cursor = 0;
      const worker = async () => {
        while (!signal.aborted) {
          const i = cursor++;
          if (i >= frontier.length) return;
          const addr = frontier[i];
          const peerFlows = await this.fetchPeerFlows(addr, signal);
          if (signal.aborted) return;
          if (!peerFlows) {
            this.hopState.unread++;
            continue;
          }
          if (!peerFlows.scan.complete) this.hopState.partial++;
          this.hopMap.set(addr, { depth: currentHop, flows: peerFlows });
          this.hopState.reached = Math.max(this.hopState.reached, currentHop + 1);
          const children = nextPeersOf(peerFlows);
          for (const ch of children) {
            if (!visited.has(ch)) {
              visited.add(ch);
              nextFrontier.push(ch);
            }
          }
          this.apply();
        }
      };
      const workers = Array.from({ length: Math.min(HOP_CONCURRENCY, frontier.length) }, worker);
      await Promise.all(workers);
      frontier = nextFrontier;
      currentHop++;
    }

    if (!signal.aborted) {
      this.hopState.running = false;
      this.hopState.done = true;
      this.syncStopBtn();
      this.apply();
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

  paintCover() {
    const cover = this.$('#m-cover');
    const hopInfo = this.depth === 1 ? null : {
      depth: this.depth,
      running: this.hopState.running,
      stopped: this.hopState.stopped,
      reached: this.hopState.reached,
      expanded: this.hopMap.size,
      wallets: this.hopState.wallets,
      flows: this.hopState.flows,
      unread: this.hopState.unread,
      partial: this.hopState.partial,
    };
    cover.textContent = coverText(this.flows, this.store.total, hopInfo) + (this.failure ? ` Update failed (${this.failure}), retrying.` : '');
    cover.dataset.resolved = this.flows.resolved;
    cover.dataset.complete = this.flows.complete;
  }

  apply() {
    this.view = filterFlows(this.flows, { dir: this.dir, min: this.min, hideChange: this.hideChange });
    this.paintTable();
    this.paintMap();
    this.paintCover();
    this.paintSide();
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
      const [{ createBubbleMap }, { flowsToGraph, multiHopFlowsToGraph }] = await Promise.all([import('../graph/bubblemap.js'), import('../graph/flows.js')]);
      if (this.destroyed) return;
      this.toGraph = flowsToGraph;
      this.toMultiGraph = multiHopFlowsToGraph;
      const graph = this.graph();
      this.shownGraph = JSON.stringify(graph);
      this.map = createBubbleMap(this.$('#m-map'), {
        ...graph, mode: this.mode, openOnDoubleClick: true, areaLabel: 'amount moved', ariaLabel: 'Counterparties of this address',
        onSelect: (node) => this.onSelect(node?.id ?? null),
        onHover: (node) => this.markRow('hot', node?.id),
      });
      this.$('#m-map').__map = this.map;
      this.paintCover();
      this.paintSide();
    } catch (e) {
      this.loading = null;
      this.over(errorState({ error: e, height: 420 }));
    }
  }

  graph() {
    const nums = matchMedia(PHONE).matches ? this.numbers : null;
    if (this.depth === 1 || this.hopMap.size <= 1) {
      this.extraPeers = [];
      const g = this.toGraph(this.view, nums);
      this.hopState.wallets = g.nodes.filter((n) => !n.quiet).length;
      this.hopState.flows = g.links.filter((l) => !l.cospend).length;
      return g;
    }
    const g = this.toMultiGraph(this.store.address, this.hopMap, {
      dir: this.dir, min: this.min, hideChange: this.hideChange, numbers: nums,
    });
    this.extraPeers = g.peers;
    this.hopState.wallets = g.nodes.filter((n) => !n.quiet).length;
    this.hopState.flows = g.links.filter((l) => !l.cospend).length;
    return { nodes: g.nodes, links: g.links };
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
    this.$('#m-side').innerHTML = sidePanel(this.flows, this.view, reconcile(this.flows, this.view), this.selected, this.dir, this.extraPeers).s;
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
        filters: { txs: this.txs, depth: this.depth, direction: this.dir, min_sats: this.min, hide_change: this.hideChange },
        flows: this.flows,
        ...(this.depth !== 1 ? { hops: Object.fromEntries([...this.hopMap.entries()].map(([a, e]) => [a, { depth: e.depth, flows: e.flows }])) } : {}),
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
  const change = (patch) => {
    const dirChanged = patch.dir !== undefined && patch.dir !== view.dir;
    Object.assign(view, patch);
    if (!view.flows) return;
    view.apply();
    if (dirChanged && view.depth !== 1) {
      view.hopMap = new Map([[view.store.address, { depth: 0, flows: view.flows }]]);
      view.expandHops();
    }
  };
  let inputTimer = 0;
  const applyTxs = () => {
    const next = parseLimit(view.$('#m-txs').value, view.txs);
    if (next === view.txs) return;
    view.txs = next;
    view.restart();
  };
  const applyDepth = () => {
    const next = parseLimit(view.$('#m-depth').value, view.depth);
    if (next === view.depth) return;
    view.depth = next;
    view.stopHops(false);
    Object.assign(view.hopState, { stopped: false, done: false });
    if (next === 1) {
      view.extraPeers = [];
      if (view.flows) view.apply();
    } else if (view.flows) {
      view.apply();
      view.maybeExpand();
    }
  };
  const schedule = (fn) => () => { clearTimeout(inputTimer); inputTimer = setTimeout(fn, INPUT_DEBOUNCE_MS); };
  const txsEl = view.$('#m-txs');
  const depthEl = view.$('#m-depth');
  txsEl.addEventListener('input', schedule(applyTxs));
  txsEl.addEventListener('change', () => { clearTimeout(inputTimer); applyTxs(); });
  depthEl.addEventListener('input', schedule(applyDepth));
  depthEl.addEventListener('change', () => { clearTimeout(inputTimer); applyDepth(); });
  view.$('#m-stop').addEventListener('click', () => view.stopHops(true));

  const offs = [
    () => clearTimeout(inputTimer),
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
