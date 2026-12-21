//! Compressor options written by `mksquashfs`: the options metadata
//! block right after the 96-byte superblock when `COMPRESSOR_OPTIONS` is
//! set is reported by the volume layer, the strict open and `fs.squashfs
//! get`, and the values agree with the bytes the tool wrote.
//!
//! The tool version is read at run time and recorded in the test output;
//! no version is assumed. Every oracle call runs in the fs-linux-test-harness VM.

use crate::cli_support::*;
use crate::common::{self, dir, file, ImageArtifact, VolumeWrite};
use fs_squashfs::Volume;
use fs_squashfs_test_support::oracle;
use std::path::Path;

fn tree() -> common::Node {
    dir(vec![
        ("hello.txt", file(b"hello\n")),
        ("big.bin", file(&common::pattern(70_000))),
    ])
}

fn recorded_version() -> String {
    let out = oracle("mksquashfs").arg("-version").output();
    assert!(
        out.status.success(),
        "mksquashfs -version failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    assert!(
        line.contains("mksquashfs version"),
        "mksquashfs -version did not name its version: {line:?}"
    );
    eprintln!("[oracle mksquashfs version] {line}");
    line
}

fn image(comp: &str, extra: &[&str]) -> ImageArtifact {
    common::build_with_mksquashfs_args(comp, &tree(), extra)
}

fn u16_at(image: &Path, at: u64) -> u16 {
    let b = common::read_image_range(image, at, 2);
    u16::from_le_bytes([b[0], b[1]])
}

fn flag_set(image: &Path) -> bool {
    u16_at(image, 0x18) & 0x0400 != 0
}

/// The options bytes as the tool wrote them, decoded independently of
/// this crate: the 2-byte metadata header at 96 and its uncompressed
/// payload.
fn tool_options(image: &Path, len: usize) -> Vec<u8> {
    let header = u16_at(image, 96);
    assert!(
        header & 0x8000 != 0,
        "the tool wrote a compressed options block: header {header:#06x}"
    );
    assert_eq!(
        usize::from(header & 0x7fff),
        len,
        "unexpected options block length at 96: header {header:#06x}"
    );
    common::read_image_range(image, 98, len)
}

fn get(image: &Path, key: &str) -> String {
    let out = ok(tool("fs.squashfs").args([&image.display().to_string(), "get", key]));
    stdout(&out)
}

fn field<'a>(json: &'a str, name: &str) -> &'a str {
    let needle = format!("\"{name}\": ");
    let at = json
        .find(&needle)
        .unwrap_or_else(|| panic!("no {name:?} in:\n{json}"));
    let rest = &json[at + needle.len()..];
    if let Some(r) = rest.strip_prefix('"') {
        &r[..r.find('"').expect("closing quote")]
    } else {
        let end = rest.find([',', '\n', '}', ']']).unwrap_or(rest.len());
        rest[..end].trim()
    }
}

fn check_options(
    image: &Path,
    compressor: &str,
    expected: &[(&str, &str)],
    arrays: &[(&str, &[&str])],
) {
    assert!(
        flag_set(image),
        "{compressor}: COMPRESSOR_OPTIONS flag is clear"
    );
    let json = get(image, "squashfs.compressor_options");
    assert_eq!(field(&json, "compressor"), compressor, "{json}");
    for (name, want) in expected {
        assert_eq!(field(&json, name), *want, "{name} in:\n{json}");
    }
    for (name, wants) in arrays {
        let needle = format!("\"{name}\": ");
        let at = json
            .find(&needle)
            .unwrap_or_else(|| panic!("no {name:?} in:\n{json}"));
        let rest = &json[at..];
        for want in *wants {
            assert!(
                rest.contains(&format!("\"{want}\"")),
                "{name} lacks {want:?} in:\n{json}"
            );
        }
    }
}

