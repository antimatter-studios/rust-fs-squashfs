//! SquashFS inode parsing.
//!
//! Every inode begins with a 16-byte common header (type, permissions,
//! uid/gid index, mtime, inode number), followed by type-specific fields.
//! SquashFS has a "basic" and an "extended" variant of each type; the
//! extended forms add nlink / xattr / 64-bit sizing. This module unifies
//! both into a single [`Inode`] carrying whatever the read paths need.
//!
//! Field layouts mirror `squashfs_fs.h` (`squashfs_*_inode` structs).

use crate::error::{Error, Result};
use crate::metablock::{MetaCache, MetaCursor};
use crate::superblock::{Superblock, SQUASHFS_INVALID_FRAG};
use fs_core::BlockRead;

// Inode type ids (squashfs_fs.h).
pub const TYPE_BASIC_DIR: u16 = 1;
pub const TYPE_BASIC_FILE: u16 = 2;
pub const TYPE_BASIC_SYMLINK: u16 = 3;
pub const TYPE_BASIC_BLKDEV: u16 = 4;
pub const TYPE_BASIC_CHRDEV: u16 = 5;
pub const TYPE_BASIC_FIFO: u16 = 6;
pub const TYPE_BASIC_SOCKET: u16 = 7;
pub const TYPE_EXT_DIR: u16 = 8;
pub const TYPE_EXT_FILE: u16 = 9;
pub const TYPE_EXT_SYMLINK: u16 = 10;
pub const TYPE_EXT_BLKDEV: u16 = 11;
pub const TYPE_EXT_CHRDEV: u16 = 12;
pub const TYPE_EXT_FIFO: u16 = 13;
pub const TYPE_EXT_SOCKET: u16 = 14;

/// Guard against corrupt inodes claiming absurd block counts / symlink
/// lengths. 16M blocks ≈ 2 TiB at 128 KiB blocks; PATH_MAX is 4 KiB but
/// SquashFS targets are bounded well under 64 KiB.
const MAX_BLOCKS: u64 = 1 << 24;
const MAX_SYMLINK: u32 = 1 << 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    Dir,
    RegFile,
    Symlink,
    CharDev,
    BlockDev,
    Fifo,
    Socket,
    Unknown,
}

impl FileType {
    /// Map any inode type id (basic 1-7 or extended 8-14, and the basic
    /// type stored in directory entries) to a file-type kind.
    pub fn from_type_id(t: u16) -> FileType {
        match t {
            TYPE_BASIC_DIR | TYPE_EXT_DIR => FileType::Dir,
            TYPE_BASIC_FILE | TYPE_EXT_FILE => FileType::RegFile,
            TYPE_BASIC_SYMLINK | TYPE_EXT_SYMLINK => FileType::Symlink,
            TYPE_BASIC_CHRDEV | TYPE_EXT_CHRDEV => FileType::CharDev,
            TYPE_BASIC_BLKDEV | TYPE_EXT_BLKDEV => FileType::BlockDev,
            TYPE_BASIC_FIFO | TYPE_EXT_FIFO => FileType::Fifo,
            TYPE_BASIC_SOCKET | TYPE_EXT_SOCKET => FileType::Socket,
            _ => FileType::Unknown,
        }
    }

    /// Encode to the C-ABI dirent/file-type byte
    /// (UNKNOWN=0, REG=1, DIR=2, CHR=3, BLK=4, FIFO=5, SOCK=6, LNK=7).
    pub fn to_abi(self) -> u8 {
        match self {
            FileType::Unknown => 0,
            FileType::RegFile => 1,
            FileType::Dir => 2,
            FileType::CharDev => 3,
            FileType::BlockDev => 4,
            FileType::Fifo => 5,
            FileType::Socket => 6,
            FileType::Symlink => 7,
        }
    }

