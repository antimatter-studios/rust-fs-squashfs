#!/usr/bin/env bash
#
# vm-setup.sh — the fs-linux-test-harness [setup] script. Runs as root
# INSIDE the VM, re-applied by the harness on every boot it joins.
#
# THE GUEST IS WHERE THE ORACLE TOOLS LIVE. Not the host. squashfs-tools
# on a workstation is whatever that machine has, and this suite already
# has a failing test to prove that matters:
#
#   * Debian 12 packages 4.5.1, which does not know `-xattrs-add`. On such
#     a host `the_trusted_and_security_namespaces_are_assembled_correctly`
#     fails with `mksquashfs: invalid option` while passing on CI, whose
#     runner archive is newer. A test whose verdict depends on the machine
#     is not a test of this driver.
#   * mksquashfs compiles each compressor in ONLY when its library was
#     present at build time. This crate claims gzip, lzo, lz4, xz, zstd
#     and lzma, and a codec claimed as supported and never exercised
#     against a real image is the gap #42 was opened for — so every one of
#     them is asked to produce an image below rather than trusted.
#   * On a Mac there is no SquashFS at all, packaged or otherwise.
#
# So it is built here, from source, at a pinned tag, with every codec: one
# version, one platform, the same answers for everyone, and a developer's
# machine installs none of it.
#
#   squashfs-tools  mksquashfs, unsquashfs, sqfstar — the oracle tools and
#                   the fixture builder's formatter
#   attr, acl       setfattr/getfattr, setfacl/getfacl: the xattrs the
#                   oracle tests read back
#   util-linux      losetup and mount: the kernel oracle's loop mounts,
#                   which happen here and nowhere else
#   squashfs.ko     the real in-kernel SquashFS driver, which is the only
#                   second implementation of the MOUNT path that exists
#
# AND WHAT A RUST BUILD NEEDS FROM THE DISTRIBUTION (curl, gcc, libc6-dev,
# pkg-config), for `chore test:vm`: the whole suite compiled and run in
# here, which is how a macOS host runs a Linux test suite at all. NOT THE
# TOOLCHAIN ITSELF: scripts/guest-suite.sh installs that through
# `../rust-fs-core/scripts/guest-rust-toolchain.sh`, rust-fs-core's one copy of the
# install, which every driver runs and which recovers from an install a
# reaper or a deadline interrupted. It cannot run from here: the harness
# ships this one file into the guest, before `test:vm` has staged the core
# sibling on the share (rust-fs-core#190).
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive


# THE squashfs-tools PIN. A tag, not a branch: the family pins every
# sibling, every box and every toolchain, and an oracle that moves on its
# own is an oracle whose verdict cannot be compared with yesterday's.
#
# 4.6.1 rather than the newest (4.7.5 at the time of writing) ON PURPOSE.
# 4.6 is the first series with `-xattrs-add`, which this suite needs, and
# 4.6.1 is what the CI runner's archive has been providing — so it is the
# version every currently-passing assertion was actually validated
# against. Moving to 4.7.x is a deliberate change: the tools' output
# wording is what several tests read, so expect to re-check them.
# THE x86-64 MACHINE-CODE FIXTURE, AND WHY IT IS FETCHED RATHER THAN MADE.
#
# `oracle_xz_bcj_x86_reads_real_machine_code` needs a payload the x86 BCJ
# filter WINS on, because mksquashfs keeps a filtered block only when the
# filter made it smaller and the test asserts it was kept. A synthetic
# instruction stream makes every filter lose -- measured on #52 -- and so
# did a 32-bit firmware blob. Only real branch-dense linked code works.
#
# It used to be scavenged from the host's own /bin/bash, which meant the
# test SKIPPED on every aarch64 machine and, where it did run, ran against
# whatever that machine happened to have. Nothing executes the payload, so
# the architecture of the MACHINE is irrelevant and only the architecture
# of the FILE matters -- which makes it a fixture, fetched once here,
# identical everywhere (#117).
#
# Pinned by version AND by digest, and never redistributed from this
# repository: the same posture as the sibling drivers' downloaded
# fixtures. Measured on this exact binary: 1,024,000 bytes filtered
# against 1,069,056 plain, so the filter is kept by 4.2%.
X86_DEB_URL=http://deb.debian.org/debian/pool/main/p/perl/perl-base_5.36.0-7+deb12u3_amd64.deb
X86_DEB_SHA256=8ec874926e211807cde71e1b0a2311d2534ab3539dffcb2c8553633f542efc1a
X86_DEB_MEMBER=./usr/bin/perl
X86_FIXTURE=/var/lib/fs-squashfs-fixtures/x86_64-machine-code.bin
X86_FIXTURE_PIN=perl-base_5.36.0-7+deb12u3_amd64

