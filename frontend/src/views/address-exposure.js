// Exposure tab of the address page (GET /api/address/:addr/exposure): how much money came from and
// went to labelled entities, with the method and its limits stated. No scores, no verdicts.
import { html, raw } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, emptyState, errorState, addrHref, txLink, dataTable, howLink } from '../lib/ui.js';
import { seg, mountSeg, exportMenu, mountExport } from '../lib/frame.js';
import { labelChips } from '../lib/labels.js';
import { download } from '../lib/export.js';
import { sideParts, permille, exposureCsv } from '../lib/exposure.js';
import { addrUrl } from './address-store.js';

const PENDING = 202;
const NOT_FOUND = 404;
const DEFAULT_RETRY_S = 2;
const TICK_MS = 1000;
const STATE_H = 260;
const PERMILLE_PER_PERCENT = 10;

const pctText = (permille) => `${(permille / PERMILLE_PER_PERCENT).toFixed(1)} %`;

export const render = () => html`
  <section class="panel" id="x-card">
    <div class="toolbar">
      ${seg({ id: 'x-dir', label: 'Direction', options: [['incoming', 'Money in'], ['outgoing', 'Money out']], value: 'incoming' })}
      <span class="field">Depth ${seg({ id: 'x-depth', label: 'Transactions followed per path', options: [['1', '1'], ['2', '2'], ['3', '3'], ['4', '4']], value: '3' })}</span>
      ${seg({ id: 'x-txs', label: 'Starting transactions', options: [['25', 'Newest 25'], ['50', 'Newest 50']], value: '25' })}
      ${exportMenu([{ kind: 'csv' }, { kind: 'json' }])}
      ${howLink('method-exposure')}
    </div>
    <div id="x-out" aria-live="polite"></div>
  </section>`;

function waiting(seconds) {
  return emptyState({
    title: `Analysing… ${seconds} s`,
    hint: 'The server is walking the transactions behind this address, reading each one from the node. This usually takes a few seconds and can take up to 30. The page asks again until the answer is ready.',
    height: STATE_H,
  });
}

const barPiece = (p) => html`<i class="xp-seg" data-k="${p.key}" style="width:${pctText(p.permille).replace(' ', '')}" title="${p.label} ${pctText(p.permille)}"></i>`;

function partRow(p) {
  const split = p.category ? html`<span class="dim">direct ${f.amount(p.direct)} · indirect ${f.amount(p.indirect)}</span>` : html`<span class="dim">${p.what}</span>`;
  return html`<tr data-part="${p.key}"><td><i class="xp-dot" data-k="${p.key}"></i>${p.label}</td><td class="hide-sm">${split}</td><td class="r num">${f.amount(p.sats)}</td><td class="r num">${pctText(p.permille)}</td></tr>`;
}

const partsBlock = (parts) => html`<div class="xp-bar" role="img" aria-label="Shares by category">${parts.map(barPiece)}</div>
  <table class="t xp-parts"><thead><tr><th>Attributed to</th><th class="hide-sm">Detail</th><th class="r">${f.unitLabel()}</th><th class="r">Share</th></tr></thead>
  <tbody>${parts.map(partRow)}</tbody></table>`;

const path = (ids) => html`${ids.map((id, i) => html`${i ? raw(' <span class="faint">→</span> ') : ''}${txLink(id, 6)}`)}`;

function entityColumns(total) {
  const sats = (e) => e.direct + e.indirect;
  return [
    { key: 'name', label: 'Entity', value: (e) => e.label.name.toLowerCase(), cell: (e) => html`${labelChips([e.label])} <a class="mono" href="${addrHref(e.address)}" title="${e.address}">${f.short(e.address, 5)}</a>` },
    { key: 'direct', label: `Direct ${f.unitLabel()}`, num: true, value: (e) => e.direct, cell: (e) => f.amount(e.direct) },
    { key: 'indirect', label: `Indirect ${f.unitLabel()}`, num: true, value: (e) => e.indirect, cell: (e) => f.amount(e.indirect) },
    { key: 'share', label: 'Share', num: true, value: sats, cell: (e) => (total ? pctText(permille(sats(e), total)) : '–') },
    { key: 'hops', label: 'Hops', num: true, value: (e) => e.hops, cell: (e) => f.int(e.hops) },
    { key: 'path', label: 'Example path', sm: true, cls: 'c-path', cell: (e) => path(e.path) },
  ];
}

