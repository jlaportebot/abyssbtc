// One shared EventSource for /api/events plus the live tip store.
import { setTipHeight, get } from './api.js';

const tip = { height: 0, hash: '', time: 0 };
const listeners = { tip: new Set(), mempool: new Set(), block: new Set(), status: new Set() };
let mempool = null;
let connected = false;

export const getTip = () => tip;
export const getMempool = () => mempool;
export const isLive = () => connected;
export function on(type, fn) {
  listeners[type].add(fn);
  return () => listeners[type].delete(fn);
}
const emit = (type, v) => listeners[type].forEach((f) => f(v));

export function setTip(t) {
  if (t.height < tip.height) return;
  const changed = t.height !== tip.height;
  Object.assign(tip, { height: t.height, hash: t.hash, time: t.time });
  setTipHeight(tip.height);
  if (changed) emit('tip', tip);
}

export function start() {
  get('/api/tip').then(setTip).catch(() => {});
  const es = new EventSource('/api/events');
  const parse = (fn) => (ev) => { try { fn(JSON.parse(ev.data)); } catch (_) { /* malformed event */ } };
  es.addEventListener('open', () => { connected = true; emit('status', true); });
  es.addEventListener('error', () => { connected = false; emit('status', false); });
  es.addEventListener('block', parse((b) => {
    setTip(b);
    emit('block', b);
  }));
  es.addEventListener('mempool', parse((m) => { mempool = m; emit('mempool', m); }));
}
