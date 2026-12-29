// Pure data side of the graph component: maps caller ids to dense worker ids and packs the
// typed arrays the worker expects. No DOM.

const KIND_CODE = { tx: 0, utxo: 1, address: 2, entity: 3 };
// Bit order of the renderer: the API's node flags, then the component's own.
const FLAG_NAMES = ['source', 'coinbase', 'coinjoin', 'exchange_like', 'change', 'peel', 'frontier'];
const OWN_FLAGS = ['focus', 'risk', 'quiet', 'hidden'];
export const NO_ID = 0xFFFFFFFF;
const LINK_SHARED = 2;

const flagBits = (n) => {
  const named = (n.flags || []).reduce((bits, name) => {
    const i = FLAG_NAMES.indexOf(name);
    return i < 0 ? bits : bits | (1 << i);
  }, 0);
  return OWN_FLAGS.reduce((bits, name, i) => (n[name] ? bits | (1 << (FLAG_NAMES.length + i)) : bits), named);
};

const finite = (v) => (Number.isFinite(v) && v > 0 ? v : 0);

export class GraphModel {
  constructor() {
    this.nodes = [];
    this.links = [];
    this.byId = new Map();
    this.linkKeys = new Set();
    this.groups = new Map();
  }

  groupCode(group) {
    if (group == null || group === '') return NO_ID;
    if (!this.groups.has(group)) this.groups.set(group, this.groups.size);
    return this.groups.get(group);
  }

  clusterOf(n) {
    return n.group != null ? this.groupCode(n.group) : (n.cluster ?? NO_ID);
  }

  /** Merges nodes (by id) and appends unknown links; returns what changed for the worker. */
  add({ nodes = [], links = [] }) {
    const fresh = [];
    const changed = [];
    for (const n of nodes) this.put(n, fresh, changed, false);
    const added = this.addLinks(links);
    return { fresh, changed, added };
  }

  put(n, fresh, changed, whole) {
    // Registered at once so that the legend and colour mode know the groups before the worker does.
    this.groupCode(n.group);
    const at = this.byId.get(n.id);
    if (at === undefined) {
      this.byId.set(n.id, this.nodes.length);
      this.nodes.push({ ...n });
      fresh.push(this.nodes.length - 1);
    } else {
      this.nodes[at] = whole ? { ...n } : { ...this.nodes[at], ...n };
      changed.push(at);
    }
  }

  /** True when enough of what is shown is still in `data` to update it in place. */
  canReplace({ nodes = [] }) {
    const ids = new Set(nodes.map((n) => n.id));
    const shown = this.nodes.filter((n) => !n.hidden);
    return shown.filter((n) => ids.has(n.id)).length * 2 >= shown.length;
  }

  /** Makes the graph equal to `data`. Nodes that left stay in their slot, hidden. */
  replace({ nodes = [], links = [] }) {
    const fresh = [];
    const changed = [];
    const ids = new Set(nodes.map((n) => n.id));
    for (const n of nodes) this.put(n, fresh, changed, true);
    this.nodes.forEach((n, i) => {
      if (ids.has(n.id) || n.hidden) return;
      this.nodes[i] = { ...n, hidden: true };
      changed.push(i);
    });
    this.links = [];
    this.linkKeys = new Set();
    this.addLinks(links);
    return { fresh, changed };
  }

  visible() {
    return this.nodes.filter((n) => !n.hidden);
  }

  addLinks(links) {
    const added = [];
    for (const l of links) {
      const source = this.byId.get(l.source);
      const target = this.byId.get(l.target);
      const key = linkKey(l);
      if (source === undefined || target === undefined || source === target || this.linkKeys.has(key)) continue;
      this.linkKeys.add(key);
      const link = { ...l, from: source, to: target };
      this.links.push(link);
      added.push(link);
    }
    return added;
  }

  packNodes(fresh, links) {
    const near = new Map();
    for (const l of links) {
      const [later, earlier] = l.from > l.to ? [l.from, l.to] : [l.to, l.from];
      if (!near.has(later)) near.set(later, earlier);
    }
    const pick = (fn) => fresh.map((i) => fn(this.nodes[i], i));
    return {
      kinds: Uint8Array.from(pick((n) => KIND_CODE[n.kind] ?? 0)),
      flags: Uint32Array.from(pick(flagBits)),
      values: Float64Array.from(pick((n) => finite(n.value))),
      near: Uint32Array.from(pick((n, i) => near.get(i) ?? NO_ID)),
      text: pick((n, i) => textOf(n, i)),
    };
  }

