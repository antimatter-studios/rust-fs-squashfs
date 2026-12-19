### Fixed

- **An extended directory inode consumes its inline index entries** (#317). `InodeRecord::len` now includes the directory-index entries stored after the header, so `records::scan_inodes` finds the inodes after a directory that carries index entries instead of reporting them as skipped.
