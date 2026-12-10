#!/usr/bin/env bash
# scripts/check-dependencies.sh names a lockfile that is behind a published
# release of an internal dependency, and says nothing when it is not.
#
# The manifest asks for core as "0", so the version a build uses lives in
# Cargo.lock and nothing in the tree moves when core publishes: every test
# keeps passing against a release from weeks ago. A check that passed for a
# lockfile that is behind, or failed for one that is not, would read exactly
# like a working gate -- so both halves are asserted, against a stub cargo
# that is not cargo at all.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
SANDBOX="$(mktemp -d)"
trap 'rm -rf "$SANDBOX"' EXIT
mkdir -p "$SANDBOX/bin"

fails=0
ok()   { echo "  ok    $*"; }
fail() { echo "  FAIL  $*"; fails=$((fails + 1)); }

# A cargo whose answer the case decides. Anything else it is asked is a
# failure, so a case that stops calling cargo cannot pass silently.
stub() {
    printf '#!/bin/sh\necho "$@" >> "%s/calls"\n%s\n' "$SANDBOX" "$1" > "$SANDBOX/bin/cargo"
    chmod +x "$SANDBOX/bin/cargo"
    : > "$SANDBOX/calls"
}

run() { PATH="$SANDBOX/bin:$PATH" bash "$REPO/scripts/check-dependencies.sh" 2>&1; }

stub 'echo "    Updating rust-fs-core v0.5.0 -> v0.5.3"; exit 0'
if out="$(run)"; then
    fail "a lockfile behind a release passes"
elif ! grep -q 'Updating rust-fs-core v0.5.0 -> v0.5.3' <<<"$out"; then
    fail "the reading that is behind was not printed: $out"
elif ! grep -q 'cargo update -p rust-fs-core' <<<"$out"; then
    fail "the fix was not named: $out"
elif ! grep -q '::error::rust-fs-core in Cargo.lock is behind' <<<"$out"; then
    fail "the failure does not name the package as an error: $out"
else
    ok "a lockfile behind a release fails, naming the package and the fix"
fi
grep -q -- '-p rust-fs-core' "$SANDBOX/calls" ||
    fail "cargo was not asked about rust-fs-core: $(cat "$SANDBOX/calls")"

stub 'echo "    Updating crates.io index"; exit 0'
if out="$(run)"; then
    ok "a lockfile that is current passes, printing what it holds"
    grep -q 'Cargo.lock holds the newest published release of: rust-fs-core' <<<"$out" ||
        fail "the passing line does not name what it read: $out"
else
    fail "a current lockfile fails: $out"
fi

stub 'echo "error: no matching package named \`rust-fs-core\`" >&2; exit 101'
if out="$(run)"; then
    fail "a cargo that cannot resolve passes"
elif ! grep -q 'could not resolve the dependencies' <<<"$out"; then
    fail "an unresolvable cargo failed for another reason: $out"
else
    ok "a cargo that cannot resolve fails, naming the resolution"
fi

echo; if [ "$fails" -eq 0 ]; then echo "PASS  check-dependencies.sh fails only for a lockfile that is behind"; fi
exit "$fails"
