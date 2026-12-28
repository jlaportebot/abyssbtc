#!/usr/bin/env python3
"""Copy frontend/src to frontend/dist with content-hashed asset names.

Everything except index.html is renamed `<name>.<hash8>.<ext>` and placed under
dist/assets/ (directory structure preserved). JS modules keep their source
specifiers; an import map in index.html maps each unhashed URL to its hashed
file, so a changed module never invalidates its importers.

Only the STATIC import graph of assets/main.js (`import ... from '...'` and
`import '...'` followed recursively; dynamic import(...) is not followed) is
emitted as modulepreload links and written to dist/preload.json, so the first
page never preloads lazily-imported views.
"""
import hashlib
import json
import re
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent / "frontend"
SRC, DIST = ROOT / "src", ROOT / "dist"
HASH_LEN = 8
GRAPH_PREFIX = "/assets/graph/"
GRAPH_WASM = "/assets/graph/pkg/abyss_webgl_bg.wasm"
ASSET_PREFIX = "/assets/"
MAIN_URL = "/assets/main.js"
SQ = "'"

STATIC_IMPORTS = [
    re.compile(r"^\s*import\s+" + SQ + r"([^" + SQ + r"]+)" + SQ + r"\s*;?\s*$", re.M),
    re.compile(r"^\s*import\s+.+\bfrom\s+" + SQ + r"([^" + SQ + r"]+)" + SQ, re.M),
]


def hashed(rel: Path, data: bytes) -> str:
    digest = hashlib.sha256(data).hexdigest()[:HASH_LEN]
    return f"{rel.with_suffix('').as_posix()}.{digest}{rel.suffix}"


def rewrite_urls(css: bytes, mapping: dict) -> bytes:
    """Point url('/name') in a stylesheet at the content-hashed asset."""
    for src_url, dist_url in mapping.items():
        css = css.replace(f"url('/{src_url[len(ASSET_PREFIX):]}')".encode(), f"url('{dist_url}')".encode())
    return css


def strip_comments(css: bytes) -> bytes:
    """Readers need neither the comments (a tenth of the compressed stylesheet) nor the indents."""
    return re.sub(rb"\n\s+", b"\n", re.sub(rb"/\*.*?\*/\n?", b"", css, flags=re.S))


def import_urls(path: Path) -> list[str]:
    """/assets/... URLs statically imported by one JS file (never dynamic import)."""
    out = []
    text = path.read_text(encoding="utf-8")
    src_root = SRC.resolve()
    for rx in STATIC_IMPORTS:
        for m in rx.finditer(text):
            spec = m.group(1)
            target = (path.parent / spec).resolve()
            if not target.is_file() or target.suffix != ".js":
                continue
            try:
                rel = target.relative_to(src_root)
            except ValueError:
                continue
            out.append(f"{ASSET_PREFIX}{rel.as_posix()}")
    return out


def static_graph() -> list[str]:
    """Unhashed /assets/... paths of the static import graph of main.js.

    main.js itself is excluded: the page loads it directly via a script tag.
    """
    found = {MAIN_URL}
    stack = [SRC / "main.js"]
    while stack:
        for url in import_urls(stack.pop()):
            if url in found:
                continue
            found.add(url)
            stack.append(SRC / url[len(ASSET_PREFIX):])
    return sorted(found - {MAIN_URL})


def main() -> int:
    if not (SRC / "index.html").is_file():
        print(f"missing {SRC}/index.html", file=sys.stderr)
        return 1
    shutil.rmtree(DIST, ignore_errors=True)
    mapping = {}
    # Stylesheets last: the url('/...') references in them need the other files' hashed names.
    for path in sorted(SRC.rglob("*"), key=lambda p: (p.suffix == ".css", p)):
        if not path.is_file() or path.name == "index.html":
            continue
        rel = path.relative_to(SRC)
        data = path.read_bytes()
        if path.suffix == ".css":
            data = strip_comments(rewrite_urls(data, mapping))
        out = hashed(rel, data)
        target = DIST / "assets" / out
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        mapping[f"{ASSET_PREFIX}{rel.as_posix()}"] = f"{ASSET_PREFIX}{out}"

    page = (SRC / "index.html").read_text()
    modules = {k: v for k, v in mapping.items() if k.endswith(".js")}
    # Module workers cannot see the page's import map, so the graph client resolves its worker,
    # wasm glue and .wasm URLs with import.meta.resolve(); the wasm file therefore needs an entry,
    # as do the stylesheets a view loads itself.
    imports = {k: v for k, v in mapping.items() if k.endswith((".js", ".wasm", ".css"))}
    page = page.replace('<script type="importmap">{}</script>',
                        '<script type="importmap">' + json.dumps({"imports": imports}, separators=(",", ":")) + "</script>")
    graph = static_graph()
    (DIST / "preload.json").write_text(json.dumps(graph, separators=(",", ":")) + "\n")
    preload = "\n".join(f'<link rel="modulepreload" href="{mapping[k]}">' for k in graph)
    page = page.replace("<!--PRELOAD-->", preload)
    for src_url, dist_url in mapping.items():
        page = re.sub(r'(href|src)="/' + re.escape(src_url[len(ASSET_PREFIX):]) + '"', rf'\1="{dist_url}"', page)
    graph_flag = "1" if GRAPH_WASM in mapping else "0"
    page = page.replace("</head>", f'<meta name="abyss-graph" content="{graph_flag}">\n</head>', 1)
    (DIST / "index.html").write_text(page)
    if graph_flag == "0":
        print("note: frontend/src/graph/pkg missing (run scripts/build-wasm.sh); the trace page shows a fallback", file=sys.stderr)
    print(f"built {len(mapping)} assets -> {DIST}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
