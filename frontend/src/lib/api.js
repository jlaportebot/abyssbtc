// In-memory LRU of API responses with in-flight de-duplication and
// ref-counted aborts.
const MAX_ENTRIES = 400;
const FOREVER = Infinity;
const CONFIRMED_DEPTH = 6;
const TTL_MS = { default: 8000, address: 15000, outspends: 30000, hex: 600000, blocktxs: 120000 };

const cache = new Map();
const inflight = new Map();
let tipHeight = 0;

export const setTipHeight = (h) => { tipHeight = h; };

export class ApiError extends Error {
  constructor(status, code, message) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

function ttlFor(url, data) {
  const path = url.split('?')[0];
  const deep = (h) => h != null && tipHeight && tipHeight - h >= CONFIRMED_DEPTH - 1;
  if (/^\/api\/block\/[^/]+$/.test(path)) return deep(data.height) ? FOREVER : TTL_MS.default;
  if (/^\/api\/tx\/[0-9a-f]{64}$/.test(path)) {
    return data.status && data.status.confirmed && deep(data.status.height) ? FOREVER : 5000;
  }
  if (path.endsWith('/hex')) return TTL_MS.hex;
  if (path.endsWith('/outspends')) return TTL_MS.outspends;
  if (path.endsWith('/txs') && path.startsWith('/api/block/')) return TTL_MS.blocktxs;
  if (path.startsWith('/api/address/')) return TTL_MS.address;
  return TTL_MS.default;
}

export function peek(url) {
  const e = cache.get(url);
  if (!e) return null;
  cache.delete(url);
  cache.set(url, e);
  return e;
}
export const isFresh = (e) => e.exp > performance.now();
export const invalidate = (url) => cache.delete(url);

function store(url, raw, data) {
  const ttl = ttlFor(url, data);
  cache.set(url, { data, raw, exp: ttl === FOREVER ? FOREVER : performance.now() + ttl });
  if (cache.size > MAX_ENTRIES) cache.delete(cache.keys().next().value);
}

async function request(url, ctrl) {
  const isText = url.split('?')[0].endsWith('/hex');
  const r = await fetch(url, { signal: ctrl.signal, headers: { accept: isText ? 'text/plain' : 'application/json' } });
  const raw = await r.text();
  if (!r.ok) {
    let err = {};
    try { err = JSON.parse(raw).error || {}; } catch (_) { /* non-JSON error body */ }
    throw new ApiError(r.status, err.code || 'http', err.message || `HTTP ${r.status}`);
  }
  const data = isText ? raw.trim() : JSON.parse(raw);
  store(url, raw, data);
  return data;
}

function startFetch(url) {
  const ctrl = new AbortController();
  const f = { ctrl, waiters: 0, pinned: false, promise: null };
  f.promise = request(url, ctrl).finally(() => { if (inflight.get(url) === f) inflight.delete(url); });
  f.promise.catch(() => {});
  inflight.set(url, f);
  return f;
}

function wait(f, signal) {
  if (!signal) return f.promise;
  return new Promise((resolve, reject) => {
    let done = false;
    const leave = () => {
      if (done) return false;
      done = true;
      signal.removeEventListener('abort', onAbort);
      f.waiters--;
      return true;
    };
    const onAbort = () => {
      if (!leave()) return;
      if (!f.waiters && !f.pinned) f.ctrl.abort();
      reject(new DOMException('aborted', 'AbortError'));
    };
    if (signal.aborted) { reject(new DOMException('aborted', 'AbortError')); return; }
    f.waiters++;
    signal.addEventListener('abort', onAbort, { once: true });
    f.promise.then((v) => { if (leave()) resolve(v); }, (e) => { if (leave()) reject(e); });
  });
}

export function get(url, { signal, force = false, pin = false } = {}) {
  if (!force) {
    const e = peek(url);
    if (e && isFresh(e)) return Promise.resolve(e.data);
  }
  const f = inflight.get(url) || startFetch(url);
  if (pin) f.pinned = true;
  return wait(f, signal);
}

export function prefetch(url) {
  const e = peek(url);
  if (e && isFresh(e)) return;
  get(url, { pin: true }).catch(() => {});
}
