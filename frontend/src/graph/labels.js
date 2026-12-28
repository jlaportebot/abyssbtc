// Draws node labels on the worker's 2D canvas: inside bubbles, beside dots, never overlapping.

const INSIDE_MIN_R = 15;
/** A label of a digit or two, such as a row number, fits a smaller bubble. */
const TINY_MIN_R = 8;
const CHANGE_PX = 6;
const TWO_LINE_MIN_R = 22;
/** A name broken into this many lines leaves no room for the value. */
const MAX_LINES_WITH_VALUE = 3;
const BIG_MIN_R = 38;
const SMALL_FONT_PX = 9;
const MAX_DOT_LABELS = 60;
/** Half the height of the warning mark. */
const WARN_PX = 6;
const OUTLINE_PX = 1.5;
const OUTLINE_GAP_PX = 4;
const OUTLINE_DASH = [4, 3];
/** Small stages get fewer dot labels: one per this many square CSS px. */
const PX_PER_DOT_LABEL = 9000;
const GAP = 3;
const HALO_PX = 3;
/** A `snug` label keeps this far inside the rim of its bubble. */
const RIM_PX = 3;
/** Half the height of the figures and capitals of a font, as a share of its size. */
const HALF_CAP = 0.37;
const DIMMED_ALPHA = 0.25;
/** Share of the radius a line may be wide: the chord near the middle of the disc. */
const NAME_WIDTH = 1.85;
const VALUE_WIDTH = 1.75;
const FIELDS = 5;
export const MAX_CANDIDATES = 800;

const overlaps = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
const font = (theme, px, weight = 400) => `${weight} ${px}px ${theme.font}`;

/** Longest beginning of `text` that fits `width` with an ellipsis, never less than one character. */
function cut(ctx, text, width) {
  let keep = text.length - 1;
  while (keep > 1 && ctx.measureText(`${text.slice(0, keep).trimEnd()}…`).width > width) keep--;
  return `${text.slice(0, keep).trimEnd()}…`;
}

const widest = (ctx, form) => Math.max(...form.split('\n').map((line) => ctx.measureText(line).width));

/** Whether a line centred `dy` below the middle of a bubble of radius `r` stays clear of its rim. */
const clearsRim = (ctx, line, px, dy, r) => Math.hypot(ctx.measureText(line).width / 2, Math.abs(dy) + px * HALF_CAP) + RIM_PX <= r;

/** The longest form, at the normal size and then the small one, that fits the circle whole. */
function snugName(ctx, theme, text, r, size) {
  for (const px of [size, SMALL_FONT_PX]) {
    ctx.font = font(theme, px, 600);
    const form = text.forms.find((f) => clearsRim(ctx, f, px, 0, r));
    if (form) return { text: form, px };
  }
  return null;
}

/** Name and value of a `snug` bubble: the value only when both then stay inside, else the name
 *  alone, else nothing. */
function snugLines(ctx, theme, text, r, size) {
  const name = snugName(ctx, theme, text, r, size);
  if (!name) return null;
  const up = name.px * 0.55;
  ctx.font = font(theme, name.px, 600);
  const room = r >= TWO_LINE_MIN_R && text.sub && clearsRim(ctx, name.text, name.px, -up, r);
  const px = room && [theme.size, SMALL_FONT_PX].find((size) => {
    ctx.font = font(theme, size);
    return clearsRim(ctx, text.sub, size, name.px * 1.2 - up, r);
  });
  return { name, value: px ? { text: text.sub, px } : null };
}

/**
 * The first of the label's forms (longest first) that fits, at the normal size and then a small
 * one. A name is tried at both sizes before an address form replaces it. A disc big enough for
 * text is never left empty.
 */
function chooseName(ctx, theme, text, width, size) {
  const sizes = [size, SMALL_FONT_PX];
  const [first, ...rest] = text.forms;
  const tries = text.named
    ? [...sizes.map((px) => [first, px]), ...sizes.flatMap((px) => rest.map((f) => [f, px]))]
    : sizes.flatMap((px) => text.forms.map((f) => [f, px]));
  for (const [form, px] of tries) {
    ctx.font = font(theme, px, 600);
    if (widest(ctx, form) <= width) return { text: form, px };
  }
  return { text: cut(ctx, text.forms.at(-1), width), px: SMALL_FONT_PX };
}

