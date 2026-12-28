// Facts, analysis findings, raw hex and merkle proof of a transaction.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { kv, panel, fullHash, blockHref, copyBtn, emptyState, errorState, loadingState } from '../lib/ui.js';
import { download } from '../lib/export.js';
import { merkleRoot } from '../lib/sha256.js';

/** A locktime below this is a block height, from it on a Unix time (BIP 65). */
const LOCKTIME_IS_TIME = 500_000_000;

const locktimeText = (v) => {
  if (!v) return 'none';
  return v < LOCKTIME_IS_TIME ? `height ${f.int(v)}` : `time ${f.absTime(v)}`;
};

export function details(t) {
  const st = t.status;
  const unit = f.unitLabel();
  const money = (v) => html`<span class="num">${f.amount(v)}</span> ${unit}`;
  return kv([
    ['Txid', fullHash(t.txid), { wide: true }],
    ['Wtxid', html`<span class="mono hash">${t.wtxid}</span>`, { wide: true }],
    ['Block', st.confirmed ? html`<a class="num" href="${blockHref(st.height)}">${f.int(st.height)}</a>` : 'not in a block yet'],
    [st.confirmed ? 'Time' : 'First seen', f.absTime(st.confirmed ? st.block_time : st.first_seen)],
    ['Total in', t.coinbase ? null : money(t.value_in)],
    ['Total out', money(t.value_out)],
    ['Size', html`<span class="num">${f.int(t.size)} B</span>`],
    ['Virtual size', html`<span class="num">${f.int(t.vsize)} vB</span>`],
    ['Weight', html`<span class="num">${f.int(t.weight)} WU</span>`],
    ['Version', f.int(t.version)],
    ['Locktime', locktimeText(t.locktime)],
    ['Replaceable', t.rbf ? 'signals RBF (BIP 125)' : 'no RBF signal'],
  ]);
}

const KINDS = {
  coinbase: ['Coinbase', 'It creates new coins and pays the miner the fees of its block.'],
  coinjoin: ['Coinjoin', 'Several outputs have the same value and there are at least as many inputs, as when several people mix coins in one transaction.'],
  consolidation: ['Consolidation', 'Three or more inputs pay a single output.'],
  self_transfer: ['Self-transfer', 'Every output pays an address that one of the inputs spends from.'],
  batch: ['Batch', 'It has five or more outputs, as when one payer pays many at once.'],
  payment: ['Payment', 'Ordinary payment: no sign of a coinjoin, a batch payout or a consolidation.'],
};

const SIGNALS = {
  address_reuse: ['pays input address', 'An output pays an address that one of the inputs spends from.'],
  round_payment: ['mixed round amounts', 'Some outputs, but not all, are multiples of 100,000 sats.'],
  uih1: ['output below every input', 'An output is smaller than every input (UIH1).'],
  uih2: ['input above every output', 'An input is larger than every output (UIH2).'],
  mixed_input_types: ['mixed input scripts', 'The inputs use two or more script types.'],
  rbf_signaled: ['opt-in RBF', 'An input’s sequence number allows the transaction to be replaced.'],
  anti_fee_sniping: ['anti-fee-sniping', 'The locktime is a recent block height, as wallets set it against fee sniping.'],
  dust_output: ['dust output', 'An output holds fewer than 546 sats.'],
  op_return: ['OP_RETURN', 'An output carries data and can never be spent.'],
  exchange_like: ['very large', 'More than 100 inputs or outputs.'],
};

const CHANGE = {
  address_reuse: 'it is the only output back to an input address',
  script_type: 'it is the only output whose script type matches every input',
  round_amount: 'it is the only output that is not a round amount',
};

const types = (list) => list.map((c) => `${c.count}×${c.type}`).join(', ') || '–';

/** What was observed, one sentence each, then the plain facts. */
export function analysisBody(a) {
  const [kind, why] = KINDS[a.kind] || [a.kind, ''];
  const denom = a.coinjoin ? html` <span class="denom num">${a.coinjoin.equal_outputs} × ${f.amount(a.coinjoin.denomination)}</span>` : '';
  const change = a.change ? html`<li><span class="chip">change guess</span><span>Output ${a.change.vout} looks like change because ${CHANGE[a.change.reason] || a.change.reason}. A guess, not a fact.</span></li>` : '';
  return html`<ul class="findings"><li><span class="kind-badge" data-kind="${a.kind}">${kind}${denom}</span><span>${why}</span></li>
    ${a.signals.map((s) => html`<li><span class="chip" data-signal="${s}">${SIGNALS[s]?.[0] || s}</span><span>${SIGNALS[s]?.[1] || ''}</span></li>`)}${change}</ul>
    ${kv([
    ['Witness discount', `${f.int(a.witness_discount_vbytes)} vB saved`],
    ['Taproot key path', `${f.int(a.taproot_keypath_inputs)} inputs`],
    ['Input types', types(a.input_types)],
    ['Output types', types(a.output_types)],
  ])}`;
}

