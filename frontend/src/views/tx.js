// Transaction page: header, KPI row, the wait of an unconfirmed transaction and three tabs.
import { html, raw } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { kpiGrid, blockHref, skelBlock, panel } from '../lib/ui.js';
import { entityHeader, exportMenu, mountExport, tabs, mountTabs, activeTab } from '../lib/frame.js';
import { getTip } from '../lib/events.js';
import { onVisible } from '../lib/visible.js';
import { checkLabels, sanctionedEntry, sanctionBanner } from '../lib/labels.js';
import { download, toCsv } from '../lib/export.js';
import { flowPanel, addChips, marker } from './tx-flow.js';
import { details, analysisBody, dataPanels, mountData } from './tx-details.js';
import * as sankey from './tx-sankey.js';
import { styled, pendingSlots, watchPending, showReplaced } from './tx-pending.js';

await styled;

const TABS = [['overview', 'Overview'], ['visualize', 'Visualize'], ['data', 'Data']];
const BLOCK_MINUTES = 10;

function confText(st) {
  const t = getTip();
  if (!st.confirmed) return 'Unconfirmed';
  if (!t.height) return 'Confirmed';
  const n = t.height - st.height + 1;
  return `${f.int(n)} confirmation${n === 1 ? '' : 's'}`;
}

const statusChips = (t) => html`<span class="badge ${t.status.confirmed ? 'ok' : 'warn'}" id="t-conf">${confText(t.status)}</span>
  ${t.status.confirmed ? html`<a class="badge" href="${blockHref(t.status.height)}">block ${f.int(t.status.height)}</a>` : ''}
  ${t.rbf && !t.status.confirmed ? html`<span class="badge">replaceable</span>` : ''}${t.coinbase ? html`<span class="badge">coinbase</span>` : ''}`;

/** The two coinbase ids of mainnet that two blocks hold: say which heights. */
function twiceNote(t) {
  if (!t.mined_twice_at) return '';
  const [a, b] = t.mined_twice_at.map((h) => html`<a href="${blockHref(h)}">block ${f.int(h)}</a>`);
  return html`<p class="pendingline" id="t-twice">The same transaction id was mined twice, in ${a} and ${b}.
    This page, and its proof, show only one of the two.</p>`;
}

function header(t) {
  return entityHeader({
    type: 'Transaction',
    id: html`<span class="ent-id">${t.txid}</span>`,
    copy: t.txid,
    chips: html`<span id="t-chips" class="chips">${statusChips(t)}</span>`,
    // Filled by the label lookup; it sits beside the buttons so that its answer moves nothing.
    actions: html`<a class="btn" href="/trace/${t.txid}">Trace</a>${exportMenu([
      { kind: 'json', href: `/api/tx/${t.txid}`, filename: `${t.txid}.json` },
      { kind: 'csv', label: 'Inputs CSV', key: 'ins' },
      { kind: 'csv', label: 'Outputs CSV', key: 'outs' },
      { kind: 'print' },
    ])}`,
  });
}

function unspentText(t) {
  const known = t.outputs.filter((o) => o.spent !== 'unknown');
  return `${f.int(known.filter((o) => o.spent === 'unspent').length)} unspent`;
}

function kpis(t) {
  const unit = f.unitLabel();
  return kpiGrid([
    { label: `Value out (${unit})`, id: 'k-value', value: f.amount(t.value_out), sub: t.coinbase ? 'subsidy and fees' : 'includes change' },
    { label: `Fee (${unit})`, id: 'k-fee', value: t.fee == null ? '–' : f.amount(t.fee), sub: t.coinbase ? 'a coinbase pays none' : 'inputs minus outputs' },
    { label: 'Fee rate', id: 'k-rate', value: t.fee_rate == null ? '–' : f.rate(t.fee_rate), unit: 'sat/vB', sub: 'of this transaction alone' },
    { label: 'Virtual size', id: 'k-vsize', value: f.int(t.vsize), unit: 'vB', sub: `${f.int(t.weight)} WU` },
    { label: 'Inputs', id: 'k-ins', value: f.int(t.inputs.length), sub: t.coinbase ? 'newly mined' : `${f.amount(t.value_in)} ${unit}` },
    { label: 'Outputs', id: 'k-outs', value: f.int(t.outputs.length), sub: unspentText(t) },
  ]);
}

