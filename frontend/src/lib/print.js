// Printing a page as a report: the light theme, the rows of virtual lists as real tables (so that
// their heads repeat on every sheet) and a footer saying which chain state the page shows.
import { html } from './html.js';
import { getTip } from './events.js';
import { liveLists, PRINT_ROWS } from './vlist.js';
import { applyTheme } from './prefs.js';
import { int, absTime } from './fmt.js';

/** Parts of the page that fetch what they print only when asked: () => Promise. */
export const printLoaders = new Set();
/** A part that is still waiting for the server after this is printed as it stands. */
const LOAD_LIMIT_MS = 8000;
const made = [];
const relative = new Map();

/** "3 min ago" means nothing on paper: every relative time is written out in UTC. */
function absoluteTimes() {
  for (const el of document.querySelectorAll('#app [data-t]')) {
    relative.set(el, el.textContent);
    el.textContent = absTime(Number(el.dataset.t));
  }
}

/** The row's cells as table cells; shortened transaction ids are written out. */
function tableRow(markup) {
  const source = document.createElement('template');
  source.innerHTML = markup;
  // A row still being loaded is a placeholder without any link.
  if (!source.content.querySelector('a')) return null;
  const cells = [...source.content.firstElementChild.children];
  const row = document.createElement('tr');
  for (const cell of cells) {
    const td = row.insertCell();
    td.className = cell.className;
    // A cell that is itself the link is kept as one.
    td.innerHTML = cell.tagName === 'A' ? cell.outerHTML : cell.innerHTML;
    for (const a of td.querySelectorAll('a[href^="/tx/"]')) a.firstChild.textContent = a.getAttribute('href').slice('/tx/'.length);
  }
  return row;
}

function headRow(head) {
  const row = document.createElement('tr');
  for (const cell of head.children) {
    const th = row.appendChild(document.createElement('th'));
    th.className = cell.className;
    th.textContent = cell.textContent;
  }
  return row;
}

/** A table of the list's loaded rows, placed after it; a note says when some are missing. */
function tabulate(list) {
  const head = list.host.previousElementSibling;
  if (!head?.classList.contains('vh') || !list.host.offsetParent) return;
  const table = document.createElement('table');
  table.className = 'print-only print-t';
  table.createTHead().appendChild(headRow(head));
  const body = table.createTBody();
  for (let i = 0; i < Math.min(list.total, PRINT_ROWS); i++) {
    const row = tableRow(list.row(i).s);
    if (!row) break;
    body.appendChild(row);
  }
  list.host.after(table);
  made.push(table);
  if (body.rows.length === list.total) return;
  const note = html`<p class="print-only src">The first ${int(body.rows.length)} of ${int(list.total)} rows are printed; the CSV export has all of them.</p>`;
  table.insertAdjacentHTML('afterend', note.s);
  made.push(table.nextElementSibling);
}

function footer() {
  const tip = getTip();
  const state = tip.height ? html`Source node at block ${int(tip.height)} ${tip.hash}, mined ${absTime(tip.time)}.` : html`Source node height unknown.`;
  const box = document.createElement('div');
  box.className = 'print-only print-foot';
  box.innerHTML = html`<p>Abyss. ${state} Printed ${absTime(Date.now() / 1000)}.</p><p>${location.href}</p>`.s;
  document.getElementById('app').appendChild(box);
  made.push(box);
}

function prepare() {
  restore();
  document.documentElement.dataset.theme = 'light';
  liveLists.forEach(tabulate);
  footer();
  absoluteTimes();
}

function restore() {
  made.splice(0).forEach((el) => el.remove());
  relative.forEach((text, el) => { el.textContent = text; });
  relative.clear();
}

const frame = () => new Promise((done) => { requestAnimationFrame(done); });

/** Loads what the lists still lack, gives the charts two frames to redraw light, then prints. */
async function printPage() {
  document.querySelectorAll('details.menu[open]').forEach((m) => { m.open = false; });
  const loads = [...liveLists].map((list) => list.loadForPrint?.()).concat([...printLoaders].map((load) => load()));
  await Promise.race([Promise.all(loads), new Promise((done) => { setTimeout(done, LOAD_LIMIT_MS); })]);
  document.documentElement.dataset.theme = 'light';
  await frame();
  await frame();
  window.print();
}

addEventListener('beforeprint', prepare);
addEventListener('afterprint', () => { restore(); applyTheme(); });
document.addEventListener('click', (ev) => { if (ev.target.closest('[data-print]')) printPage(); });
