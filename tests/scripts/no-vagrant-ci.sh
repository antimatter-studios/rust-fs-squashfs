#!/usr/bin/env bash
# The harness's CI setup provisions QEMU guests. Reject obsolete host setup
# and cache references in the repository's CI and harness entry points.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
if git -C "$repo" grep -n -i vagrant -- .github chores.yml scripts fs-linux-test-harness.toml; then
    echo "no-vagrant-ci: obsolete Vagrant references found" >&2
    exit 1
else
    status=$?
    # git grep uses 1 for no matches. Errors must fail the guard.
    if [ "$status" -ne 1 ]; then
        exit "$status"
    fi
fi
echo "no-vagrant-ci: CI and harness entry points are clear"
