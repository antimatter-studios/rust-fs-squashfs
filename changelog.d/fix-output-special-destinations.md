### Fixed

- **`fs.squashfs read -o`, `xattr -o` and `export` refuse more destinations they must not replace.** On Windows a hard link to the image is recognised as the image: it was compared by its path, which is another. On Unix a named pipe, socket or device node is refused with exit 1 before anything is created, where it was replaced by the file.