SQUASHFS_TOOLS_PIN=4.6.1
SQUASHFS_TOOLS_REPO=https://github.com/plougher/squashfs-tools.git
SQUASHFS_TOOLS_SRC=/var/lib/fs-squashfs-tools
SQUASHFS_TOOLS_PREFIX=/usr/local

# THE CACHE OF WHAT THIS SCRIPT BUILDS, IN THE HARNESS'S SHARE.
#
# EVERY BOOT OF THE SHARED GUEST IS DISPOSABLE: the machine's disk is the
# box's and carries nobody's setup, so this script runs on the boot it
# joined and what it installs is gone when that boot stops. Every boot
# therefore pays `apt-get` and rebuilds squashfs-tools 4.6.1 from source
# for the same six codecs. The SHARE is on the HOST, so what is written
# there outlives the guest, `vm:down` and even `vm:destroy`: the built
# prefix is packed beside the build and unpacked on the next boot instead
# of rebuilt.
#
# THE KEY IS OVER EVERY INPUT, because a cache that answers for a
# different input is a stale oracle: this script's own bytes (the pin, the
# build flags, the install paths — everything that makes the tarball), the
# harness at the commit its pin names (a harness release changes the box
# and the toolchain around it), and the box itself. A key that cannot be
# computed FAILS the setup rather than hashing a placeholder, and a
# tarball that fails its checksum is ignored and rebuilt, never used.
#
# APT IS NOT CACHED, AND IT IS STILL RUN: a tarball of /usr/local cannot
# carry dpkg's packages, so a restored prefix would find their shared
# libraries missing. It is skipped only when every package is already
# installed, which a longer-lived guest from an older harness can be.
#
# THE HARNESS DEFAULTS BELOW ARE THE PIN IN chores.yml, because the guest
# cannot see the checkout that booted it: `chore siblings` puts that ref
# there, and tests/scripts/test-provisioning-cache.sh fails when these two
# disagree. It is `latest`, a tag every harness release moves, so it is
# resolved to the commit it names — a fixed ref would be its own answer.
# The setup script receives only FLTH_PROJECT and FLTH_SHARE: the harness
# exports no box key, so the box is named by the guest's own
# /etc/os-release and architecture, and FLTH_BOX_KEY is preferred when a
# harness does export one.
HARNESS_URL="${LINUX_HARNESS_URL:-https://github.com/antimatter-studios/fs-linux-test-harness.git}"
HARNESS_REF="${LINUX_HARNESS_REF:-latest}"

# Raise this to ask for a new tarball when no input changed but the
# packing did.
PROVISIONING_CACHE_GENERATION=1

# EVERY PACKAGE THE GUEST NEEDS: the oracle tools the tests run and the
# build inputs squashfs-tools is compiled with. liblzo2-dev is here as a
# BUILD INPUT FOR AN ORACLE, not a dependency of anything this project
# ships: mksquashfs is spawned as a separate process, and nothing is
# linked or copied. The project's licence rule draws exactly that line.
PACKAGES='attr acl util-linux curl gcc libc6-dev pkg-config python3 git make
          zlib1g-dev liblzma-dev liblzo2-dev liblz4-dev libzstd-dev'

die() {
    echo "vm-setup: $*" >&2
    exit 1
}

sha256_of_stdin() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi |
        cut -d' ' -f1
}

# THE HARNESS AS THE COMMIT ITS PIN NAMES. This repository pins `latest`,
# so it is resolved; a fixed ref is its own answer and needs no remote. A
# failed resolution is an error rather than a key over the word.
# LINUX_HARNESS_SHA short-circuits the lookup for an environment that
# already resolved it.
provisioning_harness() {
    local ref="${LINUX_HARNESS_REF:-$HARNESS_REF}"
    local url="${LINUX_HARNESS_URL:-$HARNESS_URL}"
    local sha
    case "$ref" in
        latest|main|master|HEAD) ;;
        *)
            printf '%s\n' "$ref"
            return 0
            ;;
    esac
    if [ -n "${LINUX_HARNESS_SHA:-}" ]; then
        sha="$LINUX_HARNESS_SHA"
    else
        command -v git >/dev/null 2>&1 ||
            die "cannot resolve the harness '$ref': git is not installed."
        sha="$(git ls-remote "$url" "refs/tags/$ref" "$ref" 2>/dev/null | cut -f1 | sed -n 1p)" || sha=""
    fi
    [[ "$sha" =~ ^[0-9a-f]{40}$ ]] ||
        die "cannot resolve the harness '$ref' at $url; a key over an unreadable ref would answer the old tools for ever."
    printf '%s\n' "$sha"
}

