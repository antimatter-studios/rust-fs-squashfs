#!/usr/bin/env bash
set -euo pipefail

# Image comparisons must use common::snapshot_image/assert_images_equal so
# test memory stays bounded regardless of image size. Keep the search narrow
# to path variables conventionally holding complete images; ordinary small
# exported files and fuzz inputs are intentionally read as bytes.
#
# The search is grep, which every runner has. Only its status 1 means "searched
# every file, found nothing": anything above that (a missing file, no grep at
# all) checked less than it should have, and fails (#331).
status=0
grep -nE 'fs::read[[:space:]]*\([[:space:]]*&?(image|img|disk)([^[:alnum:]_]|$)' \
  tests/cli_export_kernel.rs tests/cli_export_tree_kernel.rs \
  tests/cli_ls_recursive_kernel.rs tests/cli_xattr_kernel.rs || status=$?
case "$status" in
  0)
    echo 'whole-image fs::read found; use common::snapshot_image and assert_images_equal' >&2
    exit 1
    ;;
  1) ;;
  *)
    echo "the search for whole-image fs::read failed (grep status $status), so nothing was proved" >&2
    exit 1
    ;;
esac
