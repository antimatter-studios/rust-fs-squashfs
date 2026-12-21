//! The compressor options metadata block announced by the
//! `COMPRESSOR_OPTIONS` superblock flag.
//!
//! When the flag (`0x0400`) is set, `mksquashfs` writes one metadata
//! block immediately after the 96-byte superblock, at byte 96: the usual
//! 2-byte metadata header followed by the compressor's option structure.
//! When the flag is clear there is no options block at all, and byte 96
//! is whatever comes next in the image.
//!
//! The primitive is tolerant: a damaged, truncated, wrong-length or
//! wrong-compressor block is reported as a [`CompressorOptionsFault`]
//! with its byte range, never as a refusal to read the rest of the
//! volume. The strict open refuses on that fault.

use crate::damage::{Damage, DamageKind, Severity};
use crate::decompress::{self, Compressor};
use crate::error::{Error, Result};
use crate::superblock::{Superblock, METADATA_SIZE, SUPERBLOCK_SIZE};
use fs_core::BlockRead;

/// The superblock flag that says a compressor options block follows
/// the superblock.
pub const COMPRESSOR_OPTIONS_FLAG: u16 = 0x0400;

/// The options of a gzip image: `mksquashfs -Xcompression-level`,
/// `-Xwindow-size` and `-Xstrategy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GzipOptions {
    /// DEFLATE compression level, 1..=9.
    pub compression_level: u32,
    /// DEFLATE window size, 8..=15.
    pub window_size: u16,
    /// The strategies bit mask, as `mksquashfs -Xstrategy` writes it.
    pub strategy_mask: u16,
    /// The strategy names in bit order.
    pub strategies: Vec<&'static str>,
}

/// The options of an LZO image: `mksquashfs -Xalgorithm` and
/// `-Xcompression-level`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LzoOptions {
    /// `lzo1x_1`, `lzo1x_1_11`, `lzo1x_1_12`, `lzo1x_1_15` or
    /// `lzo1x_999`.
    pub algorithm: &'static str,
    /// The algorithm id as stored.
    pub algorithm_id: u32,
    /// Compression level, 1..=9 for `lzo1x_999` and 0 for the others.
    pub compression_level: u32,
}

/// The options of an LZ4 image: `mksquashfs -Xhc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lz4Options {
    /// Options structure version, 1.
    pub version: u32,
    /// Whether high-compression mode was selected.
    pub high_compression: bool,
    /// The flags field as stored.
    pub flags: u32,
}

/// The options of an xz image: `mksquashfs -Xdict-size` and `-Xbcj`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XzOptions {
    /// Dictionary size in bytes.
    pub dictionary_size: u32,
    /// The BCJ filter bit mask, as `mksquashfs -Xbcj` writes it.
    pub filter_mask: u32,
    /// The filter names in bit order.
    pub filters: Vec<&'static str>,
}

/// The options of a zstd image: `mksquashfs -Xcompression-level`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZstdOptions {
    /// Compression level, 1..=22.
    pub compression_level: u32,
}

/// The parsed compressor options block of one image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompressorOptions {
    Gzip(GzipOptions),
    Lzo(LzoOptions),
    Lz4(Lz4Options),
    Xz(XzOptions),
    Zstd(ZstdOptions),
}

impl CompressorOptions {
    /// The compressor these options belong to.
    pub fn compressor(&self) -> &'static str {
        match self {
            CompressorOptions::Gzip(_) => "gzip",
            CompressorOptions::Lzo(_) => "lzo",
            CompressorOptions::Lz4(_) => "lz4",
            CompressorOptions::Xz(_) => "xz",
            CompressorOptions::Zstd(_) => "zstd",
        }
    }
}

/// One fault in the compressor options block: where the damaged bytes
/// are, why, and the strict open's error for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressorOptionsFault {
    /// Byte offset of the damaged bytes in the image.
    pub offset: u64,
    /// Width of the damaged bytes.
    pub length: u64,
    /// Why the block is rejected, in the strict open's words.
    pub reason: &'static str,
    /// What is wrong, with the field or length the bytes hold.
    pub detail: String,
}

