#!/bin/sh
# Renders every scene headless, as a PNG and an element tree, and compares each tree with
# its design board. Run from the repository root; the output goes to target/screens.
set -u
out=target/screens
mkdir -p "$out"
cargo build --quiet || exit 1
status=0
while read -r scene size board extra; do
    ./target/debug/Ribbon --scene "$scene" --size "$size" --scale 1 --settle --snap "$out/$scene.png" --tree "$out/$scene.json" 2>/dev/null
    # shellcheck disable=SC2086
    python3 scripts/check_board.py "$board" "$out/$scene.json" Quire=Ribbon $extra || status=1
done <<EOF
covers 1440x900 01
table 1440x900 02
highlights 1440x900 03
reader 1440x900 04
reader-scroll 1440x900 05
reader-night 1440x900 06
fetch 1440x900 07 inside=fetch
first-run 1040x720 08
empty 1440x900 09
states 1440x994 10 only=302-0
EOF
exit $status
