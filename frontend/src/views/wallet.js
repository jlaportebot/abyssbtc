// /wallet: everything that belongs to an account public key. The key stays in this page: it is
// never written to the URL, the history, storage, the title, the console or a file name, and
// anything that could spend money is removed from the field before it goes anywhere.
import { html } from '../lib/html.js';
import { getTip } from '../lib/events.js';
import { activeTab, exportMenu, mountExport } from '../lib/frame.js';
import { panel } from '../lib/ui.js';
import { stylesheet } from '../lib/css.js';
import { pointOf } from './balances-input.js';
import { keyProblem, SECRET, secretKind } from './wallet-key.js';
import { exportWallet, post } from './wallet-export.js';
import { mountReport } from './wallet-report.js';
import { InsideCheck } from './wallet-inside.js';

await stylesheet('wallet.css');

const POLL_MS = 2000;
const BUSY_RETRY_S = 5;
const DEFAULT_GAP = 20;
const MAX_GAP = 100;
const SCRIPTS = [['', 'Automatic'], ['p2wpkh', 'Native SegWit (p2wpkh)'], ['p2tr', 'Taproot (p2tr)'], ['p2sh-p2wpkh', 'SegWit in P2SH (p2sh-p2wpkh)'], ['p2pkh', 'Legacy (p2pkh)']];
const TABS = ['addresses', 'transactions', 'map'];
/** Error codes said in the page's own words. */
const PLAIN = {
  too_large: 'This wallet has more than 1,000 used addresses, which is more than one view holds. The address and balances pages still answer for single addresses.',
};
const STOPPED = 'Stopped asking. Press "Show wallet" to ask again.';

const ABOUT = 'An account public key shows every address, balance and payment of that account, past and future. It is sent to this server only, and is kept neither there nor in this browser.';

// The account key of the test phrase published in BIP 84 ("Test vectors"): everyone has it.
const TEST_KEY = 'zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs';

const intro = () => html`<div id="wl-intro"><h2>What the report shows</h2>
  <ul><li>The balance now and over time, and all that was received and spent.</li>
  <li>Every used address of the receive and change chains, and the next unused one of each.</li>
  <li>The transactions of the whole account, newest first.</li>
  <li>A map of the addresses by balance, with CSV and JSON exports.</li></ul>
  <p><button class="btn" type="button" id="wl-try">Try it with a public test wallet</button></p>
  <p class="src">It is the account key of the test phrase published in BIP 84, not yours: anyone can spend from it, so never send money there.</p></div>`;

const form = () => html`<form id="wl-form" autocomplete="off" novalidate>
  <div class="wl-entry"><input id="wl-key" type="text" autocomplete="off" spellcheck="false" autocapitalize="off" autocorrect="off" aria-label="Account public key (xpub, ypub or zpub)" aria-describedby="wl-about wl-problem" placeholder="xpub, ypub or zpub">
  <button class="btn primary" type="submit">Show wallet</button><button class="btn" type="button" id="wl-forget">Forget</button></div>
  <p class="bad" id="wl-problem" role="alert"></p>
  <p class="src" id="wl-about">${ABOUT}</p>
  <details class="wl-options"><summary>Options</summary><div class="wl-fields">
    <label>Script type<select id="wl-script">${SCRIPTS.map(([v, text]) => html`<option value="${v}">${text}</option>`)}</select></label>
    <label>Gap limit<input id="wl-gap" type="number" min="1" max="${MAX_GAP}" value="${DEFAULT_GAP}" inputmode="numeric"></label>
    <label>As of the end of (UTC)<input id="wl-date" type="date"></label>
  </div></details>
</form>`;

const header = () => html`<header class="eh"><h1>Wallet by public key</h1><div class="eh-actions" id="wl-actions"></div></header>`;

const EXPORTS = () => exportMenu([
  { kind: 'csv', label: 'Addresses CSV', key: 'addresses' },
  { kind: 'csv', label: 'Transactions CSV', key: 'transactions' },
  { kind: 'json' }, { kind: 'print' },
]);

const pause = (ms, signal) => new Promise((resolve, reject) => {
  const timer = setTimeout(resolve, ms);
  signal.addEventListener('abort', () => { clearTimeout(timer); reject(signal.reason); }, { once: true });
});

/** Resolves once the page is shown; a hidden page asks for nothing. */
const shown = (signal) => new Promise((resolve, reject) => {
  if (!document.hidden) { resolve(); return; }
  const look = () => { if (!document.hidden) { document.removeEventListener('visibilitychange', look); resolve(); } };
  document.addEventListener('visibilitychange', look, { signal });
  signal.addEventListener('abort', () => reject(signal.reason), { once: true });
});

/** The body of the request; throws with a sentence when an option cannot be asked. */
function bodyOf(key, { script, gap, date }) {
  const n = Number(gap);
  if (!Number.isInteger(n) || n < 1 || n > MAX_GAP) throw new Error(`The gap limit is a whole number from 1 to ${MAX_GAP}.`);
  const at = date ? pointOf('date', { date }, getTip().height) : {};
  return { key, ...(script ? { script } : {}), gap: n, ...at };
}

class Wallet {
  constructor(root, query) {
    this.root = root;
    this.tab = activeTab(query, TABS);
    this.answer = null;
    this.body = null;
    this.ctrl = null;
    this.report = null;
    this.check = null;
    this.secretWarn = false;
  }

  $(selector) {
    return this.root.querySelector(selector);
  }

  say(problem) {
    this.$('#wl-problem').textContent = problem;
  }

  /** Empties the field at once when `text` holds something that can spend. */
  refuse(text) {
    const kind = secretKind(text);
    if (!kind) return false;
    this.clear();
    this.$('#wl-key').value = '';
    this.secretWarn = true;
    this.say(SECRET[kind]);
    return true;
  }