# THE BOX. The harness exports no box key, so it is the guest's own
# identity: a different Debian release or architecture is a different box
# and must rebuild. FLTH_BOX_KEY wins when a harness provides one.
provisioning_box() {
    if [ -n "${FLTH_BOX_KEY:-}" ]; then
        printf '%s\n' "$FLTH_BOX_KEY"
        return 0
    fi
    local id version arch
    [ -r /etc/os-release ] ||
        die "the harness exports no box key and this guest has no /etc/os-release, so the cache cannot tell one box from another."
    # sed and tr, not a source: /etc/os-release is not on a host, and the
    # values are quoted there but not here.
    id="$(sed -n 's/^ID=//p' /etc/os-release | tr -d '"' | sed -n 1p)"
    version="$(sed -n 's/^VERSION_ID=//p' /etc/os-release | tr -d '"' | sed -n 1p)"
    if [ -z "$id" ] || [ -z "$version" ]; then
        die "/etc/os-release names no ID/VERSION_ID, so the cache cannot tell one box from another."
    fi
    arch="$(uname -m)"
    printf '%s-%s-%s\n' "$id" "$version" "$arch"
}

# THE KEY, over this script's own bytes (the run that booted it ships a
# byte-identical copy), the harness and the box. The generation is here so
# a change to the packing alone can ask for a new tarball.
provisioning_cache_key() {
    local script harness box
    script="$(sha256_of_stdin < "${BASH_SOURCE[0]}")" ||
        die "cannot read ${BASH_SOURCE[0]} to key the cache."
    harness="$(provisioning_harness)"
    box="$(provisioning_box)"
    printf 'generation=%s\nscript %s\nharness %s\nbox %s\n' \
        "$PROVISIONING_CACHE_GENERATION" "$script" "$harness" "$box" |
        sha256_of_stdin
}

# No FLTH_SHARE means no cache: the script is run by the harness, but
# keep it runnable by hand rather than turning a missing share into a
# failed provision.
provisioning_cache_dir() {
    [ -n "${FLTH_SHARE:-}" ] || return 1
    printf '%s/provisioning-cache\n' "$FLTH_SHARE"
}

# provisioning_cache_restore KEY ROOT — unpack KEY's tarball under ROOT.
# 0 means restored, so the caller does the work only for 1. A TARBALL THAT
# FAILS ITS CHECKSUM IS IGNORED, never used, and the caller rebuilds: the
# sidecar is written after the tarball, so a boot that died half way
# leaves a tarball with no checksum beside it, which is a miss.
provisioning_cache_restore() {
    local key="$1" root="$2" dir tarball sidecar
    dir="$(provisioning_cache_dir)" || return 1
    tarball="$dir/$key.tar.gz"
    sidecar="$tarball.sha256"
    [ -f "$tarball" ] && [ -f "$sidecar" ] || return 1
    ( cd "$dir" && sha256sum -c --status "$(basename "$sidecar")" ) >/dev/null 2>&1 || {
        echo "vm-setup: $key fails its checksum; rebuilding rather than using it" >&2
        return 1
    }
    tar -C "$root" -xzf "$tarball" || {
        echo "vm-setup: $key does not unpack; rebuilding rather than using it" >&2
        return 1
    }
    return 0
}

# THE BUILD IS SKIPPED WHEN THE STAMP IS THE PIN. A restored cache
# carries the same stamp, so a hit skips the build exactly as a second
# boot did, and the test asks this question rather than guessing at it.
provisioning_tools_present() {
    local root="${1:-/}"
    [ "$(cat "$root$SQUASHFS_TOOLS_PREFIX/lib/squashfs-tools.pin" 2>/dev/null || true)" \
        = "$SQUASHFS_TOOLS_PIN" ]
}

