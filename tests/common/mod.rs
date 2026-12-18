//! Shared helpers for the combined integration-test executable.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use fs_core::test_support::FileVolume;
use fs_core::{BlockDevice, BlockRead, FileDevice};
use fs_squashfs::Filesystem;
// The ONLY way to a squashfs-tools oracle or to the kernel: both live in
// the fs-linux-test-harness guest, and this crate fails rather than skips
// when they cannot be reached.
use fs_squashfs_test_support::{oracle, ScratchDir};

const IMAGE_COMPARE_CHUNK: usize = 1024 * 1024;
static SNAPSHOT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Make a sparse, bounded-memory snapshot of a potentially large image.
pub fn snapshot_image(path: &Path) -> PathBuf {
    let id = SNAPSHOT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let snapshot = path.with_extension(format!("snapshot-{}-{id}", std::process::id()));
    let mut input = std::fs::File::open(path).expect("open image for snapshot");
    let mut output = std::fs::File::create(&snapshot).expect("create sparse image snapshot");
    let len = input.metadata().expect("stat image").len();
    let mut offset = 0;
    let mut chunk = vec![0; IMAGE_COMPARE_CHUNK];
    loop {
        let read = input.read(&mut chunk).expect("read image snapshot chunk");
        if read == 0 {
            break;
        }
        if chunk[..read].iter().any(|byte| *byte != 0) {
            output
                .seek(SeekFrom::Start(offset))
                .expect("seek sparse snapshot");
            output
                .write_all(&chunk[..read])
                .expect("write sparse snapshot");
        }
        offset += read as u64;
    }
    output.set_len(len).expect("set sparse snapshot length");
    snapshot
}

/// Assert two files match using at most 1 MiB per file and report first offset.
pub fn assert_images_equal(left: &Path, right: &Path) {
    let mut left_file = std::fs::File::open(left).expect("open image");
    let mut right_file = std::fs::File::open(right).expect("open image snapshot");
    let left_len = left_file.metadata().expect("stat image").len();
    let right_len = right_file.metadata().expect("stat image snapshot").len();
    assert_eq!(
        left_len, right_len,
        "image lengths differ: {left_len} != {right_len}"
    );
    let mut a = vec![0; IMAGE_COMPARE_CHUNK];
    let mut b = vec![0; IMAGE_COMPARE_CHUNK];
    let mut offset = 0u64;
    loop {
        let n = left_file.read(&mut a).expect("read image chunk");
        let m = right_file.read(&mut b).expect("read image snapshot chunk");
        assert_eq!(n, m, "image lengths differ at offset {offset}");
        if n == 0 {
            break;
        }
        if let Some(index) = a[..n].iter().zip(&b[..n]).position(|(x, y)| x != y) {
            panic!("images differ at offset {}", offset + index as u64);
        }
        offset += n as u64;
    }
}

/// Append an image to a destination after a zero-filled prefix without buffering it.
pub fn append_image_with_prefix(image: &Path, destination: &Path, prefix: u64) {
    let mut output = std::fs::File::create(destination).expect("create embedded image");
    output.set_len(prefix).expect("reserve embedded prefix");
    output
        .seek(SeekFrom::Start(prefix))
        .expect("seek embedded image");
    std::io::copy(
        &mut std::fs::File::open(image).expect("open image"),
        &mut output,
    )
    .expect("copy image into embedded image");
}

pub fn read_image_range(path: &Path, offset: u64, len: usize) -> Vec<u8> {
    let mut file = std::fs::File::open(path).expect("open image");
    file.seek(SeekFrom::Start(offset))
        .expect("seek image range");
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes).expect("read image range");
    bytes
}

pub fn write_image_range(path: &Path, offset: u64, bytes: &[u8]) {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open image for update");
    file.seek(SeekFrom::Start(offset))
        .expect("seek image update");
    file.write_all(bytes).expect("write image range");
}

// ---- images on disk ----------------------------------------------------
//
// DISK IMAGES LIVE ON DISK. A test opens an image as a `FileDevice` and
// reads it a structure at a time; it never holds a whole image, or a copy of
// one, in memory. A damaged variant is a `FileVolume` -- a sparse copy in a
// file -- with the damage written into it. libtest runs many tests at once,
// and an image held in memory is held once per test for as long as the test
// runs. tests/test_contract.rs refuses an in-memory device or a whole-image
// read coming back.

/// Where every test volume lives: one directory under the repository, made
/// once and kept. The harness guest sees the repository at the path the host
/// knows it by, so a volume here is one the oracles and the kernel can open.
pub fn volume_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tmp/squashfs-volumes");
        std::fs::create_dir_all(&root).expect("make the test volume root");
        root
    })
}

