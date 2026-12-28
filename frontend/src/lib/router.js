import * as api from './api.js';
import { html } from './html.js';
import { errorPanel } from './ui.js';

const PREFETCH_DELAY_MS = 60;
const PLACEHOLDER_MS = 150;
const routes = [];
let root;
let current = { ctrl: null, cleanup: null };
let notFound;

export function setup(el, table, fallback) {
  root = el;
  routes.push(...table);
  notFound = fallback;
  window.addEventListener('popstate', () => show(location.pathname + location.search, history.state && history.state.y));
  document.addEventListener('click', onClick);
  document.addEventListener('pointerover', onHover);
  document.addEventListener('focusin', onHover);
  document.addEventListener('touchstart', onHover, { passive: true });
  document.addEventListener('pointerout', cancelHover);
}

function match(url) {
  const u = new URL(url, location.origin);
  for (const r of routes) {
    const m = r.re.exec(u.pathname);
    // No pattern admits "%": nothing to decode.
    if (m) return { view: r.view, params: m.slice(1), query: u.searchParams };
  }
  return { view: notFound, params: [], query: u.searchParams };
}

export function navigate(url, { replace = false } = {}) {
  if (!replace) history.replaceState({ y: window.scrollY }, '');
  history[replace ? 'replaceState' : 'pushState']({ y: 0 }, '', url);
  return show(url, 0);
}

export const reload = () => show(location.pathname + location.search, window.scrollY, true);

function onClick(ev) {
  if (ev.defaultPrevented || ev.button !== 0 || ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
  const a = ev.target.closest && ev.target.closest('a[href]');
  if (!a || a.target || a.hasAttribute('download')) return;
  const href = a.getAttribute('href');
  if (href === '' ) { ev.preventDefault(); reload(); return; }
  if (!href.startsWith('/') || href.startsWith('//')) return;
  ev.preventDefault();
  navigate(href);
}

let hoverTimer = 0;
function onHover(ev) {
  const a = ev.target.closest && ev.target.closest('a[href^="/"]');
  if (!a) return;
  clearTimeout(hoverTimer);
  const href = a.getAttribute('href');
  hoverTimer = setTimeout(() => prefetchHref(href), PREFETCH_DELAY_MS);
}
const cancelHover = () => clearTimeout(hoverTimer);

export function prefetchHref(href) {
  const { view, params, query } = match(href);
  if (!view.urls) return;
  for (const u of Object.values(view.urls(params, query))) api.prefetch(u);
}

function teardown() {
  if (current.ctrl) current.ctrl.abort();
  if (current.cleanup) { try { current.cleanup(); } catch (e) { console.warn(e); } }
  current = { ctrl: null, cleanup: null };
}

function readAll(urls) {
  const out = {};
  let stale = false;
  for (const [k, u] of Object.entries(urls)) {
    const e = api.peek(u);
    if (!e) return null;
    if (!api.isFresh(e)) stale = true;
    out[k] = e;
  }
  return { entries: out, stale };
}

const dataOf = (entries) => Object.fromEntries(Object.entries(entries).map(([k, e]) => [k, e.data]));

export async function show(url, scrollY = 0, force = false) {
  teardown();
  const ctrl = new AbortController();
  const { view: routeView, params, query } = match(url);
  const ctx = { signal: ctrl.signal, params, query, url, reload, navigate };
  current = { ctrl, cleanup: null };
  let view;
  try {
    view = await resolveView(routeView, ctrl);
  } catch (e) {
    if (ctrl.signal.aborted) return;
    root.innerHTML = errorPanel({ status: 0, message: `Could not load this page: ${e.message}` }).s;
    return;
  }
  if (ctrl.signal.aborted) return;
  const urls = view.urls ? view.urls(params, query) : {};
  const hit = force ? null : readAll(urls);
  const draw = (data) => {
    if (ctrl.signal.aborted) return;
    paint(view, data, params, ctx, scrollY);
  };
  if (hit) {
    draw(dataOf(hit.entries));
    if (hit.stale) revalidate(urls, hit, ctrl);
    return;
  }
  root.innerHTML = view.skeleton ? view.skeleton(params, query).s : '';
  window.scrollTo(0, 0);
  try {
    const keys = Object.keys(urls);
    const vals = await Promise.all(keys.map((k) => api.get(urls[k], { signal: ctrl.signal, force })));
    draw(Object.fromEntries(keys.map((k, i) => [k, vals[i]])));
  } catch (e) {
    if (e.name === 'AbortError' || ctrl.signal.aborted) return;
    root.innerHTML = errorPanel(e).s;
    view.failed?.(root, e, params, ctx);
  }
}

function resolveView(view, ctrl) {
  if (typeof view !== 'function') return Promise.resolve(view);
  if (!view.promise) {
    let timer = null;
    const clear = () => { if (timer !== null) { clearTimeout(timer); timer = null; } };
    root.innerHTML = '';
    timer = setTimeout(() => {
      timer = null;
      if (current.ctrl === ctrl && !ctrl.signal.aborted) {
        root.innerHTML = '<div class="skel-page" aria-busy="true"></div>';
      }
    }, PLACEHOLDER_MS);
    view.promise = view().then(
      (mod) => { clear(); return mod.default; },
      (e) => { clear(); delete view.promise; throw e; }
    );
  }
  return view.promise;
}

async function revalidate(urls, hit, ctrl) {
  try {
    const keys = Object.keys(urls);
    await Promise.all(keys.map((k) => api.get(urls[k], { signal: ctrl.signal, force: !api.isFresh(hit.entries[k]) })));
    const next = readAll(urls);
    const changed = next && keys.some((k) => next.entries[k].raw !== hit.entries[k].raw);
    // location: a view may have rewritten its query.
    if (changed && current.ctrl === ctrl) show(location.pathname + location.search, window.scrollY);
  } catch (_) { /* keep the stale view */ }
}

function paint(view, data, params, ctx, scrollY) {
  if (current.cleanup) { current.cleanup(); current.cleanup = null; }
  root.innerHTML = view.render(data, params, ctx).s;
  if (view.title) document.title = `${view.title(data, params)} · Abyss`;
  if (scrollY != null) window.scrollTo(0, scrollY);
  markNav();
  if (view.mount) current.cleanup = view.mount(root, data, params, ctx) || null;
  window.dispatchEvent(new CustomEvent('abyss:page', { detail: document.title.replace(/ · Abyss$/, '') }));
}

function markNav() {
  for (const a of document.querySelectorAll('nav a')) {
    a.classList.toggle('on', a.getAttribute('href') === location.pathname);
  }
}

export const notFoundView = {
  render: () => html`<div class="panel err"><h2>Not found</h2><p class="dim">No such page. <a href="/">Home</a></p></div>`,
  title: () => 'Not found',
};
