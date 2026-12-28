#!/usr/bin/env python3
"""Pictures drawn on a canvas take the new colours when the system switches light and dark.

  python3 frontend/tests/theme_follow.py --base http://127.0.0.1:8787
"""
import sys

from marketkit import FAKE_EVENTS, WAIT_MS, check, finish, main, open_page

# The first pixel of the thumbnail painted in a fee colour: [x, y, band].
FIND = """() => {
  const c = document.getElementById('h-grid');
  const data = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  const style = getComputedStyle(document.documentElement);
  const bands = new Map();
  for (let i = 0; i < 15; i++) {
    const hex = style.getPropertyValue(`--fee-${i}`).trim();
    bands.set([1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16)).join(), i);
  }
  for (let at = 0; at < data.length; at += 4) {
    const band = bands.get([data[at], data[at + 1], data[at + 2]].join());
    if (band !== undefined && data[at + 3] === 255) return [(at / 4) % c.width, Math.floor(at / 4 / c.width), band];
  }
  return null;
}"""
# Whether that pixel now has the colour the band's token has now.
MATCHES = """([x, y, band]) => {
  const c = document.getElementById('h-grid');
  const hex = getComputedStyle(document.documentElement).getPropertyValue(`--fee-${band}`).trim();
  const want = [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16)).join();
  return [...c.getContext('2d').getImageData(x, y, 1, 1).data.slice(0, 3)].join() === want;
}"""
TOKEN = "(band) => getComputedStyle(document.documentElement).getPropertyValue(`--fee-${band}`).trim()"


def next_block_picture(browser, base):
    page = open_page(browser, base, "/", init=FAKE_EVENTS)
    page.wait_for_selector("#h-grid[data-n]", timeout=WAIT_MS)
    at = page.evaluate(FIND)
    check(at is not None, "no pixel of the thumbnail has a fee token's colour")
    dark = page.evaluate(TOKEN, at[2])
    for scheme in ("light", "dark"):
        before = page.evaluate(TOKEN, at[2])
        page.emulate_media(color_scheme=scheme)
        check(page.evaluate(TOKEN, at[2]) != before, f"band {at[2]} has one colour in both schemes ({dark})")
        page.wait_for_timeout(500)
        check(page.evaluate(MATCHES, at), f"after switching to {scheme} the picture kept the old palette")
    finish(page, "next block picture")


if __name__ == "__main__":
    sys.exit(main("theme follow", plain=[next_block_picture], flag="--base"))