/// A zero-filled volume of `len` bytes under [`volume_root`].
pub fn blank_volume(len: u64) -> FileVolume {
    FileVolume::new_sparse(volume_root(), len).expect("make the volume")
}

/// What the suites do with a volume, as one call each, over the devices
/// `FileVolume` hands out.
pub trait VolumeWrite {
    /// Write `bytes` at `at` through a writable device.
    fn write(&self, at: u64, bytes: &[u8]);
    /// `len` bytes at `at`, through a read-only device.
    fn read(&self, at: u64, len: usize) -> Vec<u8>;
    /// The volume as a read-only device.
    fn read_only(&self) -> Arc<dyn BlockRead>;
}

impl VolumeWrite for FileVolume {
    fn write(&self, at: u64, bytes: &[u8]) {
        self.open_device()
            .expect("open the volume for writing")
            .write_at(at, bytes)
            .expect("write the volume");
    }

    fn read(&self, at: u64, len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; len];
        self.open_read()
            .expect("open the volume")
            .read_at(at, &mut buf)
            .expect("read the volume");
        buf
    }

    fn read_only(&self) -> Arc<dyn BlockRead> {
        Arc::new(self.open_read().expect("open the volume"))
    }
}

/// The image file at `path`, as a read-only device.
pub fn image_device(path: &Path) -> Arc<dyn BlockRead> {
    Arc::new(
        FileDevice::open(path).unwrap_or_else(|e| panic!("open image {}: {e}", path.display())),
    )
}

/// Open a SquashFS image from a file path. Panics on parse failure --
/// integration tests are expected to feed valid images here.
pub fn open_image_path(path: &Path) -> Filesystem {
    Filesystem::open(image_device(path)).expect("filesystem open")
}

/// Open the SquashFS image a volume holds.
pub fn open_volume(volume: &FileVolume) -> Filesystem {
    Filesystem::open(volume.read_only()).expect("filesystem open")
}

/// The length of the image file at `path`.
pub fn image_len(path: &Path) -> u64 {
    std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("stat image {}: {e}", path.display()))
        .len()
}

/// Write the image at `path` into `volume` from byte `at`, a mebibyte at a
/// time.
pub fn copy_image_into(volume: &FileVolume, at: u64, path: &Path) {
    let mut input =
        std::fs::File::open(path).unwrap_or_else(|e| panic!("open image {}: {e}", path.display()));
    let mut chunk = vec![0; IMAGE_COMPARE_CHUNK];
    let mut offset = at;
    loop {
        let read = input.read(&mut chunk).expect("read image chunk");
        if read == 0 {
            break;
        }
        volume.write(offset, &chunk[..read]);
        offset += read as u64;
    }
}

/// A copy of the image at `path` on disk, `len` bytes long: cut short when
/// `len` is less than the image, zero-filled past it when more. The copy is
/// the test's own to damage.
pub fn image_volume_sized(path: &Path, len: u64) -> FileVolume {
    let volume = FileVolume::new_sparse(volume_root(), len).expect("make the volume");
    let image = image_len(path);
    if len >= image {
        copy_image_into(&volume, 0, path);
    } else {
        let mut input = std::fs::File::open(path)
            .unwrap_or_else(|e| panic!("open image {}: {e}", path.display()));
        let mut offset = 0u64;
        let mut chunk = vec![0; IMAGE_COMPARE_CHUNK];
        while offset < len {
            let want = (len - offset).min(IMAGE_COMPARE_CHUNK as u64) as usize;
            input
                .read_exact(&mut chunk[..want])
                .expect("read image chunk");
            volume.write(offset, &chunk[..want]);
            offset += want as u64;
        }
    }
    volume
}

/// A copy of the image at `path` on disk, the test's own to damage.
pub fn image_volume(path: &Path) -> FileVolume {
    image_volume_sized(path, image_len(path))
}

/// As [`image_volume`], in `dir`: a copy a squashfs-tools oracle or the
/// kernel in the harness guest can open, when `dir` is a [`ScratchDir`].
pub fn image_volume_in(dir: &Path, path: &Path) -> FileVolume {
    let volume = FileVolume::new_sparse(dir, image_len(path)).expect("make the volume");
    copy_image_into(&volume, 0, path);
    volume
}

// ---- source-tree model -------------------------------------------------

/// A minimal file-tree model the oracle materialises on disk before
/// handing it to `mksquashfs`.
#[derive(Clone)]
pub enum Node {
    Dir(BTreeMap<String, Node>),
    File(Vec<u8>),
    Symlink(String),
}

/// Build a `Node::Dir` from `(name, child)` pairs.
pub fn dir(entries: Vec<(&str, Node)>) -> Node {
    let mut m = BTreeMap::new();
    for (k, v) in entries {
        m.insert(k.to_string(), v);
    }
    Node::Dir(m)
}

