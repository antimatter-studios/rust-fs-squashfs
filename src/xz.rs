//! `.xz` streams whose filter chain puts a branch-call-jump converter in
//! front of LZMA2 (#52).
//!
//! `mksquashfs -comp xz -Xbcj <arch>` filters every data block through a
//! BCJ converter whenever that makes the block smaller, and keeps the
//! plain stream when it does not. `lzma_rs::xz_decompress` implements
//! LZMA2 alone and refuses any other chain, so on such an image -- the
//! OpenWrt default, and common in firmware -- every file failed to read
//! while the directory tree listed perfectly, because metadata blocks are
//! never filtered.
//!
//! This parses the container itself, decodes the raw LZMA2 payload with
//! `lzma_rs::lzma2_decompress`, verifies the block's check, and runs the
//! converter backwards. The converters are the xz-embedded ones (public
//! domain), in decode direction, over a whole block at once: each
//! SquashFS block is its own stream, so the converter's position starts
//! at the filter's `start_offset` (zero unless its properties say
//! otherwise). x86, PowerPC, IA-64, ARM, ARM-Thumb, SPARC, ARM64 and
//! RISC-V are implemented.

use std::io::Cursor;

use crate::error::{Error, Result};

const STREAM_MAGIC: [u8; 6] = [0xFD, b'7', b'z', b'X', b'Z', 0x00];
const FILTER_LZMA2: u64 = 0x21;

/// The BCJ converters, by xz filter id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bcj {
    X86,
    PowerPc,
    Ia64,
    Arm,
    ArmThumb,
    Sparc,
    Arm64,
    RiscV,
}

impl Bcj {
    fn from_id(id: u64) -> Result<Self> {
        Ok(match id {
            0x04 => Bcj::X86,
            0x05 => Bcj::PowerPc,
            0x06 => Bcj::Ia64,
            0x07 => Bcj::Arm,
            0x08 => Bcj::ArmThumb,
            0x09 => Bcj::Sparc,
            0x0A => Bcj::Arm64,
            0x0B => Bcj::RiscV,
            0x03 => {
                return Err(Error::BadMetadata(
                    "xz: the delta filter is not implemented",
                ))
            }
            _ => {
                return Err(Error::BadMetadata(
                    "xz: unknown filter in the block's chain",
                ))
            }
        })
    }
}

/// Whether `stream`'s first block names a filter chain other than plain
/// LZMA2, which `lzma_rs::xz_decompress` cannot decode. `false` for
/// anything that does not parse, so the caller's existing path reports it.
#[cfg(test)]
pub(crate) fn has_filters(stream: &[u8]) -> bool {
    let Some(header) = stream.get(12..) else {
        return false;
    };
    if stream[..6] != STREAM_MAGIC {
        return false;
    }
    match header.first() {
        Some(&size) if size != 0 => header.get(1).is_some_and(|flags| flags & 0x03 != 0),
        _ => false,
    }
}

/// Decode a whole `.xz` stream whose blocks may carry one BCJ filter
/// before LZMA2, producing at most `max_out` bytes.
pub(crate) fn decompress(stream: &[u8], max_out: usize) -> Result<Vec<u8>> {
    decompress_with(stream, max_out, true)
}

