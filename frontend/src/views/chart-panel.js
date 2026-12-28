// A chart in a panel: title, one line on source and window, CSV and PNG of what is shown.
import { html } from '../lib/html.js';
import { panel } from '../lib/ui.js';
import { exportMenu, mountExport } from '../lib/frame.js';
import { createChart } from '../lib/chart.js';

const swatch = (s) => html`<span><i style="background:var(${s.color || (s.kind === 'bar' ? '--pos' : '--accent')})"></i>${s.label}</span>`;

/** Names the lines of a chart below it. */
function addKey(readout, series) {
  readout.insertAdjacentHTML('afterend', html`<div class="band-legend">${series.map(swatch)}</div>`.s);
}

/** chartPanel({ id: 'm-h', title: 'Fees', unit: 'BTC', controls, cls: 'c6', extra }) */
export function chartPanel({ id, title, unit, controls = '', cls = '', extra = '', how }) {
  return panel({
    title, unit, cls, how, id: `${id}-box`,
    controls: html`${controls}${exportMenu([{ kind: 'csv' }, { kind: 'png' }])}`,
    body: html`<p class="src" id="${id}-src">&nbsp;</p><canvas id="${id}" class="chart"></canvas><span class="readout"></span>${extra}`,
  });
}

/** Creates the chart of a chartPanel(); `file` names the exports. A second canvas in the same
 *  panel names that panel with `inside` and has no exports of its own; `csv` replaces the
 *  chart's CSV where the panel shows more than one chart's figures; `key` adds a colour legend. Returns { chart, note(text), destroy() }. */
export function mountChart(root, id, file, options, { inside, csv, key } = {}) {
  const box = root.querySelector(`#${inside || id}-box`);
  const canvas = box.querySelector(`#${id}`);
  const chart = createChart(canvas, { ...options, readout: canvas.nextElementSibling });
  if (key) addKey(canvas.nextElementSibling, options.series);
  const off = inside ? () => {} : mountExport(box, {
    csv: csv || (() => chart.exportCsv(`${file}.csv`)),
    png: () => chart.exportPng(`${file}.png`),
  });
  return {
    chart,
    note: (text) => { box.querySelector(`#${id}-src`).textContent = text; },
    destroy: () => { off(); chart.destroy(); },
  };
}
