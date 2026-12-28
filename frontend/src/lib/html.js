// Escaped tagged-template helper. Every interpolated value is HTML-escaped
// unless it is the product of html`` or raw().
const ESC = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
const NEEDS = /[&<>"']/;
const NEEDS_G = /[&<>"']/g;

class Safe {
  constructor(s) { this.s = s; }
  toString() { return this.s; }
}

export const raw = (s) => new Safe(String(s));
export const empty = new Safe('');

export function esc(v) {
  if (v == null || v === false) return '';
  if (v instanceof Safe) return v.s;
  if (Array.isArray(v)) {
    let out = '';
    for (const x of v) out += esc(x);
    return out;
  }
  const s = String(v);
  return NEEDS.test(s) ? s.replace(NEEDS_G, (c) => ESC[c]) : s;
}

export function html(strings, ...vals) {
  let out = strings[0];
  for (let i = 0; i < vals.length; i++) out += esc(vals[i]) + strings[i + 1];
  return new Safe(out);
}