/// A regular file with the given contents.
pub fn file(data: &[u8]) -> Node {
    Node::File(data.to_vec())
}

/// A symlink pointing at `target`.
pub fn symlink(target: &str) -> Node {
    Node::Symlink(target.to_string())
}

/// Deterministic pseudo-random bytes so large files actually span multiple
/// compressed blocks (not a trivial run a codec would collapse to nothing).
pub fn pattern(len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    let mut x: u32 = 0x1234_5678;
    for _ in 0..len {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        v.push((x >> 16) as u8);
    }
    v
}

fn materialize(path: &Path, node: &Node) {
    match node {
        Node::Dir(entries) => {
            std::fs::create_dir_all(path).expect("create dir");
            for (name, child) in entries {
                materialize(&path.join(name), child);
            }
        }
        Node::File(data) => {
            std::fs::write(path, data).expect("write file");
        }
        Node::Symlink(target) => {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, path).expect("create symlink");
            #[cfg(not(unix))]
            panic!("symlink materialization only supported on unix");
        }
    }
}

// ---- squashfs-tools oracle plumbing ------------------------------------

// THERE IS NO `tool_available`, AND THAT IS THE CHANGE.
//
// This module used to carry one, plus `mksquashfs_available` and
// `unsquashfs_available`, so that every oracle test could return early and
// print a line when squashfs-tools was absent. Its own doc comment
// described the problem exactly — "a silent skip removes the only check
// that is not this repository marking its own homework" — and then tried
// to solve it by asserting when `CI` was set, which only moved the silence
// to every machine that is not CI.
//
// The tools now live in the fs-linux-test-harness guest, built from a
// pinned source at a known version, so "absent" is not a state a test has
// to cope with: `fs_squashfs_test_support::oracle` boots the VM if it has
// to and FAILS, naming what to run, if it cannot. There is nothing left to
// probe for and nothing left to skip.
//
// tests/test_contract.rs refuses any test that reaches a tool another way,
// so this cannot come back by accident.

/// Build a SquashFS image with `mksquashfs -comp <comp>` from a `Node`
/// tree. Returns the image's path alongside the scratch directory keeping
/// the image alive. Panics if `mksquashfs` fails.
pub fn build_with_mksquashfs(comp: &str, tree: &Node) -> ImageArtifact {
    build_with_mksquashfs_args(comp, tree, &["-no-xattrs"])
}

/// As [`build_with_mksquashfs`], with extra `mksquashfs` arguments.
///
/// The default above passes `-no-xattrs`, which is right for tests that
/// are not about attributes and want the smallest image mksquashfs will
/// make. A test about a feature that is switched on or off at build time
/// needs to say so itself, and `extra` is where.
pub fn build_with_mksquashfs_args(comp: &str, tree: &Node, extra: &[&str]) -> ImageArtifact {
    MksquashfsSource::new(tree).build_with_mksquashfs(comp, extra)
}

/// An immutable source tree that can be used by several formatter runs.
pub struct MksquashfsSource {
    dir: ScratchDir,
}

impl MksquashfsSource {
    pub fn new(tree: &Node) -> Self {
        // ScratchDir keeps the tree visible from the guest even when the
        // suite is driven from the host.
        let dir = ScratchDir::new("mksquashfs-source");
        materialize(&dir.join("src"), tree);
        Self { dir }
    }

    pub fn build_with_mksquashfs(&self, comp: &str, extra: &[&str]) -> ImageArtifact {
        build_from_mksquashfs_source(comp, &self.dir.join("src"), extra)
    }
}

fn build_from_mksquashfs_source(comp: &str, src: &Path, extra: &[&str]) -> ImageArtifact {
    let dir = ScratchDir::new("mksquashfs");
    let img = dir.join("out.sqfs");

    // ARGUMENT ORDER: mksquashfs takes SOURCE then DEST, the reverse of the
    // sibling drivers' formatters. The wrong way round is not an error —
    // it would treat the image path as another source.
    let out = oracle("mksquashfs")
        .arg(src)
        .arg(&img)
        .args(["-comp", comp, "-noappend", "-no-progress"])
        .args(extra)
        .output();
    if !out.status.success() {
        panic!(
            "mksquashfs -comp {comp} {extra:?} failed: code={:?}\nstderr: {}\nstdout: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout),
        );
    }
    ImageArtifact { path: img, dir }
}

