import * as api from '../lib/api.js';
import { html, raw } from '../lib/html.js';
import { int, amount, unitLabel, signed, pctSigned, rate } from '../lib/fmt.js';
import { short } from '../lib/fmt.js';
import { txHref } from '../lib/ui.js';
import { VList } from '../lib/vlist.js';
import { mountExport } from '../lib/frame.js';
import { exportAudit } from './blockaudit-export.js';

const MISSING_FIRST = 5; // rows that keep the list level with the tiles beside it
const NONE = 'none';
const NP = 'np';
const UNSEEN = 'unseen';

/** The actual fees and their difference to the projection, as far as the block's statistics go. */
function feeTiles(a, stats) {
  const actual = stats?.fees ?? null;
  const delta = actual != null ? actual - a.projected_fees : null;
  return {
    actual: actual != null ? `${amount(actual)} ${unitLabel()}` : '\u2014',
    delta: delta != null && a.projected_fees > 0
      ? html`<span>${signed(delta)}</span> <span class="dim">${pctSigned(delta / a.projected_fees)}</span>` : html`\u2014`,
  };
}

/** The Export menu in the audit's heading; the block's transaction list names the mined rows. */
function mountAuditExport(root, height, audit, pack) {
  const save = (kind) => () => {
    const abtx = pack();
    const note = root.querySelector('#b-audit-note');
    note.textContent = abtx ? '' : 'The transaction list of this block is not loaded yet; try again in a moment.';
    if (abtx) exportAudit(kind, height, audit(), abtx);
  };
  return mountExport(root.querySelector('#b-audit-h'), { csv: save('csv'), json: save('json') });
}

export function mountAudit(root, block, ctx, grid, pack) {
  const heading = root.querySelector('#b-audit-h');
  const sub = root.querySelector('#b-audit-sub');
  const panel = root.querySelector('#b-audit');
  const gRoot = root.querySelector('#b-grid');
  const url = `/api/block/${encodeURIComponent(block.hash)}/audit`;
  let audit = null, vl = null, mark = NONE;

  function buttons() {
    return html`<div class="seg" id="b-audit-marks"><span class="dim">Highlight:</span>
      <button data-mark="${NONE}" aria-pressed="true">None</button>
      <button data-mark="${NP}" aria-pressed="false">Not projected</button>
      <button data-mark="${UNSEEN}" aria-pressed="false">Unseen</button></div>`;
  }

  function marks() {
    if (mark === NONE) return null;
    const m = new Uint8Array(block.tx_count);
    const list = mark === NP ? audit.not_projected : audit.unseen;
    for (const p of list) m[p] = 1;
    return m;
  }

  function applyMarks() {
    grid.setMarks(marks());
    gRoot.querySelectorAll('#b-audit-marks button').forEach(
      (b) => b.setAttribute('aria-pressed', b.dataset.mark === mark));
  }

  function missingRows(list) {
    const out = [];
    for (const m of list)
      out.push(html`<tr><td><a class="mono" href="${txHref(m.txid)}">${short(m.txid, 12)}</a></td>
        <td class="r">${rate(m.fee_rate)}</td><td class="r">${int(m.vsize)}</td></tr>`);
    return raw(out.map((r) => r.s).join(''));
  }

  function kv(k, label, value) {
    return html`<div class="kv" data-k="${k}"><dt>${label}</dt><dd>${value}</dd></div>`;
  }

  function render(a) {
    const fees = feeTiles(a, block.stats);
    const rows = [
      html`<div><div class="audit-bar-row"><div class="audit-bar" data-match="${a.match_rate}">
        <div class="audit-bar-fill" style="width:${a.match_rate}%"></div></div>
        <span class="audit-bar-label">${a.match_rate.toFixed(2)} % of the projected block was mined (by vsize)</span></div>`,
      html`<div class="audit-tiles">`,
      kv('projected', 'Projected', `${int(a.projected_txs)} txs · ${(a.projected_vsize / 1000).toFixed(1)} kvB`),
      kv('mined', 'Mined', `${int(a.mined_txs)} txs`),
      kv('matched', 'Matched', int(a.matched_txs)),
      kv('missing', 'Missing', int(a.missing_count)),
      kv('not-projected', 'Not projected', int(a.not_projected.length)),
      kv('unseen', 'Unseen', int(a.unseen.length)),
      kv('projected-fees', 'Projected fees', `${amount(a.projected_fees)} ${unitLabel()}`),
      kv('actual-fees', 'Actual fees', fees.actual),
      kv('fee-delta', 'Fee delta', fees.delta),
      html`</div></div>`,
      html`<div class="audit-missing"><h3>Projected but not mined</h3>`,
      html`<table class="audit-table"><thead><tr><th>Txid</th><th class="r">sat/vB</th><th class="r">vsize</th></tr></thead>
        <tbody id="b-audit-missing-first">${missingRows(a.missing.slice(0, MISSING_FIRST))}</tbody></table>`,
    ];
    if (a.missing_count > MISSING_FIRST) {
      rows.push(html`<button class="btn" id="b-audit-show-all">Show all ${a.missing_count}</button>`);
      rows.push(html`<div class="vlist" id="b-audit-missing-all" hidden style="height:320px"></div>`);
    } else {
      rows.push(html`<div class="vlist" id="b-audit-missing-all" hidden></div>`);
    }
    rows.push(html`</div>`);
    panel.innerHTML = rows.map((r) => r.s).join('');
  }

  function openMissingAll(a) {
    const host = root.querySelector('#b-audit-missing-all');
    host.hidden = false;
    root.querySelector('#b-audit-show-all').hidden = true;
    root.querySelector('.audit-table').hidden = true;
    vl = new VList(host, {
      rowH: 30, total: a.missing.length,
      row: (i) => {
        const m = a.missing[i];
        return html`<div class="vr"><span class="mono c-id" title="${m.txid}">${short(m.txid, 12)}</span>
          <span class="r c-rate">${rate(m.fee_rate)}</span><span class="r c-vs">${int(m.vsize)}</span></div>`;
      },
    });
    host.dataset.total = String(vl.total);
  }

  function onAudit(a) {
    audit = a;
    if (a == null) return;
    sub.textContent = `projected ${a.audited_at - a.projected_at} s before the block`;
    heading.hidden = false;
    panel.hidden = false;
    render(a);
    gRoot.querySelector('#b-grid-order').insertAdjacentHTML('afterend', buttons().s);
    applyMarks();
    const showAll = root.querySelector('#b-audit-show-all');
    if (showAll) showAll.addEventListener('click', () => openMissingAll(a));
  }

  function onAuditError(e) {
    heading.hidden = false;
    panel.hidden = false;
    panel.textContent = `Audit unavailable: ${e.message || String(e)}`;
  }

  api.get(url, { signal: ctx.signal }).then(onAudit).catch(onAuditError);
  const offExport = mountAuditExport(root, block.height, () => audit, pack);

  gRoot.addEventListener('click', (ev) => {
    const b = ev.target.closest('button[data-mark]');
    if (!b) return;
    mark = b.dataset.mark;
    applyMarks();
  });

  // Statistics that arrive after the audit fill the two tiles that need them.
  const refresh = () => {
    if (!audit) return;
    const fees = feeTiles(audit, block.stats);
    panel.querySelector('[data-k="actual-fees"] dd').textContent = fees.actual;
    panel.querySelector('[data-k="fee-delta"] dd').innerHTML = fees.delta.s;
  };
  return { refresh, destroy: () => { offExport(); if (vl) vl.destroy(); } };
}
