// Turns an AddressFlows answer (docs/API.md, "Address flows") into bubble map data. The links into
// the focus node add up to `received`, the links out of it to `sent`. Amounts in a bubble are in
// the page's unit.
import { exact, int } from '../lib/fmt.js';
import { addrHref } from '../lib/ui.js';
import { unitShort } from '../lib/mapside.js';
import { filterFlows } from '../lib/flowview.js';

/** Label categories that get a warning mark. */
const RISKY = ['sanctioned', 'scam', 'darknet'];
const OTHERS = '~others';
const FILTERED = '~filtered';
const COINBASE = '~coinbase';
const UNSEEN_IN = '~unattributed-in';
const UNSEEN_OUT = '~unattributed-out';
/** "Unattributed" broken over lines for bubbles too narrow for the word. */
const UNSEEN_FORMS = ['Unattri-\nbuted', 'Un-\nattri-\nbuted', 'Un-\nattr.'];

const counted = (n, noun) => `${int(n)} ${noun}${n === 1 ? '' : 's'}`;
const parts = (received, sent) => [
  received ? `received ${exact(received)}` : '', sent ? `sent ${exact(sent)}` : '',
].filter(Boolean).join(' · ');

/** Groups with at least two listed members: group id -> their addresses in listing order. */
function sharedGroups(counterparties) {
  const groups = new Map();
  for (const c of counterparties) groups.set(c.group, [...(groups.get(c.group) || []), c.address]);
  return new Map([...groups].filter(([, members]) => members.length > 1));
}

function focusNode(flows) {
  const moved = flows.received + flows.sent;
  const progress = flows.complete ? '' : ` · ${int(flows.resolved)} of ${counted(flows.txs, 'transaction')}`;
  return {
    id: flows.address, label: flows.address, focus: true, kind: 'address', value: moved,
    // No amount inside: at the centre of an address it would read as its balance.
    sub: `moved ${exact(moved)}`, inside: flows.complete ? '' : `so far, ${int(flows.resolved)} of ${int(flows.txs)}`, href: addrHref(flows.address),
    detail: `${parts(flows.received, flows.sent) || 'nothing moved'} · fees ${exact(flows.fees)}${progress}`,
  };
}

// `number`, when given, is the row of the table below: the label on a screen too small for names.
function peerNode(c, shared, number) {
  const value = c.received_from + c.sent_to;
  const risk = c.labels.find((l) => RISKY.includes(l.category));
  return {
    id: c.address, address: c.address, label: number ? String(number) : c.labels[0]?.name || c.address, tiny: Boolean(number), kind: 'address',
    value, sub: exact(value), inside: unitShort(value), change: c.change, href: addrHref(c.address), risk: risk?.category,
    cluster: shared.has(c.group) ? c.group : undefined,
    outline: shared.has(c.group) ? c.group : undefined,
    detail: `${parts(c.received_from, c.sent_to)} · ${counted(c.txs, 'transaction')}`,
  };
}

/** A node for sats that have no listed address: drawn quietly and linked nowhere. */
const placeholder = (id, label, short, received, sent, what) => ({
  id, label, short, quiet: true, value: received + sent, sub: exact(received + sent), inside: unitShort(received + sent),
  detail: `${parts(received, sent)} · ${what}`, received, sent,
});

function placeholders(flows) {
  const { others, coinbase, unattributed, filtered = { count: 0, received_from: 0, sent_to: 0 } } = flows;
  return [
    placeholder(FILTERED, `${int(filtered.count)} filtered out`, `−${int(filtered.count)}`, filtered.received_from, filtered.sent_to,
      'hidden by your filters, summed'),
    placeholder(OTHERS, `${int(others.count)} others`, `+${int(others.count)}`, others.received_from, others.sent_to,
      'smaller counterparties, summed'),
    placeholder(COINBASE, 'Mined', ['Mi-\nned'], coinbase, 0, 'newly created coins'),
    placeholder(UNSEEN_IN, 'Unattributed', UNSEEN_FORMS, unattributed.received, 0, 'coinjoins and scripts without an address'),
    placeholder(UNSEEN_OUT, 'Unattributed', UNSEEN_FORMS, 0, unattributed.sent, 'coinjoins and scripts without an address'),
  ].filter((p) => p.value > 0);
}

/** The payments between the focus node and `id`. */
function payments(focus, id, received, sent, change) {
  const links = [];
  if (received) links.push({ source: id, target: focus, value: received });
  if (sent) links.push({ source: focus, target: id, value: sent, change });
  return links;
}

/** A chain through every group: enough to show who belongs together. */
const sharedLinks = (shared) => [...shared.values()].flatMap((members) => members.slice(1)
  .map((target, i) => ({ source: members[i], target, value: 0, cospend: true, key: 'shared' })));

/** `flows` as `{nodes, links}` for `createBubbleMap` and its `update`. An optional
 *  `filtered: {count, received_from, sent_to}` sums what a page's own filters left out. A
 *  counterparty equal to the address itself is ignored: the focus node is never drawn twice.
 *  `numbers` (address -> table row number) labels the bubbles by number. */
