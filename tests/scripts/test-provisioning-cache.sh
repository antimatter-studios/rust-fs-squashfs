#!/usr/bin/env bash
# test-provisioning-cache.sh — the cache of what vm-setup.sh builds.
#
# A provisioning boot is the only boot whose writes reach the machine's
# disk, and the harness re-runs the setup script whenever it changes. Without
# a cache, editing a comment in it re-runs apt-get and rebuilds
# squashfs-tools from source for the same pin. The built prefix is packed
# into the harness's share instead, keyed by every input, and the next
# provisioning boot unpacks it.
#
# THE KEY IS THE WHOLE CORRECTNESS OF THAT: a cache that answers for a
# different input is a stale oracle, and the failure would look like a
# squashfs-tools bug rather than a cache one. So this proves the key moves
# for each input, that a key over an unreadable harness ref fails rather
# than hashing the word, and that a tarball that does not verify is ignored
# and rebuilt rather than used.
#
# It sources the script, the way rust-fs-ntfs's tests source
# scripts/matrix-fetch-diag.sh: everything below main() touches no apt, no
# root and no VM, and main() itself is skipped by the BASH_SOURCE guard.
#
# Nothing skips. A missing sha256sum, tar or git fails, naming what it is
# needed for.
# shellcheck disable=SC2016  # the single quotes are bash -c's own script
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT" || exit 1

pass=0; fail=0
ok() { pass=$((pass + 1)); }
bad() { fail=$((fail + 1)); printf '  FAIL  %s\n' "$1"; }

for tool in sha256sum tar git; do
    command -v "$tool" >/dev/null 2>&1 ||
        bad "$tool is not installed; the cache key and its tarball need it"
done

[ -x scripts/vm-setup.sh ] ||
    bad "scripts/vm-setup.sh is not executable"
bash -n scripts/vm-setup.sh 2>/dev/null ||
    bad "scripts/vm-setup.sh does not parse"
ok

tmp="$(mktemp -d "${TMPDIR:-/tmp}/provisioning-cache.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# The inputs the key is over. FLTH_BOX_KEY stands in for the box the
# harness exports, and a fixed harness ref needs no remote at all.
export FLTH_BOX_KEY=test-box
export LINUX_HARNESS_REF=v9.9.9
export FLTH_SHARE="$tmp/share"
mkdir -p "$FLTH_SHARE"
unset LINUX_HARNESS_SHA LINUX_HARNESS_URL 2>/dev/null || true

# A COPY OF THE SCRIPT, because the key hashes its own bytes: an edited
# copy is exactly the input a new setup script presents.
cp scripts/vm-setup.sh "$tmp/setup-a.sh"
cp scripts/vm-setup.sh "$tmp/setup-b.sh"
# The pin is read from /repo in the guest, where the harness mounts this
# checkout. On the host it is read from here, so the copies name the same
# file and the key is over the same script.
sed -i "s|^REPO=/repo$|REPO=$ROOT|" "$tmp/setup-a.sh" "$tmp/setup-b.sh"
printf '\n# one more comment: a changed setup script\n' >> "$tmp/setup-b.sh"

# `env ARGS bash -c` rather than `VAR=value key`: the function's own
# environment is what matters, and this makes that explicit.
key_env() {
    local script="$1"; shift
    env "$@" bash -c '. "$1" >/dev/null; provisioning_cache_key' _ "$script"
}
key() { key_env "$1"; }
store() { bash -c '. "$1" >/dev/null; provisioning_cache_store "$2" "$3"' _ "$1" "$2" "$3"; }
restore() { bash -c '. "$1" >/dev/null; provisioning_cache_restore "$2" "$3"' _ "$1" "$2" "$3"; }

# THE KEY IS A SHA-256, stable while every input stands still.
first="$(key "$tmp/setup-a.sh")"
case "$first" in
    *[!0-9a-f]*) bad "the key is not hexadecimal: $first" ;;
    *) [ "${#first}" -eq 64 ] || bad "the key is ${#first} characters, not 64" ;;
esac
[ "$(key "$tmp/setup-a.sh")" = "$first" ] ||
    bad "the key moves while every input stands still"
ok

# EACH INPUT MOVES IT: the script's bytes, the harness, the box.
[ "$(key "$tmp/setup-b.sh")" != "$first" ] ||
    bad "the key did not change when the setup script changed"