    /// POSIX `S_IF*` high bits for assembling a full `st_mode`.
    pub fn mode_bits(self) -> u16 {
        match self {
            FileType::Dir => 0o040000,
            FileType::RegFile => 0o100000,
            FileType::Symlink => 0o120000,
            FileType::CharDev => 0o020000,
            FileType::BlockDev => 0o060000,
            FileType::Fifo => 0o010000,
            FileType::Socket => 0o140000,
            FileType::Unknown => 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Inode {
    pub inode_type: u16,
    /// Permission bits only (no type bits).
    pub permissions: u16,
    pub uid_idx: u16,
    pub gid_idx: u16,
    pub mtime: u32,
    pub inode_number: u32,
    pub nlink: u32,

    /// Logical size: for files the byte length; for symlinks the target
    /// length; for directories the on-disk listing size (which includes a
    /// 3-byte fudge — see [`Inode::dir_listing_len`]).
    pub file_size: u64,

    // ----- directory -----
    /// Offset of the dir listing's first metadata block, relative to
    /// `directory_table_start`.
    pub dir_start_block: u32,
    /// Offset within that decompressed metadata block.
    pub dir_block_offset: u16,

    // ----- regular file -----
    /// Absolute byte offset where the file's data blocks begin.
    pub blocks_start: u64,
    /// Fragment table index, or [`SQUASHFS_INVALID_FRAG`] if none.
    pub fragment_index: u32,
    /// Byte offset of this file's tail within the decompressed fragment.
    pub fragment_offset: u32,
    /// Per-block on-disk size words (see `table::data_*`).
    pub block_sizes: Vec<u32>,

    // ----- symlink -----
    pub symlink_target: Vec<u8>,

    // ----- block / character device -----
    /// The device number exactly as stored, or 0 for every other type.
    ///
    /// Linux's `new_encode_dev` packing, which is a kernel convention
    /// rather than a SquashFS one, so the raw value is what is kept:
    /// major in bits 8..20, minor in bits 0..8 with its high bits in
    /// 20..32. [`Inode::rdev_major`] and [`Inode::rdev_minor`] decode it
    /// the way the in-kernel driver does.
    pub rdev: u32,

    /// Index into the xattr id table, or [`SQUASHFS_INVALID_XATTR`] when
    /// this inode has no extended attributes.
    ///
    /// Only the EXTENDED inode types carry the field at all — an inode
    /// with attributes is written in its extended form for that reason —
    /// so a basic inode always reads as invalid here rather than as
    /// "unknown".
    ///
    /// [`SQUASHFS_INVALID_XATTR`]: crate::xattr::SQUASHFS_INVALID_XATTR
    pub xattr_index: u32,
}

impl Inode {
    pub fn file_type(&self) -> FileType {
        FileType::from_type_id(self.inode_type)
    }
    pub fn is_dir(&self) -> bool {
        matches!(self.file_type(), FileType::Dir)
    }
    pub fn is_regular_file(&self) -> bool {
        matches!(self.file_type(), FileType::RegFile)
    }
    pub fn is_symlink(&self) -> bool {
        matches!(self.file_type(), FileType::Symlink)
    }

    /// The device's major number (kernel `new_decode_dev`).
    pub fn rdev_major(&self) -> u32 {
        (self.rdev & 0xfff00) >> 8
    }

    /// The device's minor number (kernel `new_decode_dev`).
    pub fn rdev_minor(&self) -> u32 {
        (self.rdev & 0xff) | ((self.rdev >> 12) & 0xfff00)
    }

    /// True if the inode carries extended attributes.
    pub fn has_xattrs(&self) -> bool {
        self.xattr_index != crate::xattr::SQUASHFS_INVALID_XATTR
    }

    /// True if a file has a packed tail fragment.
    pub fn has_fragment(&self) -> bool {
        self.is_regular_file() && self.fragment_index != SQUASHFS_INVALID_FRAG
    }

    /// The real byte length of a directory's on-disk listing. SquashFS
    /// stores `file_size = real_len + 3`; a value <= 3 means the directory
    /// has no explicit entries.
    pub fn dir_listing_len(&self) -> usize {
        usize::try_from(self.file_size)
            .unwrap_or(usize::MAX)
            .saturating_sub(3)
    }

    /// Read + parse the inode at the given metadata reference.
    /// `inode_ref` high 48 bits = metadata-block offset relative to
    /// `inode_table_start`; low 16 bits = offset within that block.
    ///
    /// `cache`, when given, spares the metadata block holding this inode
    /// from being decompressed again. Resolving a path reads one inode
    /// per component, and the blocks near the root are read by every
    /// path there is, so this is where a hit is most likely.
    pub fn read<R: BlockRead + ?Sized>(
        dev: &R,
        sb: &Superblock,
        inode_ref: u64,
        cache: Option<&MetaCache>,
    ) -> Result<Inode> {
        let r = crate::metablock::MetadataRef::from_packed(inode_ref);
        let start_abs = r.start_abs(sb.inode_table_start);
        let in_block = r.in_block;
        let mut cur = MetaCursor::new(dev, sb, start_abs, in_block, cache)?.with_limit(
            sb.directory_table_start,
            "inode runs past the end of the inode table",
        );
        Ok(parse(&mut cur, sb.block_size)?.inode)
    }
}

/// An inode as decoded, with what [`Inode`] does not keep.
#[derive(Debug, Clone)]
pub struct InodeRecord {
    /// The inode.
    pub inode: Inode,
    /// A directory inode's record of its parent's inode number; `None`
    /// for every other type. The root's is one past the inode count.
    pub parent: Option<u32>,
    /// How many bytes of the decoded inode table the record occupies.
    pub len: usize,
}

/// Where a record's bytes come from: a cursor over metadata blocks read
/// from the device, or over a table already walked.
pub(crate) trait RecordReader {
    fn read_exact(&mut self, n: usize) -> Result<Vec<u8>>;
    fn read_u16(&mut self) -> Result<u16> {
        let b = self.read_exact(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn read_u32(&mut self) -> Result<u32> {
        let b = self.read_exact(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn read_u64(&mut self) -> Result<u64> {
        let b = self.read_exact(8)?;
        Ok(u64::from_le_bytes(b.try_into().expect("8 bytes")))
    }
}

impl<R: BlockRead + ?Sized> RecordReader for MetaCursor<'_, R> {
    fn read_exact(&mut self, n: usize) -> Result<Vec<u8>> {
        MetaCursor::read_exact(self, n)
    }
}

/// Counts the bytes a parse takes, for [`InodeRecord::len`].
struct Counting<'c, C: RecordReader> {
    inner: &'c mut C,
    taken: usize,
}

impl<C: RecordReader> RecordReader for Counting<'_, C> {
    fn read_exact(&mut self, n: usize) -> Result<Vec<u8>> {
        let out = self.inner.read_exact(n)?;
        self.taken += n;
        Ok(out)
    }
}

/// Decode one inode from `cur`, for an image of `block_size` data blocks.
pub(crate) fn parse<C: RecordReader>(cur: &mut C, block_size: u32) -> Result<InodeRecord> {
    let mut cur = Counting {
        inner: cur,
        taken: 0,
    };
    let mut parent = None;
    let inode = {
        let cur = &mut cur;
        // ----- 16-byte common header -----
        let inode_type = cur.read_u16()?;
        let permissions = cur.read_u16()?;
        let uid_idx = cur.read_u16()?;
        let gid_idx = cur.read_u16()?;
        let mtime = cur.read_u32()?;
        let inode_number = cur.read_u32()?;

        let mut inode = Inode {
            inode_type,
            permissions,
            uid_idx,
            gid_idx,
            mtime,
            inode_number,
            nlink: 1,
            file_size: 0,
            dir_start_block: 0,
            dir_block_offset: 0,
            blocks_start: 0,
            fragment_index: SQUASHFS_INVALID_FRAG,
            fragment_offset: 0,
            block_sizes: Vec::new(),
            symlink_target: Vec::new(),
            rdev: 0,
            xattr_index: crate::xattr::SQUASHFS_INVALID_XATTR,
        };

        let block_size = u64::from(block_size);
        match inode_type {
            TYPE_BASIC_DIR => {
                inode.dir_start_block = cur.read_u32()?;
                inode.nlink = cur.read_u32()?;
                inode.file_size = cur.read_u16()? as u64;
                inode.dir_block_offset = cur.read_u16()?;
                parent = Some(cur.read_u32()?);
            }
            TYPE_EXT_DIR => {
                inode.nlink = cur.read_u32()?;
                inode.file_size = cur.read_u32()? as u64;
                inode.dir_start_block = cur.read_u32()?;
                parent = Some(cur.read_u32()?);
                let index_count = cur.read_u16()?;
                inode.dir_block_offset = cur.read_u16()?;
                inode.xattr_index = cur.read_u32()?;
                // Directory-index entries (fast-lookup hints) follow the
                // header inline in the inode table, so the record's extent
                // includes them even though we do a linear scan of the
                // listing. Reading them also keeps a cursor on the next
                // record for `InodeRecord::len`.
                for _ in 0..index_count {
                    let _index = cur.read_u32()?;
                    let _start_block = cur.read_u32()?;
                    let name_size = cur.read_u32()?;
                    if name_size as usize >= crate::dir::SQUASHFS_NAME_LEN {
                        return Err(Error::BadInode("directory index name too long"));
                    }
                    let _name = cur.read_exact(name_size as usize + 1)?;
                }
            }
            TYPE_BASIC_FILE => {
                inode.blocks_start = cur.read_u32()? as u64;
                inode.fragment_index = cur.read_u32()?;
                inode.fragment_offset = cur.read_u32()?;
                inode.file_size = cur.read_u32()? as u64;
                let n = block_count(inode.file_size, block_size, inode.fragment_index)?;
                inode.block_sizes = read_block_sizes(cur, n)?;
            }
            TYPE_EXT_FILE => {
                inode.blocks_start = cur.read_u64()?;
                inode.file_size = cur.read_u64()?;
                let _sparse = cur.read_u64()?;
                inode.nlink = cur.read_u32()?;
                inode.fragment_index = cur.read_u32()?;
                inode.fragment_offset = cur.read_u32()?;
                inode.xattr_index = cur.read_u32()?;
                let n = block_count(inode.file_size, block_size, inode.fragment_index)?;
                inode.block_sizes = read_block_sizes(cur, n)?;
            }
            TYPE_BASIC_SYMLINK => {
                inode.nlink = cur.read_u32()?;
                let target_size = cur.read_u32()?;
                inode.symlink_target = read_symlink(cur, target_size)?;
                inode.file_size = target_size as u64;
            }
            TYPE_EXT_SYMLINK => {
                inode.nlink = cur.read_u32()?;
                let target_size = cur.read_u32()?;
                inode.symlink_target = read_symlink(cur, target_size)?;
                inode.file_size = target_size as u64;
                inode.xattr_index = cur.read_u32()?;
            }
            TYPE_BASIC_BLKDEV | TYPE_BASIC_CHRDEV => {
                inode.nlink = cur.read_u32()?;
                inode.rdev = cur.read_u32()?;
            }
            TYPE_EXT_BLKDEV | TYPE_EXT_CHRDEV => {
                inode.nlink = cur.read_u32()?;
                inode.rdev = cur.read_u32()?;
                inode.xattr_index = cur.read_u32()?;
            }
            TYPE_BASIC_FIFO | TYPE_BASIC_SOCKET => {
                inode.nlink = cur.read_u32()?;
            }
            TYPE_EXT_FIFO | TYPE_EXT_SOCKET => {
                inode.nlink = cur.read_u32()?;
                inode.xattr_index = cur.read_u32()?;
            }
            other => {
                return Err(Error::BadInode(match other {
                    0 => "inode type 0",
                    _ => "unknown inode type",
                }));
            }
        }
        inode
    };
    Ok(InodeRecord {
        inode,
        parent,
        len: cur.taken,
    })
}

/// Number of full data blocks for a file. With a tail fragment the
/// remainder lives in the fragment so we floor; without one we ceil.
fn block_count(file_size: u64, block_size: u64, fragment_index: u32) -> Result<u64> {
    let n = if fragment_index == SQUASHFS_INVALID_FRAG {
        file_size.div_ceil(block_size)
    } else {
        file_size / block_size
    };
    if n > MAX_BLOCKS {
        return Err(Error::BadInode("file block count exceeds sanity bound"));
    }
    Ok(n)
}

fn read_block_sizes<C: RecordReader>(cur: &mut C, n: u64) -> Result<Vec<u32>> {
    // Reserved for what a plausible file needs, not for what the
    // sanity bound allows. `n` is bounded by `MAX_BLOCKS`, which is
    // 2^24 -- 64 MiB of u32s reserved before the first entry is read,
    // and every child inode a directory scan touches pays it in turn.
    // The vector grows to whatever is actually there, fallibly.
    let n = usize::try_from(n).map_err(|_| Error::BadInode("file block count overflows"))?;
    let mut v = Vec::new();
    v.try_reserve_exact(n.min(4096))
        .map_err(|_| Error::BadInode("file block map allocation failed"))?;
    for _ in 0..n {
        if v.len() == v.capacity() {
            let more = (n - v.len()).min(4096);
            v.try_reserve(more)
                .map_err(|_| Error::BadInode("file block map allocation failed"))?;
        }
        v.push(cur.read_u32()?);
    }
    Ok(v)
}

fn read_symlink<C: RecordReader>(cur: &mut C, size: u32) -> Result<Vec<u8>> {
    if size > MAX_SYMLINK {
        return Err(Error::BadInode("symlink target exceeds sanity bound"));
    }
    cur.read_exact(size as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_type_mapping_basic_and_extended() {
        assert_eq!(FileType::from_type_id(TYPE_BASIC_DIR), FileType::Dir);
        assert_eq!(FileType::from_type_id(TYPE_EXT_DIR), FileType::Dir);
        assert_eq!(FileType::from_type_id(TYPE_BASIC_FILE), FileType::RegFile);
        assert_eq!(FileType::from_type_id(TYPE_EXT_FILE), FileType::RegFile);
        assert_eq!(FileType::from_type_id(TYPE_EXT_SYMLINK), FileType::Symlink);
        assert_eq!(FileType::from_type_id(99), FileType::Unknown);
    }

    #[test]
    fn abi_and_mode_bits() {
        assert_eq!(FileType::Dir.to_abi(), 2);
        assert_eq!(FileType::RegFile.to_abi(), 1);
        assert_eq!(FileType::Symlink.to_abi(), 7);
        assert_eq!(FileType::Dir.mode_bits(), 0o040000);
        assert_eq!(FileType::Symlink.mode_bits(), 0o120000);
    }

    #[test]
    fn block_count_with_and_without_fragment() {
        // 4 KiB blocks, file 10000 bytes.
        // No fragment: ceil(10000/4096) = 3 blocks.
        assert_eq!(block_count(10000, 4096, SQUASHFS_INVALID_FRAG).unwrap(), 3);
        // With fragment: floor(10000/4096) = 2 full blocks + a fragment.
        assert_eq!(block_count(10000, 4096, 0).unwrap(), 2);
    }

    #[test]
    fn block_count_rejects_absurd() {
        assert!(block_count(u64::MAX, 4096, SQUASHFS_INVALID_FRAG).is_err());
    }

    /// Parse one inode laid out by hand in an uncompressed metadata block
    /// at offset 96, the inode table's start.
    fn read_one(inode_bytes: &[u8]) -> Inode {
        use crate::metablock::tests::MemDev;
        use crate::superblock::tests::synth_sb;
        use std::sync::Mutex;
        let sb = Superblock::parse(&synth_sb(17, 0, 96)).unwrap();
        let mut img = vec![0u8; 96];
        img.extend_from_slice(&(inode_bytes.len() as u16 | 0x8000).to_le_bytes());
        img.extend_from_slice(inode_bytes);
        img.resize(8192, 0);
        Inode::read(&MemDev(Mutex::new(img)), &sb, 0, None).unwrap()
    }

    fn device_inode(inode_type: u16, tail: &[u32]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&inode_type.to_le_bytes());
        b.extend_from_slice(&0o660u16.to_le_bytes()); // permissions
        b.extend_from_slice(&0u16.to_le_bytes()); // uid_idx
        b.extend_from_slice(&0u16.to_le_bytes()); // gid_idx
        b.extend_from_slice(&0u32.to_le_bytes()); // mtime
        b.extend_from_slice(&5u32.to_le_bytes()); // inode_number
        for v in tail {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// `squashfs_ldev_inode`: nlink, rdev, xattr -- in that order. The
    /// extended form is the one where an offset error in `rdev` would
    /// also corrupt the xattr index. `mksquashfs` 4.6.1 does not write it
    /// for pseudo devices, so the layout is built here from the header
    /// (#57). The basic form beside it is covered by
    /// `tests/device_oracle.rs` against `unsquashfs`.
    #[test]
    fn an_extended_device_inode_keeps_rdev_and_its_xattr_index() {
        // major 259, minor 1 in new_encode_dev packing.
        let rdev = (259 << 8) | 1;
        let ino = read_one(&device_inode(TYPE_EXT_BLKDEV, &[2, rdev, 7]));
        assert_eq!(ino.nlink, 2);
        assert_eq!(ino.rdev, rdev);
        assert_eq!((ino.rdev_major(), ino.rdev_minor()), (259, 1));
        assert_eq!(ino.xattr_index, 7);

        let ino = read_one(&device_inode(TYPE_EXT_CHRDEV, &[1, (1 << 8) | 3, 0]));
        assert_eq!((ino.rdev_major(), ino.rdev_minor()), (1, 3));
        assert_eq!(ino.xattr_index, 0);
    }

    /// The kernel's `new_decode_dev` for a minor above 255 and a major
    /// above 255, which the oracle test cannot use (squashfs-tools 4.5.1's
    /// `unsquashfs -lln` decodes those differently).
    #[test]
    fn rdev_decodes_the_kernel_packing_beyond_eight_bits() {
        let ino = read_one(&device_inode(
            TYPE_BASIC_CHRDEV,
            &[1, (70000 & 0xff) | (4095 << 8) | ((70000 & !0xff) << 12)],
        ));
        assert_eq!((ino.rdev_major(), ino.rdev_minor()), (4095, 70000));
        let fifo = read_one(&device_inode(TYPE_BASIC_FIFO, &[1]));
        assert_eq!(fifo.rdev, 0, "a FIFO carries no device number");
    }

    /// A crafted inode whose block-size array runs past the inode table
    /// is refused at the table's end instead of reading on through the
    /// directory table and allocating the full claimed block map.
    #[test]
    fn an_inode_block_table_past_the_inode_table_end_is_refused() {
        use crate::metablock::tests::MemDev;
        use crate::superblock::tests::synth_sb;
        use std::sync::Mutex;

        let block_log = 12u16; // 4096-byte data blocks
        let block_size = 1u32 << block_log;
        let mut inode_bytes = Vec::new();
        inode_bytes.extend_from_slice(&TYPE_EXT_FILE.to_le_bytes());
        inode_bytes.extend_from_slice(&0o644u16.to_le_bytes());
        inode_bytes.extend_from_slice(&0u16.to_le_bytes());
        inode_bytes.extend_from_slice(&0u16.to_le_bytes());
        inode_bytes.extend_from_slice(&0u32.to_le_bytes()); // mtime
        inode_bytes.extend_from_slice(&1u32.to_le_bytes()); // inode_number
        inode_bytes.extend_from_slice(&96u64.to_le_bytes()); // blocks_start
        inode_bytes.extend_from_slice(&(3000u64 * block_size as u64).to_le_bytes());
        inode_bytes.extend_from_slice(&0u64.to_le_bytes()); // sparse
        inode_bytes.extend_from_slice(&1u32.to_le_bytes()); // nlink
        inode_bytes.extend_from_slice(&SQUASHFS_INVALID_FRAG.to_le_bytes());
        inode_bytes.extend_from_slice(&0u32.to_le_bytes()); // fragment_offset
        inode_bytes.extend_from_slice(&crate::xattr::SQUASHFS_INVALID_XATTR.to_le_bytes());

        let mut block1 = vec![0u8; 8192];
        block1[..inode_bytes.len()].copy_from_slice(&inode_bytes);
        let mut img = vec![0u8; 96];
        img.extend_from_slice(&((block1.len() as u16) | 0x8000).to_le_bytes());
        img.extend_from_slice(&block1);
        let directory_table_start = img.len() as u64;
        // A second metadata block would satisfy the claimed block table
        // if the cursor were allowed to read past the inode table.
        img.extend_from_slice(&((8192u16) | 0x8000).to_le_bytes());
        img.extend_from_slice(&vec![0u8; 8192]);

        let mut raw = synth_sb(block_log, 0, 96);
        raw[0x48..0x50].copy_from_slice(&directory_table_start.to_le_bytes());
        raw[0x28..0x30].copy_from_slice(&(img.len() as u64).to_le_bytes());
        let sb = Superblock::parse(&raw).unwrap();
        let dev = MemDev(Mutex::new(img));
        let why = format!("{:?}", Inode::read(&dev, &sb, 0, None).err());
        assert!(
            why.contains("inode table"),
            "an inode whose block table runs past its table was read as {why}"
        );
    }

    #[test]
    fn dir_listing_len_subtracts_three() {
        let mut ino = Inode {
            inode_type: TYPE_BASIC_DIR,
            permissions: 0o755,
            uid_idx: 0,
            gid_idx: 0,
            mtime: 0,
            inode_number: 1,
            nlink: 2,
            file_size: 3,
            dir_start_block: 0,
            dir_block_offset: 0,
            blocks_start: 0,
            fragment_index: SQUASHFS_INVALID_FRAG,
            fragment_offset: 0,
            block_sizes: Vec::new(),
            symlink_target: Vec::new(),
            rdev: 0,
            xattr_index: crate::xattr::SQUASHFS_INVALID_XATTR,
        };
        // file_size == 3 -> empty listing.
        assert_eq!(ino.dir_listing_len(), 0);
        ino.file_size = 27;
        assert_eq!(ino.dir_listing_len(), 24);
    }
}
