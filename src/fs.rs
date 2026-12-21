//! Top-level read-only SquashFS filesystem handle.
//!
//! Ties the superblock, metadata reader, inode/dir parsers, and lookup
//! tables together into a path-addressable read API:
//! [`Filesystem::open`] → [`Filesystem::lookup_path`] →
//! [`Filesystem::read_file`] / [`Filesystem::read_dir`] /
//! [`Filesystem::read_symlink_target`].

use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use lru::LruCache;

use crate::compressor_options::{self, CompressorOptions};
use crate::decompress::Compressor;
use crate::dir::{self, DirEntry};
use crate::error::{Error, Result};
use crate::inode::Inode;
use crate::metablock::{MetaCache, MetaCursor, MetadataRef};
use crate::superblock::{self, Superblock};
use crate::table::{self, ExportTable, FragmentEntry};
use crate::xattr::{self, XattrEntry, XattrIdTable};
use fs_core::BlockRead;

/// How many blocks a mount caches by default.
///
/// SIZED IN THE ARCHIVE'S OWN BLOCK, WHICH IS LARGE. `mksquashfs`
/// defaults to 128 KiB, and images use up to 1 MiB, so the count here
/// buys far more memory per unit than the same number would in a
/// driver whose blocks are 4 KiB. 32 is 4 MiB at the usual size and
/// 32 MiB at the largest — already generous for metadata, which is
/// what this holds; file data passes through on the bypass rule.
///
/// The measurement in `docs/read-path-cost.md` was taken with this
/// value. Change it and re-take the measurement rather than the
/// reverse.
pub const DEFAULT_CACHE_BLOCKS: usize = 32;

/// How many **decompressed** metadata blocks a mount holds.
///
/// A different cache from the one above, sized in a different unit and
/// holding a different thing. That one holds the archive's blocks as
/// they sit on disk — still compressed — and 32 of them is megabytes.
/// This one holds metadata blocks *after* the codec has run, and a
/// metadata block decompresses to at most 8 KiB, so 256 of them is
/// 2 MiB.
///
/// 2 MiB is a lot of metadata: an image with tens of thousands of files
/// has a metadata table measured in low megabytes in total, and the
/// blocks a walk returns to are far fewer than that. The measurement in
/// `docs/read-path-cost.md` was taken at this value.
pub const DEFAULT_META_CACHE_BLOCKS: usize = 256;

/// How many **decompressed** data and fragment blocks a mount holds.
///
/// A third cache, separate from the metadata one on purpose: data is
/// unbounded where metadata is not, and a shared cache would let one
/// large file evict the directory blocks every lookup depends on.
///
/// Sized in the archive's block, so 8 is 1 MiB at `mksquashfs`'s default
/// 128 KiB and 8 MiB at the 1 MiB maximum. What it has to hold is small:
/// the block a sequential reader is in the middle of, and the handful of
/// fragment blocks the small files being read share (#47).
pub const DEFAULT_DATA_CACHE_BLOCKS: usize = 8;

/// Decompressed data/fragment blocks, keyed by where and how they were
/// decoded.
///
/// The key is the whole request -- offset, size word and output bound --
/// not the offset alone: the same offset asked for with a different size
/// word or bound is a different decode (a crafted inode can make one),
/// and handing back the other's bytes would turn a refusal into a read.
/// No invalidation, for the reason `MetaCache` gives: the archive is
/// read-only.
struct DataCache {
    inner: Mutex<DataCacheInner>,
}

type DataKey = (u64, u32, usize);

struct DataCacheInner {
    lru: Option<LruCache<DataKey, Arc<Vec<u8>>>>,
    hits: u64,
    misses: u64,
}

impl DataCache {
    fn new(capacity: usize) -> Self {
        DataCache {
            inner: Mutex::new(DataCacheInner {
                lru: NonZeroUsize::new(capacity).map(LruCache::new),
                hits: 0,
                misses: 0,
            }),
        }
    }

    fn set_capacity(&self, capacity: usize) {
        let mut g = self.inner.lock().expect("data cache lock");
        g.lru = NonZeroUsize::new(capacity).map(LruCache::new);
        g.hits = 0;
        g.misses = 0;
    }

    fn stats(&self) -> (usize, usize, u64, u64) {
        let g = self.inner.lock().expect("data cache lock");
        let (entries, capacity) = match &g.lru {
            Some(lru) => (lru.len(), lru.cap().get()),
            None => (0, 0),
        };
        (entries, capacity, g.hits, g.misses)
    }

    fn get(&self, key: &DataKey) -> Option<Arc<Vec<u8>>> {
        let mut g = self.inner.lock().expect("data cache lock");
        let lru = g.lru.as_mut()?;
        match lru.get(key) {
            Some(hit) => {
                let hit = hit.clone();
                g.hits += 1;
                Some(hit)
            }
            None => {
                g.misses += 1;
                None
            }
        }
    }

    fn insert(&self, key: DataKey, block: Arc<Vec<u8>>) {
        let mut g = self.inner.lock().expect("data cache lock");
        if let Some(lru) = g.lru.as_mut() {
            lru.put(key, block);
        }
    }
}

/// One logical block of a file: a shared decoded block and the part of
/// it that belongs to this file (all of it, for a full data block; the
/// tail, for a fragment).
struct LogicalBlock {
    bytes: Arc<Vec<u8>>,
    start: usize,
    end: usize,
}

impl LogicalBlock {
    fn as_slice(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }
}

/// Where the directory table ends.
///
/// The superblock names where each later table's INDEX starts, but a
/// table's metadata blocks are stored before its index, so the nearest
/// `_start` is past those blocks and a listing bounded by it still read
/// through them. Each index (and the xattr id table's header) starts
/// with a `u64` naming its table's first metadata block, which is where
/// that table really begins; the nearest of those, and of the superblock
/// bound, is the end. A pointer that cannot be read, or that is not past
/// the directory table's start, is not used.
pub(crate) fn directory_table_end<R: BlockRead + ?Sized>(dev: &R, sb: &Superblock) -> u64 {
    let tables = [
        (sb.fragment_table_start, sb.fragment_entry_count > 0),
        (sb.export_table_start, true),
        (sb.id_table_start, sb.id_count > 0),
        (sb.xattr_id_table_start, true),
    ];
    let mut end = sb.directory_table_end();
    for (start, has_blocks) in tables {
        if start == table::NO_TABLE || !has_blocks {
            continue;
        }
        let mut first = [0u8; 8];
        if dev.read_at(start, &mut first).is_ok() {
            let first = u64::from_le_bytes(first);
            if first > sb.directory_table_start {
                end = end.min(first);
            }
        }
    }
    end
}

