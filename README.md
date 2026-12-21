# rust-fs-squashfs

Pure-Rust, **read-only** [SquashFS](https://docs.kernel.org/filesystems/squashfs.html)
driver. A clean-room SquashFS 4.0 reader over the shared
[`rust-fs-core`](https://github.com/antimatter-studios/rust-fs-core) block-device
trait, exposing a stable C ABI (`fs_squashfs_*`) for FFI from Swift/FSKit, C, or Go.

SquashFS is a compressed, read-only filesystem — a peer format to ext4/ntfs/erofs,
not built on top of any of them. It cannot be modified in place (you regenerate the
whole image with `mksquashfs`), so this crate has **no write path**: the C ABI is the
read subset of its sister drivers' surface — no mkfs / create / write.

## Status

Reads SquashFS 4.0 images made with every compressor `mksquashfs` can emit
(gzip, xz with or without a branch filter, lz4, zstd, lzo, and legacy lzma),
every inode shape, sparse blocks and tail fragments, the lookup tables, and
extended attributes; an inode number resolves through the export table. gzip, xz
and zstd are decoded as their container streams, lz4 as raw blocks sized from the block geometry, and lzo through a clean-room
LZO1X decoder. **[docs/features.md](docs/features.md) is the full list**:
every feature, its state (supported, partial, refused, not supported or
upcoming), the release it shipped in, its tracking issue and the test that
checks it. Every pull request that changes behaviour updates it.

## Crate layout

- `layers` — rust-fs-core's three API layers over the crate: `SquashfsVolume` and
  `SquashfsAdapter`
- `volume` — the volume layer: an image opened on its superblock alone, its
  health and its raw bytes, however damaged the rest is
- `salvage` — the recovery verbs in SquashFS terms: candidates found three ways,
  the tree rebuilt from every parent claim, and the capabilities a read-only
  format lacks
- `salvage_read` — the salvage verbs that read: a file's stored extents, every
  damage observed, raw extents, and a file materialized with the source of
  every range, missing ranges never passed off as the file's
- `damage` — damage as the primitives report it (kind, severity, byte range)
- `superblock` — decode the 96-byte superblock, every fault in it at its bytes,
  and the strict parse + validate built on those
- `compressor_options` — the options metadata block after the superblock when
  `COMPRESSOR_OPTIONS` is set, with its fields, validation and faults
- `decompress` — codec dispatch (gzip / xz / lz4 / zstd / lzo, plus legacy lzma
  best-effort, all pure-Rust). LZO1X is decoded by the separate
  [`rust-lzo1x`](https://crates.io/crates/rust-lzo1x) crate, a clean-room decoder
  with no liblzo2-derived code
- `metablock` — 8 KiB metadata-block reader + cross-block cursor, and the
  decompressed-metadata cache
- `metatable` — metadata blocks read one at a time, and metadata tables walked
  block by block with every damaged block reported and the framing found again
- `table` — indirect lookup tables (id, fragment, export)
- `data` — a file's blocks as stored and what each holds, with a sparse block (zeros
  by the format's record) and a missing one (unknown, never zeros) kept apart
- `records` — inodes and directory listings decoded out of a walked table, each
  lost only when its own bytes are
- `indirect` — the same lookup tables and the xattr id table read one block at a
  time, so a damaged block loses only its own entries
- `inode` — all SquashFS inode shapes
- `dir` — directory-listing parser, strict or keeping every entry before a fault
- `xattr` — extended attributes: the three-level id table and the name/value pairs
- `fs` — top-level handle: path lookup, dir listing, file/symlink read, attributes
- `error` — the crate's `Error` type and its errno mapping for the C ABI
- `capi` — C ABI exports matching `include/fs_squashfs.h`

A mount holds two caches: `fs::DEFAULT_CACHE_BLOCKS` of the archive's blocks as
they sit on disk (`Filesystem::open_with_cache` sizes it; zero disables it), and
`fs::DEFAULT_META_CACHE_BLOCKS` metadata blocks after decompression
(`Filesystem::set_meta_cache_capacity`). What each saves is measured in
[`docs/read-path-cost.md`](docs/read-path-cost.md).

## Command-line tools

One binary, `rust-fs-squashfs`, behind the `cli` feature (so the library a consumer links gains nothing from it), dispatching on the name it is started under. `fs.squashfs` is a symlink to it, and `rust-fs-squashfs fs ...` reaches the same tool under the one name nothing else on `PATH` can shadow.

```sh
fs.squashfs rootfs.sqfs ls /etc                        # JSON entries; a symlink's carries its target
fs.squashfs rootfs.sqfs ls -R --max-depth 8 --limit 1000 /etc
fs.squashfs rootfs.sqfs stat /etc/hostname             # one path's identity, owner, links, sizes and mtime
fs.squashfs rootfs.sqfs read /etc/hostname > hostname  # raw bytes, or -o FILE
fs.squashfs rootfs.sqfs export /etc/hostname hostname  # one file, published only when complete
fs.squashfs rootfs.sqfs export --recursive --preserve=links,times /etc etc
fs.squashfs rootfs.sqfs xattr /etc/hostname            # attribute names and byte sizes
fs.squashfs rootfs.sqfs xattr /bin/tool security.capability -o caps.bin
fs.squashfs rootfs.sqfs get                            # fs, label (null), sizes, and squashfs.*
fs.squashfs rootfs.sqfs get squashfs.compression --text
fs.squashfs --offset 1048576 firmware.bin ls /         # a filesystem embedded in a larger file
rust-fs-squashfs doctor --text                         # is the fs.squashfs on PATH this one?
```

A result is JSON on stdout (`--text` for people); a failure is `{"error": "...", "code": N}` on stderr, `N` being the exit status: 1 failed, 2 the command line was wrong, 3 the format cannot do that, 5 a tree transfer left some items out. `--version` prints `<tool> (rust-fs-squashfs) <version>`.

`write PATH [--at BYTES] [--atomic]`, `mkdir PATH [--parents]` (`-p`), `rm PATH`,
`rmdir PATH`, `mv SOURCE PATH`, `ln [-s|--symbolic] TARGET PATH`,
`truncate PATH BYTES`, `set KEY VALUE` and `resize SIZE [--force]` exist
and answer "SquashFS is read-only" with status 3 and nothing on stdout.
The refusal happens before opening the image or reading stdin, even for a
missing or invalid image. `--at` is a position inside a file; `--offset`
remains the filesystem's byte offset inside the image. Byte counts accept
unsigned 64-bit integers; missing operands and invalid numbers are usage
errors (status 2). Every verb's help includes an example.

`chore cli:install` builds the tools and stages them under every name in `tmp/cli/bin` (it prints the `PATH` line to use); `chore test:cli` tests them as installed.

`stat PATH` reports a symlink itself, including its target. The shared fields
come first, with SquashFS's inode type, fragment index and offset, data block
count and xattr index under `squashfs`. SquashFS stores only whole-second
`mtime`; other times and all nanoseconds are null. `allocated_bytes` is null
because the format stores no per-file allocation total for compressed,
potentially shared data. Inapplicable layout fields are null too.

`xattr PATH` lists extended attributes as JSON name/size entries, sorted by
name bytes; no attributes is `[]`. Non-UTF-8 names are shown lossily with
their exact bytes in `name_hex`. `--text` prints size, a tab and name.
`xattr PATH NAME` writes raw value bytes, including empty and binary values,
even with `--text`; `-o FILE` writes through `FILE.partial` and renames on
success. Missing paths and attributes fail with exit 1 and no stdout.
Symlinks are inspected without following them. Setting and removing
attributes are not supported.

`export PATH DEST` copies one regular file in fixed chunks, reports its byte
count and SHA-256, and publishes DEST only when it is complete; an existing
DEST is refused unless `--replace` is given, and `DEST -` writes the raw bytes
to stdout. `--verify` reads the staged copy back first. With `--recursive` a
directory tree is copied through the shared tree transfer, every item
reported as completed, skipped, refused or failed, and a partial tree exits 5.
Existing directories are merged into; `--max-depth` (default 64) bounds the
walk; special files are skipped. Symlinks need `--preserve=links`, which
recreates their targets without following them and copies each hard-linked
inode once. `--preserve=times` sets the modification time SquashFS stores, in
whole seconds; it stores no access time, and the report says so. A file whose
data cannot be read fails alone and is never published.

`ls --recursive` (`-R`) adds volume-absolute `path` and relative `depth` to
each entry. Direct children have depth 1; the starting directory is omitted,
and a starting file or symlink has depth 0. The walk is depth first, with
names sorted by bytes in each directory. Symlinks are listed without being
followed. A directory inode already visited is listed with `revisited: true`
and is not entered again.

The finite defaults are `--max-depth 64` and `--limit 100000`. An entry that
would exceed either bound stops the walk; exact fits succeed and zero is
allowed. A bound or unreadable directory produces exit 1, naming the bound
or stopped path on stderr, while the collected entries remain on stdout as
a valid JSON array (or full paths with `--text`). Failure to open the image
or resolve the starting path prints no report. Plain `ls` is unchanged.

## Library use

```rust
use std::sync::Arc;
use fs_core::{BlockRead, FileDevice};
use fs_squashfs::Filesystem;

let dev = Arc::new(FileDevice::open("image.sqfs")?) as Arc<dyn BlockRead>;
let fs = Filesystem::open(dev)?;
let inode = fs.lookup_path("/etc/hostname")?;
let mut buf = vec![0u8; inode.file_size as usize];
fs.read_file(&inode, 0, &mut buf)?;
```

## Three layers, and salvaging a damaged image

The crate has three layers, mapped in [docs/three-layers.md](docs/three-layers.md):

- **Volume** (`Volume`): an image opened on a readable superblock alone --
  its fields however wrong, every fault at its bytes, its health, raw reads.
- **Primitives**: the metadata tables walked block by block (`metatable`),
  the lookup tables read block by block (`indirect`), inodes and listings
  decoded past damage elsewhere (`records`), and a file's blocks read one by
  one (`data`). Each returns what the bytes say and reports damage; none
  refuses a structure for being damaged.
- **Files** (`Filesystem`): the strict reader above, for a healthy image.

The salvage verbs (`Salvage`, `salvage_read`) sit on the primitives:

```rust
use fs_squashfs::salvage::Salvage;
use fs_squashfs::salvage_read::MissingPolicy;
use fs_squashfs::Volume;

let volume = Volume::open(dev)?;               // opens on any readable superblock
let salvage = Salvage::new(&volume);
let found = salvage.find_candidates();         // table scan + export table + directories
let tree = salvage.rebuild_tree(&found.candidates);
let audit = salvage.report_damage(&found.candidates, true);
for c in found.candidates.iter().filter(|c| c.record.inode.is_regular_file()) {
    let mut out = Vec::new();
    let report = salvage.materialize(c, &mut out, MissingPolicy::Stop)?;
    // report.ranges names the source of every range; report.complete()
    // says whether every byte written is the file's.
}
```

What it does not do, by design:

- **No undelete.** SquashFS deletes nothing, so there is nothing to undelete;
  `Salvage::capabilities` lists the deletion features, and cluster steps, as
  unsupported rather than returning empty results.
- **Missing bytes are never zeros.** Only a block the format records as sparse
  reads as zeros. A block that cannot be read or decoded is reported missing;
  `materialize` stops before it, or writes zeros that its report names.
- **An uncompressed block has no integrity check.** SquashFS has no checksums:
  a compressed stream that decodes to exactly its length is the only check, and
  `BlockContent::Bytes` says whether a block had one.
- **The source is never written.** Every layer reads through `BlockRead`;
  nothing in the crate can write, and `materialize` writes only to the sink it
  is given, which must not be the source device.

## Tests

```sh
chore test        # everything, on Linux natively and in a VM anywhere else
chore test:unit   # the tiers that need no tool, no fixture and no VM
chore lint
```

The suite is tiered, and each tier writes its whole output to
`tmp/logs/<tier>.log` and prints one verdict line. A tier that prints more than
its measured budget fails; so does one that executes fewer tests than its
measured floor, because a run that stopped early reports no failures at all and
only a count can see that.

**You do not install `squashfs-tools` to run this.** The oracle tools —
`mksquashfs`, `unsquashfs`, `sqfstar` — and the kernel mounts run inside a
Debian guest that [fs-linux-test-harness][harness] boots, where they are built
from source at a pinned version with every codec. One version, one platform,
the same answers for everyone; on a Mac, where there is no SquashFS at all, the
whole suite is compiled and run in the guest instead.

CI does not run that in-guest suite (`chore test:vm`): every test it runs
already runs in CI's own jobs, so a second in-guest run repeated them. Its
`guest-smoke` job boots the guest and checks that the guest tooling answers,
and a developer on a Mac runs the whole suite in the guest themselves.

The oracle tests build a fixture tree with `mksquashfs -comp
{gzip,xz,lz4,zstd,lzo,lzma}` and read every path back through the driver,
asserting exact bytes. **None of them skip**: a tool or fixture that cannot be
reached fails the run, naming the task that provides it.

[harness]: https://github.com/antimatter-studios/fs-linux-test-harness

## Verifying a release

From the next release onward, every version published to crates.io is
also attached to the GitHub release for its tag, with a build-provenance
attestation signed by this repository's release workflow. It proves the
crate was built by `.github/workflows/release.yml` from a commit in this
repository, not uploaded from someone's machine. To check the crates.io
download of version `X.Y.Z`:

```sh
curl -sSfLo rust-fs-squashfs-X.Y.Z.crate https://static.crates.io/crates/rust-fs-squashfs/rust-fs-squashfs-X.Y.Z.crate
gh attestation verify rust-fs-squashfs-X.Y.Z.crate \
  --repo antimatter-studios/rust-fs-squashfs \
  --signer-workflow antimatter-studios/rust-fs-squashfs/.github/workflows/release.yml
```

The workflow refuses to attest a `.crate` whose sha256 differs from the
checksum crates.io records for that version, so the file on the release
page and the crates.io download are the same bytes.

The command-line tool rides the same release, at the same version:
`rust-fs-squashfs-X.Y.Z-darwin-arm64.tar.gz` and `-linux-x86_64.tar.gz`, each
an install prefix (`bin/`, `share/man/`, the shell completions,
`share/rust-fs-squashfs/CAVEATS`, `LICENSE`). They are packaged and
attested by rust-fs-core's shared `release-cli.yml` workflow, which this
repository's `release.yml` calls, so that is the workflow their
attestations name:

```sh
gh attestation verify rust-fs-squashfs-X.Y.Z-darwin-arm64.tar.gz \
  --repo antimatter-studios/rust-fs-squashfs \
  --signer-workflow antimatter-studios/rust-fs-core/.github/workflows/release-cli.yml
```

Tarballs from releases up to 0.3.0 were packaged here, and their
attestations name `antimatter-studios/rust-fs-squashfs/.github/workflows/release.yml`.

## License

MIT — see [LICENSE](LICENSE).
