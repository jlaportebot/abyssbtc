#!/usr/bin/env bash
# Builds crates/abyss-webgl for the browser into frontend/src/graph/pkg (gitignored).
# Speed-tuned release profile via env: the layout step is the hot path in the worker.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
export CARGO_PROFILE_RELEASE_OPT_LEVEL="${CARGO_PROFILE_RELEASE_OPT_LEVEL:-3}"
export CARGO_PROFILE_RELEASE_LTO="${CARGO_PROFILE_RELEASE_LTO:-fat}"
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-1}"
export CARGO_PROFILE_RELEASE_PANIC="${CARGO_PROFILE_RELEASE_PANIC:-abort}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
out="$root/frontend/src/graph/pkg"
wasm-pack build "$root/crates/abyss-webgl" --target web --release --no-typescript --out-dir "$out" --out-name abyss_webgl
rm -f "$out/.gitignore" "$out/package.json" "$out/README.md"
wasm="$out/abyss_webgl_bg.wasm"
echo "wasm: $(stat -c %s "$wasm") bytes raw, $(gzip -9 -c "$wasm" | wc -c) bytes gzip"