  /** Stops asking and removes the report; the field is left alone. */
  clear() {
    this.ctrl?.abort();
    this.check?.stop();
    this.report?.destroy();
    this.$('#wl-actions').innerHTML = '';
    Object.assign(this, { ctrl: null, check: null, report: null, answer: null, body: null });
    this.$('#wl-intro').hidden = false;
  }

  forget() {
    this.clear();
    this.$('#wl-form').reset();
    this.secretWarn = false;
    this.say('');
  }

  submit() {
    const key = this.$('#wl-key').value.trim();
    if (this.refuse(key)) return;
    if (!key && this.secretWarn) return;
    this.secretWarn = false;
    this.clear();
    const problem = keyProblem(key);
    if (problem) { this.say(problem); return; }
    try {
      this.body = bodyOf(key, { script: this.$('#wl-script').value, gap: this.$('#wl-gap').value, date: this.$('#wl-date').value });
    } catch (e) {
      this.say(e.message);
      return;
    }
    this.say('');
    this.start();
  }

  start() {
    this.ctrl = new AbortController();
    this.check = new InsideCheck();
    this.draw();
    this.run(this.body, this.ctrl.signal).catch((e) => this.fail(e));
  }

  draw() {
    this.report?.destroy();
    this.$('#wl-intro').hidden = true;
    const onScript = (script) => { this.$('#wl-script').value = script; this.submit(); };
    const past = 'height' in this.body || 'time' in this.body;
    this.report = mountReport(this.$('#wl-out'), { tab: this.tab, onScript, check: this.check, past });
    if (this.answer) this.show(this.answer);
  }

  show(answer) {
    this.answer = answer;
    this.report.update(answer);
    const actions = this.$('#wl-actions');
    const state = answer.complete ? 'done' : 'partial';
    if (actions.dataset.state === state && actions.firstChild) return;
    actions.dataset.state = state;
    actions.innerHTML = (answer.complete ? EXPORTS() : html`<button class="btn" type="button" disabled>Export once all is read</button>`).s;
  }

  /** One request; a busy server is asked again after the time it names. */
  async ask(body, signal) {
    for (;;) {
      await shown(signal);
      try {
        return await (await post('/api/wallet', body, signal)).json();
      } catch (e) {
        if (e.status !== 503) throw e;
        const wait = e.retryAfter || BUSY_RETRY_S;
        this.report.status(`The server cannot answer yet: it is reading other wallets, or its index is slow. Asking again in ${wait} s.`, () => this.stopAsking());
        await pause(wait * 1000, signal);
      }
    }
  }

  /** Gives up on a busy server; what has arrived stays. */
  stopAsking() {
    this.ctrl.abort();
    if (this.answer) { this.report.status(STOPPED); return; }
    this.clear();
    this.say(STOPPED);
  }

  /** The same request again until every history is read. */
  async run(body, signal) {
    for (;;) {
      const answer = await this.ask(body, signal);
      signal.throwIfAborted();
      this.show(answer);
      if (answer.complete) return;
      await pause(POLL_MS, signal);
    }
  }

  fail(e) {
    if (e.name === 'AbortError') return;
    const message = PLAIN[e.code] || `${e.message.replace(/\.$/, '')}.`;
    if (this.answer) { this.report.status(`${message} Press "Show wallet" to try again.`); return; }
    this.clear();
    this.say(message);
  }

  async save(kind) {
    try {
      await exportWallet(kind, { answer: this.answer, body: this.body, signal: this.ctrl.signal });
    } catch (e) {
      if (e.name !== 'AbortError') this.say(`The export failed: ${e.message}`);
    }
  }

  /** Typed, pasted and dropped text is judged before it can be sent. */
  guard(field) {
    const incoming = (ev, data) => { if (data && this.refuse(data.getData('text'))) ev.preventDefault(); };
    field.addEventListener('input', () => {
      if (!this.refuse(field.value) && field.value) this.secretWarn = false;
    });
    // A pasted phrase of several lines would lose its breaks in a one-line field: judge it first.
    field.addEventListener('paste', (ev) => incoming(ev, ev.clipboardData));
    field.addEventListener('drop', (ev) => incoming(ev, ev.dataTransfer));
  }

  mount() {
    this.guard(this.$('#wl-key'));
    this.$('#wl-form').addEventListener('submit', (ev) => { ev.preventDefault(); this.submit(); });
    this.$('#wl-forget').addEventListener('click', () => { this.forget(); this.$('#wl-key').focus(); });
    this.$('#wl-try').addEventListener('click', () => { this.$('#wl-form').reset(); this.$('#wl-key').value = TEST_KEY; this.submit(); });
    const offExport = mountExport(this.$('.eh'), Object.fromEntries(['addresses', 'transactions', 'json'].map((k) => [k, () => this.save(k)])));
    const unit = (ev) => { ev.preventDefault(); if (this.report) this.redraw(); };
    const leave = () => this.forget();
    window.addEventListener('unit', unit);
    window.addEventListener('pagehide', leave);
    return () => {
      offExport();
      window.removeEventListener('unit', unit);
      window.removeEventListener('pagehide', leave);
      this.forget();
    };
  }

  /** The same answer in the other unit; a running refine goes on. */
  redraw() {
    this.tab = this.$('[role="tab"][aria-selected="true"]')?.dataset.tab ?? this.tab;
    this.draw();
  }
}

export default {
  urls: () => ({}),
  title: () => 'Wallet',
  skeleton: () => header(),
  render: () => html`${header()}${panel({ body: html`${form()}${intro()}`, id: 'wl-input' })}<div id="wl-out"></div>`,
  mount: (root, _data, _params, ctx) => new Wallet(root, ctx.query).mount(),
};