impl CompressorOptionsFault {
    fn new(offset: u64, length: u64, reason: &'static str, detail: String) -> Self {
        CompressorOptionsFault {
            offset,
            length,
            reason,
            detail,
        }
    }

    /// The error the strict open returns for this fault.
    pub fn to_error(&self) -> Error {
        Error::BadSuperblock(self.reason)
    }

    /// The fault as damage in the shared vocabulary.
    pub fn damage(&self) -> Damage {
        Damage {
            kind: DamageKind::Malformed,
            severity: Severity::Error,
            offset: self.offset,
            length: self.length,
            structure: "compressor options",
            detail: self.detail.clone(),
        }
    }
}

/// What the primitive read: the parsed options when the flag is set and
/// the block is intact, `None` when the flag is clear, or the fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressorOptionsRead {
    /// The parsed options, or `None` when the flag is clear or the block
    /// is damaged.
    pub options: Option<CompressorOptions>,
    /// The fault, or `None` when the flag is clear or the block holds.
    pub fault: Option<CompressorOptionsFault>,
}

impl CompressorOptionsRead {
    /// The fault as damage, empty when there is none.
    pub fn damage(&self) -> Vec<Damage> {
        self.fault
            .iter()
            .map(CompressorOptionsFault::damage)
            .collect()
    }

    /// The faults as the strict open's result: `Ok(None)` when the flag
    /// is clear, `Ok(Some(options))` when it is set and holds, and the
    /// fault's error when it is damaged.
    pub fn into_result(self) -> Result<Option<CompressorOptions>> {
        match self.fault {
            Some(fault) => Err(fault.to_error()),
            None => Ok(self.options),
        }
    }
}

