// /balances: what a list of addresses held after one block. The list stays in this page:
// it is never written to the URL, to storage or to the console.
import { html } from '../lib/html.js';
import { getTip } from '../lib/events.js';
import { mountExport, mountSeg, seg } from '../lib/frame.js';
import { panel } from '../lib/ui.js';
import { int } from '../lib/fmt.js';
import { MAX_ADDRESSES, parseList, pointOf } from './balances-input.js';
import { exportReport, newestNote, reportFrame, reportPainter } from './balances-result.js';

const POLL_MS = 1500;
const SHOWN_ISSUES = 100;

const TITLE = html`<header class="eh"><h1>Balances report</h1></header>`;

const form = () => html`<form id="bl-form" autocomplete="off">
  <textarea id="bl-in" rows="8" spellcheck="false" autocapitalize="off" aria-label="Addresses, one per line" placeholder="One address per line, or drop a .txt or .csv file here"></textarea>
  <div class="bl-row">
    <label class="btn">Open file<input id="bl-file" type="file" accept=".txt,.csv,text/plain,text/csv" class="unseen"></label>
    ${seg({ id: 'bl-at', label: 'Point in time', options: [['now', 'Now'], ['date', 'End of a date'], ['height', 'Block height']], value: 'now' })}
    <input id="bl-date" type="date" aria-label="Date (UTC)" hidden><input id="bl-height" inputmode="numeric" size="9" aria-label="Block height" placeholder="height" hidden>
    <button class="btn primary" type="submit">Get balances</button>
  </div>
  <p class="src">At most ${MAX_ADDRESSES} addresses. A date means 23:59:59 UTC of that day. The list is sent to this server only and is not kept in the address bar or in the browser.</p>
</form>`;

const issue = (line, text) => html`<li>Line ${line}: ${text}</li>`;

function issues({ addresses, invalid, repeats }) {
  const items = [
    ...invalid.map((x) => issue(x.line, html`<span class="mono">${x.text}</span> — ${x.why}`)),
    ...repeats.map((x) => issue(x.line, html`same address as line ${x.first}, counted once.`)),
  ];
  let head = '';
  if (addresses.length > MAX_ADDRESSES) head = `${int(addresses.length)} addresses; one report takes at most ${MAX_ADDRESSES}.`;
  else if (!addresses.length) head = 'No valid address in the list.';
  return html`${head ? html`<p class="bad">${head}</p>` : ''}${items.length ? html`<ul>${items.slice(0, SHOWN_ISSUES)}</ul>` : ''}${items.length > SHOWN_ISSUES ? html`<p>and ${int(items.length - SHOWN_ISSUES)} more lines.</p>` : ''}`;
}

async function post(body, signal) {
  const r = await fetch('/api/balances', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body), signal });
  const data = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(data.error?.message || `HTTP ${r.status}`);
  return data;
}

const pause = (ms, signal) => new Promise((resolve, reject) => {
  const timer = setTimeout(resolve, ms);
  signal.addEventListener('abort', () => { clearTimeout(timer); reject(signal.reason); }, { once: true });
});

const progress = (a) => `Reading address histories: ${int(a.items.filter((i) => i.scan.complete).length)} of ${int(a.items.length)} done…`;

/** Ask until every history is read; the block of the first answer is kept. */
async function run(state, addresses, asked, signal) {
  let body = { addresses, ...asked };
  for (;;) {
    const answer = await post(body, signal);
    state.answer = answer;
    const note = answer.complete ? newestNote(answer, asked, getTip().height) : progress(answer);
    state.paint({ answer, note, excluded: state.excluded });
    state.status.textContent = '';
    if (answer.complete) return;
    body = { addresses, height: answer.height };
    await pause(POLL_MS, signal);
  }
}

function start(root, state, mode) {
  state.ctrl?.abort();
  state.ctrl = new AbortController();
  state.answer = null;
  const list = parseList(root.querySelector('#bl-in').value);
  root.querySelector('#bl-issues').innerHTML = issues(list).s;
  const out = root.querySelector('#bl-out');
  out.innerHTML = '';
  const status = state.status;
  status.textContent = '';
  if (!list.addresses.length || list.addresses.length > MAX_ADDRESSES) return;
  try {
    state.asked = pointOf(mode, { date: root.querySelector('#bl-date').value, height: root.querySelector('#bl-height').value }, getTip().height);
  } catch (e) {
    status.textContent = e.message;
    return;
  }
  state.excluded = [...list.invalid, ...list.repeats];
  out.innerHTML = reportFrame().s;
  state.paint = reportPainter(out);
  status.textContent = 'Asking…';
  run(state, list.addresses, state.asked, state.ctrl.signal).catch((e) => {
    if (e.name === 'AbortError') return;
    status.textContent = `${e.message}. Press "Get balances" to try again.`;
    if (!state.answer) out.innerHTML = '';
  });
}

async function takeFile(box, file) {
  if (file) box.value = await file.text();
}

function mountFiles(root) {
  const box = root.querySelector('#bl-in');
  root.querySelector('#bl-file').addEventListener('change', (ev) => { takeFile(box, ev.target.files[0]); ev.target.value = ''; });
  box.addEventListener('dragover', (ev) => ev.preventDefault());
  box.addEventListener('drop', (ev) => {
    if (!ev.dataTransfer.files.length) return;
    ev.preventDefault();
    takeFile(box, ev.dataTransfer.files[0]);
  });
}

export default {
  urls: () => [],
  title: () => 'Balances report',
  skeleton: () => TITLE,
  render: () => html`${TITLE}
    ${panel({ body: form(), id: 'bl-input' })}<div id="bl-issues" class="issues"></div><p id="bl-status" class="src" role="alert"></p><div id="bl-out"></div>`,
  mount(root) {
    const state = { status: root.querySelector('#bl-status') };
    let mode = 'now';
    const offSeg = mountSeg(root.querySelector('#bl-at'), (v) => {
      mode = v;
      root.querySelector('#bl-date').hidden = v !== 'date';
      root.querySelector('#bl-height').hidden = v !== 'height';
    });
    const formEl = root.querySelector('#bl-form');
    formEl.addEventListener('submit', (ev) => { ev.preventDefault(); start(root, state, mode); });
    formEl.addEventListener('keydown', (ev) => { if (ev.key === 'Enter' && (ev.ctrlKey || ev.metaKey)) formEl.requestSubmit(); });
    mountFiles(root);
    const offExport = mountExport(root, Object.fromEntries(['csv', 'json', 'ndjson'].map((k) => [k, () => exportReport(k, state)])));
    return () => { state.ctrl?.abort(); offSeg(); offExport(); };
  },
};
