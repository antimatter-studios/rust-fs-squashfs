### Added

- **The compressor options block announced by `COMPRESSOR_OPTIONS` is read** (#322, #320). `Volume::compressor_options`, `Filesystem::compressor_options`, `SquashfsVolume::compressor_options` and `fs.squashfs get squashfs.compressor_options` report the gzip, xz, lzo, zstd and lz4 options written by `mksquashfs`, report absence when the flag is clear, and report a damaged, truncated, wrong-length or wrong-compressor block as damage at its byte range; the strict open refuses it.