/// Extract a single file from a SquashFS image via `unsquashfs` and return
/// its bytes -- a cross-check oracle independent of the Rust driver.
pub fn unsquashfs_extract_file(image: &Path, inner_path: &str) -> Vec<u8> {
    // Read the file through the independent tool without restoring a tree
    // or its ownership. The oracle captures the byte stream once.
    let inner = inner_path.trim_start_matches('/');
    let out = oracle("unsquashfs")
        .arg("-cat")
        .arg(image)
        .arg(inner)
        .output();
    assert!(
        out.status.success(),
        "unsquashfs -cat {} {inner} failed: {}",
        image.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// A built image on disk, alongside the scratch directory keeping it alive.
pub struct ImageArtifact {
    pub path: PathBuf,
    dir: ScratchDir,
}

impl ImageArtifact {
    /// The image as a read-only device.
    pub fn device(&self) -> Arc<dyn BlockRead> {
        image_device(&self.path)
    }

    /// The image, opened.
    pub fn open(&self) -> Filesystem {
        open_image_path(&self.path)
    }

    /// The image's length in bytes.
    pub fn size(&self) -> u64 {
        image_len(&self.path)
    }

    /// The `len` bytes at `offset`: a structure to inspect.
    pub fn read(&self, offset: u64, len: usize) -> Vec<u8> {
        read_image_range(&self.path, offset, len)
    }

    /// A copy of the image beside it, the test's own to damage, which a
    /// squashfs-tools oracle or the kernel in the guest can open too.
    pub fn copy(&self) -> FileVolume {
        image_volume_in(self.dir.path(), &self.path)
    }
}

/// Read an entire regular file out of the driver, by path, into a `Vec`.
pub fn read_whole_file(fs: &Filesystem, path: &str) -> Vec<u8> {
    let inode = fs.lookup_path(path).expect("lookup file");
    assert!(inode.is_regular_file(), "{path} is not a regular file");
    let mut buf = vec![0u8; inode.file_size as usize];
    let mut done = 0usize;
    while done < buf.len() {
        let n = fs
            .read_file(&inode, done as u64, &mut buf[done..])
            .expect("read_file");
        if n == 0 {
            break;
        }
        done += n;
    }
    assert_eq!(done, buf.len(), "short read of {path}");
    buf
}

/// Sorted child names of a directory inode, as UTF-8 strings.
pub fn sorted_dir_names(fs: &Filesystem, path: &str) -> Vec<String> {
    let inode = fs.lookup_path(path).expect("lookup dir");
    let mut names: Vec<String> = fs
        .read_dir(&inode)
        .expect("read_dir")
        .iter()
        .map(|e| String::from_utf8_lossy(&e.name).into_owned())
        .collect();
    names.sort();
    names
}

// ---- committed offline fixtures ----------------------------------------

/// Directory holding the committed test-disk fixtures.
pub fn test_disks_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("test-disks")
}

/// Path to the committed tiny canonical gzip fixture
/// (`test-disks/squashfs-basic.sqfs`). Always present in a checkout — no
/// squashfs-tools required to read it. Built by
/// `scripts/build-squashfs-feature-images.sh basic`.
pub fn basic_fixture_path() -> PathBuf {
    test_disks_dir().join("squashfs-basic.sqfs")
}

/// The committed gzip fixture as a read-only device. Panics if the fixture
/// is missing from the checkout.
pub fn fixture_device() -> Arc<dyn BlockRead> {
    image_device(&basic_fixture_path())
}

/// A copy of the committed gzip fixture on disk, the test's own to damage.
pub fn fixture_volume() -> FileVolume {
    image_volume(&basic_fixture_path())
}

/// The committed gzip fixture's length in bytes.
pub fn fixture_len() -> u64 {
    image_len(&basic_fixture_path())
}

/// `pattern(20000)` — the exact bytes of `/sub/deep/big.bin` in the
/// committed basic fixture (the build script's Python LCG is byte-for-byte
/// identical to [`pattern`]).
pub fn basic_big_bin() -> Vec<u8> {
    pattern(20000)
}

// ---- fs_core handle plumbing (for the FFI mount paths) -----------------

/// Open the image file at `path` as an `FsCoreDevice` handle (read-only).
/// The returned pointer is owned by the caller and must be freed with
/// `fs_core::ffi::fs_core_device_close`.
#[cfg(feature = "ffi")]
pub fn fs_core_handle(path: &Path) -> *mut fs_core::ffi::FsCoreDevice {
    let dev: Arc<dyn BlockDevice> = Arc::new(
        FileDevice::open(path).unwrap_or_else(|e| panic!("open image {}: {e}", path.display())),
    );
    fs_core::ffi::FsCoreDevice::into_handle(dev)
}

/// Embed the image at `path` at byte offset `pad` inside a larger,
/// zero-filled volume on disk (simulating a partition inside a container
/// image) and return the volume plus the offset -- the inputs to the
/// slice-mount path. The padding is sparse: it costs no disk and no memory.
pub fn embed_at_offset(path: &Path, pad: u64) -> (FileVolume, u64) {
    let volume =
        FileVolume::new_sparse(volume_root(), pad + image_len(path)).expect("make the volume");
    copy_image_into(&volume, pad, path);
    (volume, pad)
}
