#!/usr/bin/env bash
# Proves a rollback works with real stores: the old release writes a store, it is
# snapshotted with deploy-remote.sh, this tree writes to it, the snapshot is
# restored and the old release reads every block again.
#   scripts/test-rollback-compat.sh [old-commit]
# Builds the old commit in a temporary worktree with its own target dir, linking
# the librocksdb already built in $CARGO_TARGET_DIR (same crate version).
set -euo pipefail
cd "$(dirname "$0")/.."

old_commit=${1:-a19f2b5}
work=$(mktemp -d "${1:-/tmp}/rollback-compat.XXXXXX")
target=${CARGO_TARGET_DIR:-$PWD/target}
example=crates/abyss-store/examples/rollback_compat_new.rs

cleanup() {
  rm -f "$example"
  [ ! -d "$work/old" ] || git worktree remove --force "$work/old"
  rm -rf "$work"
}
trap cleanup EXIT

[ "$(git show "$old_commit:Cargo.lock" | grep -A1 '"librocksdb-sys"')" = \
  "$(grep -A1 '"librocksdb-sys"' Cargo.lock)" ] || {
  echo "librocksdb-sys versions differ; cannot reuse the library" >&2
  exit 1
}
lib=$(dirname "$(find "$target"/debug/build/librocksdb-sys-*/out -maxdepth 1 -name librocksdb.a | head -n 1)")

mkdir -p crates/abyss-store/examples
cp scripts/rollback-compat/new_store.rs "$example"
CARGO_TARGET_DIR=$target cargo build -q -p abyss-store --example rollback_compat_new -j 2

git worktree add -q --detach "$work/old" "$old_commit"
mkdir -p "$work/old/crates/abyss-store/examples"
cp scripts/rollback-compat/old_store.rs "$work/old/crates/abyss-store/examples/"
(cd "$work/old" && ROCKSDB_LIB_DIR=$lib ROCKSDB_STATIC=1 SNAPPY_LIB_DIR=$lib SNAPPY_STATIC=1 \
  RUSTFLAGS="-C link-arg=-lstdc++" CARGO_TARGET_DIR="$work/old-target" \
  cargo build -q -p abyss-store --example old_store -j 2)
old=$work/old-target/debug/examples/old_store

export REMOTE=$work/box
mkdir -p "$REMOTE"
# shellcheck source=scripts/deploy-remote.sh
. scripts/deploy-remote.sh

"$old" write "$REMOTE/db"
"$old" verify "$REMOTE/db"
mkdir "$REMOTE/db.snapshot"
copy_store "$REMOTE/db" "$REMOTE/db.snapshot/db"
echo "snapshot: $(find "$REMOTE/db.snapshot/db" -name '*.sst' | wc -l) linked tables"
"$target/debug/examples/rollback_compat_new" "$REMOTE/db"
gone=$(find "$REMOTE/db.snapshot/db" -name '*.sst' -links 1 | wc -l)
echo "tables the new build compacted away, kept alive by the snapshot: $gone"
if "$old" verify "$REMOTE/db" 2>"$work/err"; then
  echo "FAIL: the old build reads the new store, the test proves nothing" >&2
  exit 1
fi
echo "without a restore the old build fails: $(grep -o 'unknown block flags' "$work/err" | head -n 1)"
restore_store "$REMOTE/db"
"$old" verify "$REMOTE/db"
echo "rollback compatibility: ok"
