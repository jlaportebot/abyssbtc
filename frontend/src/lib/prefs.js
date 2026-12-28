const KEY = 'abyss.prefs';
const state = { unit: 'sats', theme: '' };
const subs = new Set();

try {
  Object.assign(state, JSON.parse(localStorage.getItem(KEY) || '{}'));
} catch (_) { /* storage unavailable */ }

export const prefs = state;
export const onPrefs = (fn) => { subs.add(fn); return () => subs.delete(fn); };

export function setPref(k, v) {
  state[k] = v;
  try { localStorage.setItem(KEY, JSON.stringify(state)); } catch (_) { /* ignore */ }
  applyTheme();
  subs.forEach((f) => f(k));
}

export function applyTheme() {
  const el = document.documentElement;
  if (state.theme) el.dataset.theme = state.theme; else delete el.dataset.theme;
}

const RECENT_KEY = 'abyss.recent';
const RECENT_MAX = 8;

/** Recently viewed entity pages, newest first: [{ url, title }]. */
export function recent() {
  try {
    const list = JSON.parse(localStorage.getItem(RECENT_KEY) || '[]');
    return Array.isArray(list) ? list : [];
  } catch (_) { return []; }
}

export function addRecent(url, title) {
  const list = [{ url, title }, ...recent().filter((r) => r.url !== url)].slice(0, RECENT_MAX);
  try { localStorage.setItem(RECENT_KEY, JSON.stringify(list)); } catch (_) { /* storage unavailable */ }
}
