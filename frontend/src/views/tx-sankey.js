// Visualize tab of a transaction: its value as ribbons, inputs left, outputs and fee right.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { panel, emptyState } from '../lib/ui.js';
import { exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv } from '../lib/export.js';
import { flowsOf, bundle, layout } from '../lib/sankey.js';
import { stylesheet } from '../lib/css.js';

await stylesheet('sankey.css');

const NARROW = 700;
const NODE_W = 12;
const BAR_W = 6;
const MIN_STROKE = 1;
const PAD_Y = 6;

const KIND_TEXT = { input: 'Input', output: 'Output', change: 'Likely change, output', fee: 'Fee', coinbase: 'Coinbase', bundle: '' };

const nameOf = (flow) => flow.label || (flow.address ? f.short(flow.address, 6) : flow.script || 'no address');

const shareText = (v, total) => `${((v / total) * 100).toFixed(1)} %`;

/** One line that says everything about a flow. */
function describe(flow, total) {
  const where = flow.kind === 'bundle' || flow.kind === 'fee' ? '' : ` ${flow.index} · ${flow.address || nameOf(flow)}`;
  const head = flow.kind === 'bundle' ? flow.label : `${KIND_TEXT[flow.kind]}${where}`;
  return `${head} · ${f.amount(flow.value)} ${f.unitLabel()} · ${shareText(flow.value, total)}`;
}

/** A ribbon drawn as a thick curve from the outer column to the middle node. */
function ribbon(flow, x0, x1) {
  const mid = (x0 + x1) / 2;
  return `M${x0},${flow.y}C${mid},${flow.y} ${mid},${flow.inner} ${x1},${flow.inner}`;
}

function flowMark(flow, box, side, total) {
  const left = side === 'in';
  const bar = left ? box.pad : box.width - box.pad;
  const node = box.width / 2 + (left ? -NODE_W / 2 : NODE_W / 2);
  const stroke = Math.max(MIN_STROKE, flow.size);
  const tx = left ? bar - BAR_W - 6 : bar + BAR_W + 6;
  const text = box.narrow ? f.amount(flow.value) : `${left ? '' : `${f.amount(flow.value)}  `}${nameOf(flow)}${left ? `  ${f.amount(flow.value)}` : ''}`;
  return html`<g class="sk-flow sk-${flow.kind}" tabindex="0" role="${flow.address ? 'link' : 'img'}" data-address="${flow.address || ''}" data-value="${flow.value}" data-size="${flow.size.toFixed(3)}" aria-label="${describe(flow, total)}">
    <path d="${ribbon(flow, bar, node)}" stroke-width="${stroke}" fill="none"></path>
    <rect x="${left ? bar - BAR_W : bar}" y="${flow.y - stroke / 2}" width="${BAR_W}" height="${stroke}"></rect>
    <text x="${tx}" y="${flow.y}" text-anchor="${left ? 'end' : 'start'}" dominant-baseline="central">${text}</text></g>`;
}

function svg(sides, width) {
  const narrow = width < NARROW;
  const plan = layout(sides);
  const pad = narrow ? 92 : Math.min(330, width * 0.26);
  const box = { width, pad, narrow };
  const height = plan.height + PAD_Y * 2;
  return html`<svg class="sankey" viewBox="0 ${-PAD_Y} ${width} ${height}" width="${width}" height="${height}" role="group" aria-label="Value flow of this transaction">
    ${plan.inputs.map((flow) => flowMark(flow, box, 'in', plan.total))}
    ${plan.outputs.map((flow) => flowMark(flow, box, 'out', plan.total))}
    <rect class="sk-node" x="${width / 2 - NODE_W / 2}" y="${(plan.height - plan.body) / 2}" width="${NODE_W}" height="${plan.body}"></rect></svg>`;
}

const sidesOf = (tx, changeVout) => {
  const all = flowsOf(tx, changeVout);
  return { inputs: bundle(all.inputs), outputs: bundle(all.outputs, undefined, 'outputs') };
};

export const render = ({ tx }) => panel({
  title: 'Value flow', unit: f.unitLabel(), id: 'sk-panel',
  controls: html`<a class="btn" id="sk-trace" href="/trace/${tx.txid}">Open trace graph</a>${exportMenu([{ kind: 'csv' }])}`,
  body: html`<p class="caption">Ribbon width is true to value (under 1 px is drawn at 1 px). Bitcoin does not say which input paid which output, so all meet in the middle.</p>
    <p class="sk-readout" id="sk-ro" aria-live="polite">Point at a ribbon, or tab to it, for its details.</p><div id="sk-box"></div>`,
});

const csv = ({ inputs, outputs }) => toCsv(
  ['side', 'kind', 'index', 'address', 'value_sats'],
  [...inputs.map((x) => ['input', x.kind, x.index, x.address, x.value]), ...outputs.map((x) => ['output', x.kind, x.index, x.address, x.value])],
);

/** Wires the tab; returns { destroy, shown }. */
export function mount(box, state, ctx) {
  const host = box.querySelector('#sk-box');
  let width = 0;
  const draw = (force) => {
    const next = host.clientWidth;
    if (!next || (!force && next === width)) return;
    width = next;
    const known = state.tx.inputs.every((i) => i.is_coinbase || i.value != null);
    host.innerHTML = known ? svg(sidesOf(state.tx, state.changeVout), width).s
      : emptyState({ title: 'Input values unknown', hint: 'Widths cannot be true to value without them.' }).s;
  };
  const read = (ev) => {
    const g = ev.target.closest('.sk-flow');
    if (g) box.querySelector('#sk-ro').textContent = g.getAttribute('aria-label');
  };
  const open = (ev) => {
    const g = ev.target.closest('.sk-flow');
    if (g?.dataset.address && (ev.type === 'click' || ev.key === 'Enter')) ctx.navigate(`/address/${g.dataset.address}`);
  };
  host.addEventListener('pointerover', read);
  host.addEventListener('focusin', read);
  host.addEventListener('click', open);
  host.addEventListener('keydown', open);
  const sizes = new ResizeObserver(() => draw(false));
  sizes.observe(host);
  const offExport = mountExport(box, {
    csv: () => download(`${state.tx.txid}-flows.csv`, csv(flowsOf(state.tx, state.changeVout)), 'text/csv'),
  });
  draw(true);
  return { shown: () => draw(true), destroy: () => { sizes.disconnect(); offExport(); } };
}
