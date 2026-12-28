#!/usr/bin/env python3
"""Bubble maps say they are laying out until the first frame: never an empty box.

  python3 frontend/tests/bubble_wait.py --base http://127.0.0.1:8787
"""
import re
import sys

from marketkit import WAIT_MS, check, finish, main, open_page

import fixtures as fx

# Holds the renderer back: the graph worker is told to start only when the test says so.
HOLD = """const post = Worker.prototype.postMessage;
window.__held = [];
Worker.prototype.postMessage = function (message, ...rest) {
  if (message && message.type === 'init') { window.__held.push(() => post.call(this, message, ...rest)); return; }
  post.call(this, message, ...rest);
};
window.__go = () => window.__held.splice(0).forEach((run) => run());"""
LABEL = re.compile(r"^Laying out ([\d,]+ )?bubbles?…$")


def waits_for_frame(browser, base, path, box, name):
    page = open_page(browser, base, path, init=HOLD)
    page.wait_for_function("window.__held.length > 0", timeout=WAIT_MS)
    wait = page.locator(f"{box} .bm-wait")
    check(wait.is_visible(), f"{name}: empty box while the renderer starts")
    text = wait.inner_text()
    check(bool(LABEL.match(text)), f"{name}: says {text!r}")
    inside = page.evaluate("""(box) => {
      const b = document.querySelector(box).getBoundingClientRect();
      const w = document.querySelector(box + ' .bm-wait').getBoundingClientRect();
      return w.left >= b.left - 1 && w.right <= b.right + 1 && w.top >= b.top - 1 && w.bottom <= b.bottom + 1;
    }""", box)
    check(inside, f"{name}: the note is outside its box")
    page.evaluate("window.__go()")
    wait.wait_for(state="detached", timeout=WAIT_MS)
    finish(page, name)


def before_the_component(browser, base):
    """The box is not empty while the map's own module is still on its way."""
    held = []
    page = open_page(browser, base, "/pools", routes=[(re.compile(r".*/graph/bubblemap[^/]*\.js"), lambda route: held.append(route))])
    page.wait_for_selector("#pools-bubbles", timeout=WAIT_MS)
    page.wait_for_timeout(500)
    check(page.locator("#pools-bubbles .bm-wait").is_visible(), "pools: empty box before the module arrives")
    for route in held:
        route.continue_()
    page.wait_for_selector("#pools-bubbles .bm-wait", state="detached", timeout=WAIT_MS)
    finish(page, "pools module held")


def pools(browser, base):
    waits_for_frame(browser, base, "/pools", "#pools-bubbles", "pools")


def mempool(browser, base):
    waits_for_frame(browser, base, "/mempool?tab=visualize", "#m-bubbles", "mempool")


def address(browser, base):
    waits_for_frame(browser, base, f"/address/{fx.BUSY}?tab=visualize", "#m-map", "address")


def trace(browser, base):
    txid = fx.txid_of(*fx.SPECIAL["segwit"])
    waits_for_frame(browser, base, f"/trace/{txid}", "#graph", "trace")


# The block's bubbles are drawn by the page itself; it records what the box said before the picture.
SEEN = """window.__seen = [];
new MutationObserver(() => {
  const note = document.querySelector('#bb-box .bm-wait');
  if (note) window.__seen.push(note.textContent);
}).observe(document, { childList: true, subtree: true });"""


def block(browser, base):
    page = open_page(browser, base, "/block/977390?tab=visualize", init=SEEN)
    page.wait_for_selector("#bb-canvas[data-bubbles]", timeout=WAIT_MS)
    said = page.evaluate("window.__seen")
    check(bool(said) and bool(LABEL.match(said[-1])), f"block: box said {said[-1:]}")
    check(page.locator("#bb-box .bm-wait").count() == 0, "block: note left over the picture")
    finish(page, "block")


if __name__ == "__main__":
    sys.exit(main("bubble wait", gl=[before_the_component, pools, mempool, address, trace, block]))
