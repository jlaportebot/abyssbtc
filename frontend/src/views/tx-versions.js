// Replacements (RBF) of a transaction: the timeline of its versions, and the page of a
// transaction that was replaced.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, txLink, fullHash, copyBtn } from '../lib/ui.js';
import { entityHeader } from '../lib/frame.js';

const ID_CHARS = 8;
const STATES = { pool: ['warn', 'in the mempool'], replaced: ['', 'replaced'], mined: ['ok', 'mined'], gone: ['', 'gone'] };
const MINUS = '−';

const step = (now, before, text) => `${now > before ? '+' : MINUS}${text(Math.abs(now - before))}`;

/** What a version changed against the one it replaced. */
export function changes(v, older) {
  if (!older) return 'first version seen';
  const out = [];
  if (v.fee !== older.fee) out.push(`fee ${step(v.fee, older.fee, f.exact)}`);
  if (v.fee_rate !== older.fee_rate) out.push(`rate ${step(v.fee_rate, older.fee_rate, f.rate)} sat/vB`);
  if (v.value_out !== older.value_out) out.push(`outputs ${step(v.value_out, older.value_out, f.exact)}`);
  if (v.vsize !== older.vsize) out.push(`size ${step(v.vsize, older.vsize, f.vb)}`);
  return out.join(', ') || 'same fee, size and total out';
}

function entry(v, older, asked) {
  const [tone, state] = STATES[v.state] || ['', v.state];
  const here = v.txid === asked;
  return html`<li class="${here ? 'ver here' : 'ver'}"${here ? html` aria-current="true"` : ''}>
    <div class="ver-head">${txLink(v.txid, ID_CHARS)}<span class="badge ${tone}">${state}</span>${here ? html`<span class="badge">this one</span>` : ''}<span class="dim">first seen ${f.time(v.first_seen)}</span></div>
    <div class="num">${f.exact(v.fee)} fee · ${f.rate(v.fee_rate)} sat/vB · ${f.exact(v.value_out)} out</div>
    <div class="dim">${changes(v, older)}${v.replaced_at ? html` · replaced ${f.time(v.replaced_at)}` : ''}${older && !older.signalled ? ' · the one before did not signal replacement' : ''}</div></li>`;
}

/** The timeline, newest first. `r` is the answer of /api/tx/:txid/replacements. */
export const versionsPanel = (r, asked) => panel({
  title: 'Versions', unit: `${f.int(r.versions.length)}, newest first`, how: 'method-versions', id: 't-versions-panel',
  body: html`<ol class="versions">${r.versions.map((v, i) => entry(v, r.versions[i + 1], asked))}</ol>`,
});

function notice(txid, r) {
  const own = r.versions.find((v) => v.txid === txid);
  const by = own?.replaced_by || r.replaced_by;
  const evicted = own?.evicted_with
    ? html`<p>It was dropped together with its parent ${txLink(own.evicted_with, ID_CHARS)}, whose replacement does not have the output it spent.</p>` : '';
  const newest = r.current !== by ? html`<p>The newest version is ${txLink(r.current, ID_CHARS)}.</p>` : '';
  return html`<div class="panel replaced" id="t-replaced"><h2>Replaced by</h2><p>${fullHash(by, `/tx/${by}`)}</p>${evicted}${newest}
    <p class="dim">Both spend the same coins, so only one of them can be mined. This server's node has dropped this one.</p></div>`;
}

/** The whole page of a replaced transaction. */
export const replacedPage = (txid, r) => html`${entityHeader({
  type: 'Transaction', id: html`<span class="ent-id">${txid}</span>`, copy: txid,
  chips: html`<span class="chips"><span class="badge warn">replaced</span></span>`, actions: '',
})}${notice(txid, r)}${r.versions.length > 1 ? versionsPanel(r, txid) : ''}`;