const circle = (ctx, x, y, r) => { ctx.beginPath(); ctx.arc(x, y, r, 0, Math.PI * 2); };

/**
 * A dashed outline around the bubbles of one `outline` key: stroked around each member, then erased
 * inside all of them, so members that touch share one outline. Drawn before any text.
 */
function outlines(ctx, scene, nodes) {
  const clusters = new Map();
  for (const node of nodes) {
    const key = scene.text[node.id]?.outline;
    if (key != null) clusters.set(key, [...(clusters.get(key) || []), node]);
  }
  ctx.strokeStyle = scene.theme.dim;
  for (const members of clusters.values()) {
    ctx.lineWidth = OUTLINE_PX;
    ctx.setLineDash(OUTLINE_DASH);
    for (const n of members) { circle(ctx, n.x, n.y, n.r + OUTLINE_GAP_PX); ctx.stroke(); }
    ctx.globalCompositeOperation = 'destination-out';
    for (const n of members) { circle(ctx, n.x, n.y, n.r + OUTLINE_GAP_PX - OUTLINE_PX); ctx.fill(); }
    ctx.globalCompositeOperation = 'source-over';
  }
  ctx.setLineDash([]);
  return [...clusters.values()].flat().map((n) => n.id);
}

/** The warning mark of a flagged node: a triangle with an exclamation mark on its upper right. */
function warn(ctx, scene, node) {
  const x = node.x + node.r * 0.72;
  const y = node.y - node.r * 0.72;
  const s = WARN_PX;
  ctx.beginPath();
  ctx.moveTo(x, y - s);
  ctx.lineTo(x + s * 1.1, y + s * 0.8);
  ctx.lineTo(x - s * 1.1, y + s * 0.8);
  ctx.closePath();
  ctx.fillStyle = scene.theme.warn;
  ctx.fill();
  ctx.fillStyle = scene.theme.bg;
  ctx.fillRect(x - 1, y - s * 0.4, 2, s * 0.65);
  ctx.fillRect(x - 1, y + s * 0.42, 2, 2);
}

/** The change mark: a "c" in a ring on the upper left. */
function changeMark(ctx, scene, node) {
  const x = node.x - node.r * 0.72;
  const y = node.y - node.r * 0.72;
  circle(ctx, x, y, CHANGE_PX);
  ctx.fillStyle = scene.theme.bg;
  ctx.fill();
  ctx.lineWidth = 1;
  ctx.strokeStyle = scene.theme.ink;
  ctx.stroke();
  ctx.fillStyle = scene.theme.ink;
  ctx.font = font(scene.theme, SMALL_FONT_PX, 600);
  ctx.textAlign = 'center';
  ctx.fillText('c', x, y);
}

/** Values are shown whole or not at all. */
function chooseValue(ctx, theme, value, width) {
  for (const px of [theme.size, SMALL_FONT_PX]) {
    ctx.font = font(theme, px);
    if (ctx.measureText(value).width <= width) return { text: value, px };
  }
  return null;
}

function write(ctx, scene, text, x, y, color) {
  ctx.lineWidth = HALO_PX;
  ctx.strokeStyle = scene.theme.bg;
  if (scene.halo) ctx.strokeText(text, x, y);
  ctx.fillStyle = color;
  ctx.fillText(text, x, y);
}

/** Name and value of a bubble: the name is cut if need be, so that no big disc is left empty. */
function fullLines(ctx, theme, text, r, size) {
  const name = chooseName(ctx, theme, text, r * NAME_WIDTH, size);
  const room = r >= TWO_LINE_MIN_R && name.text.split('\n').length < MAX_LINES_WITH_VALUE;
  return { name, value: room && text.sub ? chooseValue(ctx, theme, text.sub, r * VALUE_WIDTH) : null };
}

