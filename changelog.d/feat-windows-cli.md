### Added

- `fs.squashfs` ships for Windows as well: a `windows-x86_64.zip` and a
  `windows-arm64.zip` beside the tarballs, statically linked, with every
  dotted name in each zip answering `--help` and `--version`. CI builds and
  tests both zips on Windows before a release is tagged.