export function flowsToGraph(flows, numbers) {
  const peers = flows.counterparties.filter((c) => c.address !== flows.address);
  const shared = sharedGroups(peers);
  const extra = placeholders(flows);
  const focus = flows.address;
  return {
    nodes: [focusNode(flows), ...peers.map((c) => peerNode(c, shared, numbers?.get(c.address))),
      ...extra.map(({ received, sent, ...node }) => node)],
    links: [
      ...peers.flatMap((c) => payments(focus, c.address, c.received_from, c.sent_to, c.change)),
      ...extra.flatMap((p) => payments(focus, p.id, p.received, p.sent, false)),
      ...sharedLinks(shared),
    ],
  };
}

/** Multi-hop wallet graph built from `hopMap` (`Map<address, { depth, flows }>`). Applies
 *  direction/min/hideChange filters at every hop, deduplicates directed payment edges across
 *  overlapping wallet views, and returns `{ nodes, links, peers }`. */
export function multiHopFlowsToGraph(rootAddress, hopMap, { dir = 'both', min = 0, hideChange = false, numbers } = {}) {
  const rootEntry = hopMap.get(rootAddress);
  if (!rootEntry) return { nodes: [], links: [], peers: [] };
  const rootView = filterFlows(rootEntry.flows, { dir, min, hideChange });
  const rootPeers = rootView.counterparties.filter((c) => c.address !== rootAddress);
  const shared = sharedGroups(rootPeers);

  const peerByAddr = new Map();
  const edgeByKey = new Map();

  const touchPeer = (c, hop) => {
    const existing = peerByAddr.get(c.address);
    if (!existing) {
      peerByAddr.set(c.address, {
        ...c,
        hop,
        labels: c.labels || [],
        expanded: hopMap.has(c.address),
      });
      return;
    }
    if (hop < existing.hop) existing.hop = hop;
    if (!existing.labels.length && c.labels?.length) existing.labels = c.labels;
    if (hop === 1) {
      existing.received_from = c.received_from;
      existing.sent_to = c.sent_to;
      existing.txs = c.txs;
      existing.group = c.group;
      existing.change = c.change;
    } else if (existing.hop > 1) {
      existing.received_from = Math.max(existing.received_from, c.received_from);
      existing.sent_to = Math.max(existing.sent_to, c.sent_to);
      existing.txs = Math.max(existing.txs, c.txs);
    }
    existing.first_time = existing.first_time && c.first_time ? Math.min(existing.first_time, c.first_time) : (existing.first_time || c.first_time);
    existing.last_time = Math.max(existing.last_time || 0, c.last_time || 0) || null;
    existing.expanded = hopMap.has(c.address);
  };

  const addEdge = (source, target, value, change) => {
    if (!value || source === target) return;
    const key = `${source}>${target}`;
    const prev = edgeByKey.get(key);
    if (!prev || value > prev.value) edgeByKey.set(key, { source, target, value, change: Boolean(change) });
  };

  // Process hops in ascending depth order so hop-1 root counterparty figures stay authoritative.
  const entries = [...hopMap.entries()].sort((a, b) => a[1].depth - b[1].depth);
  for (const [addr, { depth, flows }] of entries) {
    const view = addr === rootAddress ? rootView : filterFlows(flows, { dir, min, hideChange });
    for (const c of view.counterparties) {
      if (c.address === addr) continue;
      if (c.address !== rootAddress) touchPeer(c, depth + 1);
      if (c.received_from > 0) addEdge(c.address, addr, c.received_from, false);
      if (c.sent_to > 0) addEdge(addr, c.address, c.sent_to, c.change);
    }
  }

  // Compute total volume flowing through each non-root wallet across all discovered edges.
  const volume = new Map();
  for (const l of edgeByKey.values()) {
    volume.set(l.source, (volume.get(l.source) || 0) + l.value);
    volume.set(l.target, (volume.get(l.target) || 0) + l.value);
  }

  const peers = [...peerByAddr.values()];
  const peerNodes = peers.map((c) => {
    const flowVol = volume.get(c.address) || (c.received_from + c.sent_to);
    const risk = c.labels.find((l) => RISKY.includes(l.category));
    const num = c.hop === 1 ? numbers?.get(c.address) : undefined;
    const hopNote = c.hop > 1 ? `hop ${c.hop} · ` : '';
    return {
      id: c.address,
      address: c.address,
      label: num ? String(num) : c.labels[0]?.name || c.address,
      tiny: Boolean(num),
      kind: 'address',
      value: flowVol,
      sub: exact(flowVol),
      inside: unitShort(flowVol),
      change: c.change,
      href: addrHref(c.address),
      risk: risk?.category,
      cluster: c.hop === 1 && shared.has(c.group) ? c.group : undefined,
      outline: c.hop === 1 && shared.has(c.group) ? c.group : undefined,
      detail: `${hopNote}${parts(c.received_from, c.sent_to) || exact(flowVol)} · ${counted(c.txs, 'transaction')}`,
    };
  });

  const extra = placeholders(rootView);
  const links = [
    ...edgeByKey.values(),
    ...extra.flatMap((p) => payments(rootAddress, p.id, p.received, p.sent, false)),
    ...sharedLinks(shared),
  ];

  return {
    nodes: [focusNode(rootView), ...peerNodes, ...extra.map(({ received, sent, ...node }) => node)],
    links,
    peers,
  };
}