/** Where the fee rate would put it in the projected blocks. */
export function position(feeRate, blocks) {
  const at = blocks.findIndex((b) => feeRate >= b.fee_range[0]);
  return at < 0 ? null : at + 1;
}

function pendingLine(t, mempool) {
  const seen = html`First seen ${f.time(t.status.first_seen)}.`;
  const replace = t.status.replaceable ? 'It can be replaced by a higher fee (RBF).' : 'It does not signal replacement.';
  // With `mempool` the panel below says where it stands.
  if (!mempool || t.mempool) return html`${seen} ${replace}`;
  const blocks = mempool.projected_blocks;
  const n = position(t.fee_rate, blocks);
  const where = n
    ? html`At ${f.rate(t.fee_rate)} sat/vB it would be in <a href="/mempool">projected block ${n} of ${blocks.length}</a>: about ${f.int(n * BLOCK_MINUTES)} minutes on average, though blocks arrive irregularly.`
    : html`At ${f.rate(t.fee_rate)} sat/vB it is below the ${blocks.length} <a href="/mempool">projected blocks</a>: no wait can be estimated.`;
  return html`${seen} <span id="t-position" data-block="${n ?? ''}">${where}</span> ${replace} <span class="dim">Estimated from its own fee rate; unconfirmed parents can change it.</span>`;
}

const overviewTab = (state) => html`<div id="t-flow">${flowPanel(state)}</div>
  <div class="cols">${panel({ title: 'Details', cls: 'c6', body: html`<div id="t-sum">${details(state.tx)}</div>` })}
  ${panel({ title: 'Analysis', cls: 'c6', how: 'method-tx-heuristics', body: html`<div id="t-analysis">${skelBlock(260)}</div>` })}</div>`;

const rowsCsv = (t, side) => (side === 'ins'
  ? toCsv(['n', 'prev_txid', 'prev_vout', 'address', 'script_type', 'value_sats', 'coinbase'],
    t.inputs.map((i, n) => [n, i.txid, i.vout, i.address, i.script_type, i.value, i.is_coinbase ? 1 : 0]))
  : toCsv(['n', 'address', 'script_type', 'value_sats', 'spent', 'spent_by_txid', 'spent_by_vin'],
    t.outputs.map((o) => [o.n, o.address, o.script_type, o.value, o.spent, o.spent_by?.txid, o.spent_by?.vin])));

const counted = (n, noun) => `${f.int(n)} ${noun}${n === 1 ? '' : 's'}`;

/** How many inputs and outputs have a label, or that none has. */
function labelledText(ins, outs, marks) {
  const [i, o] = [ins, outs].map((list) => list.filter((a) => marks.has(a)).length);
  if (i + o) return `Labelled addresses: ${counted(i, 'input')}, ${counted(o, 'output')}`;
  return `No labelled address among ${counted(ins.length, 'input')} and ${counted(outs.length, 'output')} with an address`;
}

class TxPage {
  constructor(root, tx, ctx) {
    Object.assign(this, { root, ctx, marks: new Map(), mounted: {} });
    this.state = { tx, changeVout: null, all: new Set(), analysis: null };
    // Aborted when the page stops, also when it is replaced under the reader: no late answer paints.
    this.gone = new AbortController();
    this.signal = AbortSignal.any([ctx.signal, this.gone.signal]);
  }

  $(selector) {
    return this.root.querySelector(selector);
  }

  get tx() {
    return this.state.tx;
  }