/** Writes the label inside the bubble; false when a `snug` one does not fit. */
function inside(ctx, scene, node, text) {
  const { theme } = scene;
  const size = node.r >= BIG_MIN_R ? theme.bigSize : theme.size;
  const chosen = (text.snug ? snugLines : fullLines)(ctx, theme, text, node.r, size);
  if (!chosen) return false;
  const { name, value } = chosen;
  const lines = name.text.split('\n');
  const top = node.y - (value ? name.px * 0.55 : 0) - ((lines.length - 1) * name.px) / 2;
  ctx.textAlign = 'center';
  ctx.globalAlpha = node.lit ? 1 : DIMMED_ALPHA;
  ctx.font = font(theme, name.px, 600);
  lines.forEach((line, i) => write(ctx, scene, line, node.x, top + i * name.px, theme.ink));
  if (value) {
    ctx.font = font(theme, value.px);
    write(ctx, scene, value.text, node.x, top + (lines.length - 1) * name.px + name.px * 1.2, theme.ink);
  }
  ctx.globalAlpha = 1;
  return true;
}

/** Candidate boxes beside a dot: right, left, below, above. */
function places(node, w, h) {
  const off = node.r + GAP;
  return [
    { x: node.x + off, y: node.y - h / 2, w, h },
    { x: node.x - off - w, y: node.y - h / 2, w, h },
    { x: node.x - w / 2, y: node.y + off, w, h },
    { x: node.x - w / 2, y: node.y - off - h, w, h },
  ];
}

function beside(ctx, scene, node, text, taken) {
  const { theme } = scene;
  ctx.font = font(theme, theme.size);
  ctx.textAlign = 'left';
  const lines = node.focus && text.sub ? [text.forms[0], text.sub] : [text.forms[0]];
  const w = Math.max(...lines.map((l) => ctx.measureText(l).width));
  const lineHeight = theme.size + 2;
  const h = lines.length * lineHeight;
  const free = (box) => box.x >= 0 && box.x + box.w <= scene.width && box.y >= 0 && box.y + box.h <= scene.height
    && !taken.some((t) => overlaps(box, t));
  const all = places(node, w, h);
  const box = all.find(free) || (node.focus ? all[0] : null);
  if (!box) return false;
  taken.push(box);
  lines.forEach((line, i) => write(ctx, scene, line, box.x, box.y + (i + 0.5) * lineHeight, i ? theme.dim : theme.ink));
  return true;
}

const unpack = (c, focus) => Array.from({ length: c.length / FIELDS }, (_, k) => {
  const [id, x, y, r, lit] = c.subarray(k * FIELDS, (k + 1) * FIELDS);
  return { id, x, y, r, lit: lit > 0, focus: id === focus };
});

/**
 * `scene`: {candidates: Float32Array [id,x,y,r,lit]*, text: [{forms,sub}], bubbles, focus, theme,
 * width, height}. `focus` is the hovered or selected id (-1 = none). Returns the ids that were due
 * a label inside their bubble and the ids that got any label (for tests).
 */
export function drawLabels(ctx, scene) {
  ctx.clearRect(0, 0, scene.width, scene.height);
  ctx.textBaseline = 'middle';
  ctx.lineJoin = 'round';
  const nodes = unpack(scene.candidates, scene.focus);
  const taken = scene.bubbles ? [] : nodes.map((n) => ({ x: n.x - n.r, y: n.y - n.r, w: n.r * 2, h: n.r * 2 }));
  const budget = Math.min(MAX_DOT_LABELS, Math.round((scene.width * scene.height) / PX_PER_DOT_LABEL));
  const report = { eligible: [], drawn: [], outlined: scene.bubbles ? outlines(ctx, scene, nodes) : [] };
  let placed = 0;
  for (const node of nodes) {
    const text = scene.text[node.id];
    if (!text) continue;
    if (scene.bubbles && node.r >= (text.tiny ? TINY_MIN_R : INSIDE_MIN_R)) {
      if (!inside(ctx, { ...scene, halo: false }, node, text)) continue;
      report.eligible.push(node.id);
      report.drawn.push(node.id);
    } else if ((!scene.bubbles && placed < budget) || node.focus) {
      if (!beside(ctx, { ...scene, halo: true }, node, text, taken)) continue;
      placed++;
      report.drawn.push(node.id);
    }
  }
  for (const node of nodes) {
    if (scene.text[node.id]?.risk) warn(ctx, scene, node);
    if (scene.text[node.id]?.change && node.r >= INSIDE_MIN_R) changeMark(ctx, scene, node);
  }
  return report;
}
