const loaded = new Map();

/** Adds the stylesheet `name` of src/ once; a view awaits it so that its first paint is styled. */
export function stylesheet(name) {
  const href = import.meta.resolve(`../${name}`);
  if (!loaded.has(href)) {
    loaded.set(href, new Promise((done) => {
      document.head.appendChild(Object.assign(document.createElement('link'), { rel: 'stylesheet', href, onload: done, onerror: done }));
    }));
  }
  return loaded.get(href);
}