/// Read the compressor options block announced by the superblock flag.
///
/// A clear flag returns `None` with no fault and reads nothing past the
/// superblock, so byte 96 may be anything. A set flag reads the metadata
/// block at byte 96, decompresses it when the header says it is
/// compressed, checks its length and values for the image's compressor,
/// and reports the first fault at its bytes.
pub fn read(dev: &dyn BlockRead, sb: &Superblock) -> CompressorOptionsRead {
    if sb.flags & COMPRESSOR_OPTIONS_FLAG == 0 {
        return CompressorOptionsRead {
            options: None,
            fault: None,
        };
    }
    let fault = |offset, length, reason, detail| CompressorOptionsRead {
        options: None,
        fault: Some(CompressorOptionsFault::new(offset, length, reason, detail)),
    };
    let device_size = dev.size_bytes();
    let start = SUPERBLOCK_SIZE as u64;
    if device_size < start + 2 {
        return fault(
            start,
            2,
            "compressor options block header is past the end of the device",
            format!("the device ends at {device_size}, before the 2-byte options header"),
        );
    }
    let mut header = [0u8; 2];
    if let Err(e) = dev.read_at(start, &mut header) {
        return fault(
            start,
            2,
            "compressor options block header is unreadable",
            format!("{e}"),
        );
    }
    let header = u16::from_le_bytes(header);
    let stored = u64::from(header & 0x7fff);
    let uncompressed = header & 0x8000 != 0;
    if stored == 0 {
        return fault(
            start,
            2,
            "compressor options block size is zero",
            format!("metadata header at 96 is {header:#06x}, with zero bytes of payload"),
        );
    }
    if stored > METADATA_SIZE as u64 {
        return fault(
            start,
            2,
            "compressor options block size exceeds a metadata block",
            format!(
                "metadata header at 96 is {header:#06x}, {stored} bytes, past the {METADATA_SIZE}-byte metadata limit"
            ),
        );
    }
    let end = start + 2 + stored;
    if end > device_size {
        let available = device_size.saturating_sub(start).max(2);
        return fault(
            start,
            available,
            "compressor options block is truncated by the end of the device",
            format!(
                "the block at {start} announces bytes {start}..{end}, but the device ends at {device_size}"
            ),
        );
    }
    if end > sb.bytes_used {
        return fault(
            start,
            2 + stored,
            "compressor options block extends past bytes_used",
            format!(
                "the block at {start} announces bytes {start}..{end}, past bytes_used {}",
                sb.bytes_used
            ),
        );
    }
    if sb.inode_table_start >= start && end > sb.inode_table_start {
        return fault(
            start,
            2 + stored,
            "compressor options block overlaps the inode table",
            format!(
                "the block at {start} announces bytes {start}..{end}, past the inode table start {}",
                sb.inode_table_start
            ),
        );
    }
    let mut raw = vec![0u8; stored as usize];
    if let Err(e) = dev.read_at(start + 2, &mut raw) {
        return fault(
            start + 2,
            stored,
            "compressor options block payload is unreadable",
            format!("{e}"),
        );
    }
    let comp = match sb.compressor() {
        Ok(c) => c,
        Err(e) => {
            return fault(
                start + 2,
                stored,
                "compressor options block cannot be decoded for an unknown compressor",
                format!("{e}"),
            )
        }
    };
    let payload = if uncompressed {
        raw
    } else {
        match decompress::decompress(comp, &raw, METADATA_SIZE) {
            Ok(decoded) => decoded,
            Err(e) => {
                return fault(
                    start + 2,
                    stored,
                    "compressor options block does not decompress",
                    format!("{e}"),
                )
            }
        }
    };
    let base = start + 2;
    let len = payload.len() as u64;
    let expected = match comp {
        Compressor::Gzip | Compressor::Lzo | Compressor::Lz4 | Compressor::Xz => Some(8usize),
        Compressor::Zstd => Some(4usize),
        Compressor::Lzma => None,
    };
    let Some(expected) = expected else {
        return fault(
            base,
            len,
            "compressor options block is present for lzma, which has no options",
            format!("lzma stores no compressor options, but the block holds {len} bytes"),
        );
    };
    if payload.len() != expected {
        return fault(
            base,
            len,
            "compressor options block has the wrong length for the compressor",
            format!(
                "{} expects {expected} bytes of compressor options, the block holds {len}",
                comp.name()
            ),
        );
    }
    let invalid = |detail: String| {
        fault(
            base,
            len,
            "compressor options block holds a value the compressor does not allow",
            detail,
        )
    };
    match comp {
        Compressor::Gzip => {
            let level = u32_at(&payload, 0);
            let packed = u32_at(&payload, 4);
            let window = (packed & 0xffff) as u16;
            let mask = (packed >> 16) as u16;
            if !(1..=9).contains(&level) {
                return invalid(format!("gzip compression_level {level} is outside 1..=9"));
            }
            if !(8..=15).contains(&window) {
                return invalid(format!("gzip window_size {window} is outside 8..=15"));
            }
            let Some(strategies) = gzip_strategies(mask) else {
                return invalid(format!(
                    "gzip strategies mask {mask:#06x} has an unknown bit"
                ));
            };
            CompressorOptionsRead {
                options: Some(CompressorOptions::Gzip(GzipOptions {
                    compression_level: level,
                    window_size: window,
                    strategy_mask: mask,
                    strategies,
                })),
                fault: None,
            }
        }
        Compressor::Lzo => {
            let algorithm_id = u32_at(&payload, 0);
            let level = u32_at(&payload, 4);
            let Some(algorithm) = lzo_algorithm(algorithm_id) else {
                return invalid(format!("lzo algorithm id {algorithm_id} is unknown"));
            };
            if algorithm_id == 4 {
                if !(1..=9).contains(&level) {
                    return invalid(format!(
                        "lzo1x_999 compression_level {level} is outside 1..=9"
                    ));
                }
            } else if level != 0 {
                return invalid(format!(
                    "{algorithm} does not take a compression_level, but it is {level}"
                ));
            }
            CompressorOptionsRead {
                options: Some(CompressorOptions::Lzo(LzoOptions {
                    algorithm,
                    algorithm_id,
                    compression_level: level,
                })),
                fault: None,
            }
        }
        Compressor::Lz4 => {
            let version = u32_at(&payload, 0);
            let flags = u32_at(&payload, 4);
            if version != 1 {
                return invalid(format!("lz4 options version {version} is not 1"));
            }
            if flags & !1 != 0 {
                return invalid(format!("lz4 options flags {flags:#x} have an unknown bit"));
            }
            CompressorOptionsRead {
                options: Some(CompressorOptions::Lz4(Lz4Options {
                    version,
                    high_compression: flags & 1 != 0,
                    flags,
                })),
                fault: None,
            }
        }
        Compressor::Xz => {
            let dictionary_size = u32_at(&payload, 0);
            let filter_mask = u32_at(&payload, 4);
            if dictionary_size < 8192
                || dictionary_size > sb.block_size
                || !xz_dictionary_size(dictionary_size)
            {
                return invalid(format!(
                    "xz dictionary_size {dictionary_size} is not a size xz can store between 8192 and the block size {}",
                    sb.block_size
                ));
            }
            let Some(filters) = xz_filters(filter_mask) else {
                return invalid(format!(
                    "xz BCJ filter mask {filter_mask:#x} has an unknown bit"
                ));
            };
            CompressorOptionsRead {
                options: Some(CompressorOptions::Xz(XzOptions {
                    dictionary_size,
                    filter_mask,
                    filters,
                })),
                fault: None,
            }
        }
        Compressor::Zstd => {
            let level = u32_at(&payload, 0);
            if !(1..=22).contains(&level) {
                return invalid(format!("zstd compression_level {level} is outside 1..=22"));
            }
            CompressorOptionsRead {
                options: Some(CompressorOptions::Zstd(ZstdOptions {
                    compression_level: level,
                })),
                fault: None,
            }
        }
        Compressor::Lzma => unreachable!("handled above"),
    }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn gzip_strategies(mask: u16) -> Option<Vec<&'static str>> {
    const NAMES: &[(u16, &str)] = &[
        (0x01, "default"),
        (0x02, "filtered"),
        (0x04, "huffman_only"),
        (0x08, "run_length_encoded"),
        (0x10, "fixed"),
    ];
    let known = NAMES.iter().fold(0u16, |m, (bit, _)| m | bit);
    if mask & !known != 0 {
        return None;
    }
    Some(
        NAMES
            .iter()
            .filter(|(bit, _)| mask & bit != 0)
            .map(|(_, name)| *name)
            .collect(),
    )
}

