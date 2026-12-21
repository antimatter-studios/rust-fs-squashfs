## Reading

| Compressor options block (`COMPRESSOR_OPTIONS`): `Volume::compressor_options`, `SquashfsVolume::compressor_options`, `Filesystem::compressor_options` and `fs.squashfs get squashfs.compressor_options` report gzip level/window/strategies, xz dictionary/BCJ filters, lzo algorithm/level, zstd level and lz4 high compression; absent when the flag is clear; damaged, truncated, wrong-length or wrong-compressor blocks are damage at their byte range and refused by the strict open | Supported | Unreleased (#322) | #320 | `compressor_options.rs`, `compressor_options_layers.rs` |
