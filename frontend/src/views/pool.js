// /pool/:slug: one pool's shares, its blocks over time, how it compares with all blocks, its
// newest blocks and how it is identified.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import { kpiGrid, panel, kv, dataTable, addrHref, copyBtn, skelBlock, skelRows } from '../lib/ui.js';
import { entityHeader, exportMenu, mountExport } from '../lib/frame.js';
import { download, toCsv, toNdjson } from '../lib/export.js';
import { chartPanel, mountChart } from './chart-panel.js';

const DEFAULT_LIMIT = 25;
const MORE_LIMIT = 100;
const DAY_S = 86400;
const WEEK = 1008;
const MATCH_GOOD = 98;
const MATCH_MID = 90;

const winFor = (pool, n) => pool.windows.find((x) => x.window === n) || { blocks: 0, share: 0 };
const percent = (v) => `${v.toFixed(1)} %`;

function kpis(pool, net) {
  const share = (n, label) => ({ label: `Share, ${label}`, value: percent(winFor(pool, n).share), sub: `${f.int(winFor(pool, n).blocks)} blocks` });
  const week = winFor(pool, WEEK).share;
  return kpiGrid([
    share(144, '1 day'), share(WEEK, '1 week'), share(4032, '4 weeks'),
    { label: 'Est. hashrate, 1 week', value: week ? f.hashrate((week / 100) * net.hashrate.week) : '–', sub: 'from blocks found' },
    { label: 'Audit match, 1 week', value: pool.avg_match_rate == null ? '–' : percent(pool.avg_match_rate),
      sub: pool.audited_blocks ? `mean over ${f.int(pool.audited_blocks)} audited blocks in 1 week` : 'none audited yet' },
  ]);
}

/** The pool's figures against all counted blocks of the same window. */
export function comparison(all, slug) {
  const sum = (pick) => all.pools.reduce((total, p) => total + pick(p), 0);
  const blocks = all.blocks || 1;
  const network = {
    rate: sum((p) => p.avg_fee_rate * p.blocks) / blocks,
    fees: sum((p) => p.fees) / blocks,
    empty: (sum((p) => p.empty_blocks) / blocks) * 100,
  };
  const p = all.pools.find((x) => x.slug === slug);
  const pool = p ? { rate: p.avg_fee_rate, fees: p.fees / p.blocks, empty: (p.empty_blocks / p.blocks) * 100 } : null;
  return { network, pool };
}

function comparePanel(all, slug) {
  const { pool, network } = comparison(all, slug);
  const cells = (label, pick, show) => html`<tr><td>${label}</td><td class="r num">${pool ? show(pick(pool)) : '–'}</td><td class="r num">${show(pick(network))}</td></tr>`;
  return panel({ title: 'Against all blocks', unit: 'last 1,008', cls: 'c5', body: html`<table class="t" id="pool-compare">
    <thead><tr><th>Per block</th><th class="r">This pool</th><th class="r">All</th></tr></thead><tbody>
    ${cells('Avg fee rate, sat/vB', (x) => x.rate, f.rate)}
    ${cells(`Fees, ${f.unitLabel()}`, (x) => Math.round(x.fees), f.amount)}
    ${cells('Empty blocks', (x) => x.empty, percent)}</tbody></table>` });
}

const ZERO_MATCH = '0.0% — mined block differed from projected template, e.g. right after restart or out-of-band txs';

function matchCell(b) {
  if (b.match_rate == null) return html`<span class="faint">–</span>`;
  const cls = b.match_rate >= MATCH_GOOD ? 'm-good' : b.match_rate >= MATCH_MID ? 'm-mid' : 'm-bad';
  return b.match_rate === 0
    ? html`<span class="${cls}" title="${ZERO_MATCH}">${percent(b.match_rate)}</span>`
    : html`<span class="${cls}">${percent(b.match_rate)}</span>`;
}

const column = (key, label, value, cell, extra = {}) => ({ key, label, value, cell, num: true, ...extra });
const BLOCK_COLUMNS = () => [
  column('height', 'Height', null, (b) => html`<a href="/block/${b.height}">${f.int(b.height)}</a>`, { num: false }),
  column('time', 'Age', null, (b) => f.time(b.time)),
  column('txs', 'Txs', null, (b) => html`${f.int(b.tx_count)}${b.tx_count === 1 ? html` <span class="badge empty">empty</span>` : ''}`),
  column('fees', `Fees (${f.unitLabel()})`, null, (b) => f.amount(b.fees)),
  column('rate', 'Avg sat/vB', null, (b) => f.avgRate(b.avg_fee_rate, b.tx_count === 1)),
  column('match', 'Audit match', null, matchCell),
];

