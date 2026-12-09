#!/usr/bin/env bash
# build.sh — build this repository's oracle once, in a container, and export it.
#
#   scripts/oracle/build.sh            # build if the tar is not there
#   scripts/oracle/build.sh --force    # rebuild
#
# THE SAME COMMAND IN CI AND ON A WORKSTATION.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
PIN="$(cat "$REPO/scripts/oracle/squashfs-tools.pin")"
OUT="${FLTH_ORACLE_DIR:-$REPO/.oracle}"
TAR="$OUT/squashfs-tools-$PIN.tar"

if [ -f "$TAR" ] && [ "${1:-}" != "--force" ]; then
    echo "oracle: $TAR is already built (--force rebuilds it)"
    exit 0
fi

mkdir -p "$OUT"
docker build --build-arg "pin=$PIN" \
    -t "squashfs-tools-oracle:$PIN" \
    -f "$REPO/scripts/oracle/Dockerfile.squashfs-tools" "$REPO"

name="squashfs-tools-oracle-export-$$"
docker create --name "$name" "squashfs-tools-oracle:$PIN" >/dev/null
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
docker cp "$name:/out" "$TAR.d"
docker rm -f "$name" >/dev/null
trap - EXIT
tar -C "$TAR.d" -cf "$TAR" .
rm -rf "$TAR.d"
echo "oracle: $TAR ($(du -h "$TAR" | cut -f1))"
