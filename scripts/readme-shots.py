#!/usr/bin/env python3
"""The README's pictures, taken from a demo server (never from live data).

  abyss --demo --static-dir frontend/dist --listen 127.0.0.1:8787
  python3 scripts/readme-shots.py --base http://127.0.0.1:8787 [--only home,trace]

Writes docs/img/<name>.webp, each at most 120 KB: the quality is lowered until it fits.
"""
import argparse
import io
import json
import sys
import urllib.request
from pathlib import Path

from PIL import Image
from playwright.sync_api import sync_playwright

OUT = Path(__file__).resolve().parent.parent / "docs" / "img"
MAX_BYTES = 120 * 1024
QUALITIES = range(90, 20, -8)
VIEW = {"width": 1280, "height": 800}
WAIT_MS = 60000
SETTLE_MS = 2500
ADDRESS = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"
PLAIN_ARGS = ["--no-sandbox"]
GL_ARGS = ["--no-sandbox", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"]


def get(base, path):
    with urllib.request.urlopen(base + path, timeout=30) as answer:
        return json.load(answer)


def shots(base):
    """name -> (path, selector that means "drawn", selector to bring to the top or None)."""
    height = get(base, "/api/tip")["height"] - 6
    txid = get(base, f"/api/block/{height}/txs?per_page=3")["txs"][1]["txid"]
    address = f"/address/{ADDRESS}"
    return {
        "home": ("/", "#h-blocks tbody tr", None),
        "block-bubbles": (f"/block/{height}?tab=visualize", "[data-slot=bubbles] canvas", "[data-slot=bubbles]"),
        "mempool": ("/mempool", "#m-proj", None),
        "address-map": (f"{address}?tab=visualize", ".addrmap canvas", ".tabs"),
        "exposure": (f"{address}?tab=exposure", "#x-out [data-part]", ".tabs"),
        "balances": ("/balances", "#bl-rows table", None),
        "trace": (f"/trace/{txid}", "#graph canvas", None),
        "docs": ("/docs?tab=method", ".toc a[aria-current]", None),
    }


def save(png, path):
    image = Image.open(io.BytesIO(png)).convert("RGB")
    for quality in QUALITIES:
        buffer = io.BytesIO()
        image.save(buffer, "WEBP", quality=quality, method=6)
        if buffer.tell() <= MAX_BYTES:
            break
    else:
        sys.exit(f"{path.name} stays above {MAX_BYTES} bytes")
    path.write_bytes(buffer.getvalue())
    print(f"{path.name}: {buffer.tell() // 1024} KB")


def take(browser, base, name, shot):
    path, drawn, top = shot
    page = browser.new_page(viewport=VIEW, color_scheme="dark")
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.goto(base + path)
    if path == "/balances":
        page.fill("textarea", ADDRESS)
        page.click("form button[type=submit]")
    page.wait_for_selector(drawn, state="attached", timeout=WAIT_MS)
    if top:
        page.eval_on_selector(top, "el => el.scrollIntoView()")
        page.evaluate("scrollBy(0, -60)")
    page.wait_for_timeout(SETTLE_MS)
    if errors:
        sys.exit(f"{name}: {errors[:3]}")
    save(page.screenshot(), OUT / f"{name}.webp")
    page.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", default="http://127.0.0.1:8787")
    parser.add_argument("--only", default="")
    args = parser.parse_args()
    base = args.base.rstrip("/")
    wanted = shots(base)
    names = args.only.split(",") if args.only else list(wanted)
    OUT.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as p:
        # Software WebGL slows every screenshot down, so only the two graph views get it.
        plain, gl = p.chromium.launch(args=PLAIN_ARGS), p.chromium.launch(args=GL_ARGS)
        for name in names:
            take(gl if name in ("trace", "address-map") else plain, base, name, wanted[name])
        plain.close()
        gl.close()


if __name__ == "__main__":
    main()
