// Client-side routing of unambiguous search input.
const HEIGHT = /^\d{1,7}$/;
const HEX64 = /^[0-9a-fA-F]{64}$/;
const BLOCK_ZEROS = /^0{8}/;
const ADDRESS = /^(bc1[0-9a-z]{11,87}|[13][1-9A-HJ-NP-Za-km-z]{25,34})$/i;
const BASE58 = /^[13][1-9A-HJ-NP-Za-km-z]{25,34}$/;
const BECH32 = /^bc1[0-9a-z]{11,87}$/i;

/** Returns a path, or null when the server must decide. */
export function detect(q) {
  const s = q.trim();
  if (HEIGHT.test(s)) return `/block/${s}`;
  if (HEX64.test(s)) return BLOCK_ZEROS.test(s) ? null : `/tx/${s.toLowerCase()}`;
  if (BASE58.test(s) || (BECH32.test(s) && ADDRESS.test(s))) {
    return `/address/${encodeURIComponent(BECH32.test(s) ? s.toLowerCase() : s)}`;
  }
  return null;
}
