// /docs: methodology and API reference. Two tabs, a contents list that follows the reading
// position, search over both, and a link to every heading.
import { html } from '../lib/html.js';
import * as api from '../lib/api.js';
import { tabs, mountTabs, activeTab } from '../lib/frame.js';
import { errorState, loadingState } from '../lib/ui.js';
import { conventions, groupHead, grouped, routeSection } from './docs-api.js';
import { methodBody } from './docs-method.js';
import { scripts } from './docs-scripts.js';
import { mountTry } from './docs-try.js';

const SPEC_URL = '/api/openapi.json';
const TABS = ['method', 'api'];
/** A heading this close to the top of the window counts as the one being read. */
const READ_LINE = 130;

// The router waits for this module, so the first paint of the page is already styled.
await new Promise((done) => {
  const link = Object.assign(document.createElement('link'), { rel: 'stylesheet', href: import.meta.resolve('../docs.css'), onload: done, onerror: done });
  document.head.appendChild(link);
});

const pane = (id, body) => html`<div class="doc-grid"><details class="toc"><summary>Contents</summary><div class="toc-list" role="navigation" aria-label="Contents"></div></details>
  <div class="doc-body" id="doc-${id}">${body}</div></div>`;

const wanted = (query) => {
  const hash = location.hash.slice(1);
  if (!query.get('tab') && hash.startsWith('api-')) return 'api';
  return activeTab(query, TABS);
};

const page = (query) => html`<div class="docs"><header class="eh"><h1>Documentation</h1>
    <div class="eh-actions"><input id="doc-q" type="search" placeholder="Search methodology and API" aria-label="Search the documentation" autocomplete="off" spellcheck="false"></div></header>
  <p id="doc-found" class="dim" role="status"></p>
  ${tabs({ items: [{ id: 'method', label: 'Methodology', body: pane('method', methodBody()) }, { id: 'api', label: 'API', body: pane('api', loadingState(600)) }], active: wanted(query) })}</div>`;

/** Fills the contents list beside `body` from its headings. */
function contents(body) {
  const nav = body.parentElement.querySelector('.toc-list');
  nav.innerHTML = [...body.querySelectorAll('.doc-group')].map((g) => html`<div><b>${g.dataset.group}</b>${[...g.querySelectorAll('[data-toc]')].map((s) => html`<a href="/docs?tab=${body.id.slice(4)}#${s.id}" data-anchor="${s.id}">${s.dataset.toc}</a>`)}</div>`).join('');
}

function reading(root) {
  const body = root.querySelector('[role="tabpanel"]:not([hidden]) .doc-body');
  if (!body) return;
  const sections = [...body.querySelectorAll('.doc-sec:not([hidden])')];
  const below = sections.findIndex((s) => s.getBoundingClientRect().top > READ_LINE);
  // The last sections are too short to reach the reading line: at the end of the page, the last one.
  const atEnd = innerHeight + scrollY >= document.documentElement.scrollHeight - 2;
  const at = sections[below < 0 || atEnd ? sections.length - 1 : Math.max(0, below - 1)];
  const nav = body.parentElement.querySelector('.toc-list');
  for (const a of nav.querySelectorAll('a')) {
    const on = !!at && a.dataset.anchor === at.id;
    if (on === a.hasAttribute('aria-current')) continue;
    a.toggleAttribute('aria-current', on);
    if (on && nav.scrollHeight > nav.clientHeight) nav.scrollTop = a.offsetTop - nav.clientHeight / 2;
  }
}

/** Shows the sections holding every word of the query, in both tabs at once. */
function search(root, query, texts) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  let found = 0;
  for (const s of root.querySelectorAll('.doc-sec')) {
    if (!texts.has(s)) texts.set(s, s.textContent.toLowerCase());
    s.hidden = !words.every((w) => texts.get(s).includes(w));
    if (!s.hidden) found += 1;
    for (const a of root.querySelectorAll(`.toc a[data-anchor="${s.id}"]`)) a.hidden = s.hidden;
  }
  for (const g of root.querySelectorAll('.doc-group')) g.hidden = !g.querySelector('.doc-sec:not([hidden])');
  root.querySelector('.docs').classList.toggle('searching', words.length > 0);
  root.querySelector('#doc-found').textContent = words.length ? `${found} section${found === 1 ? '' : 's'} match, in both tabs` : '';
  showPanes(root, words.length > 0);
}