pub struct Filesystem {
    dev: Arc<dyn BlockRead>,
    pub sb: Superblock,
    comp: Compressor,
    /// The parsed compressor options block, or `None` when the
    /// `COMPRESSOR_OPTIONS` flag is clear.
    compressor_options: Option<CompressorOptions>,
    /// uid/gid id table — inode `uid_idx` / `gid_idx` index into this.
    id_table: Vec<u32>,
    /// Fragment table — a file's `fragment_index` indexes into this.
    fragments: Vec<FragmentEntry>,
    /// Extended-attribute id table, or `None` when the image was built
    /// with `-no-xattrs`. Read once at mount: it holds one entry per
    /// distinct SET of attributes in the image, not one per file, so it
    /// is small even when every file carries something.
    xattr_ids: Option<XattrIdTable>,
    /// Export table, or `None` for an image built with `-no-exports`.
    /// Only the pointer array is held; see [`ExportTable`].
    exports: Option<ExportTable>,
    /// Decompressed metadata blocks, keyed by their offset in the image.
    ///
    /// The block cache under `dev` stops the device being asked twice
    /// for the same bytes; this stops the codec being run twice over
    /// them. Both are needed, and this is the one that moves the clock:
    /// see `docs/read-path-cost.md`.
    /// Where the directory table ends: see [`directory_table_end`].
    /// Worked out once, at open.
    dir_table_end: u64,
    meta_cache: MetaCache,
    /// Decompressed data and fragment blocks; see
    /// [`DEFAULT_DATA_CACHE_BLOCKS`].
    data_cache: DataCache,
}

