// /status: what is wrong, in words, and the diagnostics an operator can pass on.
import * as f from '../lib/fmt.js';

/** No block for this long is worth a second look (the target is one per 10 minutes). */
const QUIET_TIP_S = 7200;
/** The address index is one block behind for a few seconds after every block. */
const INDEX_GRACE_S = 60;

export const SOURCES = [['rpc', 'Node RPC'], ['p2p', 'Node P2P'], ['electrs_db', 'Address index']];

const blocks = (n) => `${f.int(n)} block${n === 1 ? '' : 's'}`;
export const entries = (n) => `${f.int(n)} ${n === 1 ? 'entry' : 'entries'}`;
const behind = (c, tip) => (c.height == null ? 0 : Math.max(0, tip.height - c.height));

const DOWN = {
  rpc: 'The node’s RPC is not answering: new blocks and transactions cannot be read, so figures may be out of date.',
  electrs_db: 'The address index is not available: address balances and histories cannot be answered.',
  p2p: 'The node’s P2P connection is down: new blocks and transactions may arrive late.',
};
const LAGS = {
  rpc: (n) => `The node is ${blocks(n)} behind the chain tip Abyss knows: confirmations may be wrong.`,
  electrs_db: (n) => `The address index is ${blocks(n)} behind: balances may miss the newest transactions.`,
  p2p: () => '',
};

/** Since when the address index has been one block behind at its height; null when it is not. */
export function lateIndex(health, tip, previous, now = Date.now() / 1000) {
  const c = health.electrs_db;
  if (!c.ok || behind(c, tip) !== 1) return null;
  return previous?.height === c.height ? previous : { height: c.height, at: now };
}

const justBehind = (key, lag, late, now) => key === 'electrs_db' && lag === 1 && !(late && now - late.at >= INDEX_GRACE_S);

/** Every problem, most severe first, each saying what it means for the figures.
 *  `late` is lateIndex()'s answer. */
export function problems(health, tip, labels, late = null, now = Date.now() / 1000) {
  const out = [];
  for (const key of ['rpc', 'electrs_db', 'p2p']) {
    const c = health[key];
    const lag = behind(c, tip);
    if (!c.ok) out.push(DOWN[key]);
    else if (lag && LAGS[key](lag) && !justBehind(key, lag, late, now)) out.push(LAGS[key](lag));
  }
  const quiet = now - tip.time;
  if (quiet > QUIET_TIP_S) out.push(`No new block for ${f.duration(quiet)}: unless the network is unusually slow, the node is not in step with it.`);
  const faulty = (labels || []).filter((x) => x.errors?.length).length;
  if (faulty) out.push(`${faulty === 1 ? '1 label set has' : `${faulty} label sets have`} errors: some addresses may be missing their labels.`);
  return out;
}

export function sourceRows(health, tip) {
  const rows = SOURCES.map(([key, name]) => {
    const c = health[key];
    return { name, ok: c.ok, height: c.height, lag: c.height == null ? undefined : behind(c, tip), latency: c.latency_ms, detail: c.detail };
  });
  const store = `${entries(health.store_entries)}, ${f.bytes(health.store_bytes)}`;
  // Nothing checks the store: it has figures, but no state.
  return [...rows, { name: 'Store', detail: store }];
}

const PRIVATE = [
  [/\b[a-z][a-z0-9+.-]*:\/\/\S+/gi, '<url>'],
  [/(^|[\s"'=(:])(~|\.{0,2})\/[^\s"',)]+/g, '$1<path>'],
  [/\b[0-9a-f]{64}\b/gi, '<hash>'],
  [/\b(bc1[a-z0-9]{8,87}|[13][a-km-zA-HJ-NP-Z1-9]{25,34})\b/gi, '<address>'],
  [/\b\d{1,3}(\.\d{1,3}){3}(:\d+)?\b/g, '<ip>'],
  [/\[[0-9a-f:.]+(%\w+)?\](:\d+)?|\b([0-9a-f]{0,4}:){3,}[0-9a-f]{0,4}/gi, '<ip>'],
  [/\b[a-z0-9-]+(\.[a-z0-9-]+)+:\d+\b/gi, '<host>'],
];

/** An error text without paths, URLs, addresses, hashes, host names or IP addresses. */
export const scrub = (text) => PRIVATE.reduce((out, [re, by]) => out.replace(re, by), String(text));

const scrubbed = (c) => (c.detail == null ? c : { ...c, detail: scrub(c.detail) });

/** One JSON with nothing private: label sets are counted, never named. */
export function diagnostics(s) {
  const health = { ...s.health };
  for (const [key] of SOURCES) health[key] = scrubbed(health[key]);
  const labels = s.labels && {
    sets: s.labels.length,
    addresses: s.labels.reduce((sum, x) => sum + x.addresses, 0),
    skipped: s.labels.reduce((sum, x) => sum + x.skipped, 0),
  };
  return JSON.stringify({
    generated_at: new Date().toISOString(), problems: problems(s.health, s.tip, s.labels, s.late), tip: s.tip, health, stats: s.stats,
    labels, mempool_recording_since: s.since ?? undefined, blocks_with_statistics: s.coverage, blocks_audited: s.audited ?? undefined,
  }, null, 2);
}