const METHOD = (a) => html`<p class="method">Method: amounts are split in proportion to value at every transaction (“haircut”), so each satoshi ends in exactly one part; shares are rounded. A path ends at the first labelled address. Depth ${a.depth}: at most ${a.depth} transaction${a.depth === 1 ? '' : 's'} per path, starting from the newest ${a.txs} confirmed transactions; ${f.int(a.nodes)} transactions read, block ${f.int(a.height)}.
  ${a.complete ? 'The analysis finished within its limits.' : html`<strong>Not complete:</strong> a size or time limit was reached, and what was left is counted as “Not followed further”.`}
  Names come from the <a href="/labels">label sets</a>; an unlabelled address is not evidence of anything.</p>`;

function result(answer, dir) {
  const side = answer[dir];
  const verb = dir === 'incoming' ? 'received' : 'spent';
  if (!side || !side.total) {
    return html`${emptyState({ title: `No confirmed transaction ${verb} anything`, hint: 'Nothing to attribute in the newest transactions of this address.', height: STATE_H })}${METHOD(answer)}`;
  }
  const scope = side.all_txs ? 'all of them' : 'the newest ones only';
  return html`<p class="headline"><span class="num" id="x-total">${f.amount(side.total)}</span> ${f.unitLabel()} <span class="dim">${verb} in ${f.int(side.txs)} transaction${side.txs === 1 ? '' : 's'} (${scope})</span></p>
    ${partsBlock(sideParts(side))}
    <h3 class="xp-h">Labelled entities ${f.int(side.entities.length)}</h3>
    <div class="xp-entities">${dataTable({ columns: entityColumns(side.total), rows: side.entities, sort: { key: 'share', dir: -1 }, empty: 'No labelled entity was reached' })}</div>
    ${METHOD(answer)}`;
}

class Exposure {
  constructor(box, store) {
    Object.assign(this, { box, store, dir: 'incoming', depth: '3', txs: '25', answer: null, timer: 0 });
    this.out = box.querySelector('#x-out');
    this.ctrl = new AbortController();
  }

  start() {
    this.stop();
    this.ctrl = new AbortController();
    this.answer = null;
    this.since = performance.now();
    this.out.dataset.state = 'pending';
    this.out.innerHTML = waiting(0).s;
    this.clock = setInterval(() => this.tick(), TICK_MS);
    this.ask();
  }

  tick() {
    const title = this.out.querySelector('.state b');
    if (title) title.textContent = `Analysing… ${Math.round((performance.now() - this.since) / TICK_MS)} s`;
  }

  stop() {
    this.ctrl.abort();
    clearTimeout(this.timer);
    clearInterval(this.clock);
  }

  async ask() {
    const { signal } = this.ctrl;
    const url = `${addrUrl(this.store.address)}/exposure?dir=both&depth=${this.depth}&txs=${this.txs}`;
    try {
      const r = await fetch(url, { signal, headers: { accept: 'application/json' } });
      if (r.status === PENDING) {
        this.timer = setTimeout(() => this.ask(), (Number(r.headers.get('retry-after')) || DEFAULT_RETRY_S) * TICK_MS);
        return;
      }
      const body = await r.json().catch(() => ({}));
      if (!r.ok) throw Object.assign(new Error(body.error?.message || `HTTP ${r.status}`), { status: r.status });
      this.finish('done');
      this.answer = body;
      this.paint();
    } catch (e) {
      if (e.name !== 'AbortError' && !signal.aborted) this.fail(e);
    }
  }

  finish(state) {
    clearInterval(this.clock);
    this.out.dataset.state = state;
  }

  fail(e) {
    this.finish('failed');
    const missing = emptyState({ title: 'Not available on this server', hint: 'This Abyss server does not offer exposure analysis.', height: STATE_H });
    this.out.innerHTML = (e.status === NOT_FOUND ? missing : errorState({ error: e, height: STATE_H })).s;
  }

  paint() {
    if (this.answer) this.out.innerHTML = result(this.answer, this.dir).s;
  }
}

/** Wires the tab; returns { destroy }. */
export function mount(box, store) {
  const view = new Exposure(box, store);
  const $ = (s) => box.querySelector(s);
  const name = () => `${store.address}-exposure`;
  const offs = [
    mountSeg($('#x-dir'), (v) => { view.dir = v; view.paint(); }),
    mountSeg($('#x-depth'), (v) => { view.depth = v; view.start(); }),
    mountSeg($('#x-txs'), (v) => { view.txs = v; view.start(); }),
    mountExport($('#x-card'), {
      csv: () => view.answer && download(`${name()}.csv`, exposureCsv(view.answer), 'text/csv'),
      json: () => view.answer && download(`${name()}.json`, JSON.stringify(view.answer, null, 2), 'application/json'),
    }),
  ];
  view.start();
  return { destroy: () => { offs.forEach((off) => off()); view.stop(); } };
}