#[cfg(test)]
thread_local! {
    /// How many block maps this thread has built, for the tests that pin
    /// a chunked read to one.
    pub(crate) static BLOCK_MAP_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Filesystem {
    /// Open a SquashFS image over a block device. Reads + validates the
    /// superblock, rejects unsupported compressors up front (every
    /// metadata read needs the codec), and loads the small id + fragment
    /// tables once.
    #[deprecated(since = "0.5.0", note = "use OpenVolume::open")]
    pub fn open(dev: Arc<dyn BlockRead>) -> Result<Self> {
        Self::open_with_cache(dev, DEFAULT_CACHE_BLOCKS)
    }

    /// Open an image, caching `blocks` metadata blocks.
    ///
    /// # Why the cache is built here and not by the caller
    ///
    /// It is sized in blocks, and the block size is the image's. A
    /// caller wanting to wrap the device itself would have to parse a
    /// superblock first to know what to wrap it with — which is what
    /// this does, once, before wrapping.
    ///
    /// # What it is for
    ///
    /// Metadata lives in 8 KiB blocks, each compressed and each holding
    /// many inodes or directory entries. Resolving `/a/b/c` decompresses
    /// the block holding the root's entries, then `a`'s, then `b`'s —
    /// and the next path resolved does all of it again, from the device,
    /// for bytes that cannot change in a read-only archive.
    ///
    /// `blocks` of zero disables it, which is what the measurement in
    /// `tests/read_path_cost.rs` uses to take its baseline.
    ///
    /// # This is not the only cache
    ///
    /// `blocks` sizes the cache of the archive's blocks *as they sit on
    /// disk*, and it is the one that removes device reads. The mount
    /// also holds [`DEFAULT_META_CACHE_BLOCKS`] metadata blocks after
    /// decompression, and that is the one that removes codec work; see
    /// [`Filesystem::set_meta_cache_capacity`] to size or disable it.
    /// Zero here does not disable that one.
    pub fn open_with_cache(dev: Arc<dyn BlockRead>, blocks: usize) -> Result<Self> {
        let dev: Arc<dyn BlockRead> = if blocks == 0 {
            dev
        } else {
            // The block size is not known until the superblock has been
            // read, and the superblock is at offset zero, so this one
            // read goes to the device directly.
            let sb = superblock::read(&*dev)?;
            fs_core::CachingDevice::read_only(dev, u64::from(sb.block_size), blocks)
        };
        let sb = superblock::read(&*dev)?;
        sb.validate_against_device(dev.size_bytes())?;
        // `compressor()` has already rejected an id this build does not
        // know, so the guard below cannot fire today: `is_supported` is
        // `true` for every codec, including legacy lzma, which is
        // best-effort but still attempted.
        //
        // Kept as the seam for a codec that is recognised but cannot be
        // decoded by this build — a feature-gated one, say. Deleting it
        // would mean rediscovering where that check belongs.
        let comp = sb.compressor()?;
        if !comp.is_supported() {
            return Err(Error::UnsupportedCompression(sb.compression_id));
        }
        let options = compressor_options::read(&*dev, &sb).into_result()?;
        let id_table = table::read_id_table(&*dev, &sb)?;
        let fragments = table::read_fragment_table(&*dev, &sb)?;
        let xattr_ids = xattr::read_id_table(&*dev, &sb)?;
        let exports = table::read_export_table(&*dev, &sb)?;
        let dir_table_end = directory_table_end(&*dev, &sb);
        Ok(Filesystem {
            dir_table_end,
            dev,
            sb,
            comp,
            compressor_options: options,
            id_table,
            fragments,
            xattr_ids,
            exports,
            meta_cache: MetaCache::new(DEFAULT_META_CACHE_BLOCKS),
            data_cache: DataCache::new(DEFAULT_DATA_CACHE_BLOCKS),
        })
    }

    /// Resize the decompressed-metadata cache, as a builder. Zero
    /// switches it off.
    pub fn with_meta_cache_capacity(self, blocks: usize) -> Self {
        self.set_meta_cache_capacity(blocks);
        self
    }

    /// Resize the decompressed-metadata cache in place. Zero switches it
    /// off; anything already held is dropped either way.
    pub fn set_meta_cache_capacity(&self, blocks: usize) {
        self.meta_cache.set_capacity(blocks);
    }

    /// Resize the decompressed data/fragment cache, as a builder. Zero
    /// switches it off.
    pub fn with_data_cache_capacity(self, blocks: usize) -> Self {
        self.set_data_cache_capacity(blocks);
        self
    }

    /// Resize the decompressed data/fragment cache in place. Zero switches
    /// it off; anything already held is dropped either way.
    pub fn set_data_cache_capacity(&self, blocks: usize) {
        self.data_cache.set_capacity(blocks);
    }

    /// `(entries, capacity, hits, misses)` for the decompressed
    /// data/fragment cache. A miss is one data block put through the codec
    /// (or read raw, when stored uncompressed) while the cache is on. A
    /// cache switched off (capacity zero) counts nothing, as the metadata
    /// cache does: it is not being asked, so a 0% hit rate over its reads
    /// would describe nothing.
    pub fn data_cache_stats(&self) -> (usize, usize, u64, u64) {
        self.data_cache.stats()
    }

    /// `(entries, capacity, hits, misses)` for the decompressed-metadata
    /// cache. A miss is one metadata block put through the codec.
    pub fn meta_cache_stats(&self) -> (usize, usize, u64, u64) {
        self.meta_cache.stats()
    }

    /// The archive-wide compressor.
    pub fn compressor(&self) -> Compressor {
        self.comp
    }

    /// The parsed compressor options block, or `None` when the image's
    /// `COMPRESSOR_OPTIONS` flag is clear.
    pub fn compressor_options(&self) -> Option<&CompressorOptions> {
        self.compressor_options.as_ref()
    }

    /// Resolve a uid index to its real uid.
    ///
    /// An index past the id table is an error rather than an answer.
    /// These used to return `0` for that case, which is not a sentinel:
    /// uid 0 is `root` and gid 0 is `wheel`, the most privileged answer
    /// the function can give, and a caller had no way to tell it apart
    /// from an image that really says root. Anything making an access
    /// decision from the owner saw root where the image said something
    /// else, and anything extracting the archive wrote root-owned files
    /// — the wrong answer leaning in the wrong direction. The kernel's
    /// `squashfs_get_id` returns `-EINVAL` for exactly this case.
    pub fn resolve_uid(&self, idx: u16) -> Result<u32> {
        self.resolve_id(idx, "uid index past the image's id table")
    }
    /// Resolve a gid index to its real gid. See [`Filesystem::resolve_uid`].
    pub fn resolve_gid(&self, idx: u16) -> Result<u32> {
        self.resolve_id(idx, "gid index past the image's id table")
    }

    /// The one lookup both resolvers are.
    ///
    /// `BadInode` rather than `BadSuperblock` because what is broken is
    /// the pair: an inode naming an index the table does not have. From
    /// here there is no way to say which of the two is the damaged one,
    /// and the read that fails is the inode's.
    fn resolve_id(&self, idx: u16, what: &'static str) -> Result<u32> {
        self.id_table
            .get(idx as usize)
            .copied()
            .ok_or(Error::BadInode(what))
    }

    pub fn read_inode(&self, inode_ref: u64) -> Result<Inode> {
        Inode::read(&*self.dev, &self.sb, inode_ref, Some(&self.meta_cache))
    }

    /// Whether this image can resolve an inode number back to an inode.
    ///
    /// False for an image built with `mksquashfs -no-exports`, which
    /// carries no such map. A caller that hands out inode numbers and
    /// expects to be asked about them later should check this once at
    /// mount rather than discovering it on the first question.
    pub fn is_exportable(&self) -> bool {
        self.exports.is_some()
    }

    /// Resolve an inode number to its inode, through the export table.
    ///
    /// This is the only way in that does not start at the root. A caller
    /// holding a number and nothing else — an NFS file handle, or any
    /// identifier a layer above handed out earlier — would otherwise
    /// have to keep its own map of every inode it ever mentioned, or
    /// walk the tree again to find one.
    ///
    /// Inode numbers are 1-based and run to
    /// [`Superblock::inode_count`](crate::Superblock).
    ///
    /// # Errors
    ///
    /// [`Error::NotExportable`] when the image has no export table, and
    /// [`Error::NotFound`] for a number outside the image's range. The
    /// two are distinct because a caller can act on the difference: the
    /// first will never succeed for this image, the second might for a
    /// different number.
    pub fn read_inode_by_number(&self, inode_number: u32) -> Result<Inode> {
        self.read_inode(self.inode_ref_for_number(inode_number)?)
    }

    /// The packed metadata reference for an inode number, without
    /// reading the inode.
    ///
    /// # Errors
    ///
    /// As [`read_inode_by_number`](Self::read_inode_by_number).
    pub fn inode_ref_for_number(&self, inode_number: u32) -> Result<u64> {
        let exports = self.exports.as_ref().ok_or(Error::NotExportable)?;
        exports.lookup(&*self.dev, &self.sb, inode_number, Some(&self.meta_cache))
    }

    #[deprecated(since = "0.5.0", note = "use FileAPI::root")]
    pub fn root_inode(&self) -> Result<Inode> {
        self.read_inode(self.sb.root_inode_ref)
    }

    /// List a directory's entries (linear order; `.`/`..` are implicit and
    /// not returned).
    #[deprecated(since = "0.5.0", note = "use FileAPI::read_dir")]
    pub fn read_dir(&self, inode: &Inode) -> Result<Vec<DirEntry>> {
        if !inode.is_dir() {
            return Err(Error::NotADirectory);
        }
        // NOT BOUNDED BY ITS LENGTH AGAINST THE IMAGE, deliberately. A
        // listing lives in compressed metadata blocks, so its
        // decompressed length routinely exceeds the whole image:
        // `mksquashfs` on a directory of two thousand files produced a
        // 41049-byte listing inside a 20480-byte image.
        //
        // BOUNDED BY THE DIRECTORY TABLE instead: the cursor refuses to
        // pull a block that starts past the table's end. The device
        // running out was the only stop before, after every metadata
        // block of every later table had been decompressed onto the
        // buffer -- 248:1 for zeros (#45).
        let listing_len = inode.dir_listing_len();
        if listing_len == 0 {
            return Ok(Vec::new());
        }
        // THE one copy of "a table start plus a block offset".
        //
        // This wrote the sum out by hand, which is how it came to be a
        // plain `+` while `MetadataRef::start_abs` — the same sum, over
        // the same two kinds of number — was saturating. Going through
        // the type means the rule cannot be right in one place and
        // wrong in another, and it is the reason `MetadataRef` exists:
        // "not hard to get right once; easy to get right differently
        // three times", as its own doc puts it.
        let start_abs = MetadataRef {
            block_offset: u64::from(inode.dir_start_block),
            in_block: inode.dir_block_offset,
        }
        .start_abs(self.sb.directory_table_start);
        let mut cur = MetaCursor::new(
            &*self.dev,
            &self.sb,
            start_abs,
            inode.dir_block_offset,
            Some(&self.meta_cache),
        )?
        .with_limit(
            self.dir_table_end,
            "directory listing runs past the end of the directory table",
        );
        let buf = cur.read_exact(listing_len)?;
        dir::parse_listing(&buf)
    }

    /// Look up a single name in a directory (linear scan).
    #[deprecated(since = "0.5.0", note = "use FileAPI::read_dir")]
    pub fn lookup(&self, dir: &Inode, name: &[u8]) -> Result<Inode> {
        for e in self.read_dir(dir)? {
            if e.name == name {
                return self.read_inode(e.inode_ref);
            }
        }
        Err(Error::NotFound)
    }

    /// Resolve a `/`-separated path from the root. Symlinks are returned
    /// as-is (not followed) — FSKit/the kernel handles symlink expansion
    /// via `readlink`.
    ///
    /// A convenience over [`lookup_path_bytes`], which is where the
    /// resolution actually happens. `&str` is a fine way to spell a
    /// path and a poor way to REQUIRE one: see that method for why.
    ///
    /// [`lookup_path_bytes`]: Self::lookup_path_bytes
    #[deprecated(since = "0.5.0", note = "use FileAPI::lookup")]
    pub fn lookup_path(&self, path: &str) -> Result<Inode> {
        self.lookup_path_bytes(path.as_bytes())
    }

    /// Resolve a `/`-separated path given as bytes.
    ///
    /// THIS IS THE REAL ONE, and the `&str` wrapper above is the
    /// convenience. SquashFS directory entry names are raw bytes with
    /// no encoding rule — the format has no field that could carry one
    /// — so a name is not text until somebody decides what encoding to
    /// read it in, and this crate never decides.
    ///
    /// A path that is not valid UTF-8 is therefore ORDINARY rather than
    /// hostile: any image built on a box with a non-UTF-8 locale holds
    /// them, as does anything copied off a legacy Windows or Mac volume.
    /// Requiring `&str` made those files visible, listable and
    /// unopenable (#67).
    ///
    /// Components are compared byte for byte against
    /// [`DirEntry::name`], which is what the on-disk entry holds, so a
    /// name handed out by [`read_dir`] always resolves when handed back.
    ///
    /// [`DirEntry::name`]: crate::dir::DirEntry::name
    /// [`read_dir`]: Self::read_dir
    #[deprecated(since = "0.5.0", note = "use FileAPI::lookup_bytes")]
    pub fn lookup_path_bytes(&self, path: &[u8]) -> Result<Inode> {
        let mut node = self.root_inode()?;
        for comp in path.split(|&b| b == b'/').filter(|c| !c.is_empty()) {
            if !node.is_dir() {
                return Err(Error::NotADirectory);
            }
            node = self.lookup(&node, comp)?;
        }
        Ok(node)
    }

    /// Every extended attribute on an inode, in the order the image
    /// stores them.
    ///
    /// Names come back assembled — `user.colour`, not `colour` — since
    /// SquashFS stores the namespace prefix as a small integer and the
    /// rest of the name after it, and a caller should not have to know
    /// that.
    ///
    /// An inode with no attributes gives an empty list, and so does
    /// every inode in an image built with `-no-xattrs`. Neither is an
    /// error: absence is a normal answer, and a caller cannot act on the
    /// difference between "none" and "could not look".
    ///
    /// # Errors
    ///
    /// As the metadata reader, plus [`Error::BadMetadata`] when the
    /// inode names an attribute set the image does not have or the set
    /// does not decode.
    pub fn list_xattrs(&self, inode: &Inode) -> Result<Vec<XattrEntry>> {
        let Some(table) = self.xattr_ids.as_ref() else {
            return Ok(Vec::new());
        };
        if !inode.has_xattrs() {
            return Ok(Vec::new());
        }
        xattr::read_set(
            &*self.dev,
            &self.sb,
            table,
            inode.xattr_index,
            Some(&self.meta_cache),
        )
    }

    /// One attribute's value, by assembled name (`user.colour`).
    ///
    /// `Ok(None)` means the attribute is not set, which is distinct from
    /// `Ok(Some(vec![]))` — a zero-length value is a real thing to store.
    ///
    /// # Why this reads the whole set
    ///
    /// Unlike the sister drivers there is no index to search: a set is a
    /// flat run of records and a name's position in it is not derivable
    /// from the name. The set is small — it is the attributes of one
    /// file — and the metadata block it lives in is almost certainly
    /// already decompressed in the cache, since the inode that named it
    /// was just read.
    pub fn get_xattr(&self, inode: &Inode, name: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(self
            .list_xattrs(inode)?
            .into_iter()
            .find(|e| e.name == name)
            .map(|e| e.value))
    }

    /// A symlink's raw target bytes.
    #[deprecated(since = "0.5.0", note = "use FileAPI::read_link")]
    pub fn read_symlink_target(&self, inode: &Inode) -> Result<Vec<u8>> {
        if !inode.is_symlink() {
            return Err(Error::BadInode("read_symlink_target on non-symlink"));
        }
        Ok(inode.symlink_target.clone())
    }

    /// Read up to `buf.len()` bytes from a regular file starting at
    /// `offset`. Returns the number of bytes copied (0 at/after EOF;
    /// short when the read crosses EOF). EOF is the *only* reason for a
    /// short return: a data block that decodes to less than its logical
    /// length is corruption, and comes back as an error rather than as
    /// fewer bytes.
    #[deprecated(since = "0.5.0", note = "use FileAPI::read_at")]
    pub fn read_file(&self, inode: &Inode, offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.read_file_with_offsets(inode, &self.block_offsets(inode), offset, buf)
    }

    /// [`Filesystem::read_file`], with the file's block map already built
    /// by [`Filesystem::block_offsets`].
    ///
    /// For a caller that reads one file many times: building the map is a
    /// pass over every block size and an allocation, and a chunked reader
    /// that rebuilt it per chunk did quadratic work in the file's block
    /// count (#46). The C ABI keeps the map beside the inode it resolved.
    pub(crate) fn read_file_with_offsets(
        &self,
        inode: &Inode,
        block_offsets: &[u64],
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize> {
        if !inode.is_regular_file() {
            return Err(Error::BadInode("read_file on non-file"));
        }
        let size = inode.file_size;
        if offset >= size || buf.is_empty() {
            return Ok(0);
        }
        let to_read = buf.len().min((size - offset) as usize);
        let bs = self.sb.block_size as u64;

        let mut written = 0usize;
        while written < to_read {
            let abs_pos = offset + written as u64;
            let block_idx = (abs_pos / bs) as usize;
            let block_off = (abs_pos % bs) as usize;

            let block = self.read_logical_block(inode, block_idx, block_offsets)?;
            let block = block.as_slice();
            if block_off >= block.len() {
                // Nothing to copy and no progress to make. `read_logical_block`
                // returns a block of exactly the length this offset was
                // computed against, so reaching here means the image lied
                // about a block; the loop must not spin, and it must not
                // report the bytes copied so far as a complete read either.
                return Err(Error::BadInode(
                    "data block shorter than the offset read from it",
                ));
            }
            let take = (block.len() - block_off).min(to_read - written);
            buf[written..written + take].copy_from_slice(&block[block_off..block_off + take]);
            written += take;
        }
        Ok(written)
    }

    /// Absolute on-disk start offset of each full data block: a prefix sum
    /// of on-disk sizes, so per-block reads stay O(1).
    pub(crate) fn block_offsets(&self, inode: &Inode) -> Vec<u64> {
        #[cfg(test)]
        BLOCK_MAP_BUILDS.with(|n| n.set(n.get() + 1));
        let mut offs = Vec::with_capacity(inode.block_sizes.len());
        // Saturating: `blocks_start` is a raw `u64` for an extended
        // file inode, so the running sum can leave a `u64` -- and in
        // release, where this crate ships with `overflow-checks` off,
        // it wrapped to a small offset that then reads some unrelated
        // part of the image as the file's data. Saturating gives an
        // offset no device reaches, so the read fails and says so.
        let mut cursor = inode.blocks_start;
        for &sz in &inode.block_sizes {
            offs.push(cursor);
            cursor = cursor.saturating_add(u64::from(table::data_on_disk_size(sz)));
        }
        offs
    }

    /// Decompress one logical block of a file: a full data block for
    /// `block_idx < block_sizes.len()`, otherwise the tail fragment.
    fn read_logical_block(
        &self,
        inode: &Inode,
        block_idx: usize,
        block_offsets: &[u64],
    ) -> Result<LogicalBlock> {
        let bs = self.sb.block_size as u64;
        let n_full = inode.block_sizes.len();

        if block_idx < n_full {
            let logical_len = bs.min(inode.file_size - block_idx as u64 * bs) as usize;
            let size_word = inode.block_sizes[block_idx];
            if table::data_on_disk_size(size_word) == 0 {
                // Sparse block — all zeros, no on-disk payload.
                return Ok(LogicalBlock {
                    bytes: Arc::new(vec![0u8; logical_len]),
                    start: 0,
                    end: logical_len,
                });
            }
            let block = self.read_data_block(block_offsets[block_idx], size_word, logical_len)?;
            // A full data block's decoded length is not a matter of opinion:
            // the file size and the block geometry fix it exactly. A codec
            // cannot check this for us — a stream that ends cleanly after
            // fewer bytes than it should is well-formed as far as the
            // decoder is concerned — and this is the only place that knows
            // the expected length, so it is the only place that can refuse.
            if block.len() != logical_len {
                return Err(Error::BadInode("data block decoded to the wrong length"));
            }
            Ok(LogicalBlock {
                bytes: block,
                start: 0,
                end: logical_len,
            })
        } else if inode.has_fragment() {
            let frag = self
                .fragments
                .get(inode.fragment_index as usize)
                .ok_or(Error::BadInode("fragment index out of range"))?;
            let frag_block =
                self.read_data_block(frag.start, frag.size, self.sb.block_size as usize)?;
            let tail_len = (inode.file_size - n_full as u64 * bs) as usize;
            let start = inode.fragment_offset as usize;
            let end = start
                .checked_add(tail_len)
                .ok_or(Error::BadInode("fragment offset overflow"))?;
            if end > frag_block.len() {
                return Err(Error::BadInode("fragment tail past fragment block end"));
            }
            // The whole fragment block stays shared: every small file
            // whose tail lives in it reads its own range out of one decode.
            Ok(LogicalBlock {
                bytes: frag_block,
                start,
                end,
            })
        } else {
            Err(Error::OutOfRange)
        }
    }

    /// Read + decompress one data block. `size_word` carries the on-disk
    /// size + compressed bit; `max_out` bounds the decompressed length.
    ///
    /// Held in `data_cache` once decoded, so a block read in chunks, or a
    /// fragment block shared by many small files, is decoded once rather
    /// than once per call (#47). Failures are not cached.
    ///
    /// Once per block for readers taking turns, not for readers racing:
    /// the lookup and the insert take the lock separately, with the decode
    /// between them, so two threads that miss the same block at the same
    /// moment each decode it, each count a miss, and the second insert
    /// replaces the first with identical bytes. That is deliberate. Holding
    /// the lock across a decode would put every read of every file behind
    /// the slowest block being decoded.
    fn read_data_block(
        &self,
        abs_off: u64,
        size_word: u32,
        max_out: usize,
    ) -> Result<Arc<Vec<u8>>> {
        let key = (abs_off, size_word, max_out);
        if let Some(hit) = self.data_cache.get(&key) {
            return Ok(hit);
        }
        let block = Arc::new(self.decode_data_block(abs_off, size_word, max_out)?);
        self.data_cache.insert(key, block.clone());
        Ok(block)
    }

    /// The device read and the codec, with no cache in front of them:
    /// [`crate::data::decode_stored_block`], which the salvage path
    /// shares.
    fn decode_data_block(&self, abs_off: u64, size_word: u32, max_out: usize) -> Result<Vec<u8>> {
        crate::data::decode_stored_block(
            &*self.dev,
            self.comp,
            self.sb.block_size,
            abs_off,
            size_word,
            max_out,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inode::TYPE_BASIC_FILE;
    use crate::metablock::tests::MemDev;
    use crate::superblock::tests::synth_sb;
    use flate2::{Compress, Compression, FlushCompress};
    use std::sync::Mutex;

    const BLOCK_LOG: u16 = 12;
    const BLOCK_SIZE: usize = 1 << BLOCK_LOG;

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut enc = Compress::new(Compression::default(), true);
        let mut out = vec![0u8; data.len() + 64];
        enc.compress(data, &mut out, FlushCompress::Finish).unwrap();
        out.truncate(enc.total_out() as usize);
        out
    }

    /// A `Filesystem` over raw bytes. The file-read path touches only the
    /// superblock and the device, so the lookup tables stay empty. In
    /// memory on purpose: the bytes are a synthetic block or two, at most
    /// 64 KiB, never a disk image.
    fn fs_over(bytes: Vec<u8>) -> Filesystem {
        Filesystem {
            dev: Arc::new(MemDev(Mutex::new(bytes))),
            sb: Superblock::parse(&synth_sb(BLOCK_LOG, 0, 0)).unwrap(),
            comp: Compressor::Gzip,
            compressor_options: None,
            id_table: Vec::new(),
            fragments: Vec::new(),
            xattr_ids: None,
            exports: None,
            meta_cache: MetaCache::new(DEFAULT_META_CACHE_BLOCKS),
            data_cache: DataCache::new(DEFAULT_DATA_CACHE_BLOCKS),
            dir_table_end: u64::MAX,
        }
    }

    /// A `Filesystem` whose superblock names `directory_table_start`.
    ///
    /// `synth_sb` does not take that field, and the directory sum is the
    /// one this test needs to reach.
    fn fs_over_with_dir_table(bytes: Vec<u8>, directory_table_start: u64) -> Filesystem {
        let mut sb_bytes = synth_sb(BLOCK_LOG, 0, 0);
        sb_bytes[0x48..0x50].copy_from_slice(&directory_table_start.to_le_bytes());
        Filesystem {
            dev: Arc::new(MemDev(Mutex::new(bytes))),
            sb: Superblock::parse(&sb_bytes).unwrap(),
            comp: Compressor::Gzip,
            compressor_options: None,
            id_table: Vec::new(),
            fragments: Vec::new(),
            xattr_ids: None,
            exports: None,
            meta_cache: MetaCache::new(DEFAULT_META_CACHE_BLOCKS),
            data_cache: DataCache::new(DEFAULT_DATA_CACHE_BLOCKS),
            dir_table_end: u64::MAX,
        }
    }

    /// The directory listing's start is `directory_table_start` plus the
    /// inode's `dir_start_block`, and that sum must saturate.
    ///
    /// The committed image cannot reach this: its root inode has
    /// `dir_start_block == 0`, so the sum is `a + 0`, which is identical
    /// under a plain `+` and a `saturating_add` for every `a`. An
    /// integration test over that fixture is a real test of the offset
    /// the read names and no test at all of the sum. Both addends have
    /// to be non-zero and large, and the inode's field is reachable only
    /// from here.
    ///
    /// The assertion is the offset, not the error variant: saturating
    /// puts the read at `u64::MAX`, which no device reaches, while
    /// wrapping puts it at a small number that names real bytes.
    #[test]
    fn the_directory_listing_start_saturates_rather_than_wrapping() {
        let fs = fs_over_with_dir_table(vec![0u8; 64 * 1024], u64::MAX - 1000);

        let mut dir = file_inode(100, Vec::new());
        dir.inode_type = crate::inode::TYPE_BASIC_DIR;
        dir.dir_start_block = u32::MAX;
        dir.dir_block_offset = 0;

        match fs.read_dir(&dir) {
            Err(Error::Block(fs_core::Error::ShortRead { offset, .. })) => assert_eq!(
                offset,
                u64::MAX,
                "the listing must be sought at the saturated offset, not a wrapped one"
            ),
            other => panic!("expected a short read at u64::MAX, got {other:?}"),
        }
    }

    /// The same sum with an ordinary pair of addends still adds.
    ///
    /// Without this, replacing the sum with a constant `u64::MAX` would
    /// pass the test above.
    #[test]
    fn an_ordinary_directory_listing_start_is_the_sum_of_its_parts() {
        let fs = fs_over_with_dir_table(vec![0u8; 64 * 1024], 1000);

        let mut dir = file_inode(100, Vec::new());
        dir.inode_type = crate::inode::TYPE_BASIC_DIR;
        dir.dir_start_block = 24;
        dir.dir_block_offset = 0;

        // 1024 is inside the 64 KiB buffer, so the read reaches the
        // device and fails on the zeros there rather than on its offset.
        match fs.read_dir(&dir) {
            Err(Error::Block(fs_core::Error::ShortRead { offset, .. })) => {
                panic!("expected the read to reach offset 1024, but it short-read at {offset}")
            }
            Err(_) => {}
            Ok(_) => panic!("a listing of zeros should not parse"),
        }
    }

    /// A regular-file inode whose data blocks start at offset 0.
    fn file_inode(file_size: u64, block_sizes: Vec<u32>) -> Inode {
        Inode {
            inode_type: TYPE_BASIC_FILE,
            permissions: 0o644,
            uid_idx: 0,
            gid_idx: 0,
            mtime: 0,
            inode_number: 1,
            nlink: 1,
            file_size,
            dir_start_block: 0,
            dir_block_offset: 0,
            blocks_start: 0,
            fragment_index: crate::superblock::SQUASHFS_INVALID_FRAG,
            fragment_offset: 0,
            block_sizes,
            symlink_target: Vec::new(),
            rdev: 0,
            xattr_index: crate::xattr::SQUASHFS_INVALID_XATTR,
        }
    }

    /// A directory's listing decompresses out of metadata blocks, so
    /// its length is not bounded by the image: `mksquashfs` on a
    /// directory of two thousand files produces a 41049-byte listing
    /// inside a 20480-byte image. A bound against `bytes_used` was
    /// tried and refused exactly that, which is why this test exists
    /// rather than that bound.
    ///
    /// What bounds the memory is `MetaCursor`, which grows its buffer
    /// one 8 KiB metablock at a time and stops when a device read runs
    /// off the end of the image.
    #[test]
    fn a_listing_longer_than_the_image_still_reads_and_still_terminates() {
        let fs = fs_over(vec![0u8; 64 * 1024]);

        let mut dir = file_inode(0, Vec::new());
        dir.inode_type = crate::inode::TYPE_BASIC_DIR;
        dir.file_size = u64::from(u32::MAX);

        // The refusal comes from the device running out, not from the
        // declared length -- and it comes back rather than hanging or
        // allocating four gigabytes.
        let why = format!("{:?}", fs.read_dir(&dir).err());
        assert!(
            !why.contains("longer than the filesystem"),
            "a listing longer than the image was refused on its declared length: {why}"
        );
        assert!(why != "None", "a 4 GiB listing in a 64 KiB image succeeded");
    }

    /// A listing that declares more bytes than its directory table holds
    /// stops at the end of the table, by name (#45).
    ///
    /// Metadata compresses 248:1 when it is all zeros (8 KiB in a 33-byte
    /// block), so "bounded by the metadata the image holds" was not a
    /// small bound: the cursor kept pulling blocks past the directory
    /// table -- through whatever tables followed -- until a device read
    /// failed. Here the directory table is ONE block, followed by 2000
    /// more valid zero blocks standing in for the tables after it, so the
    /// device running out is two thousand decompressions away and cannot
    /// be what stops the read.
    #[test]
    fn a_listing_longer_than_its_directory_table_stops_at_the_table_end() {
        let zero_block = {
            let z = zlib(&[0u8; crate::superblock::METADATA_SIZE]);
            let mut b = (z.len() as u16).to_le_bytes().to_vec();
            b.extend_from_slice(&z);
            b
        };
        // Laid out as mksquashfs lays it out: the fragment table's
        // metadata blocks come straight after the directory table, and
        // its index -- where `fragment_table_start` points -- after them.
        // So the superblock's nearest `_start` is two thousand blocks
        // past the directory table's real end.
        let dir_start = 4096u64;
        let mut img = vec![0u8; dir_start as usize];
        img.extend_from_slice(&zero_block); // the directory table
        let fragment_blocks = img.len() as u64;
        for _ in 0..2000 {
            img.extend_from_slice(&zero_block);
        }
        let fragment_index = img.len() as u64;
        img.extend_from_slice(&fragment_blocks.to_le_bytes());
        let id_index = img.len() as u64;
        img.extend_from_slice(&fragment_blocks.to_le_bytes());
        let mut sb_bytes = synth_sb(BLOCK_LOG, 0, 96);
        sb_bytes[0x10..0x14].copy_from_slice(&1u32.to_le_bytes()); // fragment_entry_count
        sb_bytes[0x28..0x30].copy_from_slice(&(img.len() as u64).to_le_bytes()); // bytes_used
        sb_bytes[0x48..0x50].copy_from_slice(&dir_start.to_le_bytes());
        sb_bytes[0x50..0x58].copy_from_slice(&fragment_index.to_le_bytes()); // fragment_table_start
        sb_bytes[0x30..0x38].copy_from_slice(&id_index.to_le_bytes()); // id_table_start
        for at in [0x38, 0x58] {
            sb_bytes[at..at + 8].copy_from_slice(&crate::table::NO_TABLE.to_le_bytes());
        }
        let sb = Superblock::parse(&sb_bytes).unwrap();
        let dev = MemDev(Mutex::new(img));
        let dir_table_end = directory_table_end(&dev, &sb);
        assert_eq!(
            dir_table_end, fragment_blocks,
            "the end is where the fragment table's blocks begin"
        );
        let fs = Filesystem {
            dir_table_end,
            dev: Arc::new(dev),
            sb,
            comp: Compressor::Gzip,
            compressor_options: None,
            id_table: Vec::new(),
            fragments: Vec::new(),
            xattr_ids: None,
            exports: None,
            meta_cache: MetaCache::new(DEFAULT_META_CACHE_BLOCKS),
            data_cache: DataCache::new(DEFAULT_DATA_CACHE_BLOCKS),
        };

        let mut dir = file_inode(0, Vec::new());
        dir.inode_type = crate::inode::TYPE_EXT_DIR;
        dir.file_size = u64::from(u32::MAX);

        let got = fs.read_dir(&dir);
        let (_, _, _, decompressed) = fs.meta_cache_stats();
        match got {
            Err(Error::BadMetadata(why)) => assert!(
                why.contains("past the end of the directory table"),
                "refused, but not by name: {why}"
            ),
            other => panic!(
                "expected the listing to stop at the directory table's end, got {other:?} \
                 after {decompressed} metadata blocks were decompressed"
            ),
        }
        assert!(
            decompressed <= 2,
            "{decompressed} metadata blocks were decompressed for a one-block table"
        );
    }

    /// A data block whose declared on-disk size is bigger than the
    /// archive's own block size is refused before it is allocated.
    ///
    /// `DATA_SIZE_MASK` is 24 bits, so the word reaches 16 MiB while
    /// `block_size` is at most 1 MiB. A block whose compressed form is
    /// larger than what it decompresses to is corrupt by definition —
    /// `mksquashfs` stores such a block uncompressed instead. Without
    /// the bound the read still failed, on the short read or the
    /// decoder's ceiling, but only after allocating and reading up to
    /// 16 MiB per logical block, inside a read loop.
    ///
    /// The metadata sibling has had this bound all along; this is the
    /// data path catching up.
    #[test]
    fn a_data_block_bigger_than_the_archives_block_size_is_refused() {
        let fs = fs_over(vec![0u8; 64 * 1024]);
        // 0x00FF_FFFF is the largest the 24-bit field can say, and the
        // archive's blocks are 4 KiB.
        let inode = file_inode(BLOCK_SIZE as u64, vec![0x00FF_FFFF]);
        let mut buf = vec![0u8; BLOCK_SIZE];
        match fs.read_file(&inode, 0, &mut buf) {
            Err(Error::BadInode(m)) => assert!(
                m.contains("on-disk size"),
                "the refusal must name the size word, got {m:?}"
            ),
            other => panic!("expected a refusal naming the size, got {other:?}"),
        }
    }

    /// The last on-disk size that must still be accepted.
    ///
    /// A block that compresses to exactly the archive's block size is
    /// legal — it is what an incompressible block looks like — so the
    /// bound is `>` and not `>=`. Without this, tightening it by one
    /// byte would refuse the commonest block in an incompressible file
    /// and pass the test above.
    #[test]
    fn a_data_block_of_exactly_the_block_size_is_accepted() {
        let payload = vec![0xABu8; BLOCK_SIZE];
        let fs = fs_over(payload.clone());
        // Bit 24 set = stored uncompressed, so the bytes come back as
        // they are and the test does not depend on a codec.
        let size_word = BLOCK_SIZE as u32 | crate::table::DATA_UNCOMPRESSED_BIT;
        let inode = file_inode(BLOCK_SIZE as u64, vec![size_word]);
        let mut buf = vec![0u8; BLOCK_SIZE];
        let n = fs
            .read_file(&inode, 0, &mut buf)
            .expect("a full-size uncompressed block is legal");
        assert_eq!(n, BLOCK_SIZE);
        assert_eq!(buf, payload);
    }

    /// The data cache is keyed by the whole decode request, not the
    /// offset alone (#47).
    ///
    /// Two inodes may name the same offset with different size words; a
    /// crafted one does it to borrow a good block. Keyed by offset, the
    /// second read was served the first one's 4096 decoded bytes and its
    /// own 100-byte block was never checked against the length it must
    /// decode to.
    #[test]
    fn the_data_cache_does_not_serve_a_block_to_a_different_size_word() {
        let fs = fs_over(vec![0xABu8; BLOCK_SIZE]);
        let full = BLOCK_SIZE as u32 | crate::table::DATA_UNCOMPRESSED_BIT;
        let mut buf = vec![0u8; BLOCK_SIZE];
        fs.read_file(&file_inode(BLOCK_SIZE as u64, vec![full]), 0, &mut buf)
            .expect("a full-size uncompressed block is legal");

        let short = 100 | crate::table::DATA_UNCOMPRESSED_BIT;
        match fs.read_file(&file_inode(BLOCK_SIZE as u64, vec![short]), 0, &mut buf) {
            Err(Error::BadInode(m)) => assert!(m.contains("wrong length"), "got {m:?}"),
            other => {
                panic!("the cached 4096-byte block was served for a 100-byte size word: {other:?}")
            }
        }
    }

    /// A data cache switched off still reads, and counts neither hits nor
    /// misses; switched on, the same two reads are one miss and one hit.
    #[test]
    fn a_disabled_data_cache_reads_and_counts_nothing() {
        let full = BLOCK_SIZE as u32 | crate::table::DATA_UNCOMPRESSED_BIT;
        let inode = file_inode(BLOCK_SIZE as u64, vec![full]);
        let mut buf = vec![0u8; BLOCK_SIZE];

        let fs = fs_over(vec![0xABu8; BLOCK_SIZE]).with_data_cache_capacity(0);
        for _ in 0..2 {
            assert_eq!(fs.read_file(&inode, 0, &mut buf).unwrap(), BLOCK_SIZE);
            assert!(buf.iter().all(|&b| b == 0xAB));
        }
        assert_eq!(fs.data_cache_stats(), (0, 0, 0, 0));

        fs.set_data_cache_capacity(DEFAULT_DATA_CACHE_BLOCKS);
        for _ in 0..2 {
            fs.read_file(&inode, 0, &mut buf).unwrap();
        }
        let (entries, _, hits, misses) = fs.data_cache_stats();
        assert_eq!((entries, hits, misses), (1, 1, 1));
    }

    #[test]
    fn short_data_block_is_an_error_not_a_short_read() {
        // A *well-formed* zlib stream that decodes to far fewer bytes than
        // the block it stands in. No codec can catch this — the stream is
        // valid and ends cleanly — so the only place that can is the read
        // path, which knows how long the block is supposed to be.
        //
        // Reported as a successful 5-byte read before this was fixed:
        // indistinguishable, to a caller, from a legitimate read at EOF.
        let stream = zlib(b"short");
        let mut img = stream.clone();
        img.resize(BLOCK_SIZE, 0); // the rest of the on-disk block slot
        let fs = fs_over(img);
        // Size word: low 24 bits = on-disk length, bit 24 clear = compressed.
        let inode = file_inode(BLOCK_SIZE as u64, vec![stream.len() as u32]);

        let mut buf = vec![0u8; BLOCK_SIZE];
        match fs.read_file(&inode, 0, &mut buf) {
            Err(e) => assert!(matches!(e, Error::BadInode(_)), "{e:?}"),
            Ok(n) => panic!(
                "corrupt data block reported as a successful short read of \
                 {n} bytes (file is {BLOCK_SIZE} bytes)"
            ),
        }
    }

    #[test]
    fn whole_blocks_still_read_back_intact() {
        // The guard above must not reject a healthy file: one full block
        // plus a partial last block, which is the shape every non-fragment
        // file has.
        let payload: Vec<u8> = (0..BLOCK_SIZE + 100).map(|i| (i % 251) as u8).collect();
        let first = zlib(&payload[..BLOCK_SIZE]);
        let last = zlib(&payload[BLOCK_SIZE..]);
        let mut img = first.clone();
        img.extend_from_slice(&last);
        let fs = fs_over(img);
        let inode = file_inode(
            payload.len() as u64,
            vec![first.len() as u32, last.len() as u32],
        );

        let mut buf = vec![0u8; payload.len()];
        let n = fs.read_file(&inode, 0, &mut buf).unwrap();
        assert_eq!(n, payload.len());
        assert_eq!(buf, payload);
    }
}
