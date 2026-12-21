//! The volume and shared volume layers report the compressor options
//! block: the parsed options for every compressor, absence when the flag
//! is clear, and a fault with its byte range when the block is damaged,
//! while raw volume access still works.
//!
//! Every image is built by `mksquashfs` in the fs-linux-test-harness VM;
//! the tool version is read at run time, never pinned.

use crate::common::{self, dir, file, VolumeWrite};
use fs_core::layers::{OpenVolume, VolumeAPI};
use fs_squashfs::layers::SquashfsVolume as SharedVolume;
use fs_squashfs::{CompressorOptions, Volume};
use fs_squashfs_test_support::oracle;

fn tree() -> common::Node {
    dir(vec![("hello.txt", file(b"hello\n"))])
}

#[test]
fn the_volume_and_shared_layers_expose_the_parsed_options_and_their_damage() {
    let version = oracle("mksquashfs").arg("-version").output();
    assert!(version.status.success(), "mksquashfs -version failed");
    let version = String::from_utf8_lossy(&version.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    assert!(version.contains("mksquashfs version"), "{version}");
    eprintln!("[oracle mksquashfs version] {version}");

    // Flag clear: absence, not an error, on both layers.
    let plain = common::build_with_mksquashfs_args("gzip", &tree(), &[]);
    let volume = Volume::open(plain.device()).expect("open the plain volume");
    let read = volume.compressor_options();
    assert!(read.options.is_none(), "{read:?}");
    assert!(read.fault.is_none(), "{read:?}");
    assert!(read.damage().is_empty(), "{read:?}");
    let shared = SharedVolume::open(plain.device()).expect("strict shared open");
    assert_eq!(shared.compressor_options().unwrap(), None);

    // Flag set: parsed options for gzip, with the values asked of the tool.
    let gzip = common::build_with_mksquashfs_args(
        "gzip",
        &tree(),
        &[
            "-Xcompression-level",
            "2",
            "-Xwindow-size",
            "11",
            "-Xstrategy",
            "filtered,huffman_only",
        ],
    );
    let volume = Volume::open(gzip.device()).expect("open the gzip volume");
    let read = volume.compressor_options();
    assert!(read.fault.is_none(), "{read:?}");
    match read.options {
        Some(CompressorOptions::Gzip(o)) => {
            assert_eq!(o.compression_level, 2);
            assert_eq!(o.window_size, 11);
            assert_eq!(o.strategies, vec!["filtered", "huffman_only"]);
        }
        other => panic!("wrong options: {other:?}"),
    }
    let shared = SharedVolume::open(gzip.device()).expect("strict shared open");
    assert!(matches!(
        shared.compressor_options().unwrap(),
        Some(CompressorOptions::Gzip(_))
    ));
    assert!(shared.volume().compressor_options().fault.is_none());

    // Wrong compressor in the options payload: gzip window 1 is outside
    // 8..=15. The volume stays open for raw reads and reports the
    // payload bytes 98..106 as damage; the strict and shared opens refuse.
    let damaged = gzip.copy();
    damaged.write(98, &[1, 0, 0, 0, 1, 0, 0, 0]);
    let volume = Volume::open(damaged.read_only()).expect("raw volume opens");
    let read = volume.compressor_options();
    assert!(read.options.is_none(), "{read:?}");
    let fault = read.fault.as_ref().expect("wrong compressor is a fault");
    assert_eq!((fault.offset, fault.length), (98, 8), "{fault:?}");
    let damage = read.damage();
    assert_eq!(damage.len(), 1);
    assert_eq!(damage[0].structure, "compressor options");
    assert_eq!((damage[0].offset, damage[0].length), (98, 8));
    assert!(
        damage[0].detail.contains("window_size"),
        "{}",
        damage[0].detail
    );
    let mut magic = [0u8; 4];
    assert_eq!(volume.read_raw(0, &mut magic).unwrap(), 4);
    assert_eq!(&magic, b"hsqs");
    assert!(!volume.health().opens());
    assert!(volume
        .health()
        .damage()
        .iter()
        .any(|d| d.structure == "compressor options" && d.offset == 98 && d.length == 8));
    assert!(fs_squashfs::Filesystem::open(damaged.read_only()).is_err());
    assert!(SharedVolume::open(damaged.read_only()).is_err());
    let salvage = SharedVolume::open_for_salvage(damaged.read_only()).expect("open for salvage");
    assert!(salvage.compressor_options().is_err());
    assert!(salvage
        .health()
        .unwrap()
        .findings
        .iter()
        .any(|d| d.structure == "compressor options"));
}