/// [`decompress`], optionally without running the converter -- which is
/// how the tests show a fixture's converter really changed bytes. The
/// check is skipped with it, since it covers the converted bytes.
fn decompress_with(stream: &[u8], max_out: usize, run_filter: bool) -> Result<Vec<u8>> {
    let bad = Error::BadMetadata;
    if stream.len() < 12 || stream[..6] != STREAM_MAGIC {
        return Err(bad("xz: not an xz stream"));
    }
    let flags = &stream[6..8];
    if crc32(flags) != u32::from_le_bytes(stream[8..12].try_into().unwrap()) || flags[0] != 0 {
        return Err(bad("xz: stream header is damaged"));
    }
    let check = flags[1] & 0x0F;
    let check_len = match check {
        0x00 => 0,
        0x01 => 4,
        0x04 => 8,
        0x0A => 32,
        _ => return Err(bad("xz: unknown check type")),
    };

    let mut out = Vec::new();
    // (unpadded size, uncompressed size) of each block, which the index
    // must repeat.
    let mut records: Vec<(u64, u64)> = Vec::new();
    let mut pos = 12usize;
    loop {
        let size_byte = *stream
            .get(pos)
            .ok_or(bad("xz: stream ends before its index"))?;
        if size_byte == 0 {
            // The index: every block has been read.
            check_index_and_footer(&stream[pos..], &records, flags)?;
            return Ok(out);
        }
        let block_start = pos;
        let header_len = (usize::from(size_byte) + 1) * 4;
        let header = stream
            .get(pos..pos + header_len)
            .ok_or(bad("xz: block header runs off the stream"))?;
        let stored = u32::from_le_bytes(header[header_len - 4..].try_into().unwrap());
        if crc32(&header[..header_len - 4]) != stored {
            return Err(bad("xz: block header checksum mismatch"));
        }
        let block_flags = header[1];
        if block_flags & 0x3C != 0 {
            return Err(bad("xz: reserved block flags set"));
        }
        let mut at = 2usize;
        let body = &header[..header_len - 4];
        let compressed_size = if block_flags & 0x40 != 0 {
            Some(varint(body, &mut at)?)
        } else {
            None
        };
        let uncompressed_size = if block_flags & 0x80 != 0 {
            Some(varint(body, &mut at)?)
        } else {
            None
        };
        let filters = usize::from(block_flags & 0x03) + 1;
        let mut bcj: Option<(Bcj, u32)> = None;
        for index in 0..filters {
            let id = varint(body, &mut at)?;
            let props_end = usize::try_from(varint(body, &mut at)?)
                .ok()
                .and_then(|len| at.checked_add(len))
                .ok_or(bad("xz: filter properties run off the block header"))?;
            let props = body
                .get(at..props_end)
                .ok_or(bad("xz: filter properties run off the block header"))?;
            at = props_end;
            let last = index + 1 == filters;
            match (last, id) {
                // One byte, the dictionary size code, which stops at 40
                // (4 GiB - 1).
                (true, FILTER_LZMA2) => match props {
                    [code] if *code <= 40 => {}
                    _ => return Err(bad("xz: LZMA2 properties are not one byte of at most 40")),
                },
                (true, _) => return Err(bad("xz: the chain does not end in LZMA2")),
                (false, FILTER_LZMA2) => return Err(bad("xz: LZMA2 before the end of the chain")),
                (false, _) if bcj.is_some() => {
                    return Err(bad("xz: more than one filter before LZMA2"))
                }
                (false, id) => {
                    let start = match props {
                        [] => 0,
                        [a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]),
                        _ => return Err(bad("xz: BCJ properties are neither empty nor 4 bytes")),
                    };
                    bcj = Some((Bcj::from_id(id)?, start));
                }
            }
        }
        if body[at..].iter().any(|&b| b != 0) {
            return Err(bad("xz: block header padding is not zero"));
        }

        let data_start = pos + header_len;
        let payload = stream
            .get(data_start..)
            .ok_or(bad("xz: block has no payload"))?;
        let payload = match compressed_size {
            Some(n) => payload
                .get(..usize::try_from(n).map_err(|_| bad("xz: compressed size too large"))?)
                .ok_or(bad("xz: compressed size runs off the stream"))?,
            None => payload,
        };
        let mut cursor = Cursor::new(payload);
        let mut block = Capped {
            buf: Vec::new(),
            limit: max_out.saturating_sub(out.len()).saturating_add(1),
        };
        lzma_rs::lzma2_decompress(&mut cursor, &mut block)
            .map_err(|_| bad("xz decompression failed"))?;
        let consumed = cursor.position() as usize;
        if compressed_size.is_some_and(|n| n as usize != consumed) {
            return Err(bad("xz: compressed size disagrees with the payload"));
        }
        let mut block = block.buf;
        if uncompressed_size.is_some_and(|n| n != block.len() as u64) {
            return Err(bad("xz: uncompressed size disagrees with the payload"));
        }
        if out.len() + block.len() > max_out {
            return Err(bad("decompressed block exceeds max size"));
        }

        // Padding to a multiple of four from the block's start, then the
        // check over the uncompressed (filter-decoded) bytes.
        let mut end = data_start + consumed;
        while !(end - block_start).is_multiple_of(4) {
            if stream.get(end) != Some(&0) {
                return Err(bad("xz: block padding is not zero"));
            }
            end += 1;
        }
        let stored_check = stream
            .get(end..end + check_len)
            .ok_or(bad("xz: block check runs off the stream"))?;
        records.push((
            (header_len + consumed + check_len) as u64,
            block.len() as u64,
        ));
        if let Some((kind, start)) = bcj {
            if !run_filter {
                out.extend_from_slice(&block);
                pos = end + check_len;
                continue;
            }
            decode(kind, start, &mut block);
        }
        match check {
            0x01 if crc32(&block).to_le_bytes() != stored_check => {
                return Err(bad("xz: block CRC32 mismatch"));
            }
            0x04 if crc64(&block).to_le_bytes() != stored_check => {
                return Err(bad("xz: block CRC64 mismatch"));
            }
            0x0A if sha256(&block).as_slice() != stored_check => {
                return Err(bad("xz: block SHA-256 mismatch"));
            }
            _ => {}
        }
        out.extend_from_slice(&block);
        pos = end + check_len;
    }
}

