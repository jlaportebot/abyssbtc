// /network: the chain's figures now, their history, and the recent blocks.
import { html } from '../lib/html.js';
import * as f from '../lib/fmt.js';
import * as api from '../lib/api.js';
import { kpiGrid, bar, skelBlock } from '../lib/ui.js';
import { onVisible } from '../lib/visible.js';
import { chain, mountChain } from './network-chain.js';
import { recent, mountRecent } from './network-blocks.js';
import { coins, mountCoins } from './network-profile.js';

const REFRESH_MIN_MS = 4000;
const EPOCH_BLOCKS = 2016;
const SATS_PER_BTC = 1e8;
const URLS = { net: '/api/network', epochs: '/api/network/epochs', days: '/api/network/days' };

const date = (t) => f.absTime(t).slice(0, 10);
const btc = (sats) => String(sats / SATS_PER_BTC);
const whole = (sats) => f.int(Math.round(sats / SATS_PER_BTC));

function retarget(e) {
  const change = e.difficulty_change;
  return {
    id: 'n-retarget',
    label: 'Next retarget, estimated',
    value: change == null ? '–' : html`<span class="${change >= 0 ? 'pos' : 'neg'}">${f.pctSigned(change)}</span>`,
    sub: html`in ${f.int(e.blocks_left)} blocks, ${date(e.retarget_eta)} ${bar(e.blocks_mined / EPOCH_BLOCKS)}`,
  };
}

function kpis(net) {
  const h = net.halving;
  return html`<div id="n-kpi" class="netkpi">${kpiGrid([
    { id: 'n-hash', label: 'Hashrate, 1 day', value: f.hashrate(net.hashrate.day), sub: `week ${f.hashrate(net.hashrate.week)} · month ${f.hashrate(net.hashrate.month)}` },
    { id: 'n-diff', label: 'Difficulty', value: f.difficulty(net.difficulty), sub: `epoch ${f.int(net.epoch.index)}` },
    { id: 'n-btime', label: 'Block time, 1 day', value: f.duration(net.block_time.day), sub: `week ${f.duration(net.block_time.week)}` },
    retarget(net.epoch),
    { id: 'n-halving', label: 'Halving, estimated', value: date(h.eta), sub: `in ${f.int(h.blocks_left)} blocks · subsidy ${btc(h.subsidy)} → ${btc(h.next_subsidy)} BTC` },
    { id: 'n-supply', label: 'Supply issued', value: f.dec2((net.supply.issued / net.supply.max) * 100), unit: '%', sub: `${whole(net.supply.issued)} of ${whole(net.supply.max)} BTC` },
  ])}</div>`;
}

async function refresh(s) {
  s.fetchedAt = performance.now();
  try {
    const get = (url) => api.get(url, { signal: s.signal, force: true });
    const [net, epochs, days] = await Promise.all([get(URLS.net), get(URLS.epochs), get(URLS.days)]);
    s.root.querySelector('#n-kpi').outerHTML = kpis(net).s;
    s.chain.update(epochs, days);
    s.recent.update(net.height);
    s.coins.update(net.height);
  } catch (e) {
    if (e.name !== 'AbortError') console.warn('network refresh', e.message);
  }
}

export default {
  urls: () => URLS,
  title: () => 'Network',
  skeleton: () => html`<div class="skel-page">${skelBlock(90)}${skelBlock(330)}${skelBlock(330)}</div>`,
  render: ({ net }) => html`<header class="eh"><h1>Network</h1></header>${kpis(net)}${chain()}${recent()}${coins()}`,
  mount(root, { net, epochs, days }, _p, ctx) {
    const s = { root, signal: ctx.signal, fetchedAt: performance.now() };
    s.chain = mountChain(root, epochs, days);
    s.coins = mountCoins(root, net.height, ctx.signal);
    s.recent = mountRecent(root, net.height, ctx.signal, s.coins.show);
    const off = onVisible('block', () => { if (performance.now() - s.fetchedAt > REFRESH_MIN_MS) refresh(s); });
    return () => { off(); s.chain.destroy(); s.recent.destroy(); s.coins.destroy(); };
  },
};