[ "$(key_env "$tmp/setup-a.sh" LINUX_HARNESS_REF=v9.9.8)" != "$first" ] ||
    bad "the key did not change when the harness ref changed"
[ "$(key_env "$tmp/setup-a.sh" FLTH_BOX_KEY=another-box)" != "$first" ] ||
    bad "the key did not change when the box changed"
ok

# A MOVING REF IS THE COMMIT IT NAMES, not the word. chores.yml pins a
# tag today, but `latest` is the one ref a release moves, and a key over
# it would answer the old tools for ever.
harness="$tmp/harness"
git init -q "$harness"
printf 'one\n' > "$harness/one"
git -C "$harness" add -A
git -C "$harness" -c user.email=cache@test -c user.name=cache commit -qm one
git -C "$harness" tag latest
moving="$(key_env "$tmp/setup-a.sh" LINUX_HARNESS_REF=latest LINUX_HARNESS_URL="$harness")" ||
    bad "the key failed over a readable moving ref"
printf 'two\n' > "$harness/two"
git -C "$harness" add -A
git -C "$harness" -c user.email=cache@test -c user.name=cache commit -qm two
git -C "$harness" tag -f latest >/dev/null
[ "$(key_env "$tmp/setup-a.sh" LINUX_HARNESS_REF=latest LINUX_HARNESS_URL="$harness")" != "$moving" ] ||
    bad "the key did not change when the harness's latest tag moved"
ok

# AN UNREADABLE REF FAILS, rather than hashing the word.
if key_env "$tmp/setup-a.sh" LINUX_HARNESS_REF=latest LINUX_HARNESS_URL="$tmp/no-such-harness" \
    >/dev/null 2>&1; then
    bad "an unreadable harness ref gave a key"
fi
# LINUX_HARNESS_SHA short-circuits the lookup for a caller that already
# resolved the tag, and still names the same commit.
resolved="$(git -C "$harness" rev-parse latest)"
[ "$(key_env "$tmp/setup-a.sh" LINUX_HARNESS_REF=latest LINUX_HARNESS_URL="$tmp/no-such-harness" \
    LINUX_HARNESS_SHA="$resolved")" = \
  "$(key_env "$tmp/setup-a.sh" LINUX_HARNESS_REF=latest LINUX_HARNESS_URL="$harness")" ] ||
    bad "LINUX_HARNESS_SHA did not name the commit the tag resolved to"
ok

# THE DEFAULTS IN THE SCRIPT ARE THE PIN IN chores.yml. The guest cannot
# see the checkout that booted it, so the script carries the pin and this
# is what keeps the two from drifting apart.
pin_ref="$(sed -n 's/^ *LINUX_HARNESS_REF: *//p' chores.yml | sed -n 1p)"
pin_url="$(sed -n 's/^ *LINUX_HARNESS_URL: *//p' chores.yml | sed -n 1p)"
read -r script_ref script_url < <(
    # The copy, not the checkout: it differs only in REPO, which the guest
    # mounts at /repo and this host does not have.
    env -u LINUX_HARNESS_REF -u LINUX_HARNESS_URL -u LINUX_HARNESS_SHA -u FLTH_SHARE \
        bash -c '. "$1" >/dev/null; printf "%s %s\n" "$HARNESS_REF" "$HARNESS_URL"' _ "$tmp/setup-a.sh"
)
[ "$script_ref" = "$pin_ref" ] ||
    bad "vm-setup.sh defaults the harness to '$script_ref', chores.yml pins '$pin_ref'"
[ "$script_url" = "$pin_url" ] ||
    bad "vm-setup.sh defaults the harness URL to '$script_url', chores.yml pins '$pin_url'"
ok

# A COLD KEY BUILDS AND PACKS. The prefix is made by hand: what the
# script's build would install, and nothing else.
root="$tmp/root"
mkdir -p "$root/usr/local/bin" "$root/usr/local/lib"
for tool in mksquashfs unsquashfs sqfstar; do
    printf '%s\n' "$tool" > "$root/usr/local/bin/$tool"
    chmod 755 "$root/usr/local/bin/$tool"
done
printf '4.6.1\n' > "$root/usr/local/lib/squashfs-tools.pin"
bash -c '. "$1" >/dev/null; ! provisioning_tools_present "$2"' _ "$tmp/setup-a.sh" "$tmp/empty" ||
    bad "tools are present before anything was built"
