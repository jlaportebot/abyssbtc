// The block audit as files: what was projected and not mined, and mined and not projected.
import { exactRate } from '../lib/abtx.js';
import { download, toCsv } from '../lib/export.js';

const HEADER = ['list', 'position', 'txid', 'fee_rate_sat_vb', 'vsize_vb', 'unseen'];

/** The mined transactions the projection did not have, read from the block's transaction list. */
function notProjected(audit, abtx) {
  const unseen = new Set(audit.unseen);
  return audit.not_projected.map((position) => ({
    position, txid: abtx.txidHex(position), fee_rate_sat_vb: exactRate(abtx.rate[position]),
    vsize_vb: abtx.vsize[position], unseen: unseen.has(position),
  }));
}

/** One row per transaction of either list; a missed one has no place in the block. */
function csvOf(audit, mined) {
  const missed = audit.missing.map((m) => ['projected_not_mined', '', m.txid, m.fee_rate, m.vsize, '']);
  const extra = mined.map((t) => ['mined_not_projected', t.position, t.txid, t.fee_rate_sat_vb, t.vsize_vb, t.unseen]);
  return toCsv(HEADER, [...missed, ...extra]);
}

/** Download the audit of block `height` as `kind` (csv or json). */
export function exportAudit(kind, height, audit, abtx) {
  const mined = notProjected(audit, abtx);
  const name = `block-${height}-audit.${kind}`;
  if (kind === 'csv') download(name, csvOf(audit, mined), 'text/csv');
  else download(name, JSON.stringify({ ...audit, not_projected_txs: mined }, null, 2), 'application/json');
}