  paintFlow() {
    this.$('#t-flow').innerHTML = flowPanel(this.state).s;
    addChips(this.root, this.marks);
  }

  paintAnalysis() {
    const a = this.state.analysis;
    if (a) this.$('#t-analysis').innerHTML = analysisBody(a).s;
  }

  async loadAnalysis() {
    try {
      const a = await api.get(`/api/tx/${this.tx.txid}/analysis`, { signal: this.signal });
      this.state.analysis = a;
      this.state.changeVout = a.change?.vout ?? null;
      this.paintAnalysis();
      this.paintFlow();
    } catch (e) {
      if (e.name !== 'AbortError') this.$('#t-analysis').textContent = `Analysis unavailable: ${e.message}`;
    }
  }

  async loadOutspends() {
    if (!this.tx.status.confirmed) return;
    try {
      const res = await api.get(`/api/tx/${this.tx.txid}/outspends`, { signal: this.signal });
      res.forEach((s, n) => {
        const o = this.tx.outputs[n];
        if (!o || o.spent === 'unknown') return;
        const idle = { spent: s.unspendable ? 'unspendable' : 'unspent' };
        Object.assign(o, s.spent ? { spent: 'spent', spent_by: { txid: s.txid, vin: s.vin } } : idle);
        const el = this.$(`#sp-${n}`);
        if (el) el.innerHTML = marker(o).s;
      });
      this.$('#t-kpi').innerHTML = kpis(this.tx).s;
    } catch (e) {
      if (e.name !== 'AbortError') console.warn('outspends', e.message);
    }
  }

  async loadLabels() {
    const ins = this.tx.inputs.filter((i) => i.address).map((i) => i.address);
    const outs = this.tx.outputs.filter((o) => o.address).map((o) => o.address);
    const line = this.$('#tx-labelled');
    try {
      this.marks = await checkLabels([...ins, ...outs], this.signal);
    } catch (e) {
      if (e.name === 'AbortError') return;
      console.warn('labels', e.message);
      line.textContent = 'The addresses could not be checked against the label files.';
      line.classList.add('bad');
      return;
    }
    const sanctioned = [...this.marks.values()].map(sanctionedEntry).filter(Boolean);
    this.$('#tx-banner').innerHTML = String(sanctionBanner(sanctioned));
    line.textContent = labelledText(ins, outs, this.marks);
    addChips(this.root, this.marks);
  }

  async paintPending() {
    const box = this.$('#t-pending');
    if (this.tx.status.confirmed) { this.settlePending(box); return; }
    box.innerHTML = pendingLine(this.tx).s;
    if (this.tx.mempool) return;
    try {
      const mempool = await api.get('/api/mempool', { signal: this.signal, force: true });
      if (!this.tx.status.confirmed) box.innerHTML = pendingLine(this.tx, mempool).s;
    } catch (e) {
      if (e.name !== 'AbortError') console.warn('mempool', e.message);
    }
  }

  /** A line that was waiting stays, at its height, so that confirming moves nothing. */
  settlePending(box) {
    if (box.hidden) return;
    box.style.minHeight = `${box.offsetHeight}px`;
    box.textContent = `Confirmed in block ${f.int(this.tx.status.height)}.`;
  }

  /** On a new block: confirmations move on, and a waiting transaction may be in it. */
  async onTip() {
    if (this.tx.status.confirmed) {
      this.$('#t-conf').textContent = confText(this.tx.status);
      return;
    }
    try {
      const next = await api.get(`/api/tx/${this.tx.txid}`, { signal: this.signal, force: true });
      if (!next.status.confirmed) {
        this.state.tx.mempool = next.mempool;
        this.pending.refresh(next);
        this.paintPending();
        return;
      }
      this.confirm(next);
    } catch (e) {
      if (e.status === 404) this.pending.refresh(this.tx);
      else if (e.name !== 'AbortError') console.warn('confirmation', e.message);
    }
  }

