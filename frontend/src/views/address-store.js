// Everything the address page knows, shared by its tabs: the summary, the history loaded so far,
// the scan stream and the unspent outputs. Tabs subscribe and repaint when something changes.
import * as api from '../lib/api.js';

const PAGE = 100;
/** History rows loaded at most; the charts say when they cover only the newest part. */
export const MAX_ROWS = 5000;
/** How long streamed rows wait for the summary that counts them before they are shown anyway. */
const SUMMARY_WAIT_MS = 10000;

const enc = encodeURIComponent;
export const addrUrl = (a) => `/api/address/${enc(a)}`;
export const txsUrl = (a, before) => `${addrUrl(a)}/txs?limit=${PAGE}${before == null ? '' : `&before=${before}`}`;

function mergeRows(rows, incoming) {
  const at = new Map(rows.map((r, i) => [r.txid, i]));
  for (const t of incoming) {
    if (at.has(t.txid)) rows[at.get(t.txid)] = t;
    else rows.push(t);
  }
  rows.sort((a, b) => (b.height ?? Infinity) - (a.height ?? Infinity));
}

class AddressStore {
  constructor(address, data, signal) {
    this.address = address;
    this.signal = signal;
    this.info = data.addr;
    this.scan = data.txs.scan ?? data.addr.scan;
    this.rows = data.txs.txs.slice();
    this.cursor = data.txs.next_before;
    this.utxos = null;
    this.historyError = '';
    this.subs = new Set();
    this.stream = null;
    this.pending = [];
    this.waiting = 0;
    /** True while the list holds rows that the figures do not count yet. */
    this.behind = false;
  }

  subscribe(fn) {
    this.subs.add(fn);
    return () => this.subs.delete(fn);
  }

  emit(what) {
    for (const fn of this.subs) fn(what);
  }

  get total() {
    return this.info.confirmed.tx_count + this.info.mempool.tx_count;
  }

  /** Loads older history pages until it is all there or the row limit is reached. */
  loadHistory() {
    if (!this.loading) this.loading = this.pages().finally(() => { this.loading = null; });
    return this.loading;
  }

  async pages() {
    this.historyError = '';
    try {
      while (this.scan.complete && this.cursor != null && this.rows.length < MAX_ROWS) {
        const r = await api.get(txsUrl(this.address, this.cursor), { signal: this.signal });
        mergeRows(this.rows, r.txs);
        this.cursor = r.next_before;
        this.emit('rows');
      }
    } catch (e) {
      if (e.name === 'AbortError') return;
      this.historyError = e.message;
      this.emit('rows');
    }
  }

  async loadUtxos() {
    if (!this.utxos) this.utxos = await api.get(`${addrUrl(this.address)}/utxos`, { signal: this.signal });
    return this.utxos;
  }

  /** Fetches the summary and the newest page again, keeping older rows. */
  async refresh() {
    try {
      const [info, page] = await Promise.all([
        api.get(addrUrl(this.address), { signal: this.signal, force: true }),
        api.get(txsUrl(this.address), { signal: this.signal, force: true }),
      ]);
      const changed = info.confirmed.tx_count !== this.info.confirmed.tx_count || info.mempool.tx_count !== this.info.mempool.tx_count;
      if (!changed) return;
      this.info = { ...info, scan: this.scan };
      mergeRows(this.rows, page.txs);
      this.utxos = null;
      this.emit('summary');
      this.emit('rows');
    } catch (e) {
      if (e.name !== 'AbortError') console.warn('address refresh', e.message);
    }
  }

  /** Follows an unfinished scan over the address stream. */
  follow() {
    if (this.scan.complete) return;
    this.stream = new EventSource(`${addrUrl(this.address)}/stream`);
    const on = (type, fn) => this.stream.addEventListener(type, (ev) => {
      try { fn(JSON.parse(ev.data)); } catch (e) { console.warn('bad scan event', e.message); }
    });
    on('progress', (scan) => { this.scan = scan; this.emit('scan'); });
    on('txs', (m) => this.hold(m.txs));
    on('summary', (info) => {
      this.info = info;
      this.scan = info.scan;
      this.release();
      this.behind = false;
      this.emit('rows');
      this.emit('summary');
    });
    on('done', () => this.finish());
  }

  /** Figures and lists must tell of one state: rows wait for their summary, but not for long. */
  hold(txs) {
    this.pending.push(...txs);
    this.waiting ||= setTimeout(() => {
      this.release();
      this.emit('rows');
    }, SUMMARY_WAIT_MS);
  }

  /** Adds the waiting rows to the list; they are ahead of the figures until a summary says otherwise. */
  release() {
    clearTimeout(this.waiting);
    this.waiting = 0;
    if (!this.pending.length) return;
    mergeRows(this.rows, this.pending.splice(0));
    this.behind = true;
  }

  /** The summary again, for a stream that ended without one. */
  async recount() {
    try {
      this.info = await api.get(addrUrl(this.address), { signal: this.signal, force: true });
      this.behind = false;
    } catch (e) {
      if (e.name !== 'AbortError') console.warn('summary after scan', e.message);
    }
  }

  async finish() {
    this.release();
    this.close();
    this.scan = { ...this.scan, complete: true };
    if (this.behind) await this.recount();
    try {
      const page = await api.get(txsUrl(this.address), { signal: this.signal, force: true });
      mergeRows(this.rows, page.txs);
      this.cursor = page.next_before;
    } catch (e) {
      if (e.name === 'AbortError') return;
      console.warn('history after scan', e.message);
    }
    this.emit('scan');
    this.emit('summary');
    this.loadHistory();
  }

  close() {
    clearTimeout(this.waiting);
    this.stream?.close();
    this.stream = null;
  }
}

export const createStore = (address, data, signal) => new AddressStore(address, data, signal);
