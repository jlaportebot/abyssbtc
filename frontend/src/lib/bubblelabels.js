// Names and figures inside the block's bubbles. A bubble holds both lines whole, or neither:
// nothing is cut, and bubbles do not overlap, so their texts cannot either.
const MIN_RADIUS = 20;
const SIZES = [11, 9];
/** Share of the radius a line may be wide, for two lines about the centre. */
const WIDTH = 1.7;
const LINE = 1.25;
const HALO_PX = 3;

/** The first name and font size at which both lines fit, or null. */
function fit(g, font, names, figure, width) {
  for (const px of SIZES) {
    g.font = `600 ${px}px ${font}`;
    const name = names.find((n) => g.measureText(n).width <= width);
    if (name && g.measureText(figure).width <= width) return { name, px };
  }
  return null;
}

function write(g, text, x, y) {
  g.strokeText(text, x, y);
  g.fillText(text, x, y);
}

/** Draws { names: longest first, figure } into each bubble `textOf(b)` gives one for; returns
 *  how many got one. `host` supplies the font and the colours. */
export function drawBubbleLabels(g, bubbles, textOf, host) {
  const style = getComputedStyle(host);
  const font = style.getPropertyValue('--mono').trim() || 'monospace';
  Object.assign(g, { textAlign: 'center', textBaseline: 'middle', lineJoin: 'round', lineWidth: HALO_PX });
  g.strokeStyle = style.getPropertyValue('--bg').trim();
  g.fillStyle = style.getPropertyValue('--fg').trim();
  let drawn = 0;
  for (const b of bubbles) {
    if (b.r < MIN_RADIUS) continue;
    const { names, figure } = textOf(b);
    const at = fit(g, font, names, figure, b.r * WIDTH);
    if (!at) continue;
    write(g, at.name, b.x, b.y - (at.px * LINE) / 2);
    write(g, figure, b.x, b.y + (at.px * LINE) / 2);
    drawn++;
  }
  return drawn;
}