  packUpdates(ids) {
    const pick = (fn) => ids.map((i) => fn(this.nodes[i]));
    return {
      ids: Uint32Array.from(ids),
      values: Float64Array.from(pick((n) => finite(n.value))),
      flags: Uint32Array.from(pick(flagBits)),
      taint: Float32Array.from(pick((n) => (n.taint == null ? Number.NaN : n.taint))),
      cluster: Uint32Array.from(pick((n) => this.clusterOf(n))),
      text: ids.map((i) => textOf(this.nodes[i], i)),
    };
  }

  /**
   * Side of every node seen from the focus node (propagated transitively across payment hops),
   * or null when the graph has no direction to show (no focus, no links to it, or grouped).
   */
  sides() {
    const focus = this.nodes.findIndex((n) => n.focus);
    if (focus < 0 || this.groups.size) return null;
    const n = this.nodes.length;
    const outAdj = Array.from({ length: n }, () => []);
    const inAdj = Array.from({ length: n }, () => []);
    for (const { from, to, cospend } of this.links) {
      if (cospend) continue;
      outAdj[from].push(to);
      inAdj[to].push(from);
    }
    const sides = new Array(n).fill(SIDE.none);
    const walk = (adj, bit) => {
      const seen = new Uint8Array(n);
      seen[focus] = 1;
      const q = [focus];
      for (let i = 0; i < q.length; i++) {
        for (const next of adj[q[i]]) {
          if (seen[next]) continue;
          seen[next] = 1;
          sides[next] |= bit;
          q.push(next);
        }
      }
    };
    walk(outAdj, SIDE.out);
    walk(inAdj, SIDE.in);
    if (!sides.some(Boolean)) return null;
    sides[focus] = SIDE.centre;
    return sides;
  }

  /** The `count` largest nodes, biggest first. */
  top(count) {
    return this.nodes.map((n, i) => i)
      .filter((i) => !this.nodes[i].hidden)
      .sort((a, b) => finite(this.nodes[b].value) - finite(this.nodes[a].value) || a - b)
      .slice(0, count);
  }
}

const linkKey = (l) => `${l.source}>${l.target}#${l.key ?? ''}`;

export const labelOf = (n, i) => String(n.label || (n.id ?? i));

/** An address, txid or other long token without words: told apart by both of its ends. */
const isIdentifier = (s) => s.length >= 12 && !/\s/.test(s);

/** A label that is a name for the address behind it. */
const isName = (n) => Boolean(n.address) && Boolean(n.label) && n.label !== n.address;

const shortForms = (s) => [`${s.slice(0, 4)}…${s.slice(-4)}`, s.slice(-4)];

/** Forms of a label, longest first; the label canvas takes the first that fits. */
export function labelForms(n, i) {
  const label = labelOf(n, i);
  if (isName(n)) return [label, ...shortForms(n.address)];
  if (n.short) return [label, ...[].concat(n.short).map(String)];
  return isIdentifier(label) ? shortForms(label) : [label];
}

const textOf = (n, i) => ({
  forms: labelForms(n, i), sub: String(n.inside ?? n.sub ?? ''), named: isName(n), risk: Boolean(n.risk), change: Boolean(n.change), tiny: Boolean(n.tiny), snug: Boolean(n.snug),
  outline: n.hidden ? null : (n.outline ?? null),
});

/** Where a node sits relative to the focus node: received from, sent to, both ways. */
export const SIDE = { none: 0, in: 1, out: 2, both: 3, centre: 4 };

const linkCode = (l) => (l.cospend ? LINK_SHARED : Number(Boolean(l.change)));

export function encodeLinks(added) {
  return {
    src: Uint32Array.from(added, (l) => l.from),
    dst: Uint32Array.from(added, (l) => l.to),
    values: Float64Array.from(added, (l) => finite(l.value)),
    change: Uint8Array.from(added, linkCode),
  };
}

const csvCell = (v) => {
  let s = v == null ? '' : String(v);
  // A leading formula character would be executed by spreadsheets.
  if (/^[=+\-@\t\r]/.test(s) && !/^-?\d+(\.\d+)?$/.test(s)) s = `'${s}`;
  return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
};

export const toCsv = (header, rows) => [header, ...rows].map((r) => r.map(csvCell).join(',')).join('\r\n') + '\r\n';
