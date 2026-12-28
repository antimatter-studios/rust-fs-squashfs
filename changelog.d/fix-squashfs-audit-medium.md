### Fixed

- Indirect lookup tables at mount are bounded to a decode budget, reject repeated or out-of-image metadata block pointers, validate fragment entries against the image, and allocate fallibly with checked arithmetic, so a small crafted image cannot ask for gigabytes of decoded table.
- Metadata cursors have a size-derived decode budget and fallible buffers; xattr sets reject totals beyond a sanity bound, and inode block tables stop at the end of the inode table, so crafted counts and lengths are refused cleanly instead of forcing huge allocations.
- Length arithmetic for 32-bit targets uses checked multiplication and addition in the table and xattr readers.
