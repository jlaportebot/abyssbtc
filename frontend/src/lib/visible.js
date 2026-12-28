// Live events for views that fetch: a hidden tab asks for nothing.
import { on } from './events.js';

/** Like events.on, except that while the tab is hidden the event is only noted, and `fn` runs
 *  once, with the latest one, when the tab is shown again. Returns the unsubscribe function. */
export function onVisible(type, fn) {
  let missed = null;
  const off = on(type, (value) => {
    if (document.hidden) missed = { value };
    else fn(value);
  });
  const catchUp = () => {
    if (document.hidden || !missed) return;
    const { value } = missed;
    missed = null;
    fn(value);
  };
  document.addEventListener('visibilitychange', catchUp);
  return () => { off(); document.removeEventListener('visibilitychange', catchUp); };
}
