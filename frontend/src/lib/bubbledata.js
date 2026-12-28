// What the block's bubbles show: one per transaction, the smallest summed per fee band beyond the
// limit, related transactions next to each other, sized so that area is true to the metric.
import { rateBucket, RATE_EDGES } from './txgrid.js';
import { packing } from './pack.js';

const SLICE_MS = 10;
const breathe = () => new Promise((resolve) => { setTimeout(resolve); });

export const METRICS = { value: 'output value', fee: 'fee', vsize: 'virtual size' };
export const MIN_RADIUS = 1.5;
const BANDS = RATE_EDGES.length + 1;
const FILL = 0.6;
/** Turning each family by this much more than the last leaves no two pairs in a line. */
const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));

export const metricOf = (abtx, metric, i) => {
  if (metric === 'vsize') return abtx.vsize[i];
  if (metric === 'fee') return Math.round(abtx.rate[i] * abtx.vsize[i]);
  return abtx.value[i];
};

/** Which transaction groups with which through in-block spends (union-find roots). */
function families(n, links) {
  const up = Array.from({ length: n }, (_, i) => i);
  const root = (i) => {
    while (up[i] !== i) { up[i] = up[up[i]]; i = up[i]; }
    return i;
  };
  for (let k = 0; k < links.length; k += 2) up[root(links[k])] = root(links[k + 1]);
  return up.map((_, i) => root(i));
}

/** Members of a family stay together; families by total size, members by their own. */
function familyOrder(items, roots) {
  const total = new Map();
  for (const it of items) total.set(roots[it.i], (total.get(roots[it.i]) || 0) + it.m);
  const key = (it) => total.get(roots[it.i]);
  for (const it of items) it.family = roots[it.i];
  return items.sort((a, b) => key(b) - key(a) || a.family - b.family || b.m - a.m);
}

function bands(rest, abtx) {
  const out = Array.from({ length: BANDS }, (_, band) => ({ band, count: 0, m: 0 }));
  for (const it of rest) {
    const sum = out[rateBucket(abtx.rate[it.i])];
    sum.count++;
    sum.m += it.m;
  }
  return out.filter((b) => b.count).sort((a, b) => b.m - a.m);
}

/** {bubbles, at (transaction position -> bubble or null), aggregated}. The block's first
 *  transaction, its coinbase, is in no fee band: it always has a bubble of its own. */
export function choose(abtx, metric, limit) {
  const all = Array.from({ length: abtx.n }, (_, i) => ({ i, m: metricOf(abtx, metric, i) }));
  let own = all;
  let rest = [];
  if (abtx.n > limit) {
    const sorted = [all[0], ...all.slice(1).sort((a, b) => b.m - a.m)];
    own = sorted.slice(0, limit - BANDS);
    rest = sorted.slice(limit - BANDS);
  }
  const bubbles = [...familyOrder(own, families(abtx.n, abtx.links)), ...bands(rest, abtx)];
  const at = new Array(abtx.n).fill(null);
  for (const b of own) at[b.i] = b;
  return { bubbles, at, aggregated: rest.length };
}

const bounds = (circles) => {
  const lo = (axis) => circles.reduce((v, b) => Math.min(v, b[axis] - b.r), Infinity);
  const hi = (axis) => circles.reduce((v, b) => Math.max(v, b[axis] + b.r), -Infinity);
  return [lo('x'), hi('x'), lo('y'), hi('y')];
};

/** Runs packing() in slices so that no task holds the page for long. */
function pacer() {
  let since = performance.now();
  return async (circles) => {
    const steps = packing(circles);
    let done = false;
    while (!done) {
      done = steps.next().done;
      if (performance.now() - since < SLICE_MS) continue;
      await breathe();
      since = performance.now();
    }
  };
}

/** Each family of related transactions packed by itself, so that its lines stay short. */
async function clusters(bubbles, run) {
  const groups = new Map();
  for (const b of bubbles) {
    const key = b.family ?? b;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(b);
  }
  const out = [];
  for (const members of groups.values()) {
    await run(members);
    const [x0, x1, y0, y1] = bounds(members);
    const centre = [(x0 + x1) / 2, (y0 + y1) / 2];
    const r = members.reduce((v, b) => Math.max(v, Math.hypot(b.x - centre[0], b.y - centre[1]) + b.r), 0);
    out.push({ members, centre, r: members.length > 1 ? r + MIN_RADIUS : r });
  }
  return out;
}

/** Turns a family's members about its centre: packing lays every pair side by side. */
function turn({ members, centre: [cx, cy] }, angle) {
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  for (const b of members) {
    const [dx, dy] = [b.x - cx, b.y - cy];
    b.x = cx + dx * cos - dy * sin;
    b.y = cy + dx * sin + dy * cos;
  }
}

/** Gives every bubble x, y, r inside a width x height box; area proportional to its metric. */
export async function arrange(bubbles, width, height) {
  const total = bubbles.reduce((s, b) => s + b.m, 0) || 1;
  const k = Math.sqrt((width * height * FILL) / (Math.PI * total));
  for (const b of bubbles) b.r = Math.max(MIN_RADIUS, k * Math.sqrt(b.m));
  const run = pacer();
  const groups = await clusters(bubbles, run);
  groups.sort((a, b) => b.r - a.r);
  await run(groups);
  groups.forEach((g, i) => turn(g, i * GOLDEN_ANGLE));
  for (const g of groups) {
    for (const b of g.members) { b.x += g.x - g.centre[0]; b.y += g.y - g.centre[1]; }
  }
  const [x0, x1, y0, y1] = bounds(bubbles);
  const scale = Math.min(1, width / (x1 - x0), height / (y1 - y0));
  for (const b of bubbles) {
    b.x = (b.x - (x0 + x1) / 2) * scale + width / 2;
    b.y = (b.y - (y0 + y1) / 2) * scale + height / 2;
    b.r *= scale;
  }
  return bubbles;
}
