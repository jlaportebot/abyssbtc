// Circle packing by the front chain method (Wang et al., as in d3): each circle is placed touching
// two circles on the outside of the cluster, so n circles cost about O(n) each step.

/** Puts c against a and b. */
function place(b, a, c) {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const d2 = dx * dx + dy * dy;
  if (!d2) { c.x = a.x + c.r; c.y = a.y; return; }
  const a2 = (a.r + c.r) ** 2;
  const b2 = (b.r + c.r) ** 2;
  const near = a2 <= b2 ? a : b;
  const [p, q, sign] = near === a ? [a2, b2, 1] : [b2, a2, -1];
  const x = (d2 + p - q) / (2 * d2);
  const y = Math.sqrt(Math.max(0, p / d2 - x * x));
  c.x = near.x + sign * (x * dx) - y * dy;
  c.y = near.y + sign * (x * dy) + y * dx;
}

const overlaps = (a, b) => {
  const reach = a.r + b.r - 1e-6;
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  return reach > 0 && reach * reach > dx * dx + dy * dy;
};

/** Squared distance from the origin to the weighted midpoint of a chain link. */
function score({ c, next }) {
  const sum = c.r + next.c.r;
  return ((c.x * next.c.r + next.c.x * c.r) / sum) ** 2 + ((c.y * next.c.r + next.c.y * c.r) / sum) ** 2;
}

/** The first chain link overlapping `c`, searching both ways from the insertion point. */
function collision(a, b, c) {
  let j = b.next;
  let k = a.prev;
  let sj = b.c.r;
  let sk = a.c.r;
  do {
    if (sj <= sk) {
      if (overlaps(j.c, c)) return { b: j };
      sj += j.c.r;
      j = j.next;
    } else {
      if (overlaps(k.c, c)) return { a: k };
      sk += k.c.r;
      k = k.prev;
    }
  } while (j !== k.next);
  return null;
}

function seed(circles) {
  const [a, b, c] = circles;
  a.x = -b.r; a.y = 0;
  b.x = a.r; b.y = 0;
  place(b, a, c);
  const [x, y, z] = [a, b, c].map((v) => ({ c: v }));
  x.next = z.prev = y;
  y.next = x.prev = z;
  z.next = y.prev = x;
  return [x, y];
}

function closest(a, b) {
  let best = a;
  let low = score(a);
  for (let node = b.next; node !== b; node = node.next) {
    const s = score(node);
    if (s < low) { best = node; low = s; }
  }
  return best;
}

const STEP = 200;

/** Sets x and y on every circle {r}; neighbours in the list end up near each other. A generator
 *  that yields every few hundred circles, so a caller can let the page breathe. */
export function* packing(circles) {
  if (circles.length < 3) {
    circles.forEach((c, i) => { c.x = i ? circles[0].r + c.r : 0; c.y = 0; });
    return;
  }
  let [a, b] = seed(circles);
  for (let i = 3, placed = 0; i < circles.length; i++) {
    if (++placed % STEP === 0) yield;
    const c = circles[i];
    place(a.c, b.c, c);
    const hit = collision(a, b, c);
    if (hit) {
      a = hit.a || a;
      b = hit.b || b;
      a.next = b;
      b.prev = a;
      i--;
      continue;
    }
    const node = { c, prev: a, next: b };
    a.next = b.prev = node;
    a = closest(a, node);
    b = a.next;
  }
}
