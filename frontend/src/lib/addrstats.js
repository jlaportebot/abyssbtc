const VL = [0, 1e4, 1e5, 1e6, 1e7, 1e8];
const VLb = ['< 10 k', '10 k – 100 k', '100 k – 1 M', '1 M – 10 M', '10 M – 1 BTC', '≥ 1 BTC'];
const ALb = ['< 1 day', '< 1 week', '< 1 month', '< 1 year', '≥ 1 year', 'unconfirmed'];

/** The balance after each confirmed transaction, newest first: `ys` walks back from `end`, and
 *  `start` is what it held before the oldest one. */
function walkBack(done, end) {
  let b = end;
  let low = end;
  const pts = [];
  for (const r of done) {
    pts.push({ t: r.time, y: b });
    b -= r.delta;
    low = Math.min(low, b);
  }
  return { pts: pts.reverse(), start: b, low };
}

/**
 * The balance over time, walked back from the confirmed balance `total`. Without one (an unfinished
 * scan) it is the change over the rows found, from 0. A total older than the rows would walk below
 * zero; the series is then raised so that it does not.
 */
export function balanceSeries(rows, total, nowTime) {
  const done = rows.filter((r) => r.height != null);
  const end = total ?? done.reduce((sum, r) => sum + r.delta, 0);
  const { pts, start, low } = walkBack(done, end);
  const lift = total == null ? 0 : Math.max(0, -low);
  const first = pts.length ? [{ t: pts[0].t - 1, y: start }] : [];
  const all = [...first, ...pts, { t: nowTime, y: end }];
  return { xs: Float64Array.from(all, (p) => p.t), ys: Float64Array.from(all, (p) => p.y + lift) };
}

function monthStart(ms) {
  const d = new Date(ms * 1000);
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1) / 1000;
}

function nextMonth(ms) {
  const d = new Date(ms * 1000);
  d.setUTCMonth(d.getUTCMonth() + 1);
  return d.getTime() / 1000;
}

export function monthlyFlows(rows) {
  const map = new Map();
  let first = Infinity, last = -Infinity;
  for (const r of rows) {
    if (r.height == null || r.time == null) continue;
    const ms = monthStart(r.time);
    let e = map.get(ms);
    if (!e) { e = { received: 0, sent: 0 }; map.set(ms, e); }
    if (r.delta > 0) e.received += r.delta;
    else if (r.delta < 0) e.sent -= r.delta;
    if (ms < first) first = ms;
    if (ms > last) last = ms;
  }
  if (!map.size) return { xs: new Float64Array(0), received: new Float64Array(0), sent: new Float64Array(0) };
  const xs = [], rec = [], sent = [];
  for (let m = first; m <= last; m = nextMonth(m)) {
    const e = map.get(m) || { received: 0, sent: 0 };
    xs.push(m); rec.push(e.received); sent.push(e.sent);
  }
  return { xs: new Float64Array(xs), received: new Float64Array(rec), sent: new Float64Array(sent) };
}

export function utxoBuckets(utxos, tipHeight) {
  return { byValue: valueBuckets(utxos), byAge: ageBuckets(utxos, tipHeight) };
}

function valueBuckets(utxos) {
  const out = VLb.map((label) => ({ label, count: 0, value: 0 }));
  for (const u of utxos) {
    let i = VLb.length - 1;
    while (i > 0 && u.value < VL[i]) i--;
    out[i].count++; out[i].value += u.value;
  }
  return out;
}

function ageBuckets(utxos, tipHeight) {
  const out = ALb.map((label) => ({ label, count: 0, value: 0 }));
  for (const u of utxos) {
    let i;
    if (u.height == null) i = ALb.length - 1;
    else {
      const c = tipHeight - u.height + 1;
      i = c < 52560 ? (c < 4320 ? (c < 1008 ? (c < 144 ? 0 : 1) : 2) : 3) : 4;
    }
    out[i].count++; out[i].value += u.value;
  }
  return out;
}