# provisioning_cache_store KEY ROOT — pack the built prefix beside the
# build. THE THREE TOOLS AND THE PIN STAMP, not all of /usr/local: a
# restored /usr/local could carry over what another install put there. The
# tarball is renamed into place BEFORE its sidecar, so an interrupted
# write is a miss rather than a checksum that agrees with half a file.
provisioning_cache_store() {
    local key="$1" root="$2" dir tarball tmp sha
    dir="$(provisioning_cache_dir)" || return 1
    mkdir -p "$dir" || return 1
    tarball="$dir/$key.tar.gz"
    tmp="$dir/.$key.tar.gz.tmp.$$"
    tar -C "$root" -czf "$tmp" \
        "${SQUASHFS_TOOLS_PREFIX#/}/bin/mksquashfs" \
        "${SQUASHFS_TOOLS_PREFIX#/}/bin/unsquashfs" \
        "${SQUASHFS_TOOLS_PREFIX#/}/bin/sqfstar" \
        "${SQUASHFS_TOOLS_PREFIX#/}/lib/squashfs-tools.pin" || {
        rm -f "$tmp"
        return 1
    }
    mv -f "$tmp" "$tarball" || return 1
    sha="$(sha256sum "$tarball" | cut -d' ' -f1)" || return 1
    printf '%s  %s\n' "$sha" "$(basename "$tarball")" > "$tarball.sha256.tmp.$$" || return 1
    mv -f "$tarball.sha256.tmp.$$" "$tarball.sha256" || return 1
    return 0
}

