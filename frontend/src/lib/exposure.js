// The parts of one side of an Exposure answer (docs/API.md, "Exposure"): labelled categories and
// everything else, each with its share of the side's total.
import { toCsv } from './export.js';

const PERMILLE = 1000;

/** Wording of the unlabelled parts, in the order they are listed. */
export const OTHER_PARTS = [
  ['self', 'This address itself', 'moved between its own outputs'],
  ['coinbase', 'Newly mined', 'reached a block reward'],
  ['coinjoin', 'CoinJoins', 'entered a coinjoin and was not split further'],
  ['exchange_like', 'Exchange-like transactions', 'entered a very large transaction and was not split further'],
  ['unspent', 'Still unspent', 'sits in outputs nobody has spent'],
  ['fees', 'Fees', 'paid to miners'],
  ['frontier', 'Not followed further', 'reached the depth or size limit of this analysis'],
  ['burned', 'Burned', 'sent to outputs that can never be spent'],
  ['errors', 'Could not be read', 'an input value or a transaction was unavailable'],
];

const capital = (word) => word.charAt(0).toUpperCase() + word.slice(1);

/** `value` as a share of `total` in tenths of a percent, plainly rounded. */
export const permille = (value, total) => (total ? Math.round((value * PERMILLE) / total) : 0);

/** The non-empty parts of a side, labelled categories first: {key, label, what, sats, permille, category}. */
export function sideParts(side) {
  const cats = side.categories.map((c) => ({
    key: c.category, category: c.category, label: capital(c.category.replace('_', ' ')), what: 'labelled addresses',
    direct: c.direct, indirect: c.indirect, sats: c.direct + c.indirect,
  }));
  const rest = OTHER_PARTS.map(([key, label, what]) => ({ key, label, what, sats: side.other[key] || 0 }));
  const parts = [...cats, ...rest].filter((p) => p.sats > 0);
  return parts.map((p) => ({ ...p, permille: permille(p.sats, side.total) }));
}

const HEADER = ['direction', 'kind', 'name', 'category', 'source', 'address', 'direct_sats', 'indirect_sats', 'hops', 'example_path'];

/** Everything shown for the answer, one row per entity and per unlabelled part. */
export function exposureCsv(answer) {
  const rows = [];
  for (const dir of ['incoming', 'outgoing']) {
    const side = answer[dir];
    if (!side) continue;
    for (const e of side.entities) {
      rows.push([dir, 'entity', e.label.name, e.label.category, e.label.source, e.address, e.direct, e.indirect, e.hops, e.path.join(' ')]);
    }
    for (const [key, label] of OTHER_PARTS) {
      if (side.other[key]) rows.push([dir, 'unlabelled', label, key, '', '', '', side.other[key], '', '']);
    }
  }
  return toCsv(HEADER, rows);
}
