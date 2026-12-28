// Layout of a transaction as flows: inputs on the left, outputs and the fee on the right, every
// ribbon's thickness proportional to its value. Pure numbers, no DOM.

/** More flows than this on one side are summed into one. */
export const MAX_FLOWS = 40;

/** The largest flows in their original order; the rest as one bundle at the end. */
export function bundle(flows, max = MAX_FLOWS, noun = 'inputs') {
  if (flows.length <= max) return flows;
  const keep = new Set([...flows].sort((a, b) => b.value - a.value).slice(0, max - 1));
  const rest = flows.filter((f) => !keep.has(f));
  return [...flows.filter((f) => keep.has(f)), {
    kind: 'bundle', count: rest.length, label: `${rest.length} smaller ${noun}`, value: rest.reduce((s, f) => s + f.value, 0),
  }];
}

/** Both sides of `tx` as {kind, index, value, address, label}. */
export function flowsOf(tx, changeVout) {
  const inputs = tx.coinbase
    ? [{ kind: 'coinbase', index: 0, value: tx.value_out, label: 'newly mined and fees' }]
    : tx.inputs.map((i, n) => ({ kind: 'input', index: n, value: i.value, address: i.address, script: i.script_type }));
  const outputs = tx.outputs.map((o) => ({
    kind: o.n === changeVout ? 'change' : 'output', index: o.n, value: o.value, address: o.address, script: o.script_type,
  }));
  if (tx.fee) outputs.push({ kind: 'fee', value: tx.fee, label: 'fee' });
  return { inputs, outputs };
}

/** Places one side: each flow gets a row at least `row` high (so labels do not collide), while at
 *  the node in the middle the ribbons stack exactly as thick as their values. */
function place(flows, scale, row, gap, height) {
  const sizes = flows.map((f) => f.value * scale);
  const slots = sizes.map((s) => Math.max(s, row) + gap);
  const spare = height - slots.reduce((a, b) => a + b, 0);
  let outer = spare / 2;
  let inner = (height - sizes.reduce((a, b) => a + b, 0)) / 2;
  return flows.map((f, i) => {
    const placed = { ...f, size: sizes[i], y: outer + slots[i] / 2, inner: inner + sizes[i] / 2 };
    outer += slots[i];
    inner += sizes[i];
    return placed;
  });
}

/** Positions for both sides. `body` is the height the whole value fills. */
export function layout({ inputs, outputs }, { body = 360, row = 18, gap = 4 } = {}) {
  const total = Math.max(1, inputs.reduce((s, f) => s + f.value, 0), outputs.reduce((s, f) => s + f.value, 0));
  const scale = body / total;
  const need = (flows) => flows.reduce((s, f) => s + Math.max(f.value * scale, row) + gap, 0);
  const height = Math.max(body, need(inputs), need(outputs));
  return { height, body, total, inputs: place(inputs, scale, row, gap, height), outputs: place(outputs, scale, row, gap, height) };
}
