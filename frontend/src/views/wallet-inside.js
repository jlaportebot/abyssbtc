// Which transactions only moved money within the wallet. The answer carries no fees, so each row
// that could be one is looked up, while it is on screen, at most two at a time and once per visit.
import * as api from '../lib/api.js';

const AT_ONCE = 2;

/** A row can be a move within the wallet only when something left and something came back. */
export const couldBeInside = (t) => t.net < 0 && t.funded > 0;

export class InsideCheck {
  constructor() {
    this.known = new Map();
    this.asked = new Set();
    this.queue = new Map();
    this.running = 0;
    this.ctrl = new AbortController();
    this.seen = new IntersectionObserver((entries) => this.onSeen(entries));
    this.wake = () => this.pump();
    document.addEventListener('visibilitychange', this.wake);
  }

  /** true, or null while not known to be. */
  inside(t) {
    const fee = this.known.get(t.txid);
    return fee != null && fee === -t.net;
  }

  /** Watches the marked cells of a freshly painted table. */
  watch(host) {
    this.seen.disconnect();
    this.queue.clear();
    for (const el of host.querySelectorAll('[data-check]')) this.seen.observe(el);
  }

  onSeen(entries) {
    for (const e of entries) {
      const txid = e.target.dataset.check;
      if (!e.isIntersecting) this.queue.delete(txid);
      else if (!this.asked.has(txid)) this.queue.set(txid, e.target);
    }
    this.pump();
  }

  pump() {
    while (!document.hidden && !this.ctrl.signal.aborted && this.running < AT_ONCE && this.queue.size) {
      const [txid, cell] = this.queue.entries().next().value;
      this.queue.delete(txid);
      this.ask(txid, cell);
    }
  }

  async ask(txid, cell) {
    this.asked.add(txid);
    this.running++;
    try {
      const tx = await api.get(`/api/tx/${txid}`, { signal: this.ctrl.signal });
      this.known.set(txid, tx.fee);
      this.onKnown?.(txid, cell);
    } catch (e) {
      // The row then says nothing, which is true: it is not known.
      if (e.name !== 'AbortError') console.warn('transaction lookup', e.message);
    } finally {
      this.running--;
      this.pump();
    }
  }

  stop() {
    this.ctrl.abort();
    this.queue.clear();
    this.seen.disconnect();
    document.removeEventListener('visibilitychange', this.wake);
  }
}
