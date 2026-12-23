#!/usr/bin/env bash
# no-whole-image-reads.sh fails when it cannot search, and finds what it is
# there to find.
#
# It searched with a tool the CI runners do not have, inside an `if` that read
# "command not found" as "nothing found", so there it passed having checked
# nothing (#331). Each case below runs the guard on a small tree of its own.
#
#   bash tests/scripts/test-no-whole-image-reads.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
GUARD=tests/scripts/no-whole-image-reads.sh
FILES=(
    tests/cli_export_kernel.rs
    tests/cli_export_tree_kernel.rs
    tests/cli_ls_recursive_kernel.rs
    tests/cli_xattr_kernel.rs
)
FOUND='whole-image fs::read found'

pass=0; fail=0
ok()  { pass=$((pass + 1)); }
bad() { fail=$((fail + 1)); printf '  FAIL  %s\n' "$*"; }

mkdir -p "$REPO/tmp"
SANDBOX="$(mktemp -d "$REPO/tmp/no-whole-image-reads.XXXXXX")"
trap 'rm -rf "$SANDBOX"' EXIT HUP INT TERM
TREE="$SANDBOX/tree"
mkdir -p "$SANDBOX/no-tools"

# A tree whose four files hold only reads the guard allows.
fresh_tree() {
    rm -rf "$TREE"
    mkdir -p "$TREE/tests/scripts"
    cp "$REPO/$GUARD" "$TREE/$GUARD"
    local f
    for f in "${FILES[@]}"; do
        printf 'let a = std::fs::read(&dest);\nlet b = std::fs::read(&image_list);\n' > "$TREE/$f"
    done
}

# Runs the tree's guard with $1 as PATH; sets $out and $status.
run_guard() {
    status=0
    out="$(cd "$TREE" && PATH="$1" "$BASH" "$GUARD" 2>&1)" || status=$?
}

# --- 1. A tree with nothing to find passes. -------------------------------
fresh_tree
run_guard "$PATH"
if [ "$status" -eq 0 ]; then ok; else bad "a clean tree was refused ($status): $out"; fi

# --- 2. No search tool: nothing was checked, so it fails. -----------------
run_guard "$SANDBOX/no-tools"
if [ "$status" -ne 0 ]; then ok; else bad "passed with no search tool on PATH: $out"; fi

for f in "${FILES[@]}"; do
    # --- 3. A file it names is gone: that file was not checked. -----------
    fresh_tree
    rm "$TREE/$f"
    run_guard "$PATH"
    if [ "$status" -ne 0 ]; then ok; else bad "passed with $f missing: $out"; fi

    # --- 4. A planted whole-image read is found, and named. ---------------
    for read in 'fs::read(&image)' 'fs::read(img)' 'fs::read ( &disk )' 'fs::read(&image.path)'; do
        fresh_tree
        printf 'let c = std::%s;\n' "$read" >> "$TREE/$f"
        run_guard "$PATH"
        if [ "$status" -ne 0 ] && [[ "$out" == *"$FOUND"* && "$out" == *"$f:3:"* ]]; then ok; else
            bad "$read planted in $f was not reported ($status): $out"
        fi
    done
done

printf 'no-whole-image-reads: %d passed, %d failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