fn lzo_algorithm(id: u32) -> Option<&'static str> {
    match id {
        0 => Some("lzo1x_1"),
        1 => Some("lzo1x_1_11"),
        2 => Some("lzo1x_1_12"),
        3 => Some("lzo1x_1_15"),
        4 => Some("lzo1x_999"),
        _ => None,
    }
}

/// The dictionary sizes xz stores in its header: `2^n` or
/// `2^n + 2^(n+1)`, whichever `mksquashfs` was asked for.
fn xz_dictionary_size(size: u32) -> bool {
    size.is_power_of_two() || (size.is_multiple_of(3) && (size / 3).is_power_of_two())
}

fn xz_filters(mask: u32) -> Option<Vec<&'static str>> {
    const NAMES: &[(u32, &str)] = &[
        (0x01, "x86"),
        (0x02, "powerpc"),
        (0x04, "ia64"),
        (0x08, "arm"),
        (0x10, "armthumb"),
        (0x20, "sparc"),
        (0x40, "arm64"),
        (0x80, "riscv"),
    ];
    let known = NAMES.iter().fold(0u32, |m, (bit, _)| m | bit);
    if mask & !known != 0 {
        return None;
    }
    Some(
        NAMES
            .iter()
            .filter(|(bit, _)| mask & bit != 0)
            .map(|(_, name)| *name)
            .collect(),
    )
}
