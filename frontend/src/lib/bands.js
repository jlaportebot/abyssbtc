// Names of the fee-rate bands, for legends.
import { RATE_EDGES, rateBucket } from './txgrid.js';

/** `< 0.1`, `0.1 – 0.2`, `≥ 200`. */
export function bandLabel(b) {
  if (b === 0) return `< ${RATE_EDGES[0]}`;
  if (b === RATE_EDGES.length) return `≥ ${RATE_EDGES[b - 1]}`;
  return `${RATE_EDGES[b - 1]} – ${RATE_EDGES[b]}`;
}

/** The bands that occur among `rates`, ascending: what a legend lists. */
export const bandsOf = (rates) => [...new Set(Array.from(rates, rateBucket))].sort((a, b) => a - b);
