// What an unconfirmed transaction's page keeps up to date: its position in the mempool, its
// versions, and the switch to "replaced by" the moment the server says so.
import { html } from '../lib/html.js';
import * as api from '../lib/api.js';
import { onVisible } from '../lib/visible.js';
import { stylesheet } from '../lib/css.js';
import { positionPanel } from './tx-position.js';
import { versionsPanel, replacedPage } from './tx-versions.js';

const REFRESH_MIN_MS = 5000;
export const styled = stylesheet('tx-pending.css');

const txUrl = (id) => `/api/tx/${encodeURIComponent(id)}`;
const versionsOf = (id, signal) => api.get(`${txUrl(id)}/replacements`, { signal, force: true });

/** Where the two panels go; the position is there from the first paint. */
export const pendingSlots = (t) => html`<div id="t-position-panel">${positionPanel(t)}</div><div id="t-versions"></div>`;

const quiet = (e) => { if (e.name !== 'AbortError') console.warn('versions', e.message); };

/** Puts the page of the replaced `txid` in `root`, if the server knows what replaced it. */
export async function showReplaced(root, txid, signal) {
  await styled;
  const r = await versionsOf(txid, signal);
  if (!r.replaced_by || signal.aborted) return false;
  root.innerHTML = replacedPage(txid, r).s;
  document.title = `Replaced · Abyss`;
  return true;
}

/** Fills the panels of the open transaction. `onReplaced()` runs once when it has been replaced.
 *  Returns { refresh(tx), destroy() }. */
export function watchPending(root, tx, signal, onReplaced) {
  const id = tx.txid;
  let fetchedAt = performance.now();
  let done = false;
  const replaced = async () => {
    if (done) return;
    done = true;
    onReplaced();
  };
  async function versions() {
    const r = await versionsOf(id, signal);
    if (r.replaced_by) { replaced(); return; }
    const box = root.querySelector('#t-versions');
    if (box) box.innerHTML = r.versions.length > 1 ? versionsPanel(r, id).s : '';
  }
  const refresh = (next) => {
    const box = root.querySelector('#t-position-panel');
    if (box) box.innerHTML = String(positionPanel(next));
    versions().catch(quiet);
  };
  async function poll() {
    if (done || performance.now() - fetchedAt < REFRESH_MIN_MS) return;
    fetchedAt = performance.now();
    try {
      const next = await api.get(txUrl(id), { signal, force: true });
      if (!next.status.confirmed) refresh(next);
    } catch (e) {
      if (e.status === 404) versions().catch(quiet);
      else quiet(e);
    }
  }
  styled.then(versions).catch(quiet);
  const offs = [];
  if (!tx.status.confirmed) {
    const events = new EventSource(`/api/events?watch_tx=${encodeURIComponent(id)}`);
    events.addEventListener('tx_replaced', (ev) => { if (JSON.parse(ev.data).txid === id) replaced(); });
    offs.push(() => events.close(), onVisible('mempool', poll));
  }
  return { refresh, destroy: () => offs.splice(0).forEach((off) => off()) };
}
