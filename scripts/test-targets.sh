#!/usr/bin/env bash
#
# test-targets.sh unit|images|oracle|kernel|all|rest — print the `cargo test`
# target and libtest arguments for one tier of the suite.
#
#   unit    the library, the binaries, and every tests/*.rs that reaches
#           neither a fixture nor the VM: no tool, no kernel, no harness
#   images  the tests that read a committed fixture but need no VM —
#           everything a host without KVM (GitHub's arm64 runners) can
#           still run
#   oracle  every tests/*.rs that runs a squashfs-tools tool (in the VM)
#   kernel  every tests/*.rs that mounts one of our images with the real
#           kernel (in the VM)
#   all     every test the four tiers above cover, in one selection:
#           what the in-guest suite runs. NOT a bare `cargo test`, so a
#           tier deliberately left out of `all` stays out of both.
#   rest    the unit selection in the test-opt profile: `chore test:native`
#           runs the images, oracle and kernel tiers in that profile first,
#           so the release pass runs only what they did not, and running
#           them a second time would prove nothing new.
#
# DERIVED FROM THE TESTS THEMSELVES, not from a list someone has to keep
# in step. A test names a fixture through `test-disks` or one of
# `common`'s accessors, reaches a tool only through
# `fs_squashfs_test_support::oracle` / `assert_unsquashfs_walks` /
# `mksquashfs_from_guest_tree` — or `common`'s wrappers over them — and
# the kernel only through `guest_kernel_*`. Those helpers fail, never
# skip, when the VM or the tool is missing, and tests/test_contract.rs
# fails the suite if a test reaches either any other way. So the
# classification cannot drift without something going red.
#
# WHY THE `common` WRAPPERS ARE LISTED TOO. Unlike the sibling drivers,
# this suite's tests do not call the oracle helpers directly: they call
# `common::build_with_mksquashfs`, `build_with_mksquashfs_args` and
# `unsquashfs_extract_file`, which are thin wrappers. Matching only the
# support crate's names would classify every one of those files as a unit
# test — which would run it on the no-VM job, where it would fail, and
# that is the failure this file exists to make impossible.
#
# THE TIERS ARE DISJOINT, so the tasks together run each file once. A
# file that reaches more than one oracle is placed at the most specific:
# the kernel first, then the tools. A kernel test that also builds its
# image with `mksquashfs` has the kernel's verdict.
#
# Library tests that need a fixture or the VM would live in modules named
# `needs_host`; `unit` excludes them with cargo's name filter. There are
# none today — src/ is pure parsing — and the filter is what keeps that
# true by construction rather than by inspection.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"

# A tool, reached directly or through one of common's wrappers.
TOOL='oracle\(|assert_unsquashfs_walks\(|mksquashfs_from_guest_tree\(|build_with_mksquashfs|unsquashfs_extract_file\('
# The real kernel, which is only ever reached in the guest.
KERNEL='guest_kernel_'
# A committed fixture, by path or through common's accessors.
FIXTURE='test-disks|test_disks_dir\(|basic_fixture_path\(|fixture_bytes\(|basic_big_bin\('
# Anything that leaves this process at all.
HOST="$FIXTURE|$TOOL|$KERNEL"
# Anything that needs the VM.
VM="$TOOL|$KERNEL"

tier="${1:-}"
case "$tier" in
    unit|images|oracle|kernel|all|rest) ;;
    *) echo "usage: test-targets.sh unit|images|oracle|kernel|all|rest" >&2; exit 2 ;;
esac

filters=()
for f in "$REPO"/tests/*.rs; do
    name="$(basename "$f" .rs)"
    # The shared executable and the isolated fuzz watchdog are Cargo
    # targets. Only the modules inside the shared executable get filters.
    case "$name" in main|fuzz_decoders) continue ;; esac
    if ! grep -Fxq "mod $name;" "$REPO/tests/main.rs"; then
        echo "test-targets.sh: register $name in tests/main.rs." >&2
        exit 1
    fi
    case "$tier" in
        unit|rest)
            # Keep the library, CLI, support crate, and isolated fuzz
            # tests. Filter out only host-dependent integration modules.
            if grep -qE "$HOST" "$f"; then filters+=(--skip "$name::"); fi
            ;;
        images)
            if grep -qE "$FIXTURE" "$f" && ! grep -qE "$VM" "$f"; then
                filters+=("$name::")
            fi
            ;;
        oracle)
            if grep -qE "$TOOL" "$f" && ! grep -qE "$KERNEL" "$f"; then
                filters+=("$name::")
            fi
            ;;
        kernel)
            if grep -qE "$KERNEL" "$f"; then filters+=("$name::"); fi
            ;;
    esac
done

# Without a positive filter, libtest would run the entire executable.
case "$tier" in
    images|oracle|kernel)
        if [ "${#filters[@]}" -eq 0 ]; then
            echo "test-targets.sh: the '$tier' selection matched no test module." >&2
            exit 1
        fi
        ;;
esac

# EVERY CRATE IN THE TREE, NOT JUST THE ONE. `tests/support` is a path
# dev-dependency rather than a workspace member, so `cargo test` and
# `cargo test --workspace` both leave its tests out -- and it had three,
# one of them carrying a comment explaining that a test is the only thing
# that would notice its rule inverting. None of them had ever run in CI.
# Named explicitly so a crate added later is a deliberate line here
# rather than a suite nobody notices is absent; tests/test_contract.rs
# fails if a crate in the tree is missing from this list.
#
# `fuzz` is deliberately not among them: it is its own package on its own
# toolchain, built by .github/workflows/fuzz.yml, and Cargo.toml excludes
# it from the published crate for the same reason.
CRATES=(-p rust-fs-squashfs -p fs-squashfs-test-support)

case "$tier" in
    unit|rest) printf '%s\n' "${CRATES[@]}" --lib --bins --test integration --test fuzz_decoders -- --skip needs_host:: "${filters[@]}" ;;
    all) printf '%s\n' "${CRATES[@]}" --lib --bins --test integration --test fuzz_decoders ;;
    *) printf '%s\n' --test integration -- "${filters[@]}" ;;
esac
