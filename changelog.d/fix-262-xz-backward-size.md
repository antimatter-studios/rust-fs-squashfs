### Fixed
- A SquashFS image whose XZ block footer names an oversized backward size is refused with a decoding error. Reading it panicked where overflow checks are on and computed a wrong size where they are off.