/// The index that follows the last block and the stream footer after it.
///
/// Without these a stream whose blocks decode is accepted even when the
/// container around them is damaged, which `lzma_rs::xz_decompress` (the
/// plain path) does not allow either. `tail` starts at the index
/// indicator; `records` are the blocks as decoded; `header_flags` are the
/// stream header's, which the footer must repeat. Stream padding (zero
/// bytes in fours) may follow the footer, and nothing else.
fn check_index_and_footer(tail: &[u8], records: &[(u64, u64)], header_flags: &[u8]) -> Result<()> {
    let bad = Error::BadMetadata;
    let mut at = 1usize;
    let count = varint(tail, &mut at)?;
    if count != records.len() as u64 {
        return Err(bad("xz: index record count disagrees with the blocks"));
    }
    for &(unpadded, uncompressed) in records {
        if varint(tail, &mut at)? != unpadded || varint(tail, &mut at)? != uncompressed {
            return Err(bad("xz: index record disagrees with its block"));
        }
    }
    while !at.is_multiple_of(4) {
        if tail.get(at) != Some(&0) {
            return Err(bad("xz: index padding is not zero"));
        }
        at += 1;
    }
    let stored = tail
        .get(at..at + 4)
        .ok_or(bad("xz: index CRC32 runs off the stream"))?;
    if crc32(&tail[..at]).to_le_bytes() != stored {
        return Err(bad("xz: index CRC32 mismatch"));
    }
    let index_len = at + 4;
    let footer = tail
        .get(index_len..index_len + 12)
        .ok_or(bad("xz: stream ends before its footer"))?;
    if footer[10..] != *b"YZ" {
        return Err(bad("xz: stream footer magic is wrong"));
    }
    if crc32(&footer[4..10]).to_le_bytes() != footer[..4] {
        return Err(bad("xz: stream footer is damaged"));
    }
    if footer[8..10] != *header_flags {
        return Err(bad("xz: stream footer flags disagree with the header"));
    }
    let backward = u64::from(u32::from_le_bytes(footer[4..8].try_into().unwrap()));
    if (backward + 1) * 4 != index_len as u64 {
        return Err(bad(
            "xz: stream footer's backward size disagrees with the index",
        ));
    }
    let padding = &tail[index_len + 12..];
    if !padding.len().is_multiple_of(4) || padding.iter().any(|&b| b != 0) {
        return Err(bad("xz: bytes after the stream footer"));
    }
    Ok(())
}

/// A sink that refuses to grow past `limit`, as `decompress.rs`'s own.
struct Capped {
    buf: Vec<u8>,
    limit: usize,
}

