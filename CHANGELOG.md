# Changelog

Notable changes to `rust-fs-squashfs` (published as `am-fs-squashfs` until its last version), newest first. This is a `0.x` crate, so the
**minor** is the compatibility boundary: a minor bump may break API, a patch
never does.

Changes not yet released are fragments in [`changelog.d/`](changelog.d/), one per
pull request; a release gathers them into a section here.

## [Unreleased]

## [0.6.0] — 2026-12-17

### Added

- **A linux-arm64 tarball ships with every release.** Beside darwin-arm64 and
  linux-x86_64, each release attaches `rust-fs-squashfs-<version>-linux-arm64.tar.gz`
  with the same checksum and attestation. Its packaged tools answer `--version`
  on an aarch64 host before the tarball is attached.

### Fixed

- `fs.squashfs IMAGE import --verify SOURCE PATH` is refused as read-only (exit 3) before the image or source is opened, as plain `import` is; before, `--verify` was a usage error (#309).

## [0.5.0] — 2026-12-15

### Added

- `fs.squashfs TARGET export --recursive PATH DEST` copies a directory tree
  through rust-fs-core's shared tree transfer. Every item is reported as
  completed, skipped, refused or failed, and a partial tree exits 1.
  Existing directories are merged into, `--max-depth` bounds the walk, and
  special files are skipped. A file whose data cannot be read fails alone
  and is never published. `--preserve=links` recreates symlinks without
  following them and keeps hard links; `--preserve=times` sets the stored
  modification time, in whole seconds. `--verify` reads each staged file
  back before publication, for single files too. All of it is checked
  against the Linux kernel's mount and unsquashfs's extraction of trees 33
  directories deep (#195).

- `fs.squashfs TARGET export PATH DEST [--replace]` copies regular files through the shared bounded transfer, reports SHA-256, supports raw stdout and publishes local files only after a complete copy.

- `data::file_map` lays out a regular file's blocks from its inode alone:
  each full block stored, sparse, or in the tail fragment, with its extent.
- `data::read_file_block` reads one block and says what it holds: its bytes
  (and whether a compressed stream vouched for them), zeros the format
  records for a sparse block, or why its bytes are unknown. A block that
  cannot be read or decoded is missing, never zeros.
- `Volume::file_blocks` and `Volume::read_file_block` do that on an image.

- `fs.squashfs TARGET import SOURCE PATH [--replace]` refuses with exit 3 and the existing SquashFS read-only message before opening the image or source file or consuming stdin.

- `indirect` reads the id, fragment, export and xattr id tables one metadata
  block at a time. An entry is present when its block decoded and missing,
  with the reason reported, when it did not, so a damaged block loses only
  its own entries. Pointers outside the image, repeated pointers, an index
  without room for its count and blocks too short for their entries are all
  reported. `Volume::id_table`, `fragment_table`, `export_table` and
  `xattr_id_table` read the image's tables that way.

- `fs.squashfs ls --recursive` (`-R`) walks a tree in sorted depth-first order with finite depth and entry bounds, volume-absolute paths, symlink and directory-loop safety, and partial reports on failure.

- `metatable::read_metablock` reads one metadata block on its own and says
  what it holds: its decoded bytes, or a bad header, no compressor, a payload
  that does not decode, or an unreadable range. It never fails on damage.
- `metatable::walk_table` frames a metadata table block by block, carrying on
  past a damaged block: a header in range is trusted only when the block after
  it is whole, and a lost framing is found again at the next block that
  decodes to a full 8 KiB. Every damaged block, every run of bytes that frames
  into no block, and every short block before the last is reported.
- `Volume::inode_table` and `Volume::directory_table` walk the image's two
  metadata tables that way.

- `Volume` opens an image on its superblock alone, so the superblock, the
  device size, the compressor, the health of the image and its raw bytes are
  available however damaged the rest is. `Volume::filesystem` is the strict
  open of the same device.
- `Superblock::decode` reads the 96 bytes without judging any field, and
  `Superblock::faults` lists every field the strict open would refuse, each
  with its byte offset and width, as a `SuperblockFault` that converts to the
  strict error or to a `Damage` report.
- `Damage`, `DamageKind` and `Severity` describe damage the way the family's
  salvage convention does.

- `fs.squashfs` recognises `rm`, `rmdir`, `mv`, `ln` (including `-s`), `truncate`, `mkdir --parents` (`-p`) and `write --at`. Every mutation refuses with exit 3 and the existing "SquashFS is read-only" message before opening the image or reading stdin; help, man pages and completions include the new forms.

- `records::inode_at` decodes an inode out of a walked inode table, so an
  inode is lost only when a block it spans is damaged or does not follow the
  block before it. It returns an `InodeRecord`: the inode, a directory's
  parent inode number, and the record's length.
- `records::listing_at` decodes a directory listing out of a walked directory
  table, keeping every entry before the first byte that cannot be read or
  makes no sense, with the fault and where it is.
- `dir::parse_listing_partial` keeps every entry before a fault in a listing,
  and names the fault's offset.

- `salvage::Salvage` holds the recovery verbs over a `Volume`, built once
  from the walked inode and directory tables and the lookup tables.
- `Salvage::find_candidates` finds every inode that decodes three ways and
  merges them: a scan of the decoded inode table, which needs no reference to
  an inode, the export table, and the directories reachable from the root.
  Each candidate says how it was found; references that name a lost inode,
  and inode table the scan passed over, are reported.
- `Salvage::rebuild_tree` records every parent claim, from each listing that
  names a candidate and each directory inode's own parent field, and leaves
  orphans and conflicts as they are.
- `Salvage::capabilities` reports deleted candidates, deleted extents and
  cluster steps as unsupported: SquashFS deletes nothing and has no
  allocation units.
- `records::scan_inodes` finds inodes in a walked inode table without
  references, finding the record boundary again after damage.

- `Salvage::walk_extents` lists a file's stored extents in order, ending at a
  block stored past the end of the image or a tail whose fragment is not in
  the table.
- `Salvage::report_damage` audits the superblock, both metadata tables, the
  lookup tables, inode table the candidate scan passed over, references to
  lost inodes and listings cut short, and with `check_data` every data and
  fragment block.
- `Salvage::read_extent` reads source bytes inside an extent.
- `Salvage::materialize` writes a file or symlink from what survives and
  reports the source of every range. A missing block is never passed off as
  the file's: the output stops before it, or holds zeros the report names.

- `fs.squashfs TARGET stat PATH` reports a path's inode, type, permissions,
  owner, link count, size and modification time, plus a symlink's target or
  a device's major and minor numbers. SquashFS layout metadata is nested
  under `squashfs`. Unstored times, nanoseconds, allocation totals and
  inapplicable layout fields are null. Paths retain their byte identity,
  symlinks are reported without following them, and `--text` prints key/value
  lines (#177).

- `layers::SquashfsVolume` implements rust-fs-core's shared three layers:
  `VolumeAPI` and `OpenVolume` (open strictly, or for salvage on a readable
  superblock alone), `PrimitiveAPI` (the structures at known locations, and
  the salvage adapter), and `FileAPI` over the strict reader.
  `layers::SquashfsAdapter` implements `SalvageAdapter` over the crate's own
  damage-tolerant primitives and salvage verbs, with compressed blocks as
  encoded extents. Deleted candidates, deleted extents, cluster steps and
  geometry hypotheses are reported unsupported. A fragment tail is a window
  of its decoded fragment block.

- `fs.squashfs` ships for Windows as well: a `windows-x86_64.zip` and a
  `windows-arm64.zip` beside the tarballs, statically linked, with every
  dotted name in each zip answering `--help` and `--version`. CI builds and
  tests both zips on Windows before a release is tagged.

- `fs.squashfs write` accepts `--atomic` and returns the SquashFS read-only error (exit 3).

- `fs.squashfs TARGET xattr PATH [NAME]` lists extended attribute names and sizes, or reads a value as raw bytes to stdout or `-o FILE`, including byte names and out-of-line values.

- **`docs/features.md`, a features page kept current by every pull request.**
  Each feature's state, the release it shipped in, its tracking issue and the
  test that checks it. The README's status table is a short summary pointing
  to it.

### Changed

- rust-fs-core is pinned at 0.3.15, the release carrying the shared tree
  transfer (#195).

- The strict data read decodes through `data::decode_stored_block`, with the
  same errors as before.

- `fs.squashfs ls --recursive` takes its arguments, help, finite defaults and bound-reached errors from rust-fs-core's shared listing interface; the defaults, traversal and errors remain unchanged.
- `fs.squashfs export --recursive` exits 5 instead of 1 when it left some items of a tree out but published others, through rust-fs-core 0.4.3; it still exits 1 when nothing was published.

- The strict metadata read is built on `read_metablock`, with the same errors
  as before.

- `Superblock::parse` and `Superblock::validate_against_device` refuse on the
  first of those faults, with the same errors as before.

- The strict inode and listing parsers are the same code as the
  damage-tolerant ones, refused on the first fault, with the same errors.

- rust-fs-core is pinned at 0.5.1, with its `layers` feature.

- **`fs.squashfs` reports a missing path with the `not_found` error kind
  (#213).** `ls`, `ls -R`, `stat`, `read`, `export` and
  `export --recursive` given a path that is not there, or one whose parent
  is not there, still exit 1 and now carry `"kind": "not_found"` beside
  `code` and `error` in the JSON error. A script can match that across
  drivers, whatever the message says. A path through a regular file and a
  damaged directory keep their plain failure.
- **Built on rust-fs-core 0.4.2**, for `CliError::not_found`.

- rust-fs-core is pinned at 0.5.2.

- **The family's scripts run in place from rust-fs-core, and this repository
  keeps no copy.** `scripts/core.sh` and `scripts/tier.sh` are gone; CI and
  chores run `../rust-fs-core/scripts/NAME.sh` at the pinned version
  (rust-fs-core 0.3.3, #212).
- **A release's notes are its CHANGELOG section**, and a tag the CHANGELOG
  does not describe stops before anything is published (rust-fs-core#209).

### Deprecated

- The earlier volume, file and salvage methods remain available for existing
  callers, but now point to their rust-fs-core layer replacements.

### Fixed

- Shared salvage damage reports now include unreadable data and fragment
  blocks while preserving recoverable files and metadata.

- A SquashFS image whose XZ block footer names an oversized backward size is refused with a decoding error. Reading it panicked where overflow checks are on and computed a wrong size where they are off.

- The job memory report stops its sampler on a runner where the sampler is still
  in its `sleep`. The sampler is started under `setsid`, so its pid is also its
  process group's, and a `SIGTERM` sent to the shell alone is handled only when
  that `sleep` returns: the report sometimes left the sampler alive, and `chore
  test:scripts` failed with "the sampler N outlived the report" on a pull request
  that changed nothing in the sampler. The report now terms the process group, and
  falls back to the process on its own where `setsid` made no new group.

- Plain `chore lint` passes outside GitHub Actions: the pinned rust-fs-core ci-gate reads the workflow's own declaration of its profile-conditional jobs, and a shell guard holds the local run to it.

- **`fs.squashfs read -o`, `xattr -o` and `export` no longer write over the image they read.** A destination that is the image, under its own name, through a symlink or hard link, or by another spelling of its path, is refused with exit 1 before anything is created. `-o` creates `FILE.partial` exclusively and stops when that name is taken, so a file, symlink or hard link already there is no longer emptied.

- **`fs.squashfs read -o`, `xattr -o` and `export` refuse more destinations they must not replace.** On Windows a hard link to the image is recognised as the image: it was compared by its path, which is another. On Unix a named pipe, socket or device node is refused with exit 1 before anything is created, where it was replaced by the file.

- **`chore staticlib` copies the archive from where cargo built it.** The task
  read a fixed `target/` while cargo honoured `CARGO_TARGET_DIR` and
  `build.target-dir`, so the copy failed after a good build, or shipped an old
  archive left in `target/` without an error (#220).

- **A transient HTTP 5xx from the chore release download no longer fails a CI
  job.** `scripts/ci-install-chore.sh` retries both downloads up to five times
  on any error; the checksum check still guards what was fetched.

## [0.4.0] — 2026-10-06

### Changed

- **Published as `rust-fs-squashfs`, the repository's name.** The crate was `am-fs-squashfs`
  until its last version, which stays on crates.io pointing here. A
  dependent changes one line in `Cargo.toml`; the import (`fs_squashfs`) and the C symbols are unchanged.
- **Depends on `rust-fs-core` 0.3.0**, the same library under its new name.

## [0.3.1] — 2026-10-06

### Renamed

- **The last version published as `am-fs-squashfs`.** The crate is renamed to
  `rust-fs-squashfs`, the repository's name; every later version is published under
  that name only, starting at 0.4.0. The description and the README say where
  the crate went. The import is unchanged: `use fs_squashfs::...` keeps working.


### Changed

- **The release tarballs are packaged, attested and attached by
  rust-fs-core's `release-cli` workflow, not by a copy here** (#154).
  `release.yml`'s `package-cli` and `release-cli` jobs become one `cli` job
  calling `antimatter-studios/rust-fs-core/.github/workflows/release-cli.yml`
  at v0.2.23, pinned by commit SHA; `scripts/package-cli.sh` and its test
  are gone, and `ci.yml` packages through `scripts/core.sh package-cli`.
  What ships is declared in `Cargo.toml`'s `[package.metadata.package-cli]`
  and the tarball's layout is unchanged. The attestations now name the
  shared workflow, so a tarball is verified with `--signer-workflow
  antimatter-studios/rust-fs-core/.github/workflows/release-cli.yml`.
  am-fs-core moves to v0.2.23, the first release that carries it.

- **A test run gives the harness VM and its machine-wide slot back when it
  ends, however it was started.** The oracle and kernel tests boot the VM
  from their own process, and stopping it was left to chore's `after_all`
  reaper, which runs only inside a chore invocation of this repository: a
  run made any other way (`scripts/test.sh` by hand, `scripts/tier.sh`) exited
  with the VM idle and the slot held, and every other repository's VM work
  queued behind it until the guest's idle deadline. `scripts/test.sh` now runs
  cargo through the harness's `vm.sh session`, which brings the VM down
  and releases the slot when the run ends — passed, failed or killed —
  leaves a VM held with `chore vm:up` alone, and runs cargo as it is in the
  guest and on a host that cannot run the VM. The harness moves to v0.3.0,
  the release that provides it (fs-linux-test-harness#37, #36).

## [0.3.0] — 2026-09-30

### Breaking

- **Paths cross the C ABI as bytes, not UTF-8.** `fs_squashfs_stat`,
  `_dir_open`, `_read_file`, `_readlink`, `_listxattr` and `_getxattr` read
  their `const char *` as the bytes up to the NUL and compare them byte for
  byte against the names in the image. They no longer decode, so no encoding
  is assumed and none is required (#67).

  **Source-compatible for every caller passing UTF-8**, because UTF-8 is a
  byte string too. What changes is that a caller passing anything else now
  works instead of being refused, and the errno for a path naming no file is
  `ENOENT` rather than the `EINVAL` an undecodable one used to get.

  SquashFS directory entry names are raw bytes and the format has no field
  that could say what encoding they are in, so this crate carries them as
  `Vec<u8>` everywhere — and the ABI was the one place that did not. The
  asymmetry was the defect: `fs_squashfs_dir_next` fills `fs_squashfs_dirent_t.name`
  from the raw bytes, so the library REPORTED a name it then REFUSED to
  accept. A caller that walked a directory and stat'd each entry got `EINVAL`
  on exactly the entries this library had handed it a moment earlier, with no
  byte-oriented entry point to work around it. The images that reaches are
  ordinary rather than hostile: any box with a non-UTF-8 locale produces such
  names, as does anything copied off a legacy Windows or Mac volume.

  `Filesystem::lookup_path_bytes` is the resolution, and `lookup_path(&str)`
  is now a wrapper over it, so the Rust API is unchanged.

  `fs_squashfs_mount` is deliberately not in the list: its argument is a path
  on the HOST filesystem, handed to `FileDevice::open`, which is a different
  question from an in-image name.

  **A consumer whose own namespace requires valid UTF-8** — macOS, where APFS
  and FSKit do — should escape such a name *reversibly* (percent-encoding, or
  surrogate escapes), so it can be turned back into these bytes. A lossy
  conversion maps distinct names onto one: `caf\xe9` and `caf\xea` both become
  `caf<U+FFFD>`, and two files become indistinguishable.

### Added

- **`fs.squashfs`**, one multi-call binary, `rust-fs-squashfs`, behind a new
  `cli` feature, so the static library gains no dependency from it:
  `fs.squashfs <image> ls|read|get|info`, JSON on stdout (`--text` for
  people), raw bytes for `read`, `{"error": ..., "code": N}` on stderr, and
  `--offset` for an image embedded in a larger file. `write`, `mkdir`, `set`
  and `resize` answer "SquashFS is read-only" with status 3. `get label` is
  null: the format has no label.
- `rust-fs-squashfs doctor` says whether the `fs.squashfs` on `PATH` is this
  program, and what wins and the fix when it is not.
- A `cli` tier (`chore cli:install`, `chore test:cli`) tests the tool as
  installed, doctor first, and a `cli` CI job runs it on every pull request.
  The oracle and kernel tiers hold it to `unsquashfs -lls`/`-cat`/`-s` and to
  the kernel, on `mksquashfs` images of every compressor.
- **Release tarballs of the tool**,
  `am-fs-squashfs-<version>-<platform>.tar.gz` for `darwin-arm64` and
  `linux-x86_64`, attached to the GitHub release for the tag with a
  build-provenance attestation. Each is an install prefix:
  `bin/rust-fs-squashfs` with `fs.squashfs` a relative symlink to it, section
  1 man pages, zsh, bash and fish completions,
  `share/rust-fs-squashfs/CAVEATS` and `LICENSE`. The binary writes its own
  man pages and completions (`rust-fs-squashfs generate`), and the `cli` CI
  job packages and checks the tarball on every pull request.
- Releases carry a build-provenance attestation: the published `.crate` is
  attached to the GitHub release for its tag, checked first against the
  crates.io checksum, and verifiable with `gh attestation verify` (see the
  README, "Verifying a release").

### Removed

- **`lssquashfs`.** `fs.squashfs` replaces it: `info` is `get`, `ls` is
  `ls`, `cat` is `read`, and `readlink` is the `target` of a symlink's `ls`
  entry. `tree` has no replacement: recursion is what a mount is for. It was
  only ever reachable through `cargo install`, so no alias is kept.

## [0.2.0] — 2026-09-27

### Breaking

- **`fs_squashfs_readlink` returns the target's length, not 0.** On
  success it returns the length in bytes excluding the NUL, as Linux
  `readlink(2)` does, and still writes the target NUL-terminated. A
  caller testing `== 0` for success must test `>= 0`. The same contract
  is adopted by every driver in the family, so a consumer linking several
  needs no per-driver wrapper (#121).
- **A buffer too small is `ERANGE` and writes nothing, including
  `bufsize == 0`**, which was `EINVAL`. The last error names the size
  needed. `bufsize` must be at least the length plus one; exactly that
  succeeds. NULL `fs`, `path` or `buf` stays `EINVAL`.

### Added

- **The parsers are fuzzed, on two tiers.** SquashFS is read-only and
  mounted from sources the reader did not produce — a distribution image,
  a container layer, a firmware payload — and nothing here had a fuzz
  target. `fuzz/` holds four `cargo-fuzz` targets and runs nightly on a
  bounded budget; `tests/fuzz_decoders.rs` is the gate, replaying and
  mutating the same corpus deterministically on the stable toolchain in
  under five seconds.

  The corpus is six images `mksquashfs` wrote — one per compressor this
  crate claims to decode — plus the superblock, a decompressed directory
  metablock and a compressed metablock cut out of each. The `image`
  target opens and walks a mutated one, which is the only way the
  metablock cache, the id, fragment and xattr tables and the export
  lookup get fuzzed at all: none of them takes a byte slice.

  Two of the tests are oracles rather than fuel.
  `every_committed_image_opens_and_lists_its_root` keeps a seed from
  quietly becoming unreadable, since a mutation of an unreadable image is
  also unreadable. `the_corpus_decompresses_under_its_own_codec` decodes
  each committed metablock with the compressor that produced it and
  requires all six to be represented — so a codec this crate stopped
  decoding fails here, on a machine with no `mksquashfs` installed (#108).

- **Device nodes keep their major and minor numbers.** The parser read
  each block and character device's `rdev` and dropped it, so every
  device in an image reported 0:0. `Inode::rdev` holds the raw value
  (Linux `new_encode_dev` packing), with `rdev_major` / `rdev_minor` to
  decode it; `lssquashfs ls` prints `major, minor` where `ls -l` does.
  **Breaking:** `fs_squashfs_attr_t` gains a trailing `uint32_t rdev`, so
  the struct is larger and C consumers must rebuild; `Inode` gains a
  public field, so code building one with a struct literal must add it.
- **A 256-byte filename lists at full length through the C ABI.** The
  format allows 256 bytes and the parser accepted them, but
  `fs_squashfs_dirent_t` had `char name[256]` and a `uint8_t name_len`,
  so the last byte went to the NUL: the listing showed a 255-byte name
  that did not open. **Breaking ABI:** `name` is now `char name[257]` and
  `name_len` is `uint16_t`, which moves `name`'s offset; C consumers must
  rebuild against the new header.
- **Extended attributes can be read.** Every extended inode carried an
  `xattr` index and every one of them threw it away, while the
  superblock's `xattr_id_table_start` was parsed and never used again —
  so the driver knew where the attributes were, and which set each inode
  pointed at, and presented every file as having none. An image built
  with `mksquashfs -xattrs`, the default since squashfs-tools 4.2, lost
  everything a user had set.
  - `Filesystem::list_xattrs` and `Filesystem::get_xattr` in Rust;
    `fs_squashfs_listxattr` and `fs_squashfs_getxattr` on the C ABI, with
    the signatures and semantics `fs_ext4_*` already has.
  - Names come back assembled: SquashFS stores the namespace prefix as a
    small integer and the rest of the name after it.
  - Sets shared between inodes, and out-of-line values shared between
    sets, both resolve — that indirection is what the id table is for.
  - An image built with `-no-xattrs` reports an empty list rather than an
    error, as does a file with no attributes in an image that has them.
- **An inode number resolves back to its inode**, through the export
  table the superblock already pointed at and nothing had ever read.
  Every other way into the filesystem starts at the root and walks down,
  which is useless to a caller holding nothing but a number — an NFS file
  handle, or any identifier a layer above handed out earlier. Without
  this it had to keep its own map of every inode it ever mentioned, or
  walk the tree again.
  - `Filesystem::read_inode_by_number` and `Filesystem::is_exportable` in
    Rust; `fs_squashfs_stat_ino` and `fs_squashfs_is_exportable` on the
    C ABI.
  - Only the table's pointer array is loaded at mount — one `u64` per
    8 KiB of entries — and a lookup decompresses the single metadata
    block it needs, through the metadata cache. The table itself is the
    only one here that scales with the image: a million inodes is eight
    megabytes of it.
  - An image built with `mksquashfs -no-exports` says so rather than
    guessing.
- A cache of **decompressed** metadata blocks, keyed by their offset in
  the image. SquashFS keeps inodes and directory listings in 8 KiB
  compressed blocks; before this, every inode read and every listing put
  the block it lives in through the codec again. On the fixture in
  `tests/read_path_cost.rs` a directory walk fell from 18.5 ms to
  0.45 ms and resolving 216 paths from 14.6 ms to 0.31 ms, with the
  device reads unchanged at zero — three metadata blocks had been
  decompressed 4976 times. Size it with
  `Filesystem::set_meta_cache_capacity` (zero disables it); the default
  holds 256 blocks, 2 MiB.

### Changed

- `Error` gains `NotExportable`, for an image with no export table.
  Distinct from `NotFound` on purpose: one says the inode is not there,
  the other says the question cannot be asked of this image, and a caller
  that treated them alike would retry a lookup that can never succeed.
- `metablock::read_block`, `metablock::MetaCursor::new` and
  `Inode::read` take the cache to consult (`None` for none), and
  `read_block` hands back a shared `Arc<Vec<u8>>` rather than a fresh
  `Vec`. Callers going through `Filesystem` are unaffected.

### Fixed

- **A superblock is checked against the image it describes.** Only the
  magic, block size and major version were checked, so `bytes_used` = 1 TiB
  over a 20 KiB file mounted and was published through
  `fs_squashfs_get_volume_info`, and table starts past the end, inside the
  superblock or out of order were accepted. `Filesystem::open` now refuses,
  each with its own `BadSuperblock` reason: `bytes_used` beyond the device;
  an unknown minor version (the kernel's rule); a table start outside
  `[96, bytes_used)`; table starts out of the order `mksquashfs` writes them;
  a root inode reference outside the inode table. A 3.x image is refused
  as the wrong version rather than as a bad block size.

## [0.1.5] — 2026-09-06

### Fixed

- The decompression ceiling is enforced before the memory is spent
  rather than after: three decompressors checked the limit only once
  they had already committed the allocation.
- A directory listing and the running data-block offset are bounded, so
  a crafted image cannot walk either past the end of what it declared.

## [0.1.4] — 2026-09-04

### Changed

- The metadata split, the buffer capacities and the null guard have names
  rather than being bare literals at the sites that depend on them.

## [0.1.3] — 2026-08-29

### Fixed

- **A short gzip block is refused instead of being served as file content.**
  A truncated block was being returned as if it were the whole thing, so a
  caller got a silently short file rather than an error.

### Changed

- Pinned toolchain moves to 1.95.0, in lockstep with the rest of the family.
- The CI lint gate can be run locally, and it is the same gate everywhere.

## [0.1.2] — 2026-08-25

### Changed

- **Uses the published `am-lzo1x` crate instead of a private copy.** The copy
  was a second implementation nobody was diffing against the first.
- Build dependencies are pinned and locked.

## [0.1.1] — 2026-06-21

### Added

- Initial release: a read-only SquashFS driver supporting every compressor the
  format defines — gzip, LZMA, LZO, XZ, LZ4 and zstd.
- The C ABI read path, with coverage for offsets, multi-block reads, fragments
  and EOF.
- `lssquashfs` CLI, with integration tests.
- Large-file read coverage across the block/fragment mix, plus stress and
  malformed-image tests.

[0.6.0]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.1.5...v0.2.0
[0.1.5]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/antimatter-studios/rust-fs-squashfs/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/antimatter-studios/rust-fs-squashfs/releases/tag/v0.1.1