/** While searching, every tab with a match is shown; otherwise the selected one. */
function showPanes(root, searching) {
  const active = root.querySelector('[role="tab"][aria-selected="true"]').dataset.tab;
  for (const id of TABS) {
    const pane = root.querySelector(`#tp-${id}`);
    pane.hidden = searching ? !pane.querySelector('.doc-sec:not([hidden])') : id !== active;
  }
}

/** Opens the tab holding `id` and brings it to the top. */
function reveal(root, id) {
  const target = id && root.querySelector(`#${CSS.escape(id)}`);
  if (!target) return;
  const tab = target.closest('[role="tabpanel"]').id.slice(3);
  const url = location.href;
  root.querySelector(`#tab-${tab}`).click();
  // Choosing a tab writes the address without the hash; the link to the heading is kept.
  history.replaceState(history.state, '', url);
  target.scrollIntoView();
}

function anchorClick(root, ev) {
  const a = ev.target.closest('a[data-anchor]');
  if (!a || ev.button !== 0 || ev.metaKey || ev.ctrlKey || ev.shiftKey) return;
  ev.preventDefault();
  history.replaceState(history.state, '', a.getAttribute('href'));
  const toc = a.closest('.toc');
  if (toc && matchMedia('(max-width: 900px)').matches) toc.open = false;
  reveal(root, a.dataset.anchor);
}

/** Time spent rendering before the page is given a chance to answer the reader. */
const SLICE_MS = 12;
const pause = () => new Promise((done) => { setTimeout(done); });

/** Renders the API tab a few routes at a time, so that no single task is long. */
async function fillApi(root, signal) {
  const body = root.querySelector('#doc-api');
  try {
    const spec = await api.get(SPEC_URL, { signal });
    const origin = location.origin;
    body.innerHTML = html`<div class="doc-group" data-group="About">${conventions(spec)}</div>${scripts(origin)}`.s;
    let since = performance.now();
    for (const [title, routes] of grouped(spec)) {
      body.insertAdjacentHTML('beforeend', groupHead(title).s);
      for (const route of routes) {
        body.lastElementChild.insertAdjacentHTML('beforeend', routeSection(spec, origin, route).s);
        if (performance.now() - since < SLICE_MS) continue;
        await pause();
        if (signal.aborted) return;
        since = performance.now();
      }
    }
    contents(body);
    body.dataset.ready = '1';
  } catch (e) {
    if (e.name !== 'AbortError') body.innerHTML = errorState({ error: e, height: 200 }).s;
  }
}

function wire(root) {
  const texts = new WeakMap();
  const q = root.querySelector('#doc-q');
  let queued = 0;
  const run = () => search(root, q.value.trim(), texts);
  const onScroll = () => { if (!queued) queued = requestAnimationFrame(() => { queued = 0; reading(root); }); };
  const onClick = (ev) => anchorClick(root, ev);
  q.addEventListener('input', run);
  q.addEventListener('keydown', (ev) => { if (ev.key === 'Escape') { q.value = ''; run(); } });
  root.addEventListener('click', onClick);
  window.addEventListener('scroll', onScroll, { passive: true });
  const off = () => { root.removeEventListener('click', onClick); window.removeEventListener('scroll', onScroll); cancelAnimationFrame(queued); };
  return { off, onScroll, run, q };
}

export default {
  title: () => 'Documentation',
  render: (_d, _p, ctx) => page(ctx.query),
  mount(root, _d, _p, ctx) {
    const offTabs = mountTabs(root, () => reading(root));
    const w = wire(root);
    const offTry = mountTry(root, ctx.signal);
    if (matchMedia('(min-width: 901px)').matches) root.querySelectorAll('.toc').forEach((t) => { t.open = true; });
    contents(root.querySelector('#doc-method'));
    const hash = location.hash.slice(1);
    if (hash.startsWith('method-')) reveal(root, hash);
    fillApi(root, ctx.signal).then(() => {
      if (ctx.signal.aborted) return;
      if (w.q.value) w.run();
      if (hash.startsWith('api-')) reveal(root, hash);
      w.onScroll();
    });
    return () => { offTabs(); offTry(); w.off(); };
  },
};
