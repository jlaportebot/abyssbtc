// The Visual view of /transfers: one bubble per transfer, sized by what it moved, grouped by
// whether it is in a block yet. A click opens the transaction.
import * as f from '../lib/fmt.js';
import { txHref, emptyState, layingOut } from '../lib/ui.js';
import { navigate } from '../lib/router.js';
import { unitShort } from '../lib/mapside.js';

/** A selection this soon after a pointer let go was made by it, not by the keyboard. */
const CLICK_MS = 600;
const ID_CHARS = 4;

/** The amount is the label, without its unit where that is what fits (the legend names it); the id
 *  goes under it where the bubble has room. */
const amounts = (t) => {
  const label = unitShort(t.moved);
  return { label, short: [label.split(' ')[0]], inside: f.short(t.txid, ID_CHARS), snug: true, tiny: true };
};

const node = (t) => ({
  id: t.txid, kind: 'tx', ...amounts(t), value: t.moved,
  group: t.height == null ? 'Unconfirmed' : 'In a block', href: txHref(t.txid),
  sub: t.height == null ? 'unconfirmed' : `block ${f.int(t.height)}`,
  detail: `${f.short(t.txid, ID_CHARS)} · ${t.height == null ? 'at most ' : ''}${f.exact(t.moved)} moved · ${f.exact(t.value_out)} out · ${f.rate(t.fee_rate)} sat/vB`,
});

/** Returns { update(rows), show(visible), destroy() }; the map is loaded when first shown. */
export function mountMap(el) {
  let rows = [];
  let map = null;
  let loading = false;
  let visible = false;
  let released = 0;
  let gone = false;
  const release = () => { released = performance.now(); };
  el.addEventListener('pointerup', release);

  async function create() {
    loading = true;
    el.innerHTML = layingOut(rows.length).s;
    try {
      const { createBubbleMap } = await import('../graph/bubblemap.js');
      if (gone || !rows.length) return;
      el.innerHTML = '';
      map = createBubbleMap(el, {
        nodes: rows.map(node), links: [], mode: 'bubble', direction: false, areaLabel: `moved, ${f.unitLabel()}`, ariaLabel: 'Large transfers, one bubble each',
        onSelect: (n) => { if (n && performance.now() - released < CLICK_MS) navigate(n.href); },
      });
      el.transferMap = map;
    } catch (e) {
      el.innerHTML = emptyState({ title: 'The picture could not be loaded', hint: e.message, height: 300 }).s;
    } finally {
      loading = false;
    }
  }

  function paint() {
    if (!visible || loading) return;
    if (!rows.length) {
      map?.destroy();
      map = null;
      el.innerHTML = emptyState({ title: 'Nothing to draw', hint: 'No transfer matches the choice above.', height: 300 }).s;
    } else if (map) map.update({ nodes: rows.map(node), links: [] });
    else create();
  }

  return {
    update: (next) => { rows = next; paint(); },
    show: (on) => { visible = on; if (on && !map) paint(); },
    destroy: () => { gone = true; el.removeEventListener('pointerup', release); map?.destroy(); },
  };
}