impl std::io::Write for Capped {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buf.len() + data.len() > self.limit {
            return Err(std::io::Error::other(
                "decompressed block exceeds the block size",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn varint(buf: &[u8], at: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    for i in 0..9 {
        let b = *buf
            .get(*at)
            .ok_or(Error::BadMetadata("xz: varint runs off the block header"))?;
        *at += 1;
        value |= u64::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            if i > 0 && b == 0 {
                return Err(Error::BadMetadata("xz: varint is not minimally encoded"));
            }
            return Ok(value);
        }
    }
    Err(Error::BadMetadata("xz: varint longer than nine bytes"))
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

/// SHA-256, the check id `0x0A` names.
fn sha256(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

/// CRC-64/XZ: ECMA-182, reflected.
fn crc64(data: &[u8]) -> u64 {
    const POLY: u64 = 0xC96C_5795_D787_0F42;
    let mut crc = !0u64;
    for &b in data {
        crc ^= u64::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ POLY
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Undo `kind`'s branch conversion over a whole block that began at
/// stream position `start`.
pub(crate) fn decode(kind: Bcj, start: u32, buf: &mut [u8]) {
    match kind {
        Bcj::X86 => x86(start, buf),
        Bcj::PowerPc => powerpc(start, buf),
        Bcj::Ia64 => ia64(start, buf),
        Bcj::Arm => arm(start, buf),
        Bcj::ArmThumb => armthumb(start, buf),
        Bcj::Sparc => sparc(start, buf),
        Bcj::Arm64 => arm64(start, buf),
        Bcj::RiscV => riscv(start, buf),
    }
}

fn x86(start: u32, buf: &mut [u8]) {
    const ALLOWED: [bool; 8] = [true, true, true, false, true, false, false, false];
    const BIT_NUM: [u32; 8] = [0, 1, 2, 2, 3, 3, 3, 3];
    let msbyte = |b: u8| b == 0x00 || b == 0xFF;
    if buf.len() <= 4 {
        return;
    }
    let size = buf.len() - 4;
    let mut prev_pos = usize::MAX;
    let mut prev_mask = 0u32;
    let mut i = 0usize;
    while i < size {
        if buf[i] & 0xFE != 0xE8 {
            i += 1;
            continue;
        }
        let gap = i.wrapping_sub(prev_pos);
        if gap > 3 {
            prev_mask = 0;
        } else {
            prev_mask = (prev_mask << (gap - 1)) & 7;
            if prev_mask != 0 {
                let b = buf[i + 4 - BIT_NUM[prev_mask as usize] as usize];
                if !ALLOWED[prev_mask as usize] || msbyte(b) {
                    prev_pos = i;
                    prev_mask = (prev_mask << 1) | 1;
                    i += 1;
                    continue;
                }
            }
        }
        prev_pos = i;
        if msbyte(buf[i + 4]) {
            let mut src = u32::from_le_bytes(buf[i + 1..i + 5].try_into().unwrap());
            let mut dest;
            loop {
                dest = src.wrapping_sub(start.wrapping_add(i as u32).wrapping_add(5));
                if prev_mask == 0 {
                    break;
                }
                let j = BIT_NUM[prev_mask as usize] * 8;
                let b = (dest >> (24 - j)) as u8;
                if !msbyte(b) {
                    break;
                }
                src = dest ^ ((1u32 << (32 - j)) - 1);
            }
            dest &= 0x01FF_FFFF;
            dest |= 0u32.wrapping_sub(dest & 0x0100_0000);
            buf[i + 1..i + 5].copy_from_slice(&dest.to_le_bytes());
            i += 5;
        } else {
            prev_mask = (prev_mask << 1) | 1;
            i += 1;
        }
    }
}

fn powerpc(start: u32, buf: &mut [u8]) {
    let size = buf.len() & !3;
    for i in (0..size).step_by(4) {
        let mut instr = u32::from_be_bytes(buf[i..i + 4].try_into().unwrap());
        if instr & 0xFC00_0003 == 0x4800_0001 {
            instr &= 0x03FF_FFFC;
            instr = instr.wrapping_sub(start.wrapping_add(i as u32));
            instr &= 0x03FF_FFFC;
            instr |= 0x4800_0001;
            buf[i..i + 4].copy_from_slice(&instr.to_be_bytes());
        }
    }
}

fn ia64(start: u32, buf: &mut [u8]) {
    const BRANCH_TABLE: [u32; 32] = [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 6, 6, 0, 0, 7, 7, 4, 4, 0, 0, 4, 4,
        0, 0,
    ];
    let size = buf.len() & !15;
    for i in (0..size).step_by(16) {
        let mask = BRANCH_TABLE[usize::from(buf[i] & 0x1F)];
        let mut bit_pos = 5u32;
        for slot in 0..3 {
            if (mask >> slot) & 1 != 0 {
                let byte_pos = (bit_pos >> 3) as usize;
                let bit_res = bit_pos & 7;
                let mut instr = 0u64;
                for j in 0..6 {
                    instr |= u64::from(buf[i + j + byte_pos]) << (8 * j);
                }
                let mut norm = instr >> bit_res;
                if (norm >> 37) & 0x0F == 0x05 && (norm >> 9) & 0x07 == 0 {
                    let mut addr = ((norm >> 13) & 0x0F_FFFF) as u32;
                    addr |= (((norm >> 36) & 1) as u32) << 20;
                    addr <<= 4;
                    addr = addr.wrapping_sub(start.wrapping_add(i as u32));
                    addr >>= 4;
                    norm &= !(0x8F_FFFFu64 << 13);
                    norm |= u64::from(addr & 0x0F_FFFF) << 13;
                    norm |= u64::from(addr & 0x10_0000) << (36 - 20);
                    instr &= (1u64 << bit_res) - 1;
                    instr |= norm << bit_res;
                    for j in 0..6 {
                        buf[i + j + byte_pos] = (instr >> (8 * j)) as u8;
                    }
                }
            }
            bit_pos += 41;
        }
    }
}

fn arm(start: u32, buf: &mut [u8]) {
    let size = buf.len() & !3;
    for i in (0..size).step_by(4) {
        if buf[i + 3] == 0xEB {
            let mut addr =
                u32::from(buf[i]) | (u32::from(buf[i + 1]) << 8) | (u32::from(buf[i + 2]) << 16);
            addr <<= 2;
            addr = addr.wrapping_sub(start.wrapping_add(i as u32).wrapping_add(8));
            addr >>= 2;
            buf[i] = addr as u8;
            buf[i + 1] = (addr >> 8) as u8;
            buf[i + 2] = (addr >> 16) as u8;
        }
    }
}

fn armthumb(start: u32, buf: &mut [u8]) {
    if buf.len() < 4 {
        return;
    }
    let size = buf.len() - 4;
    let mut i = 0usize;
    while i <= size {
        if buf[i + 1] & 0xF8 == 0xF0 && buf[i + 3] & 0xF8 == 0xF8 {
            let mut addr = ((u32::from(buf[i + 1]) & 0x07) << 19)
                | (u32::from(buf[i]) << 11)
                | ((u32::from(buf[i + 3]) & 0x07) << 8)
                | u32::from(buf[i + 2]);
            addr <<= 1;
            addr = addr.wrapping_sub(start.wrapping_add(i as u32).wrapping_add(4));
            addr >>= 1;
            buf[i + 1] = 0xF0 | ((addr >> 19) & 0x07) as u8;
            buf[i] = (addr >> 11) as u8;
            buf[i + 3] = 0xF8 | ((addr >> 8) & 0x07) as u8;
            buf[i + 2] = addr as u8;
            i += 2;
        }
        i += 2;
    }
}

fn sparc(start: u32, buf: &mut [u8]) {
    let size = buf.len() & !3;
    for i in (0..size).step_by(4) {
        let mut instr = u32::from_be_bytes(buf[i..i + 4].try_into().unwrap());
        if instr >> 22 == 0x100 || instr >> 22 == 0x1FF {
            instr <<= 2;
            instr = instr.wrapping_sub(start.wrapping_add(i as u32));
            instr >>= 2;
            instr =
                0x4000_0000u32.wrapping_sub(instr & 0x40_0000) | 0x4000_0000 | (instr & 0x3F_FFFF);
            buf[i..i + 4].copy_from_slice(&instr.to_be_bytes());
        }
    }
}

fn arm64(start: u32, buf: &mut [u8]) {
    let size = buf.len() & !3;
    for i in (0..size).step_by(4) {
        let mut instr = u32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
        let pc = start.wrapping_add(i as u32);
        if instr & 0xFC00_0000 == 0x9400_0000 {
            let field = instr & 0x03FF_FFFF;
            let field = field.wrapping_sub(pc >> 2) & 0x03FF_FFFF;
            instr = (instr & 0xFC00_0000) | field;
            buf[i..i + 4].copy_from_slice(&instr.to_le_bytes());
        } else if (instr & 0x9F00_0000) == 0x9000_0000
            && ((instr & 0x00F0_0000) == 0 || (instr & 0x00F0_0000) == 0x00F0_0000)
        {
            let imm = ((instr >> 5) & 0x0007_FFFF) << 2 | ((instr >> 29) & 3);
            let page = (imm.wrapping_sub(pc >> 12)) & 0x0003_FFFF;
            let new = if page & 0x0002_0000 != 0 {
                page | 0x001C_0000
            } else {
                page
            };
            instr = (instr & !0x60FF_FFE0) | ((new & 3) << 29) | (((new >> 2) & 0x0007_FFFF) << 5);
            buf[i..i + 4].copy_from_slice(&instr.to_le_bytes());
        }
    }
}

fn riscv(start: u32, buf: &mut [u8]) {
    let n = buf.len();
    let mut i = 0usize;
    while i + 8 <= n {
        let w0 = u32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
        let w1 = u32::from_le_bytes(buf[i + 4..i + 8].try_into().unwrap());
        let pc = start.wrapping_add(i as u32);
        let top_rd = (w0 >> 27) & 0x1F;
        let q_top = (w0 >> 7) & 0x1F;
        if (w0 & 0x3FFF) == 0x3117 && top_rd != 0 && top_rd != 2 {
            let rd = top_rd;
            let b_low20 = (w0 >> 12) & 0x000F_FFFF;
            let addr = w1.swap_bytes();
            let rel = addr.wrapping_sub(pc);
            let imm12 = rel & 0xFFF;
            let signed12 = if imm12 & 0x800 != 0 {
                imm12 | 0xFFFF_F000
            } else {
                imm12
            };
            let a_high = rel.wrapping_sub(signed12);
            let a = a_high | (rd << 7) | 0x17;
            let b = b_low20 | (imm12 << 20);
            buf[i..i + 4].copy_from_slice(&a.to_le_bytes());
            buf[i + 4..i + 8].copy_from_slice(&b.to_le_bytes());
            i += 8;
            continue;
        }
        if (w0 & 0x7F) == 0x17
            && w1 & 3 == 3
            && q_top == ((w1 >> 15) & 0x1F)
            && q_top != 0
            && q_top != 2
        {
            let a = (((w1 >> 2) & 0x0003_FFFF) << 14) | 0x3117;
            let b = (w0 & 0xFFFF_F000) | ((w1 >> 20) & 0xFFF);
            buf[i..i + 4].copy_from_slice(&a.to_le_bytes());
            buf[i + 4..i + 8].copy_from_slice(&b.to_le_bytes());
            i += 8;
            continue;
        }
        let op = w0 & 0x7F;
        if op == 0x17 {
            let rd = (w0 >> 7) & 0x1F;
            if rd != 0 && rd != 2 {
                i += 6;
            } else {
                i += 4;
            }
            continue;
        }
        if op == 0x6F {
            let rd = (w0 >> 7) & 0x1F;
            if rd == 1 || rd == 5 {
                let x =
                    ((w0 >> 24) & 0xFF) | (((w0 >> 16) & 0xFF) << 8) | (((w0 >> 12) & 0xF) << 16);
                let target = (x << 1) & 0x001F_FFFF;
                let imm = target.wrapping_sub(pc & 0x001F_FFFF) & 0x001F_FFFF;
                let orig = (w0 & 0xFFF)
                    | (((imm >> 1) & 0x3FF) << 21)
                    | (((imm >> 11) & 1) << 20)
                    | (((imm >> 12) & 0xFF) << 12)
                    | (((imm >> 20) & 1) << 31);
                buf[i..i + 4].copy_from_slice(&orig.to_le_bytes());
                i += 4;
                continue;
            }
        }
        i += 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Streams made by liblzma (Python's `lzma`) over bytes shaped for each
    /// converter, beside the bytes they were made from.
    const FIXTURES: [(&str, &[u8], &[u8]); 9] = [
        (
            "x86",
            include_bytes!("../tests/fixtures/xz-bcj/x86.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/x86.bin"),
        ),
        (
            "x86, CRC64",
            include_bytes!("../tests/fixtures/xz-bcj/x86-crc64.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/x86.bin"),
        ),
        (
            "x86, SHA-256",
            include_bytes!("../tests/fixtures/xz-bcj/x86-sha256.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/x86.bin"),
        ),
        (
            "x86, start offset 4096",
            include_bytes!("../tests/fixtures/xz-bcj/x86-start.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/x86-start.bin"),
        ),
        (
            "powerpc",
            include_bytes!("../tests/fixtures/xz-bcj/powerpc.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/powerpc.bin"),
        ),
        (
            "ia64",
            include_bytes!("../tests/fixtures/xz-bcj/ia64.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/ia64.bin"),
        ),
        (
            "arm",
            include_bytes!("../tests/fixtures/xz-bcj/arm.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/arm.bin"),
        ),
        (
            "armthumb",
            include_bytes!("../tests/fixtures/xz-bcj/armthumb.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/armthumb.bin"),
        ),
        (
            "sparc",
            include_bytes!("../tests/fixtures/xz-bcj/sparc.xz"),
            include_bytes!("../tests/fixtures/xz-bcj/sparc.bin"),
        ),
    ];

    /// Every converter decodes liblzma's output back to the original bytes,
    /// and each fixture really exercises it: without the converter the
    /// LZMA2 payload differs from the original, and `lzma_rs` alone refuses
    /// the stream -- the #52 failure.
    #[test]
    fn every_bcj_filter_decodes_liblzma_output() {
        for (name, stream, plain) in FIXTURES {
            assert!(has_filters(stream), "{name}: fixture carries no filter");
            let mut plain_only = Vec::new();
            assert!(
                lzma_rs::xz_decompress(&mut std::io::BufReader::new(stream), &mut plain_only)
                    .is_err(),
                "{name}: lzma_rs alone decoded a filtered stream"
            );
            let unconverted = decompress_with(stream, 1 << 20, false).expect(name);
            assert_ne!(unconverted, plain, "{name}: the converter changed nothing");
            assert_eq!(decompress(stream, 1 << 20).expect(name), plain, "{name}");
        }
    }

    /// liblzma's SHA-256 checked stream decodes to its original bytes,
    /// and a damaged SHA-256 check is refused rather than accepted.
    #[test]
    fn a_sha256_checked_stream_is_verified() {
        let (_, stream, plain) = FIXTURES[2];
        assert_eq!(decompress(stream, 1 << 20).expect("sha256"), plain);
        let index = stream.len() - 12 - index_len(stream);
        let mut damaged = stream.to_vec();
        damaged[index - 1] ^= 0x01;
        assert!(
            decompress(&damaged, 1 << 20).is_err(),
            "a damaged SHA-256 check was accepted"
        );
    }

    /// A damaged payload fails the block check rather than reading as data.
    #[test]
    fn a_flipped_byte_fails_the_check() {
        let (_, stream, _) = FIXTURES[0];
        let mut damaged = stream.to_vec();
        let at = damaged.len() - 40;
        damaged[at] ^= 0x01;
        assert!(
            decompress(&damaged, 1 << 20).is_err(),
            "a damaged stream was accepted"
        );
    }

    /// `stream` with `edit` applied to its first block header, whose CRC32
    /// is then recomputed, so only the edit is wrong.
    fn with_block_header(stream: &[u8], edit: impl Fn(&mut [u8])) -> Vec<u8> {
        let mut out = stream.to_vec();
        let len = (usize::from(out[12]) + 1) * 4;
        edit(&mut out[12..12 + len - 4]);
        let crc = crc32(&out[12..12 + len - 4]);
        out[12 + len - 4..12 + len].copy_from_slice(&crc.to_le_bytes());
        out
    }

    /// The fixtures' block header: `02 01`, x86 with no properties
    /// (`04 00`), LZMA2 with one (`21 01 16`), one padding byte.
    const LZMA2_PROPS_LEN: usize = 5;
    const LZMA2_PROPS: usize = 6;

    #[test]
    fn lzma2_properties_must_be_one_byte_of_at_most_40() {
        let (_, stream, plain) = FIXTURES[0];
        let fixed = with_block_header(stream, |_| {});
        assert_eq!(decompress(&fixed, 1 << 20).unwrap(), plain, "control");
        let too_big = with_block_header(stream, |h| h[LZMA2_PROPS] = 41);
        assert!(
            decompress(&too_big, 1 << 20).is_err(),
            "a code of 41 was accepted"
        );
        let two = with_block_header(stream, |h| h[LZMA2_PROPS_LEN] = 2);
        assert!(
            decompress(&two, 1 << 20).is_err(),
            "two property bytes were accepted"
        );
        let none = with_block_header(stream, |h| {
            h[LZMA2_PROPS_LEN] = 0;
            h[LZMA2_PROPS] = 0;
        });
        assert!(
            decompress(&none, 1 << 20).is_err(),
            "no property byte was accepted"
        );
    }

    /// A properties length no header could hold is refused, not added to
    /// the header offset (which overflows on a 32-bit target).
    #[test]
    fn a_huge_properties_length_is_refused() {
        let (_, stream, _) = FIXTURES[0];
        // A nine-byte varint does not fit the fixture's header; a two-byte
        // length of 16383 is as far past it.
        let long = with_block_header(stream, |h| {
            h[LZMA2_PROPS_LEN] = 0xFF;
            h[LZMA2_PROPS] = 0x7F;
        });
        assert!(decompress(&long, 1 << 20).is_err());
    }

    /// Every byte of the index and the footer is checked: flipping any one
    /// of them refuses the stream, and so does cutting the footer off or
    /// appending a byte.
    #[test]
    fn a_damaged_index_or_footer_is_refused() {
        for (name, stream, plain) in FIXTURES {
            assert_eq!(decompress(stream, 1 << 20).expect(name), plain, "{name}");
            let index = stream.len() - 12 - index_len(stream);
            for at in index..stream.len() {
                let mut damaged = stream.to_vec();
                damaged[at] ^= 0x01;
                assert!(
                    decompress(&damaged, 1 << 20).is_err(),
                    "{name}: a flipped bit at {at} (index at {index}) was accepted"
                );
            }
            assert!(
                decompress(&stream[..stream.len() - 12], 1 << 20).is_err(),
                "{name}: no footer"
            );
            let mut longer = stream.to_vec();
            longer.push(0);
            assert!(
                decompress(&longer, 1 << 20).is_err(),
                "{name}: a trailing byte"
            );
            longer.extend_from_slice(&[0, 0, 0]);
            assert_eq!(
                decompress(&longer, 1 << 20).expect(name),
                plain,
                "{name}: stream padding"
            );
        }
    }

    /// The index's size, from the footer's backward size.
    fn index_len(stream: &[u8]) -> usize {
        let n = stream.len();
        (u32::from_le_bytes(stream[n - 8..n - 4].try_into().unwrap()) as usize + 1) * 4
    }

    /// The output ceiling holds for a filtered stream as for a plain one.
    #[test]
    fn a_filtered_block_larger_than_max_out_is_refused() {
        let (_, stream, plain) = FIXTURES[0];
        assert!(decompress(stream, plain.len() - 1).is_err());
        assert!(decompress(stream, plain.len()).is_ok());
    }

    /// A plain LZMA2 stream is not routed here.
    #[test]
    fn a_plain_stream_has_no_filters() {
        let mut stream = Vec::new();
        lzma_rs::xz_compress(&mut std::io::BufReader::new(&b"plain"[..]), &mut stream).unwrap();
        assert!(!has_filters(&stream));
    }

    /// The newest XZ Utils available at run time, built once per test
    /// process under `tmp/xz-newest/<version>`, and its version line.
    fn newest_xz() -> &'static (std::path::PathBuf, String) {
        static NEWEST: std::sync::OnceLock<(std::path::PathBuf, String)> =
            std::sync::OnceLock::new();
        NEWEST.get_or_init(|| {
            use std::process::Command;
            let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            let tags = Command::new("git")
                .args([
                    "ls-remote",
                    "--tags",
                    "--refs",
                    "https://github.com/tukaani-project/xz.git",
                    "v*",
                ])
                .output()
                .expect("git is needed to resolve the newest XZ Utils release");
            assert!(
                tags.status.success(),
                "git ls-remote xz failed: {}",
                String::from_utf8_lossy(&tags.stderr)
            );
            let version = String::from_utf8_lossy(&tags.stdout)
                .lines()
                .filter_map(|line| line.split_whitespace().nth(1))
                .filter_map(|tag| tag.strip_prefix("refs/tags/v"))
                .filter(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
                .filter(|v| v.split('.').count() == 3)
                .max_by_key(|v| {
                    let mut parts = v.split('.').map(|n| n.parse::<u32>().unwrap_or(0));
                    (
                        parts.next().unwrap_or(0),
                        parts.next().unwrap_or(0),
                        parts.next().unwrap_or(0),
                    )
                })
                .expect("no XZ Utils release tag was found")
                .to_string();
            let root = repo.join("tmp/xz-newest").join(&version);
            let src = root.join(format!("xz-{version}"));
            let binary = src.join("src/xz/xz");
            if !binary.is_file() {
                std::fs::create_dir_all(&root).expect("make xz build directory");
                let tarball = root.join(format!("xz-{version}.tar.xz"));
                let url = format!(
                    "https://github.com/tukaani-project/xz/releases/download/v{version}/xz-{version}.tar.xz"
                );
                let out = Command::new("curl")
                    .args(["-fsSL", "--retry", "3", "-o"])
                    .arg(&tarball)
                    .arg(&url)
                    .output()
                    .expect("curl is needed to fetch the newest XZ Utils release");
                assert!(
                    out.status.success(),
                    "curl {url} failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let out = Command::new("tar")
                    .args(["-xJf"])
                    .arg(&tarball)
                    .arg("-C")
                    .arg(&root)
                    .output()
                    .expect("tar is needed to unpack XZ Utils");
                assert!(
                    out.status.success(),
                    "tar xz failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let out = Command::new("./configure")
                    .current_dir(&src)
                    .args([
                        "--disable-shared",
                        "--disable-nls",
                        "--disable-doc",
                        "--disable-scripts",
                        "--disable-lzma-links",
                        "--disable-xzdec",
                        "--disable-lzmadec",
                        "--disable-lzmainfo",
                    ])
                    .output()
                    .expect("configure XZ Utils");
                assert!(
                    out.status.success(),
                    "xz configure failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let out = Command::new("make")
                    .current_dir(&src)
                    .args(["-j2"])
                    .output()
                    .expect("build XZ Utils");
                assert!(
                    out.status.success(),
                    "xz make failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            let path = binary.parent().unwrap().to_path_buf();
            let out = Command::new("xz")
                .env("PATH", {
                    let old = std::env::var_os("PATH").unwrap_or_default();
                    let mut joined = std::ffi::OsString::from(&path);
                    joined.push(":");
                    joined.push(old);
                    joined
                })
                .arg("--version")
                .output()
                .expect("the newly built xz must run");
            assert!(out.status.success(), "new xz --version failed");
            let line = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("unknown xz")
                .to_string();
            assert!(
                line.contains(&format!(" {version}")),
                "the xz built reports {line:?}, expected {version}"
            );
            (path, line)
        })
    }

    /// A stream written by the newest xz available at run time, and the
    /// xz version that wrote it.
    fn xz_stream(plain: &[u8], filter: &str, start: Option<u32>) -> (Vec<u8>, String) {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let (bin, version) = newest_xz();
        let path = {
            let old = std::env::var_os("PATH").unwrap_or_default();
            let mut joined = std::ffi::OsString::from(bin);
            joined.push(":");
            joined.push(old);
            joined
        };
        let version = version.clone();
        let mut option = format!("--{filter}");
        if let Some(start) = start {
            option.push_str(&format!("=start={start}"));
        }
        let mut child = Command::new("xz")
            .env("PATH", &path)
            .args(["--format=xz", &option, "--lzma2=preset=0", "-c"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn xz");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(plain)
            .expect("write xz input");
        let out = child.wait_with_output().expect("wait for xz");
        assert!(
            out.status.success(),
            "xz {option} ({version}) failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        (out.stdout, version)
    }

    /// `plain` shaped for each converter: branch instructions whose relative
    /// targets differ from block to block, so the filter changes the bytes.
    fn branch_payload(filter: &str) -> Vec<u8> {
        let mut plain = vec![0u8; 4096];
        for (i, chunk) in plain.chunks_exact_mut(4).enumerate() {
            let word: u32 = match filter {
                "arm64" => {
                    if i % 2 == 0 {
                        0x9400_0004 | ((i as u32 & 0xFF) << 2)
                    } else {
                        0x9000_0000 | ((i as u32 & 0x1F) << 29) | (((i as u32) & 0x7F) << 5)
                    }
                }
                "riscv" => {
                    // JAL x1/x5 with an even relative offset.
                    0x0000_00EF
                        | (((i as u32) & 0x3FF) << 21)
                        | (((i as u32) & 1) << 7)
                        | (((i as u32) & 1) << 9)
                }
                other => panic!("unexpected filter {other}"),
            };
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        plain
    }

    /// ARM64 and RISC-V streams written by the newest xz available at run
    /// time decode to the original bytes, with their start offset honoured.
    #[test]
    fn arm64_and_riscv_bcj_filters_decode_xz_output() {
        for filter in ["arm64", "riscv"] {
            let plain = branch_payload(filter);
            for start in [None, Some(4096)] {
                let (stream, version) = xz_stream(&plain, filter, start);
                assert!(
                    has_filters(&stream),
                    "{filter} ({version}): fixture carries no filter"
                );
                let unconverted = decompress_with(&stream, 1 << 20, false)
                    .unwrap_or_else(|e| panic!("{filter} ({version}): {e:?}"));
                assert_ne!(
                    unconverted, plain,
                    "{filter} ({version}): the converter changed nothing"
                );
                assert_eq!(
                    decompress(&stream, 1 << 20)
                        .unwrap_or_else(|e| panic!("{filter} ({version}): {e:?}")),
                    plain,
                    "{filter} ({version}): decode"
                );
                assert!(
                    decompress(&stream, plain.len() - 1).is_err(),
                    "{filter} ({version}): max_out was not enforced"
                );
                let mut damaged = stream.clone();
                let at = damaged.len() / 2;
                damaged[at] ^= 0x01;
                assert!(
                    decompress(&damaged, 1 << 20).is_err(),
                    "{filter} ({version}): a damaged filtered block was accepted"
                );
            }
        }
    }

    /// Malformed ARM64 and RISC-V filter property lengths are refused,
    /// without panicking.
    #[test]
    fn malformed_bcj_property_lengths_are_refused() {
        for filter in ["arm64", "riscv"] {
            let plain = branch_payload(filter);
            let (stream, version) = xz_stream(&plain, filter, None);
            let fixed = with_block_header(&stream, |_| {});
            assert_eq!(decompress(&fixed, 1 << 20).expect(filter), plain);
            for length in [1u8, 2, 3, 5, 0xFF] {
                let bad = with_block_header(&stream, |h| h[3] = length);
                assert!(
                    decompress(&bad, 1 << 20).is_err(),
                    "{filter} ({version}): a {length}-byte property length was accepted"
                );
            }
        }
    }
}
