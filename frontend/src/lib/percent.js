/** `12.3 %`; a small part that is not nothing reads `<0.1 %`, an empty whole a dash. */
export function share(part, whole) {
  if (part == null || !whole) return '–';
  const pct = (part / whole) * 100;
  if (pct > 0 && pct < 0.05) return '<0.1 %';
  return `${pct.toFixed(1)} %`;
}