cache_key="$(key "$tmp/setup-a.sh")"
store "$tmp/setup-a.sh" "$cache_key" "$root" || bad "a cold key did not pack"
tarball="$FLTH_SHARE/provisioning-cache/$cache_key.tar.gz"
[ -f "$tarball" ] || bad "the tarball was not written to the share"
[ -f "$tarball.sha256" ] || bad "the checksum beside the tarball was not written"
( cd "$FLTH_SHARE/provisioning-cache" && sha256sum -c --status "$cache_key.tar.gz.sha256" ) ||
    bad "the tarball does not match its own checksum"
ok

# A MATCHING KEY UNPACKS AND SKIPS. The skip is the stamp: the build
# block asks provisioning_tools_present, and the tarball carries the pin.
restored="$tmp/restored"
mkdir -p "$restored"
restore "$tmp/setup-a.sh" "$cache_key" "$restored" ||
    bad "a matching key did not unpack"
bash -c '. "$1" >/dev/null; provisioning_tools_present "$2"' _ "$tmp/setup-a.sh" "$restored" ||
    bad "a restored cache does not skip the build"
[ "$(cat "$restored/usr/local/lib/squashfs-tools.pin" 2>/dev/null)" = 4.6.1 ] ||
    bad "the restored stamp is not the pin"
cmp -s "$root/usr/local/bin/mksquashfs" "$restored/usr/local/bin/mksquashfs" ||
    bad "the restored mksquashfs is not the one that was packed"
[ -x "$restored/usr/local/bin/mksquashfs" ] ||
    bad "the restored mksquashfs lost its mode"
ok

# A TARBALL THAT FAILS ITS CHECKSUM IS IGNORED, never used: the caller
# rebuilds, and does not unpack a byte of it.
printf 'corrupt\n' >> "$tarball"
unpacked="$tmp/unpacked"
mkdir -p "$unpacked"
if restore "$tmp/setup-a.sh" "$cache_key" "$unpacked" >/dev/null 2>&1; then
    bad "a corrupt tarball was unpacked"
fi
[ -z "$(ls -A "$unpacked")" ] || bad "a corrupt tarball unpacked files"
# A tarball with no checksum beside it is a write that died half way.
rm -f "$tarball.sha256"
if restore "$tmp/setup-a.sh" "$cache_key" "$unpacked" >/dev/null 2>&1; then
    bad "a tarball with no checksum was unpacked"
fi
ok

# A CORRUPT ENTRY IS REBUILT AND REPLACED, and the next boot unpacks it.
store "$tmp/setup-a.sh" "$cache_key" "$root" ||
    bad "the rebuilt tools were not packed over the corrupt entry"
second="$(mktemp -d "$tmp/second.XXXXXX")"
restore "$tmp/setup-a.sh" "$cache_key" "$second" ||
    bad "the rebuilt tarball was not used"
[ "$(cat "$second/usr/local/lib/squashfs-tools.pin" 2>/dev/null)" = 4.6.1 ] ||
    bad "the rebuilt tarball does not carry the stamp"
ok

# A KEY WITH NO TARBALL IS A MISS, and a boot with no share at all does
# the work rather than failing.
missing_key="$(printf 'not a key\n' | sha256sum | cut -d' ' -f1)"
if restore "$tmp/setup-a.sh" "$missing_key" "$unpacked" >/dev/null 2>&1; then
    bad "a key with no tarball was restored"
fi
if env FLTH_SHARE= bash -c '. "$1" >/dev/null; provisioning_cache_restore "$2" "$3"' \
    _ "$tmp/setup-a.sh" "$cache_key" "$unpacked"; then
    bad "a boot with no share restored a cache"
fi
if env FLTH_SHARE= bash -c '. "$1" >/dev/null; provisioning_cache_store "$2" "$3"' \
    _ "$tmp/setup-a.sh" "$cache_key" "$root"; then
    bad "a boot with no share packed a cache"
fi
ok

if [ "$fail" -ne 0 ]; then
    printf 'test-provisioning-cache: %d failed, %d passed\n' "$fail" "$pass"
    exit 1
fi
printf 'test-provisioning-cache: all %d checks passed\n' "$pass"