# Everything below touches the machine: apt, modprobe, the build and the
# share. The functions above do not, which is what lets
# tests/scripts/test-provisioning-cache.sh source this file and test the
# key and the tarball without root.
main() {
    local cache_key cached=0 missing=0 package stamp version probe work deb
    local extracted machine x86_stamp

    # apt IS THE FALLBACK, NOT A CACHE: a tarball of /usr/local cannot
    # carry dpkg's packages, and a restored prefix would find their shared
    # libraries missing. It also installs git, which is what resolves the
    # harness's moving tag below, so it runs before the key — on a
    # disposable boot it runs anyway, because the disk carries no packages.
    for package in $PACKAGES; do
        dpkg-query -W -f='${Status}\n' "$package" 2>/dev/null |
            grep -qx 'install ok installed' || missing=1
    done
    if [ "$missing" = 1 ]; then
        apt-get update -qq
        # shellcheck disable=SC2086  # the list is the package names
        apt-get install -y -qq $PACKAGES >/dev/null
    else
        echo "vm-setup: the packages are installed; apt is not run"
    fi

    # THE KEY IS OVER EVERYTHING THE BUILD DEPENDS ON, and it is computed
    # on every boot: that is what a tarball written below is named. A hit
    # is unpacked and the build below is skipped by its stamp; a miss, a
    # checksum that disagrees or no share at all does the work.
    cache_key="$(provisioning_cache_key)"
    if provisioning_cache_restore "$cache_key" /; then
        cached=1
        echo "vm-setup: restored squashfs-tools $SQUASHFS_TOOLS_PIN from the share"
    fi

    # The loop driver for the kernel oracle's mounts, and the SquashFS module
    # itself. Loaded here rather than at first use so a guest image without
    # either fails the provision -- which names this script -- instead of
    # failing one test with a mount error nobody can place.
    modprobe loop
    modprobe squashfs
    grep -qw squashfs /proc/filesystems || {
        echo "vm-setup: this guest kernel has no SquashFS driver, so the kernel oracle" >&2
        echo "          cannot mount anything. $(uname -r)" >&2
        exit 1
    }

    # squashfs-tools, at the pinned tag. Idempotent by the stamp, which
    # holds the tag that was built: a changed pin rebuilds, an unchanged one
    # costs a `cat` -- and a restored cache carries the same stamp, which is
    # what makes a hit skip the build. The harness runs this script on every
    # boot it joins (its stamp is per boot, and the disk is the box's), so
    # without the cache the same pin is built again on every boot.
    stamp="$SQUASHFS_TOOLS_PREFIX/lib/squashfs-tools.pin"
    if provisioning_tools_present /; then
        echo "vm-setup: squashfs-tools $SQUASHFS_TOOLS_PIN is installed; not rebuilt"
    else
        echo "vm-setup: building squashfs-tools $SQUASHFS_TOOLS_PIN"
        if [ ! -d "$SQUASHFS_TOOLS_SRC/.git" ]; then
            rm -rf "$SQUASHFS_TOOLS_SRC"
            git init --quiet "$SQUASHFS_TOOLS_SRC"
            git -C "$SQUASHFS_TOOLS_SRC" remote add origin "$SQUASHFS_TOOLS_REPO"
        fi
        git -C "$SQUASHFS_TOOLS_SRC" fetch --quiet --depth 1 origin "$SQUASHFS_TOOLS_PIN"
        git -C "$SQUASHFS_TOOLS_SRC" checkout --quiet FETCH_HEAD

        # EVERY CODEC ASKED FOR EXPLICITLY. Each is compiled in only when its
        # *_SUPPORT flag is set, and a missing one is not an error -- the tool
        # simply refuses that `-comp` later, which would make the oracle test
        # for it compare this crate against nothing. The build is checked
        # below rather than trusted.
        #
        # `make install` is not used: its target and variable names have moved
        # between releases, and installing three known binaries by hand cannot
        # silently install nothing.
        make -C "$SQUASHFS_TOOLS_SRC/squashfs-tools" -j"$(nproc)" \
            GZIP_SUPPORT=1 \
            XZ_SUPPORT=1 \
            LZO_SUPPORT=1 \
            LZ4_SUPPORT=1 \
            ZSTD_SUPPORT=1 \
            LZMA_XZ_SUPPORT=1 \
            XATTR_SUPPORT=1 \
            >/dev/null
        install -d "$SQUASHFS_TOOLS_PREFIX/bin" "$SQUASHFS_TOOLS_PREFIX/lib"
        for tool in mksquashfs unsquashfs sqfstar; do
            install -m 0755 "$SQUASHFS_TOOLS_SRC/squashfs-tools/$tool" \
                "$SQUASHFS_TOOLS_PREFIX/bin/$tool"
        done
        # LAST, so an interrupted build is not mistaken for a finished one.
        printf '%s\n' "$SQUASHFS_TOOLS_PIN" > "$stamp"
    fi

    # WHAT WAS BUILT, CHECKED — not what was asked for.
    #
    # THE VERSION IS AN EXACT MATCH, not a floor, and that is deliberate here:
    # the point of building it is that every machine answers the same, so
    # "new enough" is the wrong question. It also catches the failure a floor
    # would miss — a PACKAGED mksquashfs earlier on PATH. Debian's answers
    # `mksquashfs version 4.5.1 (2022/03/17)`, which is the exact string that
    # made the xattr test fail on a workstation while CI stayed green.
    #
    # TWO SHELL TRAPS IN ONE LINE, BOTH MEASURED HERE.
    #
    # `|| true` because THESE TOOLS EXIT NON-ZERO FOR `-version`. unsquashfs
    # 4.6.1 prints `unsquashfs version 4.6.1 (2023/03/25)` and then fails, and
    # under `pipefail` that failed the whole provision AFTER the version had
    # been printed — so the log ended with the banner and no error, which is
    # the least useful shape a failure can have. A version banner is
    # information, not a gate; the gate is the comparison below, which reports
    # what it found.
    #
    # sed, not head: head exits after its count, the tool gets SIGPIPE writing
    # the next line, and pipefail turns that into a failed setup too.
    version="$({ mksquashfs -version 2>&1 || true; } | sed -n 's/^mksquashfs version \([0-9][0-9.]*\).*/\1/p' | sed -n 1p)"
    if [ "$version" != "$SQUASHFS_TOOLS_PIN" ]; then
        echo "vm-setup: the mksquashfs on PATH is not the one built here." >&2
        echo "          reports:     ${version:-(no version line)}" >&2
        echo "          expected:    $SQUASHFS_TOOLS_PIN" >&2
        echo "          resolved to: $(command -v mksquashfs || echo 'not on PATH')" >&2
        echo "          A packaged squashfs-tools earlier on PATH is the likely cause;" >&2
        echo "          Debian 12's 4.5.1 does not know -xattrs-add, which is the" >&2
        echo "          difference that fails one xattr test on a workstation and not" >&2
        echo "          on CI." >&2
        exit 1
    fi

    # EVERY CODEC PRODUCES AN IMAGE, because that is what the tests need it to
    # do. A codec the build lacks fails the provision here, naming itself,
    # rather than failing one oracle test with a refusal nobody can place.
    probe="$(mktemp -d)"
    mkdir -p "$probe/src"
    # Compressible enough that every codec has something to do. NOT
    # `yes ... | head -N`: head closes the pipe, `yes` dies of SIGPIPE, and
    # pipefail turns that 141 into a failed provision with no message.
    for i in 1 2 3 4 5 6 7 8; do
        # shellcheck disable=SC2046  # the word splitting is the repeat count
        printf 'the same line over and over\n%.0s' $(seq 400) > "$probe/src/f$i.txt"
    done
    for codec in gzip lzo lz4 xz zstd lzma; do
        rm -f "$probe/out.img"
        if ! mksquashfs "$probe/src" "$probe/out.img" -comp "$codec" -no-progress \
            >/dev/null 2>"$probe/err"; then
            echo "vm-setup: this mksquashfs cannot write $codec:" >&2
            sed -n '1,5p' "$probe/err" >&2
            echo "          It was built without that codec's library, and the oracle" >&2
            echo "          tests for it would compare this crate against nothing." >&2
            exit 1
        fi
        # unsquashfs has its own decoders, and a codec mksquashfs can write
        # but unsquashfs cannot read is still a broken oracle pair.
        if ! unsquashfs -stat "$probe/out.img" >/dev/null 2>"$probe/err"; then
            echo "vm-setup: unsquashfs cannot read the $codec image mksquashfs just wrote:" >&2
            sed -n '1,5p' "$probe/err" >&2
            exit 1
        fi
    done
    rm -rf "$probe"

    # LAST, AFTER THE CHECKS: a tarball of a build that failed a codec or a
    # version check would be restored and trusted on every later boot. A
    # share that cannot be written costs a rebuild next time, not a failed
    # provision now.
    if [ "$cached" = 0 ]; then
        if provisioning_cache_store "$cache_key" /; then
            echo "vm-setup: kept squashfs-tools $SQUASHFS_TOOLS_PIN for the next boot ($(du -h "$(provisioning_cache_dir)/$cache_key.tar.gz" | cut -f1))"
        else
            echo "vm-setup: the tools could not be kept in the share; the next boot rebuilds" >&2
        fi
    fi

    echo "vm-setup: mksquashfs $version writes gzip, lzo, lz4, xz, zstd and lzma"
    # Informational, and tolerant of the same non-zero exit for the same reason.
    { unsquashfs -version 2>&1 || true; } | sed -n 1p

    # The x86-64 fixture, at the pinned version. Idempotent by a stamp, like
    # squashfs-tools above: an unchanged pin costs a `cat`.
    #
    # THE DIGEST IS CHECKED BEFORE ANYTHING IS EXTRACTED. A mirror that served
    # a different build would give a payload the filter might lose on, and the
    # test would then fail for a reason that has nothing to do with this crate.
    x86_stamp="$(dirname "$X86_FIXTURE")/pin"
    if [ "$(cat "$x86_stamp" 2>/dev/null || true)" != "$X86_FIXTURE_PIN" ]; then
        echo "vm-setup: fetching the x86-64 machine-code fixture ($X86_FIXTURE_PIN)"
        work="$(mktemp -d /var/tmp/fs-squashfs-x86.XXXXXX)"
        deb="$work/$(basename "$X86_DEB_URL")"
        curl -fsSL --max-time 300 -o "$deb" "$X86_DEB_URL"
        printf '%s  %s\n' "$X86_DEB_SHA256" "$deb" | sha256sum -c - >/dev/null
        dpkg-deb --fsys-tarfile "$deb" | tar -x -C "$work" "$X86_DEB_MEMBER"
        extracted="$work/${X86_DEB_MEMBER#./}"
        # IT HAS TO BE x86-64, and the header is the only thing that says so.
        # e_machine is at offset 18 and is 0x3E for x86-64; a package that
        # quietly became a wrapper script, or the wrong architecture's build,
        # would otherwise be staged as machine code and make the filter lose.
        machine="$(od -An -tx1 -j18 -N2 "$extracted" | tr -d ' \n')"
        head -c 4 "$extracted" | grep -q "ELF" || {
            echo "vm-setup: $X86_DEB_MEMBER from $X86_FIXTURE_PIN is not an ELF file" >&2
            exit 1
        }
        [ "$machine" = "3e00" ] || {
            echo "vm-setup: $X86_DEB_MEMBER is e_machine=$machine, not x86-64 (3e00)." >&2
            exit 1
        }
        install -d "$(dirname "$X86_FIXTURE")"
        install -m 0644 "$extracted" "$X86_FIXTURE"
        rm -rf "$work"
        # LAST, so an interrupted fetch is not mistaken for a finished one.
        printf '%s\n' "$X86_FIXTURE_PIN" > "$x86_stamp"
    fi
    echo "vm-setup: x86-64 machine code at $X86_FIXTURE ($(stat -c %s "$X86_FIXTURE") bytes)"

    echo "vm-setup: the oracle tools and the SquashFS driver are in the guest"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
    main "$@"
fi
