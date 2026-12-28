// /mempool: the newest replacements (RBF) with the old and the new fee rate.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { panel, txLink, mountTable, loadingState, errorState } from '../lib/ui.js';
import { exportMenu } from '../lib/frame.js';

const URL = '/api/mempool/replacements?limit=25';
const ID_CHARS = 6;
const FIRST_ROWS = 10;
const KEPT_DAYS = 7;
const DAY_S = 86400;
/** A record this close to seven days old is a full one: it is pruned as it goes. */
const SLACK_S = 3600;

const MINED_CONFLICT = 'A miner confirmed a lower-fee conflicting transaction';
const NON_RBF = 'The replaced transaction did not signal BIP 125';

/** What the record covers, `since` being the time from which it is complete. */
export function coverage(since, now = Date.now() / 1000, hasOlder = false) {
  if (now - since >= KEPT_DAYS * DAY_S - SLACK_S) return { note: `kept for ${KEPT_DAYS} days`, none: `in the last ${KEPT_DAYS} days` };
  const full = f.absTime(since);
  const today = full.slice(0, 10) === f.absTime(now).slice(0, 10);
  const from = `${today ? full.slice(11, 16) : full.slice(0, 16)} UTC`;
  const note = hasOlder ? `complete since ${from} (earlier kept across restart)` : `recorded since ${from}`;
  return { note, none: `since ${from}` };
}

function badges(r) {
  const conflict = r.new.state === 'mined' && r.new.fee_rate < r.old.fee_rate
    ? html` <span class="badge warn" title="${MINED_CONFLICT}">mined conflict</span>` : '';
  const nonRbf = r.old.signalled === false
    ? html` <span class="badge" title="${NON_RBF}">non-RBF</span>` : '';
  return html`${conflict}${nonRbf}`;
}

const columns = () => [
  { key: 'at', label: 'When', cell: (r) => f.time(r.at) },
  { key: 'old', label: 'Replaced', cell: (r) => txLink(r.old.txid, ID_CHARS) },
  { key: 'new', label: 'By', cell: (r) => html`${txLink(r.new.txid, ID_CHARS)}${badges(r)}` },
  { key: 'was', label: 'Old rate (sat/vB)', num: true, cell: (r) => f.rate(r.old.fee_rate) },
  { key: 'now', label: 'New rate (sat/vB)', num: true, cell: (r) => f.rate(r.new.fee_rate) },
  { key: 'fee', label: `New fee (${f.unitLabel()})`, num: true, cell: (r) => f.amount(r.new.fee) },
];

/** The panel, empty until mountReplacements fills it. */
export const replacements = () => panel({
  title: 'Newest replacements', unit: html`<span id="mr-since"></span>`, how: 'method-versions', id: 'mr-panel',
  controls: exportMenu([{ kind: 'csv', href: '/api/mempool/replacements.csv', filename: 'replacements.csv' }]),
  body: html`<div id="mr-table">${loadingState()}</div><button type="button" class="btn" id="mr-more" hidden></button>`,
});

/** mountReplacements(root, signal) -> { refresh, destroy } */
export function mountReplacements(root, signal) {
  const box = root.querySelector('#mr-table');
  const more = root.querySelector('#mr-more');
  let table = null;
  let rows = [];
  let all = false;
  const shown = () => (all ? rows : rows.slice(0, FIRST_ROWS));
  const offer = () => {
    more.hidden = all || rows.length <= FIRST_ROWS;
    more.textContent = `Show all ${f.int(rows.length)}`;
  };
  more.addEventListener('click', () => { all = true; offer(); table.update(shown()); });
  function show({ note, none }) {
    root.querySelector('#mr-since').textContent = note;
    if (table) table.update(shown());
    else table = mountTable(box, { columns: columns(), rows: shown(), empty: `No replacement seen ${none}.` });
  }
  async function refresh() {
    try {
      const answer = await api.get(URL, { signal, force: true });
      rows = answer.replacements;
      offer();
      show(coverage(answer.since, Date.now() / 1000, rows.some((r) => r.at < answer.since)));
    } catch (e) {
      if (e.name === 'AbortError' || table) return;
      box.innerHTML = errorState({ error: e }).s;
    }
  }
  refresh();
  return { refresh, destroy: () => table?.destroy() };
}
