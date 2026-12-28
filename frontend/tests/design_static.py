#!/usr/bin/env python3
"""Size budgets and colour contrast, from the built frontend. No browser, no server.

  python3 scripts/build-frontend.py && python3 frontend/tests/design_static.py
"""
import gzip
import json
import math
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIST, SRC = ROOT / "dist", ROOT / "src"
JS_BUDGET, CSS_BUDGET, FONT_BUDGET = 20 * 1024, 12 * 1024, 90 * 1024
TEXT_MIN, MARK_MIN = 4.5, 3.0
SURFACES = ("bg", "panel", "panel2")
TEXT = ("fg", "dim", "faint", "accent", "pos", "neg", "warn")
FEE_STEPS = 15
# Smallest OKLab distance of neighbouring fee colours, also for red-green colour blind readers
# (Machado 2009, full severity). The first FINE_STEPS pairs lie below 2 sat/vB, where the market is.
FINE_STEPS, FINE_MIN, STEP_MIN = 4, 0.1, 0.043
SIGHT = (((1, 0, 0), (0, 1, 0), (0, 0, 1)),
         ((0.367322, 0.860646, -0.227968), (0.280085, 0.672501, 0.047413), (-0.011820, 0.042940, 0.968881)),
         ((0.152286, 1.052583, -0.204868), (0.114503, 0.786281, 0.099216), (-0.003882, -0.048116, 1.051998)))
MARKS = ("accent", "s2", "s3", "s4", "pos", "neg") + tuple(f"fee-{i}" for i in range(FEE_STEPS))


def hashed(name):
    stem, _, suffix = name.rpartition(".")
    found = list(DIST.glob(f"assets/{stem}.????????.{suffix}"))
    assert len(found) == 1, f"{name}: built files {found}"
    return found[0]


def first_load_bytes():
    preload = json.loads((DIST / "preload.json").read_text())
    js = [hashed(u.removeprefix("/assets/")) for u in ["/assets/main.js", *preload]]
    return sum(len(gzip.compress(p.read_bytes(), 9)) for p in js), len(gzip.compress(hashed("app.css").read_bytes(), 9))


def luminance(colour):
    channels = [int(colour[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    lin = [c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4 for c in channels]
    return 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2]


def oklab(colour, sight):
    lin = [int(colour[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    lin = [c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4 for c in lin]
    r, g, b = (min(1, max(0, sum(m * c for m, c in zip(row, lin)))) for row in sight)
    l, m, s = ((x * r + y * g + z * b) ** (1 / 3) for x, y, z in
               ((0.4122214708, 0.5363325363, 0.0514459929), (0.2119034982, 0.6806995451, 0.1073969566),
                (0.0883024619, 0.2817188376, 0.6299787005)))
    return (0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s)


def ramp_failures(theme, t):
    """Neighbouring fee bands must be told apart."""
    out = []
    for i in range(FEE_STEPS - 1):
        a, b = t[f"fee-{i}"], t[f"fee-{i + 1}"]
        apart = min(math.dist(oklab(a, sight), oklab(b, sight)) for sight in SIGHT)
        need = FINE_MIN if i < FINE_STEPS else STEP_MIN
        if apart < need:
            out.append(f"{theme}: --fee-{i} and --fee-{i + 1} are {apart:.3f} apart, need {need}")
    return out


def contrast(a, b):
    hi, lo = sorted((luminance(a), luminance(b)), reverse=True)
    return (hi + 0.05) / (lo + 0.05)


def tokens(css, selector):
    block = css[css.index(selector + " {"):]
    block = block[:block.index("}")]
    return dict(re.findall(r"--([\w-]+):\s*(#[0-9a-fA-F]{6})\b", block))


def contrast_failures(theme, t):
    pairs = [(fg, bg, TEXT_MIN) for fg in TEXT for bg in SURFACES]
    pairs += [(mark, "panel", MARK_MIN) for mark in MARKS]
    return [f"{theme}: --{a} on --{b} = {contrast(t[a], t[b]):.2f} < {need}"
            for a, b, need in pairs if contrast(t[a], t[b]) < need]


def chip_failures(t):
    cats = [k for k in t if k.startswith("cat-") and not k.endswith("-fg")]
    return [f"chip {c} = {contrast(t[c], t[c + '-fg']):.2f}" for c in cats if contrast(t[c], t[c + "-fg"]) < TEXT_MIN]


def main():
    js, css_size = first_load_bytes()
    fonts = sum(p.stat().st_size for p in (SRC / "fonts").glob("*.woff2"))
    css = (SRC / "app.css").read_text()
    dark, light = tokens(css, ":root"), tokens(css, ':root[data-theme="light"]')
    failures = [f"{name}: {size} B > {limit} B" for name, size, limit in
                (("first-load JS gz", js, JS_BUDGET), ("CSS gz", css_size, CSS_BUDGET), ("fonts", fonts, FONT_BUDGET))
                if size > limit]
    failures += contrast_failures("dark", dark) + contrast_failures("light", light) + chip_failures(dark)
    failures += ramp_failures("dark", dark) + ramp_failures("light", light)
    print(f"first-load JS {js} B gz, CSS {css_size} B gz, fonts {fonts} B")
    for f in failures:
        print("FAIL:", f)
    if not (SRC / "fonts" / "OFL.txt").is_file():
        failures.append("missing font licence")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
