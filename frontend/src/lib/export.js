// Client-side downloads: only what the page is showing.
const QUOTE = /[",\r\n]/;
const FORMULA = /^[=+\-@\t\r]/;
const NUMERIC = /^-?\d+(\.\d+)?$/;

/** Save a Blob or string under `name`. */
export function download(name, data, type = 'text/plain') {
  const url = URL.createObjectURL(data instanceof Blob ? data : new Blob([data], { type }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

function csvCell(v) {
  if (v == null || v !== v) return '';
  let s = String(v);
  // A leading =, +, - or @ makes spreadsheets run text as a formula.
  if (FORMULA.test(s) && !NUMERIC.test(s)) s = `'${s}`;
  return QUOTE.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

/** RFC 4180 CSV with CRLF line ends; `rows` are arrays. */
export const toCsv = (header, rows) => [header, ...rows].map((r) => r.map(csvCell).join(',')).join('\r\n') + '\r\n';

/** One JSON document per line. */
export const toNdjson = (items) => items.map((i) => JSON.stringify(i)).join('\n') + '\n';

/** Download a canvas as PNG, painted over `background` so it is readable anywhere. */
export function downloadCanvas(canvas, name, background) {
  const out = document.createElement('canvas');
  out.width = canvas.width;
  out.height = canvas.height;
  const g = out.getContext('2d');
  g.fillStyle = background;
  g.fillRect(0, 0, out.width, out.height);
  g.drawImage(canvas, 0, 0);
  out.toBlob((blob) => { if (blob) download(name, blob); }, 'image/png');
}
