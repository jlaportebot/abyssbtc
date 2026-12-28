// The wallet's addresses as bubbles, sized by what they hold. A click opens the address in a new
// tab, so that this page and its key stay.
import * as f from '../lib/fmt.js';
import { addrHref, emptyState, layingOut } from '../lib/ui.js';
import { unitShort } from '../lib/mapside.js';

/** A selection this soon after a pointer let go was made by it, not by the keyboard. */
const CLICK_MS = 600;
const HEIGHT = 300;
const EMPTY_HEIGHT = 140;

const node = (x) => {
  // No `address` field: the label is an amount, and no piece of the address may stand in for it.
  const label = unitShort(x.balance);
  return {
    id: x.address, kind: 'address', label, short: f.shortValues(label), inside: `${x.chain} ${x.index}`,
    sub: `${x.chain} ${x.index}`, value: x.balance, group: x.chain === 'receive' ? 'Receive' : 'Change', href: addrHref(x.address),
    detail: `${x.chain} ${x.index} · ${f.exact(x.balance)}`, snug: true, tiny: true,
  };
};

/** { update(addresses), show(visible), destroy() }; the map is loaded when first shown. */
export function walletMap(el) {
  let rows = [];
  let map = null;
  let loading = false;
  let visible = false;
  let released = 0;
  let gone = false;
  let shown = '';
  const release = () => { released = performance.now(); };
  el.addEventListener('pointerup', release);
  const select = (n) => { if (n && performance.now() - released < CLICK_MS) window.open(n.href, '_blank', 'noopener'); };

  async function create() {
    loading = true;
    el.innerHTML = layingOut(rows.length).s;
    try {
      const { createBubbleMap } = await import('../graph/bubblemap.js');
      if (gone || !rows.length) return;
      el.innerHTML = '';
      map = createBubbleMap(el, { nodes: rows.map(node), links: [], mode: 'bubble', direction: false, areaLabel: 'balance', ariaLabel: 'Addresses of the wallet, one bubble each', onSelect: select });
      el.walletMap = map;
    } catch (e) {
      el.innerHTML = emptyState({ title: 'The picture could not be loaded', hint: e.message, height: HEIGHT }).s;
    } finally {
      loading = false;
    }
  }

  function paint() {
    const next = JSON.stringify(rows.map((x) => [x.address, x.balance]));
    if (!visible || loading || (map && next === shown)) return;
    shown = next;
    if (!rows.length) {
      map?.destroy();
      map = null;
      el.innerHTML = emptyState({ title: 'No balance to map', hint: 'All used addresses currently hold 0 sats.', height: EMPTY_HEIGHT }).s;
    } else if (map) map.update({ nodes: rows.map(node), links: [] });
    else create();
  }

  return {
    update: (addresses) => { rows = addresses.filter((x) => x.balance > 0); paint(); },
    show: (on) => { visible = on; if (on) paint(); },
    destroy: () => { gone = true; el.removeEventListener('pointerup', release); map?.destroy(); },
  };
}
