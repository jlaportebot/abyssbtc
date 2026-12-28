// Finding things by name, the same way on /search and in the command palette.

/** The pools of `/api/pools` whose name holds `q`, at most `limit`. */
export function matchingPools({ pools }, q, limit) {
  const wanted = q.toLowerCase();
  return pools.filter((p) => p.slug && p.name.toLowerCase().includes(wanted)).slice(0, limit);
}
