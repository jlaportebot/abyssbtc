// Reads the graph colours from the page's CSS custom properties, so the worker follows the theme.

// Palette slot order of crates/abyss-webgl/src/style.rs.
const SLOTS = ['tx', 'utxo', 'address', 'entity', 'coinjoin', 'exchange', 'coinbase', 'neutral', 'tainted',
  'edge', 'source', 'frontier', 'ink', 'bg', 'c1', 'c2', 'c3', 'in', 'out'];

/** Resolves any CSS colour (including `var(--x)`) to RGBA bytes, relative to `host`. */
export function colorReader(host) {
  const probe = document.createElement('span');
  probe.hidden = true;
  host.appendChild(probe);
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  const read = (css) => {
    probe.style.color = '';
    probe.style.color = css;
    if (!css || !probe.style.color) return [0, 0, 0, 0];
    ctx.clearRect(0, 0, 1, 1);
    ctx.fillStyle = getComputedStyle(probe).color;
    ctx.fillRect(0, 0, 1, 1);
    return Array.from(ctx.getImageData(0, 0, 1, 1).data);
  };
  read.done = () => probe.remove();
  return read;
}

/** The page's own font files: a worker sees none of the page's @font-face rules. */
export const fontFaces = () => [...document.styleSheets].flatMap((sheet) => [...sheet.cssRules])
  .filter((rule) => rule instanceof CSSFontFaceRule && rule.style.getPropertyValue('src').includes('url('))
  .map(({ style }) => ({
    family: style.getPropertyValue('font-family').replace(/["']/g, ''),
    weight: style.getPropertyValue('font-weight'),
    src: style.getPropertyValue('src'),
  }));

/** Palette bytes for the renderer and the text colours for the label canvas. */
export function readTheme(host) {
  const read = colorReader(host);
  const palette = new Uint8Array(SLOTS.length * 4);
  SLOTS.forEach((name, i) => palette.set(read(`var(--g-${name})`), i * 4));
  read.done();
  const style = getComputedStyle(host);
  const value = (name) => style.getPropertyValue(name).trim();
  const px = (name, fallback) => Number.parseFloat(value(name)) || fallback;
  return {
    palette,
    text: {
      ink: value('--g-ink'), dim: value('--g-dim'), bg: value('--g-bg'), warn: value('--warn'),
      font: value('--g-font') || style.fontFamily,
      size: px('--g-label-size', 11), bigSize: px('--g-label-size-big', 13),
    },
  };
}

/** Calls `fn` whenever the theme can have changed; returns the unsubscribe function. */
export function watchTheme(fn) {
  const observer = new MutationObserver(fn);
  observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
  const media = matchMedia('(prefers-color-scheme: light)');
  media.addEventListener('change', fn);
  return () => {
    observer.disconnect();
    media.removeEventListener('change', fn);
  };
}