  confirm(next) {
    this.state.tx = next;
    this.$('#t-chips').innerHTML = statusChips(next).s;
    this.$('#t-kpi').innerHTML = kpis(next).s;
    this.$('#t-sum').innerHTML = details(next).s;
    this.paintFlow();
    this.paintPending();
    this.pending.refresh(next);
    this.loadOutspends();
    if (this.mounted.data) this.mountTab('data', true);
  }

  mountTab(id, again = false) {
    if (this.mounted[id] && !again) { this.mounted[id].shown?.(); return; }
    const box = this.$(`#t-${id}`);
    if (id === 'visualize') {
      box.innerHTML = sankey.render(this.state).s;
      this.mounted[id] = sankey.mount(box, this.state, this.ctx);
    }
    if (id === 'data') {
      box.innerHTML = dataPanels().s;
      this.mounted[id] = mountData(box, this.state, this.ctx);
    }
  }

  showAll(side) {
    this.state.all.add(side);
    this.paintFlow();
  }

  start() {
    const offs = [];
    const stop = () => {
      this.gone.abort();
      offs.splice(0).forEach((off) => off());
      this.pending.destroy();
      Object.values(this.mounted).forEach((tab) => tab.destroy());
      this.mounted = {};
    };
    this.root.addEventListener('click', (ev) => {
      const more = ev.target.closest('[data-more]');
      if (more) this.showAll(more.dataset.more);
    }, { signal: this.ctx.signal });
    const save = (side) => () => download(`${this.tx.txid}-${side === 'ins' ? 'inputs' : 'outputs'}.csv`, rowsCsv(this.tx, side), 'text/csv');
    offs.push(
      mountTabs(this.root, (id) => this.mountTab(id)),
      mountExport(this.$('.eh'), { ins: save('ins'), outs: save('outs') }),
      onVisible('tip', () => this.onTip()),
    );
    this.pending = watchPending(this.root, this.tx, this.ctx.signal, () => this.replaced(stop));
    this.mountTab(this.$('[role="tab"][aria-selected="true"]').dataset.tab);
    this.paintPending();
    this.loadAnalysis();
    this.loadOutspends();
    this.loadLabels();
    return stop;
  }

  /** The open page becomes the page of a replaced transaction, without a reload. */
  replaced(stop) {
    stop();
    showReplaced(this.root, this.tx.txid, this.ctx.signal).catch((e) => console.warn('replaced', e.message));
  }
}

export default {
  urls: ([id]) => ({ tx: `/api/tx/${encodeURIComponent(id)}` }),
  title: (d) => `Tx ${f.short(d.tx.txid, 6)}`,
  skeleton: () => html`<div class="skel-page">${skelBlock(34)}${skelBlock(70)}${skelBlock(330)}</div>`,
  render: ({ tx }, _p, ctx) => {
    const state = { tx, changeVout: null, all: new Set() };
    const bodies = { overview: overviewTab(state), visualize: html`<div id="t-visualize" class="tabbody"></div>`, data: html`<div id="t-data" class="tabbody"></div>` };
    return html`${header(tx)}
      <div class="labelrow"><div id="tx-banner"></div><span id="tx-labelled">Checking the addresses against the label files…</span></div>
      <div id="t-kpi">${kpis(tx)}</div>
      ${twiceNote(tx)}
      <p class="pendingline" id="t-pending"${raw(tx.status.confirmed ? ' hidden' : '')}></p>
      ${pendingSlots(tx)}
      ${tabs({ items: TABS.map(([id, label]) => ({ id, label, body: bodies[id] })), active: activeTab(ctx.query, TABS.map(([id]) => id)) })}`;
  },
  mount: (root, d, _params, ctx) => new TxPage(root, d.tx, ctx).start(),
  /** A replaced transaction is not found, but its page says what replaced it. */
  failed: (root, e, [id], ctx) => {
    if (e.status !== 404) return;
    showReplaced(root, id, ctx.signal).catch((why) => console.warn('replaced', why.message));
  },
};
