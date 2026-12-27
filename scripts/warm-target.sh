#!/bin/sh
# Clones the built dependencies of a different worktree into `target/` of this worktree. Then the
# first build compiles only Ribbon. On APFS, a clone uses no disk space.
set -eu
cd "$(git rev-parse --show-toplevel)"
[ -e target ] && exit 0

git worktree list --porcelain | sed -n 's/^worktree //p' | while read -r other; do
  cmp -s "$other/Cargo.lock" Cargo.lock || continue
  for built in "$other"/target/*/.fingerprint; do
    [ -d "$built" ] || continue
    mkdir -p target
    cp -Rpc "$(dirname "$built")" target/
  done
  [ -d target ] || continue
  # Cargo gives Ribbon the same artifact names in each worktree and compares only file times.
  # Without these artifacts, cargo always compiles the code of this worktree.
  # `find` divides the files between commands, because `deps` can hold too many for one `rm`.
  find target -mindepth 2 -maxdepth 3 \( -name incremental -o -name 'ribbon-*' -o -name 'Ribbon*' \) -prune -exec rm -rf {} +
  break
done