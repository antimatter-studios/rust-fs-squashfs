# Features

What this driver does today, what it refuses, and what is coming. **Every
pull request that adds, fixes, refuses or removes behaviour adds its row to
[`features.d/`](../features.d/README.md), in the same pull request**, and the
next release writes it here (AGENTS.md). The reasoning behind each change is
in [CHANGELOG.md](../CHANGELOG.md).

**Since** is the release a row's current state shipped in, with the issue or
pull request the changelog cites for it. Work merged after the last release
is **Unreleased (#N)** in its `features.d/` fragment until the next one.
**Tracking** names the issue for anything not finished.

SquashFS is read-only by format: an image is regenerated whole, never changed
in place, so this crate has no write path and no formatter.

States:

- **Supported**: works, and is checked against squashfs-tools or the Linux
  kernel in the harness VM.
- **Experimental**: works in every test, but is new.
- **Partial**: works for part of the case, and the row says which part.
- **Refused**: recognised and refused by name, rather than misread.
- **Not supported**: neither read nor refused by name.
- **Upcoming**: an open issue with a plan.

## Reading

| Feature | State | Since | Tracking | Checked by |
|---|---|---|---|---|
| SquashFS 4.0 superblock, checked against the image it describes | Supported | 0.1.1; checked 0.2.0 | | `roundtrip.rs`, `oracle_compat.rs` |
| Any other major version (3.x and older) | Refused | 0.1.1 | | |
| Compression: gzip, xz, lz4, zstd, lzo | Supported | 0.1.1 | | `oracle_compat.rs`, `kernel_readback.rs` |
| xz with a branch-converter filter (`mksquashfs -Xbcj`) | Supported | 0.2.0 (#52) | | `oracle_compat.rs` |
| Legacy lzma (id 2) | Supported, checked against `unsquashfs` only: the kernel has no lzma | 0.2.0 (#42) | | `oracle_compat.rs` |
| A short gzip block | Refused, not served as file content | 0.1.3 | | |
| Basic and extended inodes: directories, files, symlinks | Supported | 0.1.1 | | `roundtrip.rs`, `stress.rs` |
| Device nodes, FIFOs and sockets, with major and minor numbers | Supported | 0.1.1; numbers 0.2.0 | | `device_oracle.rs` |
| File data: full blocks, sparse blocks, tail fragments | Supported | 0.1.1 | | `large_files.rs`, `oracle_compat.rs` |
| Id, fragment, xattr and export lookup tables | Supported | 0.1.1 | | `oracle_compat.rs`, `export_oracle.rs` |
| Resolving an inode number through the export table | Supported | 0.2.0 | | `export_oracle.rs` |
| Extended attributes, shared sets and out-of-line values | Supported | 0.2.0 | | `xattr_oracle.rs` |
| Symlinks | Supported | 0.1.1; readlink contract 0.2.0 | | `readlink_oracle.rs` |
| 256-byte file names | Supported | 0.2.0 | | `name_length_oracle.rs` |
| Raw-block and decompressed-metadata caches | Supported | 0.2.0 (#47) | | `data_cache.rs`, `meta_cache.rs`, `read_path_cost.rs` |
| Many files in one directory, deep trees | Supported | 0.1.1 | | `stress.rs` |
| Fuzzed decoders | Supported | 0.2.0 | | `fuzz_decoders.rs` |
| Writing, creating or formatting an image | Not supported: read-only by format | | | |

## Interfaces

| Feature | State | Since | Tracking | Checked by |
|---|---|---|---|---|
| C ABI: mount (path, callbacks, fs_core device), volume info, stat, stat by inode, directory iterator, read, readlink, xattrs | Supported | 0.1.1; xattrs and stat by inode 0.2.0 | | `capi_basic.rs`, `capi_read.rs`, `export_oracle.rs`, `xattr_oracle.rs` |
| C header and Rust structs agree | Supported | 0.2.0 | | `c_header_layout.rs` |
| C ABI readlink: the target's length, `ERANGE` when the buffer is too small | Supported | 0.2.0 | | `readlink_oracle.rs` |
| C ABI paths as bytes, not UTF-8 | Supported | 0.3.0 | | `capi_read.rs` |
| `fs.squashfs` `ls`, `read`, `get`/`info` (`--features cli`) | Supported | 0.3.0 | | `cli.rs`, `cli_fs_oracle.rs`, `cli_fs_kernel.rs` |
| `fs.squashfs` `write`, `mkdir`, `set`, `resize` | Refused: "SquashFS is read-only" (exit 3) | 0.3.0 | | `tests/cli/test-fs.sh` |
| `rust-fs-squashfs doctor`, man pages, shell completions | Supported | 0.3.0 | | `cli_dispatch.rs`, `cli_docs.rs` |
| `fs.squashfs` `export PATH DEST`: one regular file, or with `--recursive` a directory tree through the shared tree transfer, each item reported; `--preserve=links,times` keeps hard links, symlink targets (never followed) and the stored modification times (`--features cli`) | Supported | 0.5.0 (#195) | | `cli_export_tree_kernel.rs`, `cli_export_kernel.rs`, `cli_dispatch.rs` |
| `fs.squashfs` `export PATH DEST` | Supported: bounded single-file transfer, SHA-256, stdout, replacement refusal and complete-file publication; non-files refused | 0.5.0 (#196) | #194 | `cli_export_kernel.rs`, `cli_docs.rs` |
| `fs.squashfs` recursive export | Blocked: needs rust-fs-core tree source traits released | 0.5.0 (#196) | #195 | Pending shared tree source release |
| A file's blocks read one by one: bytes, sparse zeros, or missing (never zeros), with damaged data and fragment blocks losing only their own bytes | Experimental | 0.5.0 (#237) | antimatter-studios/captainsalvage#157 | `data.rs`, `data_kernel.rs` |
| `fs.squashfs` `import SOURCE PATH [--replace]` | Refused: "SquashFS is read-only" (exit 3), before opening the image or source file or reading stdin | 0.5.0 (#202) | #182 | `cli_import.rs`, `cli_docs.rs` |
| Lookup tables (id, fragment, export, xattr id) read block by block: a damaged block loses only its own entries | Experimental | 0.5.0 (#235) | antimatter-studios/captainsalvage#157 | `indirect.rs`, `indirect_oracle.rs` |
| `fs.squashfs ls`: shared recursive-listing arguments, help, defaults and bound-reached errors (`--features cli`) | Supported | 0.5.0 (#214) | antimatter-studios/rust-fs-core#406 | `cli_listing.rs`, `cli_listing_images.rs` |
| `fs.squashfs ls --recursive`: sorted depth-first paths with finite depth and entry bounds, symlink and directory-loop safety, and partial reports (`--features cli`) | Supported | 0.5.0 (#186) | #178 | `cli_ls_recursive_kernel.rs`, `tests/cli/test-ls-recursive.sh` |
| Metadata tables walked block by block: every damaged block, unframed run and short block reported, framing found again after a bad header | Experimental | 0.5.0 (#234) | antimatter-studios/captainsalvage#157 | `metatable_oracle.rs` |
| Volume layer: open on the superblock alone, every superblock fault at its bytes, health, raw reads | Experimental | 0.5.0 (#233) | antimatter-studios/captainsalvage#157 | `volume.rs`, `volume_kernel.rs` |
| `fs.squashfs` `rm`, `rmdir`, `mv`, `ln` (including `-s`), `truncate`, `mkdir --parents`, `write --at` | Refused: "SquashFS is read-only" (exit 3), before opening the image or reading stdin | 0.5.0 (#188) | #179 | `tests/cli/test-fs.sh`, `cli_docs.rs` |
| Inodes and directory listings decoded past damage elsewhere in their table, each lost only when its own bytes are | Experimental | 0.5.0 (#236) | antimatter-studios/captainsalvage#157 | `records.rs`, `records_kernel.rs` |
| Salvage: candidates found by inode-table scan, export table and directories; tree rebuilt from every parent claim; no undelete, by format | Experimental | 0.5.0 (#238) | antimatter-studios/captainsalvage#157 | `salvage.rs`, `salvage_kernel.rs` |
| Salvage: stored extents, a damage audit, raw extent reads, and files materialized with the source of every range, missing ranges stopped at or named | Experimental | 0.5.0 (#239) | antimatter-studios/captainsalvage#157 | `salvage_read.rs`, `salvage_read_kernel.rs` |
| `fs.squashfs stat`: path identity, type, mode, owner, links, size, mtime and inode layout, with absent metadata null (`--features cli`) | Supported | 0.5.0 (#185) | #177 | `cli_stat_kernel.rs`, `tests/cli/test-stat.sh` |
| rust-fs-core's shared layers: `VolumeAPI`, `OpenVolume`, `PrimitiveAPI`, `SalvageAdapter`, `FileAPI` | Experimental | 0.5.0 (#242) | #229 | `layers_conformance.rs`, `layers_kernel.rs` |
| `fs.squashfs` on Windows (x86_64 and arm64, from the release zip) | Supported | 0.5.0 (#299) | | `tests/cli/*.sh` in the `cli-windows` jobs |
| `fs.squashfs write --atomic` | Refused: "SquashFS is read-only" (exit 3), before opening the image or reading stdin | 0.5.0 (#274) | #273 | `cli.rs` |
| `fs.squashfs` `xattr PATH [NAME]`: names and sizes, raw values and `-o FILE` | Supported | 0.5.0 (#189) | #180 | `tests/cli/test-xattr.sh`, `cli_xattr_kernel.rs` |
| `fs.squashfs` reading verbs (`ls`, `ls -R`, `stat`, `read`, `export`, `export --recursive`) on a missing path: exit 1 with `"kind": "not_found"` in the JSON error, as the CLI contract has it | Supported | 0.5.0 (#213) | #213 | `cli::squashfs::fs::tests::a_missing_path_is_the_not_found_kind`, `tests/cli/test-fs.sh`, `test-stat.sh`, `test-ls-recursive.sh` |
| `chore staticlib` with cargo's target directory moved | Supported | 0.5.0 (#221) | | `test-staticlib-target-dir.sh` |
