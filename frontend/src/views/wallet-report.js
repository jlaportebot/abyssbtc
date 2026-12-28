// The report of one wallet: the frame, and every part repainted from the newest answer.
import { mountExport, mountTabs } from '../lib/frame.js';
import { balanceChart, emptyReport, frame, paintFigures, unused } from './wallet-result.js';
import { walletTables } from './wallet-tables.js';
import { walletMap } from './wallet-map.js';

/** Links open in a new tab, so that the page and its key stay. */
function keepPage(ev) {
  const a = ev.target.closest('a[href^="/"]');
  if (a) { a.target = '_blank'; a.rel = 'noopener'; }
}

/** The figures, chart, chains and tabs; `{ update(answer), destroy() }`. */
function fullReport(host, { tab, check, past }) {
  host.innerHTML = frame(tab).s;
  const q = (s) => host.querySelector(s);
  const chart = balanceChart(q('#wl-chart'));
  const tables = walletTables(host, check);
  const map = walletMap(q('#wl-map'));
  const offs = [
    mountTabs(host, (id) => map.show(id === 'map')),
    mountExport(host, { 'chart-png': chart.png, 'chart-csv': chart.csv }),
  ];
  map.show(tab === 'map');
  return {
    update(a) { paintFigures(host, a, past); chart.update(a); tables.update(a); map.update(a.addresses); },
    destroy() {
      offs.forEach((off) => off());
      chart.destroy(); tables.destroy(); map.destroy();
      host.innerHTML = '';
    },
  };
}

/** A line about the request, with a way to stop it when `stop` is given. */
function say(host, text, stop) {
  const at = host.querySelector('#wl-status');
  if (!at) return;
  at.textContent = text;
  if (!stop) return;
  at.insertAdjacentHTML('beforeend', ' <button type="button" class="btn" id="wl-stop">Stop</button>');
  at.querySelector('#wl-stop').addEventListener('click', stop);
}

/** `{ update(answer), status(text, stop), destroy() }` in `host`. `check` (and what it has looked up) outlives it. */
export function mountReport(host, options) {
  let full = fullReport(host, options);
  const { onScript, past } = options;
  const script = (ev) => { const b = ev.target.closest('[data-script]'); if (b) onScript(b.dataset.script); };
  host.addEventListener('click', keepPage);
  host.addEventListener('click', script);
  const drop = () => { full?.destroy(); full = null; };
  return {
    update(a) {
      if (!unused(a)) { full.update(a); return; }
      drop();
      host.innerHTML = emptyReport(a, past).s;
    },
    status: (text, stop) => say(host, text, stop),
    destroy() {
      host.removeEventListener('click', keepPage);
      host.removeEventListener('click', script);
      drop();
      host.innerHTML = '';
    },
  };
}
