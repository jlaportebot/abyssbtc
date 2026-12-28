// "Try it": sends a GET route of the document to this server and shows what came back.
import { html } from '../lib/html.js';
import * as api from '../lib/api.js';
import { bytes, int } from '../lib/fmt.js';

const SHOWN_LINES = 200;
/** A larger answer is not re-indented: parsing it would freeze the page. */
const PRETTY_LIMIT = 1e6;
const CUT_CHARS = 100000;

function buildUrl(form) {
  let path = form.dataset.try;
  const query = new URLSearchParams();
  for (const input of form.querySelectorAll('input')) {
    const v = input.value.trim();
    if (input.dataset.in === 'path') path = path.replace(`{${input.name}}`, encodeURIComponent(v));
    else if (v !== '') query.set(input.name, v);
  }
  return query.size ? `${path}?${query}` : path;
}

function pretty(text) {
  if (text.length > PRETTY_LIMIT) return { lines: [text.slice(0, CUT_CHARS)], cut: true };
  let body = text;
  try { body = JSON.stringify(JSON.parse(text), null, 2); } catch (_) { /* shown as sent */ }
  const all = body.split('\n');
  return { lines: all.slice(0, SHOWN_LINES), cut: all.length > SHOWN_LINES };
}

async function send(form, out, signal) {
  const url = buildUrl(form);
  out.innerHTML = html`<p class="dim">Waiting for ${url}…</p>`.s;
  const started = performance.now();
  try {
    const r = await fetch(url, { signal, cache: 'no-store' });
    const text = await r.text();
    const ms = Math.round(performance.now() - started);
    const { lines, cut } = pretty(text);
    const retry = r.headers.get('retry-after');
    out.innerHTML = html`<p class="try-status"><span class="badge ${r.ok ? 'ok' : ''}">${r.status}</span> <span class="num">${int(ms)} ms</span> · <span class="num">${bytes(new Blob([text]).size)}</span>${retry ? html` · retry after ${retry} s` : ''} · <a href="${url}" target="_blank" rel="noopener">open</a></p>
      <pre tabindex="0"><code>${lines.join('\n')}</code></pre>${cut ? html`<p class="dim">Cut after the first ${SHOWN_LINES} lines.</p>` : ''}`.s;
  } catch (e) {
    if (e.name !== 'AbortError') out.innerHTML = html`<p class="neg">Request failed: ${e.message}</p>`.s;
  }
}

let samples = null;
/** Real identifiers from this server, so that a first request answers. */
async function findSamples(signal) {
  const get = (u) => api.get(u, { signal });
  const tip = await get('/api/tip');
  const page = await get(`/api/block/${tip.height}/txs?per_page=2`);
  const txid = (page.txs[1] || page.txs[0]).txid;
  const tx = await get(`/api/tx/${txid}`);
  const addr = tx.outputs.find((o) => o.address)?.address || '';
  const slug = (await get('/api/pools?blocks=144')).pools[0]?.slug || 'unknown';
  return { id: String(tip.height), txid, addr, slug, n: '0', q: String(tip.height) };
}

async function prefill(form, signal) {
  samples = samples || findSamples(signal).catch((e) => { samples = null; throw e; });
  try {
    const found = await samples;
    for (const input of form.querySelectorAll('input')) {
      const wanted = input.dataset.in === 'path' || input.required;
      if (wanted && !input.value) input.value = found[input.name] ?? '';
    }
  } catch (e) {
    console.warn('try it samples', e.message);
  }
}

/** Wires every "Try it" form under `root`. */
export function mountTry(root, signal) {
  const submit = (ev) => {
    const form = ev.target.closest('form[data-try]');
    if (!form) return;
    ev.preventDefault();
    send(form, form.nextElementSibling, signal);
  };
  const toggle = (ev) => {
    const box = ev.target;
    if (box.open && box.classList?.contains('try')) prefill(box.querySelector('form'), signal);
  };
  root.addEventListener('submit', submit);
  root.addEventListener('toggle', toggle, true);
  return () => { root.removeEventListener('submit', submit); root.removeEventListener('toggle', toggle, true); };
}