export const dataPanels = () => html`
  ${panel({ title: 'Raw transaction', id: 't-raw', controls: html`<button class="btn" type="button" id="t-hex-btn">Show hex</button><button class="btn" type="button" id="t-hex-dl">Download hex</button>`, body: html`<div id="t-hex" hidden></div><p class="caption" id="t-hex-hint">The serialized transaction, as broadcast.</p>` })}
  ${panel({ title: 'Merkle proof', id: 't-proof-panel', body: html`<div id="t-proof">${loadingState(90)}</div>` })}`;

function mountHex(box, state, signal) {
  const out = box.querySelector('#t-hex');
  const hex = () => api.get(`/api/tx/${state.tx.txid}/hex`, { signal });
  const fail = (e) => {
    if (e.name === 'AbortError') return;
    out.hidden = false;
    out.innerHTML = errorState({ error: e, height: 90 }).s;
  };
  box.querySelector('#t-hex-btn').addEventListener('click', (ev) => {
    out.hidden = !out.hidden;
    ev.target.textContent = out.hidden ? 'Show hex' : 'Hide hex';
    box.querySelector('#t-hex-hint').hidden = !out.hidden;
    if (out.hidden || out.dataset.loaded) return;
    hex().then((text) => {
      out.innerHTML = html`<div class="hex mono">${text}</div>${copyBtn(text)}`.s;
      out.dataset.loaded = '1';
    }).catch(fail);
  });
  box.querySelector('#t-hex-dl').addEventListener('click', () => {
    hex().then((text) => download(`${state.tx.txid}.hex`, text, 'text/plain')).catch(fail);
  });
}

function proofBody(txid, proof, headerRoot) {
  const root = merkleRoot(txid, proof.pos, proof.merkle);
  const ok = root === headerRoot;
  return html`<p class="${ok ? 'okline' : 'warnline'}" data-verified="${String(ok)}">${ok
    ? `Checked in your browser: this transaction is in block ${f.int(proof.height)}.`
    : 'The branch does not lead to the merkle root in the block header.'}</p>
    ${kv([
    ['Position', `${f.int(proof.pos)} in block ${f.int(proof.height)}`],
    ['Header root', html`<span class="mono hash">${headerRoot}</span>`, { wide: true }],
    ['Branch', html`<ol class="branch mono">${proof.merkle.map((h) => html`<li>${h}</li>`)}</ol>`, { wide: true }],
  ])}<button class="btn" type="button" id="t-proof-dl">Download proof JSON</button>`;
}

async function loadProof(box, state, signal) {
  const out = box.querySelector('#t-proof');
  const t = state.tx;
  if (!t.status.confirmed) {
    out.innerHTML = emptyState({ title: 'No proof yet', hint: 'A merkle proof exists once the transaction is in a block.', height: 90 }).s;
    return;
  }
  try {
    const [proof, block] = await Promise.all([
      api.get(`/api/tx/${t.txid}/proof`, { signal }), api.get(`/api/block/${t.status.block_hash}`, { signal }),
    ]);
    out.innerHTML = proofBody(t.txid, proof, block.merkle_root).s;
    out.querySelector('#t-proof-dl').addEventListener('click', () => download(`${t.txid}-proof.json`, JSON.stringify(proof, null, 2), 'application/json'));
  } catch (e) {
    if (e.name === 'AbortError') return;
    out.innerHTML = (e.status === 404
      ? emptyState({ title: 'Not available on this server', hint: 'This Abyss server does not serve merkle proofs.', height: 90 })
      : errorState({ error: e, height: 90 })).s;
  }
}

/** Wires hex and proof once the Data tab is shown; returns { destroy }. */
export function mountData(box, state, ctx) {
  mountHex(box, state, ctx.signal);
  loadProof(box, state, ctx.signal);
  return { destroy: () => {} };
}