function blocksPanel(pool, limit) {
  const more = limit < MORE_LIMIT ? html`<button class="btn" type="button" data-limit="${MORE_LIMIT}">Show ${MORE_LIMIT}</button>` : '';
  return panel({ title: 'Newest blocks', cls: 'c12', id: 'pool-blocks-box',
    controls: html`<span class="dim">newest ${f.int(pool.blocks.length)}</span>${more}${exportMenu([{ kind: 'csv' }, { kind: 'json' }, { kind: 'ndjson' }])}`,
    body: html`<div id="pool-blocks">${dataTable({ columns: BLOCK_COLUMNS(), rows: pool.blocks, empty: 'No block in the last 4 weeks' })}</div>` });
}

function identity(pool) {
  const site = pool.link && /^https?:\/\//.test(pool.link)
    ? html`<a href="${pool.link}" rel="noopener noreferrer" target="_blank">${new URL(pool.link).hostname}</a>` : null;
  const tags = pool.tags.length ? html`${pool.tags.map((t) => html`<code class="tag">${t}</code> `)}` : null;
  const addresses = pool.addresses.length
    ? html`${pool.addresses.map((a) => html`<div><a class="mono" href="${addrHref(a)}">${a}</a> ${copyBtn(a)}</div>`)}` : null;
  return panel({ title: 'How blocks are recognised', cls: 'c12',
    body: html`<p class="src">A block is this pool's when its coinbase pays one of these addresses or carries one of these tags.</p>
      ${kv([['Website', site, { wide: true }], ['Coinbase tags', tags, { wide: true }], ['Payout addresses', addresses, { wide: true }]])}` });
}

const CSV_HEADER = ['height', 'time', 'time_utc', 'tx_count', 'fees_sats', 'avg_fee_rate_sat_vb', 'match_rate_pct'];
const csvRow = (b) => [b.height, b.time, new Date(b.time * 1000).toISOString(), b.tx_count, b.fees, b.avg_fee_rate, b.match_rate];

function exports(pool) {
  const name = `pool-${pool.slug}-blocks`;
  return {
    csv: () => download(`${name}.csv`, toCsv(CSV_HEADER, pool.blocks.map(csvRow)), 'text/csv'),
    json: () => download(`${name}.json`, JSON.stringify(pool, null, 2), 'application/json'),
    ndjson: () => download(`${name}.ndjson`, toNdjson(pool.blocks), 'application/x-ndjson'),
  };
}

function daysChart(root, pool) {
  const chart = mountChart(root, 'pool-days', `pool-${pool.slug}-days`, {
    y: { zero: true, fmt: (v) => String(Math.round(v)) },
    series: [{ label: 'blocks', kind: 'bar' }],
    extraReadout: (i) => {
      const d = pool.days[i];
      return d && d.total ? `of ${f.int(d.total)} that day (${percent((d.blocks / d.total) * 100)})` : '';
    },
  });
  chart.chart.setData(pool.days.map((d) => d.day * DAY_S), [pool.days.map((d) => d.blocks)]);
  chart.note('Blocks found per UTC day; the first and last day are usually part days.');
  return chart;
}

export default {
  urls: ([slug], q) => ({
    pool: `/api/pool/${encodeURIComponent(slug)}?limit=${Number(q.get('limit')) || DEFAULT_LIMIT}`,
    net: '/api/network',
    all: `/api/pools?blocks=${WEEK}`,
  }),
  title: (d) => d.pool.name,
  skeleton: () => html`<div class="skel-page">${skelBlock(34)}${skelBlock(70)}${skelBlock(280)}${skelRows(8)}</div>`,
  render: ({ pool, net, all }, _p, { query }) => html`${entityHeader({
    type: 'Pool', id: pool.name, chips: '', status: '', actions: html`<a class="btn" href="/pools">All pools</a>`,
  })}${kpis(pool, net)}
    <div class="cols">${chartPanel({ id: 'pool-days', title: 'Blocks over time', cls: 'c7' })}${comparePanel(all, pool.slug)}
    ${blocksPanel(pool, Number(query.get('limit')) || DEFAULT_LIMIT)}${identity(pool)}</div>`,
  mount(root, { pool }, [slug], { navigate }) {
    const chart = daysChart(root, pool);
    const box = root.querySelector('#pool-blocks-box');
    const off = mountExport(box, exports(pool));
    const more = (ev) => { if (ev.target.closest('[data-limit]')) navigate(`/pool/${slug}?limit=${MORE_LIMIT}`); };
    box.addEventListener('click', more);
    return () => { off(); box.removeEventListener('click', more); chart.destroy(); };
  },
};