#[test]
fn compressor_options_agree_with_what_mksquashfs_was_asked_to_write() {
    let version = recorded_version();

    // The flag-clear case is absence, not an error.
    let plain = image("gzip", &[]);
    assert!(!flag_set(&plain.path), "plain gzip: flag is set");
    let absent = get(&plain.path, "squashfs.compressor_options");
    assert!(
        absent.contains("\"squashfs.compressor_options\": null"),
        "flag clear must report null, not an error:\n{absent}"
    );

    // gzip: level, window size and an ordered strategy set.
    let gzip = image(
        "gzip",
        &[
            "-Xcompression-level",
            "1",
            "-Xwindow-size",
            "12",
            "-Xstrategy",
            "filtered,huffman_only",
        ],
    );
    let raw = tool_options(&gzip.path, 8);
    let level = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let packed = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    assert_eq!(level, 1, "gzip bytes");
    assert_eq!(packed & 0xffff, 12, "gzip window bytes");
    assert_eq!(packed >> 16, 0x2 | 0x4, "gzip strategy bytes");
    check_options(
        &gzip.path,
        "gzip",
        &[("compression_level", "1"), ("window_size", "12")],
        &[("strategies", &["filtered", "huffman_only"])],
    );

    // xz: dictionary size and BCJ filter bitmask.
    let xz = image("xz", &["-Xdict-size", "8K", "-Xbcj", "x86"]);
    let raw = tool_options(&xz.path, 8);
    assert_eq!(
        u32::from_le_bytes(raw[0..4].try_into().unwrap()),
        8192,
        "xz dictionary bytes"
    );
    assert_eq!(
        u32::from_le_bytes(raw[4..8].try_into().unwrap()),
        1,
        "xz filter bytes"
    );
    check_options(
        &xz.path,
        "xz",
        &[("dictionary_size", "8192")],
        &[("filters", &["x86"])],
    );

    // lzo: algorithm and its compression level.
    let lzo = image(
        "lzo",
        &["-Xalgorithm", "lzo1x_999", "-Xcompression-level", "3"],
    );
    let raw = tool_options(&lzo.path, 8);
    assert_eq!(
        u32::from_le_bytes(raw[0..4].try_into().unwrap()),
        4,
        "lzo algorithm bytes"
    );
    assert_eq!(
        u32::from_le_bytes(raw[4..8].try_into().unwrap()),
        3,
        "lzo level bytes"
    );
    check_options(
        &lzo.path,
        "lzo",
        &[("algorithm", "lzo1x_999"), ("compression_level", "3")],
        &[],
    );

    // zstd: compression level.
    let zstd = image("zstd", &["-Xcompression-level", "5"]);
    let raw = tool_options(&zstd.path, 4);
    assert_eq!(
        u32::from_le_bytes(raw[0..4].try_into().unwrap()),
        5,
        "zstd level bytes"
    );
    check_options(&zstd.path, "zstd", &[("compression_level", "5")], &[]);

    // lz4: version and high-compression flag.
    let lz4 = image("lz4", &["-Xhc"]);
    let raw = tool_options(&lz4.path, 8);
    assert_eq!(
        u32::from_le_bytes(raw[0..4].try_into().unwrap()),
        1,
        "lz4 version bytes"
    );
    assert_eq!(
        u32::from_le_bytes(raw[4..8].try_into().unwrap()),
        1,
        "lz4 flags bytes"
    );
    check_options(
        &lz4.path,
        "lz4",
        &[("version", "1"), ("high_compression", "true")],
        &[],
    );

    // Legacy lzma has no compressor options at all.
    let lzma = image("lzma", &[]);
    assert!(!flag_set(&lzma.path), "lzma: COMPRESSOR_OPTIONS flag set");
    let absent = get(&lzma.path, "squashfs.compressor_options");
    assert!(
        absent.contains("\"squashfs.compressor_options\": null"),
        "lzma reports no compressor options:\n{absent}"
    );

    eprintln!("[compressor options tested against] {version}");
}

/// Patch the superblock so it accepts a shorter device whose superblock,
/// table starts and order are still valid; the options block at 96 then
/// runs past the device.
fn truncated_to(image: &ImageArtifact, len: u64) -> fs_core::test_support::FileVolume {
    let volume = image.copy();
    let put = |at: usize, v: u64| volume.write(at as u64, &v.to_le_bytes());
    volume.write(0x28, &len.to_le_bytes()); // bytes_used
    volume.write(0x30, &98u64.to_le_bytes()); // id table inside [96,len)
    put(0x38, u64::MAX); // xattr table absent
    put(0x40, 96); // inode table starts at the superblock end
    put(0x48, 97); // directory table after it
    put(0x50, u64::MAX); // fragments absent
    put(0x58, u64::MAX); // export absent
    volume.write(0x04, &0u32.to_le_bytes()); // inode_count
    volume.write(0x10, &0u32.to_le_bytes()); // fragment_entry_count
    volume.write(0x1a, &0u16.to_le_bytes()); // id_count
    volume.write(0x20, &0u64.to_le_bytes()); // root_inode_ref block 0
    volume
}

#[test]
fn a_damaged_options_block_is_refused_by_the_strict_open_and_named() {
    let good = image("gzip", &["-Xcompression-level", "1"]);

    // Wrong length: the header announces four bytes where gzip has eight.
    let wrong_length = good.copy();
    wrong_length.write(96, &0x8004u16.to_le_bytes());
    // Header says zero bytes.
    let zero_header = good.copy();
    zero_header.write(96, &0x8000u16.to_le_bytes());
    // Wrong compressor: gzip bytes replaced by lz4's (version 1, HC 1),
    // where gzip's window size is 1, outside 8..=15.
    let wrong_compressor = good.copy();
    wrong_compressor.write(98, &[1, 0, 0, 0, 1, 0, 0, 0]);
    // Truncated block: the valid superblock accepts 102 bytes, but the
    // options block at 96 announces bytes 96..106.
    let truncated = truncated_to(&good, 102);
    assert!(Volume::open(truncated.read_only()).is_ok());

    for (what, volume) in [
        ("wrong length", wrong_length),
        ("zero header", zero_header),
        ("wrong compressor", wrong_compressor),
        ("truncated", truncated),
    ] {
        // Raw volume access still works.
        let volume_raw = Volume::open(volume.read_only()).expect("raw volume opens");
        let mut magic = [0u8; 4];
        assert_eq!(volume_raw.read_raw(0, &mut magic).unwrap(), 4, "{what}");
        assert_eq!(&magic, b"hsqs", "{what}");

        // The strict open refuses, naming the options fault.
        let err = match fs_squashfs::Filesystem::open(volume.read_only()) {
            Ok(_) => panic!("[{what}] strict open accepted a damaged options block"),
            Err(e) => e.to_string(),
        };
        assert!(
            err.contains("compressor options"),
            "[{what}] strict error does not name the options fault: {err}"
        );

        // The tool reports the same refusal, with nothing on stdout.
        let out = tool("fs.squashfs")
            .args([&volume.path().display().to_string(), "get"])
            .output()
            .expect("spawn fs.squashfs");
        assert_eq!(out.status.code(), Some(1), "[{what}]");
        assert!(out.stdout.is_empty(), "[{what}] stdout: {}", stdout(&out));
        let error = stderr(&out);
        assert!(
            error.contains("compressor options"),
            "[{what}] CLI error: {error}"
        );
    }
}
